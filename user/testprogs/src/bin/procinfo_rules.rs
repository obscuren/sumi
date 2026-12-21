//! Exercises `READ` on jobs and `process_info` (system call 78, phase 7.6; invariants J5, J10,
//! J14): what a `READ`-only handle may do and what `MANAGE` without `READ` may not, that a
//! handle tells only of its own subtree, the fields as a process was started, CPU time, and
//! the command line a starter declares. Exits with 0 if every rule held, otherwise with the
//! number of the first check that failed. Its bootstrap names its part:
//!
//! - none at all: `idle`, a child the parts start. It waits for ever, until it is killed.
//! - `rights`, with `job` (its own job, with `JOB_RIGHTS`) and `elf` (this program, handed
//!   over as code): a `READ`-only duplicate lists and describes, and does nothing else; a
//!   handle with `MANAGE` and no `READ` lists and describes nothing ([`rights`], from 1).
//! - `subtree`, with `job` and `elf`: a pid outside the handle's subtree, or of a process
//!   that has ended, is not found ([`subtree`], from 100).
//! - `fields`, with `job` (with `APP_JOB_RIGHTS`, so it can start an app) and `elf`: a
//!   child's pid, name, command line, ids, app, threads and state, and this program's own;
//!   and what `handle_info` tells of the child and the jobs ([`fields`], from 200). It logs
//!   `procinfo_rules: me pid P app A uid U gid G` for the test to check.
//! - `cpu`, with `job`: a thread that spins for 200 ms raises the process's CPU time by at
//!   least 100 ms, and the time stays once the thread has ended ([`cpu`], from 300).
//! - `cmdline`, with `job` and `elf`: what `spawn` refuses of a command line, and that one is
//!   charged to the child's job ([`cmdline`], from 400).
//! - `jobid`, with `job` (with `JOB_RIGHTS`) and `elf`: `handle_info` tells a job's id only
//!   through a handle with `READ` (ruling R9, invariant H9); it logs
//!   `procinfo_rules: job id N` for the test to check ([`jobid`], from 500).
//!
//! Every part kills and waits for the children it started, and closes the jobs it made, before
//! it says `procinfo_rules: <part> held` and exits.
#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use sumi_abi::{SPAWN_CMDLINE_MAX, SpawnArgs};
use sumi_rt::{APP_JOB_RIGHTS, HANDLE_KIND_JOB, HANDLE_KIND_PROCESS, JOB_NEW_APP, handle_info};
use sumi_rt::{
    Error, Handle, JOB_RIGHTS, JobLimits, PROCESS_RUNNING, PROCESS_SUSPENDED, ProcessInfo,
    SIG_EXITED, WAIT_FOREVER, bootstrap, clock_get, debug_format, futex_wait, futex_wake,
    handle_close, handle_duplicate, job_create, job_info, job_kill, job_list, job_open_process,
    job_suspend, job_usage, own_pid, process_info, process_info_raw, process_kill, rights, spawn,
    spawn_raw, spawn_thread, spawn_with_cmdline, thread_exit, wait_one,
};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return Err($n);
        }
    };
}

/// A kernel address: never user memory.
const KERNEL_PTR: u64 = 0xffff_8000_0000_0000;

/// What `idle` waits on: never woken.
static NEVER: AtomicU32 = AtomicU32::new(0);

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        // `idle`: started by a part, with nothing. It waits until it is killed.
        loop {
            let _ = futex_wait(&NEVER, 0, WAIT_FOREVER);
        }
    };
    let job = boot.take("job");
    let elf = boot.take("elf");
    let (part, result) = if boot.take("rights").is_some() {
        ("rights", with(job, elf, rights))
    } else if boot.take("subtree").is_some() {
        ("subtree", with(job, elf, subtree))
    } else if boot.take("fields").is_some() {
        ("fields", with(job, elf, |job, elf| fields(log, job, elf)))
    } else if boot.take("cpu").is_some() {
        ("cpu", job.map_or(Err(998), cpu))
    } else if boot.take("cmdline").is_some() {
        ("cmdline", with(job, elf, cmdline))
    } else if boot.take("jobid").is_some() {
        ("jobid", with(job, elf, |job, _| jobid(log, job)))
    } else {
        return 999;
    };
    match result {
        Ok(()) => {
            let _ = debug_format(log, format_args!("procinfo_rules: {part} held"));
            0
        }
        Err(n) => n,
    }
}

