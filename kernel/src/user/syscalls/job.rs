//! Job system calls: `job_create`, `job_list`, `job_kill`, `job_suspend`, `job_open_process`,
//! `job_usage`, `job_info` and `process_info`, and the job lookup `spawn` uses.
//!
//! `READ` on a job lists and describes its subtree (`job_list`, `job_usage`, `job_info`,
//! `process_info`); `MANAGE` acts on it (`job_kill`, `job_suspend`, `job_open_process`).
//! Neither implies the other (phase 7.6, invariants J5, J10).

use alloc::sync::Arc;

use sumi_abi::{
    Error, Handle, JOB_NEW_APP, JobLimits, OPENED_PROCESS_RIGHTS, PROCESS_ENDED, PROCESS_RUNNING,
    PROCESS_SUSPENDED, ProcessInfo, SPAWN_CMDLINE_MAX, SPAWN_NAME_MAX, SUSPEND_TOKEN_RIGHTS,
    rights,
};

use super::{handle_arg, lookup};
use crate::object::handle::HandleTable;
use crate::object::job::{Job, LiveJob, SuspendToken};
use crate::object::{APP_JOB_RIGHTS, JOB_RIGHTS, Object};
use crate::sched;
use crate::user::process::Process;
use crate::user::usercopy::{check_user_writable, copy_from_user, copy_to_user};

/// The job `h` names, if `h` holds `required`: a holder, so the job cannot die while the call
/// uses it.
pub(super) fn job(table: &HandleTable, h: Handle, required: u32) -> Result<LiveJob, Error> {
    lookup(table, h, required, |object| match object {
        Object::Job(job) => Some(job),
        _ => None,
    })
}

/// The job `h` (a register) names in the caller's table, if `h` holds `required`.
fn caller_job(h: u64, required: u32) -> Result<LiveJob, Error> {
    let h = handle_arg(h)?;
    let caller = sched::current_process().ok_or(Error::BadHandle)?;
    job(&caller.handles.lock(), h, required)
}

/// `job_create(parent, limits, flags)`: creates a job below `parent` (with `SPAWN`) with the
/// [`JobLimits`] image at `limits` (all 56 bytes: its caps on kernel bytes, frames, processes
/// and threads, its priority ceiling, and its reserves of kernel bytes and frames), and returns
/// its handle. The job costs `parent`, and its reserves are claimed at `parent` and above (see
/// [`Job::new_child`]).
///
/// Apps (hardening spec §4.6): with [`JOB_NEW_APP`] the job starts a new app, which needs
/// `APP` on `parent` (`AccessDenied` otherwise, checked after the handle's type and `SPAWN`);
/// without it the job is in `parent`'s app. Any other bit of `flags` is `Invalid`. The new
/// handle has [`APP_JOB_RIGHTS`] if `parent`'s held `APP`, else [`JOB_RIGHTS`]: a holder
/// without `APP` never gets it back, however deep it nests jobs.
pub(super) fn job_create(parent: u64, limits: u64, flags: u64) -> Result<u64, Error> {
    let h = handle_arg(parent)?;
    let caller = sched::current_process().ok_or(Error::BadHandle)?;
    // As `lookup` checks it (type, then `SPAWN`), keeping the rights for `APP`. The lock is
    // released at the end of the statement, so a clone of another type drops unlocked.
    let (object, have) = caller.handles.lock().get(h, 0)?;
    let Object::Job(parent) = object else {
        return Err(Error::WrongType);
    };
    if have & rights::SPAWN == 0 {
        return Err(Error::AccessDenied);
    }
    if flags & !JOB_NEW_APP != 0 {
        return Err(Error::Invalid);
    }
    let new_app = flags & JOB_NEW_APP != 0;
    let may_app = have & rights::APP != 0;
    if new_app && !may_app {
        return Err(Error::AccessDenied);
    }
    let mut image = [0u8; size_of::<JobLimits>()];
    copy_from_user(&mut image, limits)?;
    let job = Job::new_child(&parent, JobLimits::from_bytes(&image), new_app)?;
    let granted = if may_app { APP_JOB_RIGHTS } else { JOB_RIGHTS };
    // The table gets a clone, so a failed insert frees nothing under the lock; `job` is
    // dropped (and the job with it, then) after the lock is released.
    let h = caller
        .handles
        .lock()
        .insert(Object::Job(job.clone()), granted);
    drop(job);
    Ok(h?.0)
}

