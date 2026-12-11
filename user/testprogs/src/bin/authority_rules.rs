//! Checks the rules of the identity authority, job handles, `INSPECT` and (when handed one) the
//! debug authority, as a root process without the identity authority.
//!
//! Its bootstrap passes `debug_log`; `job`, its own job (with `JOB_RIGHTS`); `self_elf`, a
//! memory object holding this program's image; `weak_authority`, the identity authority without
//! `SPAWN_AS`; `pids`, a channel end with one message of two pids: an idle copy of this program
//! in its job (its sibling) and one in another job; and, with SIP off, `debug_authority`.
//!
//! Started without a `debug_log` it idles until killed: that is the sibling, the process in the
//! other job, and the children it starts itself. Each copy's image is at a random address of
//! its own (invariant M9), so a copy first puts [`PATTERN`] where the others can find it: in a
//! memory object mapped at one fixed address, [`SHARED_AT`].
//!
//! Exits with 0 if every check held, otherwise with the number of the first that failed. Logs
//! `debug reads ok` once the debug authority's checks have passed, and `rules held` at the end.
#![no_std]
#![no_main]

use sumi_rt::{
    DEBUG_PROCESS_RIGHTS, Error, Handle, JOB_RIGHTS, JobLimits, KILL_BY_MANAGE, MAP_WRITE, MsgInfo,
    OPENED_PROCESS_RIGHTS, SIG_EXITED, STATUS_KILLED, STATUS_RUNNING, SpawnIdentity, WAIT_FOREVER,
    bootstrap, channel_create, channel_read, channel_write, debug_open_process, debug_write,
    handle_close, handle_duplicate, job_create, job_create_raw, job_kill, job_list, job_list_raw,
    job_open_process, process_kill, process_read_memory, process_read_memory_raw, process_status,
    rights, spawn, vmo_create, vmo_map, wait_one, yield_now,
};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return $n;
        }
    };
}

/// A kernel address: never user memory.
const KERNEL_PTR: u64 = 0xffff_8000_0000_0000;
/// An address no copy of this program has mapped.
const UNMAPPED: u64 = 0x1000;
/// A pid no process has had yet.
const NO_PID: u64 = u64::MAX;

const PATTERN_LEN: usize = 5000;

/// Bytes every copy holds at the same address ([`SHARED_AT`]), spanning a page boundary, so a
/// read of all of them takes the kernel more than one page-sized step.
static PATTERN: [u8; PATTERN_LEN] = pattern();

/// Where every copy maps its copy of [`PATTERN`]: a fixed address in the zone no random
/// placement uses (`sumi_abi::layout::OLD_FIXED`).
const SHARED_AT: u64 = 0x5000_0000_0000;
/// How often [`reads_pattern`] looks again while another copy has not mapped its pattern
/// yet (each time after a yield): far more than a copy on another core needs to start.
const TRIES: u32 = 200_000;

const fn pattern() -> [u8; PATTERN_LEN] {
    let mut p = [0; PATTERN_LEN];
    let mut i = 0;
    while i < PATTERN_LEN {
        p[i] = (i * 7 + 3) as u8;
        i += 1;
    }
    p
}

/// Maps two pages at [`SHARED_AT`] and copies [`PATTERN`] there, for the other copies to
/// read. Every copy does this first.
fn share_pattern() -> Result<(), Error> {
    let vmo = vmo_create(2 * 4096)?;
    let mapped = vmo_map(vmo, SHARED_AT, MAP_WRITE);
    // The mapping holds the object.
    let _ = handle_close(vmo);
    mapped?;
    // SAFETY: two pages were just mapped writable at `SHARED_AT`, which hold `PATTERN_LEN`
    // bytes, and nothing else in this program uses them; `PATTERN` is a static elsewhere.
    unsafe {
        core::ptr::copy_nonoverlapping(PATTERN.as_ptr(), SHARED_AT as *mut u8, PATTERN_LEN);
    }
    Ok(())
}

/// Whether reading the process `h` at [`SHARED_AT`] gives exactly [`PATTERN`]'s bytes. A
/// copy that has only just started may not have mapped or filled them yet (`Fault`, or
/// other bytes): it is given time.
fn reads_pattern(h: Handle) -> bool {
    let mut buf = [0u8; PATTERN_LEN];
    for _ in 0..TRIES {
        match process_read_memory(h, SHARED_AT, &mut buf) {
            Ok(()) if buf == PATTERN => return true,
            Ok(()) | Err(Error::Fault) => yield_now(),
            Err(_) => return false,
        }
    }
    false
}

/// Whether the process `h` has ended, killed through a handle.
fn ended_killed(h: Handle) -> bool {
    wait_one(h, SIG_EXITED, WAIT_FOREVER).is_ok_and(|s| s & SIG_EXITED != 0)
        && process_status(h).is_ok_and(|s| (s.state, s.vector) == (STATUS_KILLED, KILL_BY_MANAGE))
}