/// Runs `part` with `job` and `elf`, or fails with 997 if either is missing.
fn with(
    job: Option<Handle>,
    elf: Option<Handle>,
    part: impl FnOnce(Handle, Handle) -> Result<(), i64>,
) -> Result<(), i64> {
    match (job, elf) {
        (Some(job), Some(elf)) => part(job, elf),
        _ => Err(997),
    }
}

/// Starts an `idle` child in `job`, declaring `cmdline`; its pid and handle, or `Err(n)`.
fn idle(job: Handle, elf: Handle, cmdline: &[u8], n: i64) -> Result<(u64, Handle), i64> {
    spawn_with_cmdline(job, elf, None, &[], &[], "idle", None, &[], cmdline).map_err(|_| n)
}

/// Kills the child `child` and waits until it has ended and released what it held.
fn end(child: Handle) -> bool {
    let ended = process_kill(child).is_ok() && wait_one(child, SIG_EXITED, WAIT_FOREVER).is_ok();
    ended && handle_close(child).is_ok()
}

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

/// A job below `parent`, with no caps of its own.
fn sub_job(parent: Handle, n: i64) -> Result<Handle, i64> {
    job_create(parent, &JobLimits::UNLIMITED, 0).map_err(|_| n)
}

/// `READ` alone lists and describes; `MANAGE` without `READ` does neither (from 1).
fn rights(job: Handle, elf: Handle) -> Result<(), i64> {
    let me = own_pid().map_err(|_| 1)?;
    let (pid, child) = idle(job, elf, b"", 2)?;
    let read_only = handle_duplicate(job, rights::READ).map_err(|_| 3)?;
    let mut pids = [0u64; 8];
    check!(
        4,
        job_list(read_only, &mut pids).is_ok_and(|n| n >= 2)
            && pids.contains(&me)
            && pids.contains(&pid)
    );
    check!(5, job_info(read_only).is_ok());
    check!(6, job_usage(read_only).is_ok_and(|u| u.processes >= 2));
    check!(7, process_info(read_only, pid).is_ok_and(|i| i.pid == pid));
    check!(8, process_info(read_only, me).is_ok_and(|i| i.pid == me));
    // It acts on nothing.
    check!(9, job_kill(read_only) == Err(Error::AccessDenied));
    check!(
        10,
        job_open_process(read_only, pid).map(close_one) == Err(Error::AccessDenied)
    );
    check!(
        11,
        spawn(read_only, elf, None, &[], &[], "idle", None, &[]).map(|(_, h)| end(h))
            == Err(Error::AccessDenied)
    );
    check!(
        12,
        job_suspend(read_only).map(close_one) == Err(Error::AccessDenied)
    );
    check!(13, sub_job(read_only, 0).map(close_one) == Err(0));
    // `MANAGE` without `READ`: refused all four, though it still acts.
    let manage = handle_duplicate(job, JOB_RIGHTS & !rights::READ).map_err(|_| 14)?;
    check!(15, job_list(manage, &mut pids) == Err(Error::AccessDenied));
    check!(16, job_info(manage) == Err(Error::AccessDenied));
    check!(17, job_usage(manage) == Err(Error::AccessDenied));
    check!(18, process_info(manage, pid) == Err(Error::AccessDenied));
    let opened = job_open_process(manage, pid).map_err(|_| 19)?;
    close(&[opened, manage, read_only]);
    // The handle's own errors, then the output's.
    check!(20, process_info(Handle(0), pid) == Err(Error::BadHandle));
    check!(21, process_info(elf, pid) == Err(Error::WrongType));
    check!(
        22,
        process_info_raw(job, pid, KERNEL_PTR) == Error::Fault as i64
    );
    // A page of this program's own code: mapped, and not writable.
    let code = (main as *const () as u64) & !0xfff;
    check!(23, process_info_raw(job, pid, code) == Error::Fault as i64);
    // An unknown pid comes before the output.
    check!(
        24,
        process_info_raw(job, u64::MAX, KERNEL_PTR) == Error::Invalid as i64
    );
    check!(25, end(child));
    Ok(())
}

/// Closes a handle a call made by mistake, so a failed check leaves nothing behind.
fn close_one(h: Handle) {
    close(&[h]);
}