/// `job_list(h, pids_out, cap)`: writes the pids of the live processes in the subtree of the
/// job `h` (with `READ`) to `pids_out`, at most `cap` of them; returns how many there are.
/// `Fault` unless `cap` pids fit in writable user memory at `pids_out`, checked first.
pub(super) fn job_list(h: u64, pids_out: u64, cap: u64) -> Result<u64, Error> {
    let job = caller_job(h, rights::READ)?;
    let caller = sched::current_process().ok_or(Error::BadHandle)?;
    let len = cap.checked_mul(8).ok_or(Error::Fault)?;
    check_user_writable(&caller.space(), pids_out, len)?;
    list(&job, cap, |i, pid| {
        copy_to_user(pids_out + 8 * i, &pid.to_ne_bytes())
    })
}

/// Gives the first `cap` pids of the live processes in `job`'s subtree to `put`, with their
/// index; returns how many there are. `put` runs with no lock held. Its first error stops the
/// listing and is returned.
fn list(
    job: &Arc<Job>,
    cap: u64,
    mut put: impl FnMut(u64, u64) -> Result<(), Error>,
) -> Result<u64, Error> {
    let mut total = 0;
    let mut result = Ok(());
    job.for_each_pid(|pid| {
        if total < cap && result.is_ok() {
            result = put(total, pid);
        }
        total += 1;
    });
    result.map(|()| total)
}

/// `job_kill(h)`: kills every process in the subtree of the job `h` (with `MANAGE`). Returns 0.
/// `AccessDenied` for the root job, whoever holds it (spec §8.4).
pub(super) fn job_kill(h: u64) -> Result<u64, Error> {
    let job = caller_job(h, rights::MANAGE)?;
    if job.is_root() {
        return Err(Error::AccessDenied);
    }
    job.kill();
    Ok(0)
}

/// `job_suspend(h)`: suspends the subtree of the job `h` (with `MANAGE`) and returns a handle to
/// the suspend token, with [`SUSPEND_TOKEN_RIGHTS`], charged to the caller's job
/// ([`SuspendToken::new`]). `AccessDenied` for the root job, whoever holds it (as `job_kill`);
/// `Invalid` if the job has been killed; `NoMemory` if the caller's job or table has no room
/// (the token is then dropped, after the table's lock, and the job resumes).
pub(super) fn job_suspend(h: u64) -> Result<u64, Error> {
    let job = caller_job(h, rights::MANAGE)?;
    if job.is_root() {
        return Err(Error::AccessDenied);
    }
    let caller = sched::current_process().ok_or(Error::BadHandle)?;
    let token = SuspendToken::new(&job, &caller.job)?;
    // As in `job_create`: the table gets a clone, so a failed insert frees nothing under the
    // lock; `token` is dropped after it is released, and with it, then, the suspension.
    let h = caller
        .handles
        .lock()
        .insert(Object::SuspendToken(token.clone()), SUSPEND_TOKEN_RIGHTS);
    drop(token);
    Ok(h?.0)
}

/// `job_usage(h, out)`: writes the usage of the subtree of the job `h` (with `READ`) to
/// `out`, as the image of a [`JobLimits`] (`max_priority` and the reserves 0: neither a
/// ceiling nor a reserve is a usage). Returns 0; `Fault` if `out` is not writable.
pub(super) fn job_usage(h: u64, out: u64) -> Result<u64, Error> {
    let job = caller_job(h, rights::READ)?;
    copy_to_user(out, &job.usage().to_bytes())?;
    Ok(0)
}

/// `job_info(h, out)`: writes the caps in force for the job `h` (with `READ`) and its own
/// reserves to `out`, as the image of a [`JobLimits`] ([`Job::caps_in_force`]). Returns 0;
/// `Fault` if `out` is not writable.
pub(super) fn job_info(h: u64, out: u64) -> Result<u64, Error> {
    let job = caller_job(h, rights::READ)?;
    copy_to_user(out, &job.caps_in_force().to_bytes())?;
    Ok(0)
}

/// `process_info(h, pid, out)`: writes what the kernel keeps of the live process `pid` in the
/// subtree of the job `h` (with `READ`) to `out`, as the image of a [`ProcessInfo`]
/// ([`describe`]). Returns 0. `Invalid` if no such process is in that subtree (one that has
/// ended and released what it held is in none), then `Fault` if `out` is not writable. It
/// reads none of the process's memory, and takes no lock of its address space (invariants
/// H7, J14).
pub(super) fn process_info(h: u64, pid: u64, out: u64) -> Result<u64, Error> {
    let job = caller_job(h, rights::READ)?;
    let process = job.find_process(pid).ok_or(Error::Invalid)?;
    let info = describe(&process);
    // A last reference to the process may go here, with no lock held.
    drop(process);
    copy_to_user(out, &info.to_bytes())?;
    Ok(0)
}