/// This process's pid, from the stamp on a message it sends itself.
fn own_pid() -> Option<u64> {
    let (a, b) = channel_create().ok()?;
    channel_write(a, b"me", &[]).ok()?;
    let mut info = MsgInfo::default();
    channel_read(b, &mut [0; 2], &mut [], &mut info).ok()?;
    let _ = (handle_close(a), handle_close(b));
    Some(info.stamp.pid)
}

fn idle() -> ! {
    loop {
        yield_now();
    }
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let shared = share_pattern();
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        idle();
    };
    if shared.is_err() {
        return 102;
    }
    let (Some(job), Some(elf), Some(weak), Some(pids)) = (
        boot.take("job"),
        boot.take("self_elf"),
        boot.take("weak_authority"),
        boot.take("pids"),
    ) else {
        return 100;
    };
    let debug = boot.take("debug_authority");
    let mut bytes = [0u8; 16];
    let mut info = MsgInfo::default();
    if channel_read(pids, &mut bytes, &mut [], &mut info).is_err() || info.bytes != 16 {
        return 101;
    }
    let sibling = u64::from_ne_bytes(bytes[..8].try_into().unwrap());
    let outside = u64::from_ne_bytes(bytes[8..].try_into().unwrap());

    // Spawning as another identity needs the identity authority with SPAWN_AS: being root is
    // not enough.
    let mut identity = SpawnIdentity {
        authority: weak.0,
        uid: 1000,
        gid: 1000,
        ngroups: 1,
        ..SpawnIdentity::default()
    };
    identity.groups[0] = 100;
    check!(
        1,
        spawn(job, elf, None, &[], &[], "as_1000", Some(&identity), &[])
            == Err(Error::AccessDenied)
    );
    identity.authority = 0;
    check!(
        2,
        spawn(job, elf, None, &[], &[], "as_1000", Some(&identity), &[]) == Err(Error::BadHandle)
    );
    identity.authority = log.0;
    check!(
        3,
        spawn(job, elf, None, &[], &[], "as_1000", Some(&identity), &[]) == Err(Error::WrongType)
    );
    // Rights only shrink: the weak authority cannot be given SPAWN_AS back.
    check!(
        4,
        handle_duplicate(weak, rights::SPAWN_AS) == Err(Error::AccessDenied)
    );

    // The SIP rule: a process opened through a job handle has no INSPECT, even for root.
    let Ok(opened) = job_open_process(job, sibling) else {
        return 5;
    };
    check!(
        6,
        process_status(opened).is_ok_and(|s| s.state == STATUS_RUNNING)
    );
    let mut buf = [0u8; PATTERN_LEN];
    check!(
        7,
        process_read_memory(opened, SHARED_AT, &mut buf) == Err(Error::AccessDenied)
    );
    check!(
        8,
        handle_duplicate(opened, OPENED_PROCESS_RIGHTS | rights::INSPECT)
            == Err(Error::AccessDenied)
    );
    check!(9, handle_duplicate(opened, OPENED_PROCESS_RIGHTS).is_ok());
    // Only processes in the job's subtree can be opened.
    check!(10, job_open_process(job, outside) == Err(Error::Invalid));
    check!(11, job_open_process(job, NO_PID) == Err(Error::Invalid));
    let Ok(no_manage) = handle_duplicate(job, JOB_RIGHTS & !rights::MANAGE) else {
        return 12;
    };
    check!(
        12,
        job_open_process(no_manage, sibling) == Err(Error::AccessDenied)
    );
    check!(13, job_open_process(log, sibling) == Err(Error::WrongType));

    // A spawner reads its own child's memory.
    let Ok((child_pid, child)) = spawn(job, elf, None, &[], &[], "child", None, &[]) else {
        return 14;
    };
    check!(15, reads_pattern(child));
    // An unmapped range, a range past user space, and a buffer we cannot write are faults
    // (the child's pattern is there: check 15 read it).
    check!(
        16,
        process_read_memory(child, UNMAPPED, &mut buf[..16]) == Err(Error::Fault)
    );
    check!(
        16,
        process_read_memory_raw(child, KERNEL_PTR, buf.as_mut_ptr() as u64, 16)
            == Error::Fault as i64
    );
    check!(
        17,
        process_read_memory_raw(child, SHARED_AT, KERNEL_PTR, 16) == Error::Fault as i64
    );
    check!(
        17,
        process_read_memory_raw(child, SHARED_AT, PATTERN.as_ptr() as u64, 16)
            == Error::Fault as i64
    );
    // INSPECT is what allows it.
    let Ok(no_inspect) = handle_duplicate(child, rights::WAIT | rights::MANAGE) else {
        return 18;
    };
    check!(
        18,
        process_read_memory(no_inspect, SHARED_AT, &mut buf) == Err(Error::AccessDenied)
    );
    check!(
        19,
        process_read_memory(log, SHARED_AT, &mut buf) == Err(Error::WrongType)
    );
    // The child is in our job, so the job handle opens it too, without INSPECT.
    let Ok(child_opened) = job_open_process(job, child_pid) else {
        return 20;
    };
    check!(
        20,
        process_read_memory(child_opened, SHARED_AT, &mut buf) == Err(Error::AccessDenied)
    );

    // Job operations on a job of our own.
    let limits = JobLimits::UNLIMITED;
    let Ok(sub) = job_create(job, &limits, 0) else {
        return 21;
    };
    check!(
        22,
        handle_duplicate(sub, JOB_RIGHTS | rights::INSPECT) == Err(Error::AccessDenied)
    );
    check!(22, handle_duplicate(sub, JOB_RIGHTS).is_ok());
    let Ok(no_spawn) = handle_duplicate(job, JOB_RIGHTS & !rights::SPAWN) else {
        return 23;
    };
    check!(
        23,
        job_create(no_spawn, &limits, 0) == Err(Error::AccessDenied)
    );
    check!(
        24,
        job_create_raw(job, KERNEL_PTR, 0) == Error::Fault as i64
    );
    let (Ok((a_pid, a)), Ok((b_pid, b))) = (
        spawn(sub, elf, None, &[], &[], "a", None, &[]),
        spawn(sub, elf, None, &[], &[], "b", None, &[]),
    ) else {
        return 25;
    };
    // Two processes, room for one: the count is 2, one pid is written.
    let mut listed = [0u64; 2];
    check!(26, job_list(sub, &mut listed[..1]) == Ok(2));
    check!(
        26,
        listed[1] == 0 && (listed[0] == a_pid || listed[0] == b_pid)
    );
    check!(27, job_list(sub, &mut listed) == Ok(2));
    check!(
        27,
        listed.contains(&a_pid) && listed.contains(&b_pid) && a_pid != b_pid
    );
    // Our own job's subtree holds the sub-job's processes too.
    let mut all = [0u64; 8];
    check!(28, job_list(job, &mut all).is_ok_and(|n| n >= 5));
    check!(
        28,
        all.contains(&a_pid) && all.contains(&sibling) && all.contains(&child_pid)
    );
    // Listing needs READ (phase 7.6), killing MANAGE.
    let Ok(no_read) = handle_duplicate(job, JOB_RIGHTS & !rights::READ) else {
        return 29;
    };
    check!(
        29,
        job_list(no_read, &mut listed) == Err(Error::AccessDenied)
    );
    let _ = handle_close(no_read);
    check!(29, job_kill(no_manage) == Err(Error::AccessDenied));
    check!(30, job_list_raw(sub, KERNEL_PTR, 1) == Error::Fault as i64);
    check!(30, job_list_raw(sub, KERNEL_PTR, 0) == 2);
    check!(31, job_kill(sub) == Ok(()));
    check!(32, ended_killed(a) && ended_killed(b));
    check!(33, job_list(sub, &mut listed) == Ok(0));
    // A killed job stays killed: nothing more starts in it, and no job is made below it.
    check!(
        35,
        spawn(sub, elf, None, &[], &[], "late", None, &[]).map(|_| ()) == Err(Error::Invalid)
    );
    check!(35, job_create(sub, &limits, 0) == Err(Error::Invalid));
    // A job's limits hold for whoever made it.
    let none = JobLimits {
        processes: 0,
        ..JobLimits::UNLIMITED
    };
    let Ok(empty) = job_create(job, &none, 0) else {
        return 34;
    };
    check!(
        34,
        spawn(empty, elf, None, &[], &[], "x", None, &[]).map(|_| ()) == Err(Error::NoMemory)
    );

    // The debug authority, which exists only with SIP off, reads any process.
    if let Some(debug) = debug {
        let Ok(sib) = debug_open_process(debug, sibling) else {
            return 40;
        };
        check!(41, reads_pattern(sib));
        let Ok(far) = debug_open_process(debug, outside) else {
            return 42;
        };
        check!(42, reads_pattern(far));
        // Its handles carry exactly INSPECT, WAIT and MANAGE.
        check!(
            43,
            handle_duplicate(sib, DEBUG_PROCESS_RIGHTS) == Err(Error::AccessDenied)
        );
        check!(44, debug_open_process(debug, NO_PID) == Err(Error::Invalid));
        check!(
            45,
            debug_open_process(log, sibling) == Err(Error::WrongType)
        );
        let Ok(no_inspect) = handle_duplicate(debug, rights::DUPLICATE) else {
            return 46;
        };
        check!(
            46,
            debug_open_process(no_inspect, sibling) == Err(Error::AccessDenied)
        );
        // Reading itself: the kernel never holds two address-space locks (ruling R21), so
        // this does not hang on its own.
        let Some(me) = own_pid() else {
            return 47;
        };
        let Ok(myself) = debug_open_process(debug, me) else {
            return 47;
        };
        check!(48, reads_pattern(myself));
        let _ = debug_write(log, "debug reads ok");
        let _ = (handle_close(sib), handle_close(far), handle_close(myself));
    }

    check!(50, process_kill(child) == Ok(()));
    check!(50, ended_killed(child));
    // Once it has ended, its memory is gone.
    check!(
        51,
        process_read_memory(child, SHARED_AT, &mut buf) == Err(Error::Invalid)
    );
    let _ = debug_write(log, "rules held");
    0
}