/// A handle tells only of its subtree, and of live processes (from 100).
fn subtree(job: Handle, elf: Handle) -> Result<(), i64> {
    let me = own_pid().map_err(|_| 100)?;
    let a = sub_job(job, 101)?;
    let b = sub_job(job, 102)?;
    let (in_a, child_a) = idle(a, elf, b"", 103)?;
    let (in_b, child_b) = idle(b, elf, b"", 104)?;
    // A sibling's process, and a process above: not found.
    check!(105, process_info(a, in_b) == Err(Error::Invalid));
    check!(106, process_info(b, in_a) == Err(Error::Invalid));
    check!(107, process_info(a, me) == Err(Error::Invalid));
    // Its own, and a child job's: found.
    check!(108, process_info(a, in_a).is_ok_and(|i| i.pid == in_a));
    check!(109, process_info(job, in_a).is_ok_and(|i| i.pid == in_a));
    check!(110, process_info(job, in_b).is_ok_and(|i| i.pid == in_b));
    check!(111, process_info(job, me).is_ok_and(|i| i.pid == me));
    // Ended and released: not found, through any handle.
    check!(112, end(child_a));
    check!(113, process_info(job, in_a) == Err(Error::Invalid));
    check!(114, process_info(a, in_a) == Err(Error::Invalid));
    // Pids no process ever had.
    check!(115, process_info(job, 0) == Err(Error::Invalid));
    check!(116, process_info(job, u64::MAX) == Err(Error::Invalid));
    check!(117, end(child_b));
    close(&[a, b]);
    Ok(())
}

/// What `fields` waits on in its second thread, and the count it is woken by.
static GO: AtomicU32 = AtomicU32::new(0);

/// The second thread of `fields`: waits for `GO`, then ends.
extern "C" fn waiter(_: usize) -> ! {
    while GO.load(Ordering::SeqCst) == 0 {
        let _ = futex_wait(&GO, 0, WAIT_FOREVER);
    }
    thread_exit(0)
}

/// The fields as a child was started, and this program's own (from 200).
fn fields(log: Handle, job: Handle, elf: Handle) -> Result<(), i64> {
    const CMDLINE: &str = "idle --flag é ✓";
    let me = own_pid().map_err(|_| 200)?;
    let c = sub_job(job, 201)?;
    let (pid, child) = idle(c, elf, CMDLINE.as_bytes(), 202)?;
    let own = process_info(job, me).map_err(|_| 203)?;
    let info = process_info(job, pid).map_err(|_| 204)?;
    check!(205, own.pid == me && info.pid == pid);
    check!(
        206,
        own.name() == b"procinfo_rules" && info.name() == b"idle"
    );
    check!(
        207,
        info.name_len == 4 && info.name[4..].iter().all(|&b| b == 0)
    );
    check!(208, info.cmdline() == CMDLINE.as_bytes());
    check!(
        209,
        info.cmdline_len as usize == CMDLINE.len()
            && info.cmdline[CMDLINE.len()..].iter().all(|&b| b == 0)
    );
    // The kernel's own start declared no command line.
    check!(210, own.cmdline_len == 0 && own.cmdline().is_empty());
    // The child acts as its starter does, in its starter's app.
    check!(
        211,
        (info.uid, info.gid, info.app) == (own.uid, own.gid, own.app)
    );
    check!(
        212,
        own.state == PROCESS_RUNNING && info.state == PROCESS_RUNNING
    );
    check!(213, own.threads == 1 && info.threads == 1);
    check!(214, info.resident_pages > 0 && own.resident_pages > 0);
    let _ = debug_format(
        log,
        format_args!(
            "procinfo_rules: me pid {} app {} uid {} gid {}",
            own.pid, own.app, own.uid, own.gid
        ),
    );
    // A second thread counts while it lives.
    let thread = spawn_thread(64 << 10, waiter, 0).map_err(|_| 215)?;
    check!(216, process_info(job, me).is_ok_and(|i| i.threads == 2));
    GO.store(1, Ordering::SeqCst);
    let _ = futex_wake(&GO, 1);
    check!(217, thread.join().is_ok());
    check!(218, process_info(job, me).is_ok_and(|i| i.threads == 1));
    // Suspended while a token holds its job, running again once it is closed.
    let token = job_suspend(c).map_err(|_| 219)?;
    check!(
        220,
        process_info(job, pid).is_ok_and(|i| i.state == PROCESS_SUSPENDED)
    );
    check!(
        221,
        process_info(job, me).is_ok_and(|i| i.state == PROCESS_RUNNING)
    );
    close(&[token]);
    check!(
        222,
        process_info(job, pid).is_ok_and(|i| i.state == PROCESS_RUNNING)
    );
    // `handle_info` (phase 11 M2, invariant H9): a process handle's id is its pid; a job
    // handle's is its job id, never another job's. `job` and `c` hold `APP` (the test hands
    // `job` over with `APP_JOB_RIGHTS`, and a job made through it gets them too).
    let (Ok(ji), Ok(ci), Ok(pi)) = (handle_info(job), handle_info(c), handle_info(child)) else {
        return Err(224);
    };
    check!(
        225,
        (pi.kind, pi.id, pi.peer) == (HANDLE_KIND_PROCESS, pid, 0)
    );
    check!(
        226,
        (ji.kind, ci.kind) == (HANDLE_KIND_JOB, HANDLE_KIND_JOB)
            && ji.id != 0
            && ci.id != 0
            && ji.id != ci.id
            && (ji.peer, ci.peer) == (0, 0)
            && (ji.rights, ci.rights) == (APP_JOB_RIGHTS, APP_JOB_RIGHTS)
    );
    // A job made with `JOB_NEW_APP` starts an app whose id is the job's own: its process is
    // stamped with the id `handle_info` gave before anything ran in it (what a supervisor
    // relies on). The jobs above started none (the test's job is in the root's app, `c` was
    // made without `JOB_NEW_APP`), so their ids are not their processes' app.
    let app = job_create(job, &JobLimits::UNLIMITED, JOB_NEW_APP).map_err(|_| 227)?;
    let ai = handle_info(app).map_err(|_| 228)?;
    let (in_app, app_child) = idle(app, elf, b"", 229)?;
    let app_info = process_info(job, in_app).map_err(|_| 230)?;
    check!(
        231,
        (ai.kind, ai.rights) == (HANDLE_KIND_JOB, APP_JOB_RIGHTS)
            && app_info.app == ai.id
            && ai.id != own.app
            && own.app != ji.id
            && info.app != ci.id
    );
    check!(232, end(app_child));
    close(&[app]);
    check!(223, end(child));
    close(&[c]);
    Ok(())
}