/// Same visibility and lifetime as process_info. Never consult the starter's name.
pub(super) fn process_image(h: u64, pid: u64) -> Result<u64, Error> {
    let job = caller_job(h, rights::READ)?;
    let process = job.find_process(pid).ok_or(Error::Invalid)?;
    Ok(process.image_tag)
}

/// What `process_info` tells of `process`: its own counts and what its starter declared.
/// One hold of its list of threads (constant: the list keeps its length), the rest atomics.
fn describe(process: &Process) -> ProcessInfo {
    let (threads, ending) = process.thread_state();
    let state = if ending {
        PROCESS_ENDED
    } else if process.job.is_suspended() {
        PROCESS_SUSPENDED
    } else {
        PROCESS_RUNNING
    };
    let mut info = ProcessInfo {
        pid: process.pid,
        app: process.job.app(),
        cpu_ns: process.cpu_ns(),
        resident_pages: process.resident_pages(),
        uid: process.identity.uid,
        gid: process.identity.gid,
        state,
        threads: u32::try_from(threads).unwrap_or(u32::MAX),
        ..ProcessInfo::EMPTY
    };
    let name = process.name.as_bytes();
    let name = &name[..name.len().min(SPAWN_NAME_MAX)];
    info.name[..name.len()].copy_from_slice(name);
    info.name_len = name.len() as u32;
    let cmdline = process.cmdline.as_bytes();
    let cmdline = &cmdline[..cmdline.len().min(SPAWN_CMDLINE_MAX)];
    info.cmdline[..cmdline.len()].copy_from_slice(cmdline);
    info.cmdline_len = cmdline.len() as u32;
    info
}

/// `job_open_process(h, pid)`: returns a handle with [`OPENED_PROCESS_RIGHTS`] (never
/// `INSPECT`) to the live process `pid` in the subtree of the job `h` (with `MANAGE`); `Invalid`
/// if there is none.
pub(super) fn job_open_process(h: u64, pid: u64) -> Result<u64, Error> {
    let job = caller_job(h, rights::MANAGE)?;
    let process = job.find_process(pid).ok_or(Error::Invalid)?;
    let caller = sched::current_process().ok_or(Error::BadHandle)?;
    // As in `job_create`: the process is dropped, if this was its last reference, unlocked.
    let h = caller
        .handles
        .lock()
        .insert(Object::Process(process.clone()), OPENED_PROCESS_RIGHTS);
    drop(process);
    Ok(h?.0)
}

#[cfg(feature = "ktest")]
mod tests {
    use alloc::vec::Vec;

    use super::*;
    use crate::ktest::ktest;
    use crate::sched::ExitStatus;
    use crate::user::TEST_SPIN_ELF;
    use crate::user::identity::Identity;
    use crate::user::process::{Process, spawn};

    ktest!(job_list_counts_beyond_cap, {
        let job =
            Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).expect("room for a job");
        let spinners: Vec<(u64, Arc<Process>)> = (0..5)
            .map(|_| {
                spawn(
                    &job,
                    TEST_SPIN_ELF,
                    "spin",
                    Identity::ROOT,
                    alloc::vec![],
                    b"",
                )
                .expect("spin loads")
            })
            .collect();
        let mut out = [0u64; 5];
        let total = list(&job, 2, |i, pid| {
            out[i as usize] = pid;
            Ok(())
        });
        assert_eq!(total, Ok(5));
        assert!(
            out[..2]
                .iter()
                .all(|p| spinners.iter().any(|(pid, _)| pid == p))
        );
        assert_ne!(out[0], out[1]);
        assert_eq!(out[2..], [0; 3], "only two written");
        // The first error stops the listing.
        let mut calls = 0;
        let failed = list(&job, 5, |_, _| {
            calls += 1;
            Err(Error::Fault)
        });
        assert_eq!((failed, calls), (Err(Error::Fault), 1));
        for (_, spinner) in &spinners {
            spinner.kill();
        }
        for (_, spinner) in &spinners {
            assert!(matches!(spinner.wait_exit(), ExitStatus::Killed { .. }));
        }
        assert_eq!(list(&job, 5, |_, _| Ok(())), Ok(0));
    });
}