/// The CPU time read by the spinning thread just before it ended.
static SPUN: AtomicU64 = AtomicU64::new(0);
/// How long the spinning thread spins, by the clock.
const SPIN_NS: u64 = 200_000_000;
/// The least the spin must add to the process's CPU time.
const SPIN_LEAST_NS: u64 = 100_000_000;

/// The CPU time of the process `pid`, through `job`; `u64::MAX` if the call fails.
fn cpu_ns(job: Handle, pid: u64) -> u64 {
    process_info(job, pid).map_or(u64::MAX, |i| i.cpu_ns)
}

/// Spins for [`SPIN_NS`] by the clock, then records the process's CPU time and ends. Its
/// argument is the job handle's value.
extern "C" fn spinner(job: usize) -> ! {
    let job = Handle(job as u64);
    let start = clock_get();
    while clock_get().saturating_sub(start) < SPIN_NS {
        core::hint::spin_loop();
    }
    let me = own_pid().unwrap_or(0);
    SPUN.store(cpu_ns(job, me), Ordering::SeqCst);
    thread_exit(0)
}

/// CPU time grows with a thread's run and stays once it has ended (from 300).
fn cpu(job: Handle) -> Result<(), i64> {
    let me = own_pid().map_err(|_| 300)?;
    let before = cpu_ns(job, me);
    check!(301, before != u64::MAX);
    let thread = spawn_thread(64 << 10, spinner, job.0 as usize).map_err(|_| 302)?;
    check!(303, thread.join().is_ok());
    let spun = SPUN.load(Ordering::SeqCst);
    let after = cpu_ns(job, me);
    check!(304, spun != u64::MAX && after != u64::MAX);
    // The spin counted while the thread lived...
    check!(305, spun >= before + SPIN_LEAST_NS);
    // ...and stays counted once it has ended and been reaped: the sum never falls.
    check!(306, after >= spun);
    Ok(())
}

/// How many children of each kind [`cmdline`] starts: more than a heap page holds of 256-byte
/// objects (16), so the lines' pages show in the job's kernel bytes whatever else shares them.
const CHARGED: usize = 17;

/// What `spawn` refuses of a command line, and that it is charged (from 400).
fn cmdline(job: Handle, elf: Handle) -> Result<(), i64> {
    let long = [b'c'; SPAWN_CMDLINE_MAX + 1];
    let refused = |line: &[u8]| {
        spawn_with_cmdline(job, elf, None, &[], &[], "idle", None, &[], line).map(|(_, h)| end(h))
            == Err(Error::Invalid)
    };
    // Past 256 bytes, a control, a bidi override, not UTF-8: Invalid.
    check!(401, refused(&long));
    check!(402, refused(b"a\x1bb"));
    check!(403, refused(b"a\nb"));
    check!(404, refused("a\u{202e}b".as_bytes()));
    check!(405, refused(b"a\xffb"));
    // A line that is not readable: Fault.
    let mut process = 0u64;
    let args = SpawnArgs {
        job: job.0,
        elf_vmo: elf.0,
        handles: core::ptr::null(),
        nhandles: 0,
        names: core::ptr::null(),
        names_len: 0,
        identity: core::ptr::null(),
        name: b"idle".as_ptr(),
        name_len: 4,
        out_process: &mut process,
        startup: core::ptr::null(),
        startup_len: 0,
        interp_vmo: 0,
        cmdline: KERNEL_PTR as *const u8,
        cmdline_len: 4,
    };
    check!(
        406,
        spawn_raw(&args as *const _ as u64) == Error::Fault as i64
    );
    // 256 bytes are taken, and shown whole.
    let full = &long[..SPAWN_CMDLINE_MAX];
    let with = sub_job(job, 407)?;
    let without = sub_job(job, 408)?;
    let mut started = [Handle(0); 2 * CHARGED];
    let mut first = 0;
    for i in 0..CHARGED {
        let (pid, h) = idle(with, elf, full, 409)?;
        started[2 * i] = h;
        first = if i == 0 { pid } else { first };
        started[2 * i + 1] = idle(without, elf, b"", 410)?.1;
    }
    check!(
        411,
        process_info(job, first)
            .is_ok_and(|i: ProcessInfo| i.cmdline_len == 256 && i.cmdline() == full)
    );
    // While they live, the lines are charged to their jobs' kernel bytes.
    let (Ok(charged), Ok(plain)) = (job_usage(with), job_usage(without)) else {
        return Err(412);
    };
    check!(
        413,
        charged.processes == CHARGED as u64 && plain.processes == CHARGED as u64
    );
    check!(414, charged.kernel_bytes >= plain.kernel_bytes + 256);
    for h in started {
        check!(415, end(h));
    }
    close(&[with, without]);
    Ok(())
}

/// `handle_info` tells a job's id only through a handle with `READ` (ruling R9, invariant
/// H9): a duplicate narrowed to `TRANSFER`, to no rights, or to every right of `JOB_RIGHTS`
/// but `READ` reads id 0, with kind job, its own rights and no peer; a duplicate with `READ`
/// alone reads the job's id, as the full handle does. A job made through the handle is
/// told the same way (from 500).
fn jobid(log: Handle, job: Handle) -> Result<(), i64> {
    let full = handle_info(job).map_err(|_| 500)?;
    check!(
        501,
        (full.kind, full.rights, full.peer) == (HANDLE_KIND_JOB, JOB_RIGHTS, 0) && full.id != 0
    );
    let _ = debug_format(log, format_args!("procinfo_rules: job id {}", full.id));
    let not_read = JOB_RIGHTS & !rights::READ;
    let transfer = handle_duplicate(job, rights::TRANSFER).map_err(|_| 502)?;
    let nothing = handle_duplicate(job, 0).map_err(|_| 503)?;
    let all_but_read = handle_duplicate(job, not_read).map_err(|_| 504)?;
    let read = handle_duplicate(job, rights::READ).map_err(|_| 505)?;
    let hidden = |h: Handle, have: u32| {
        handle_info(h)
            .is_ok_and(|i| (i.kind, i.rights, i.id, i.peer) == (HANDLE_KIND_JOB, have, 0, 0))
    };
    check!(506, hidden(transfer, rights::TRANSFER));
    check!(507, hidden(nothing, 0));
    check!(508, hidden(all_but_read, not_read));
    check!(
        509,
        handle_info(read).is_ok_and(
            |i| (i.kind, i.rights, i.id, i.peer) == (HANDLE_KIND_JOB, rights::READ, full.id, 0)
        )
    );
    close(&[transfer, nothing, all_but_read, read]);
    // A child job: its own id with `READ`, 0 through a duplicate without it.
    let child = sub_job(job, 510)?;
    let shown = handle_info(child).map_err(|_| 511)?;
    check!(
        512,
        shown.kind == HANDLE_KIND_JOB
            && shown.rights & rights::READ != 0
            && shown.id != 0
            && shown.id != full.id
    );
    let narrowed = handle_duplicate(child, rights::TRANSFER).map_err(|_| 513)?;
    check!(514, hidden(narrowed, rights::TRANSFER));
    close(&[narrowed, child]);
    Ok(())
}
