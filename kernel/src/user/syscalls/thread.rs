//! Thread system calls: `thread_create`, `thread_exit` (in `dispatch`), `thread_self`,
//! `thread_status`, `thread_set_priority`, and the futex calls `futex_wait` and `futex_wake`.
//!
//! A thread handle names a user thread ([`Object::Thread`]); it never names a kernel thread.
//! What a thread's end does to its process is `Process`'s business (see `process`'s "Life and
//! death"); how a priority is applied is the scheduler's (`sched::set_priority`); how futexes
//! wait and wake is `object::futex`'s.

use alloc::sync::Arc;

use sumi_abi::{Error, Handle, PRIORITY_MAX, rights};
use sumi_elf::USER_TOP;

use super::process::status_image;
use super::{handle_arg, lookup};
use crate::object::handle::HandleTable;
use crate::object::{Object, futex, wait};
use crate::sched::{self, Thread};
use crate::user::usercopy::copy_to_user;

/// The thread `h` names, if `h` holds `required`.
fn thread_object(table: &HandleTable, h: Handle, required: u32) -> Result<Arc<Thread>, Error> {
    lookup(table, h, required, |object| match object {
        Object::Thread(thread) => Some(thread),
        _ => None,
    })
}

/// `thread_create(entry, stack_top, arg)`: makes a thread in the caller's process at the
/// caller's priority, entering user mode at `entry` with its stack pointer at `stack_top` and
/// `arg` in `rdi`, starts it, and returns a handle to it with `THREAD_RIGHTS` (see
/// `sumi_abi::SYS_THREAD_CREATE` for the order of the checks).
///
/// The addresses are checked first: `iretq` to a non-canonical `entry` would fault in ring 0.
/// Then everything the thread needs is charged and allocated (`sched::new_user_thread`), and
/// only then, under the process's list of threads, is it refused if the process is ending,
/// given its handle and started ([`Process::start_created`]): a thread made while the process
/// began to end never runs, and is dropped, with everything it was charged, after the locks
/// are released.
///
/// [`Process::start_created`]: crate::user::process::Process::start_created
pub(super) fn thread_create(entry: u64, stack_top: u64, arg: u64) -> Result<u64, Error> {
    if entry >= USER_TOP || stack_top >= USER_TOP {
        return Err(Error::Invalid);
    }
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    // A killed caller runs at the kernel's level; its process is ending, so the thread will
    // be refused anyway.
    let priority = sched::current_priority().min(PRIORITY_MAX as u8);
    let thread = sched::new_user_thread(process.clone(), entry, stack_top, [arg, 0, 0], priority)
        .ok_or(Error::NoMemory)?;
    let h = process.start_created(thread)?;
    Ok(h.0)
}

/// `thread_self()`: a new handle to the calling thread, with `THREAD_RIGHTS`.
pub(super) fn thread_self() -> Result<u64, Error> {
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let me = sched::current();
    // The table gets a clone: a failed insert drops it under the lock, but `me` is not the
    // last reference (the running thread holds its own).
    let h = process
        .handles
        .lock()
        .insert(Object::Thread(me.clone()), sumi_abi::THREAD_RIGHTS);
    drop(me);
    Ok(h?.0)
}

/// `thread_status(h, out)`: writes a zero-padded image of how the thread `h` (with `WAIT`)
/// stands to `out`, as a `ProcessStatus`: running until it has been reaped (`SIG_EXITED`).
/// Returns 0.
pub(super) fn thread_status(h: u64, out: u64) -> Result<u64, Error> {
    let h = handle_arg(h)?;
    let caller = sched::current_process().ok_or(Error::BadHandle)?;
    let thread = thread_object(&caller.handles.lock(), h, rights::WAIT)?;
    let status = thread.exit_signal().status();
    // With no lock held: another thread may have closed `h` meanwhile.
    drop(thread);
    copy_to_user(out, &status_image(status).to_bytes())?;
    Ok(0)
}

/// `thread_set_priority(h, priority)`: sets the priority of the thread `h` (with `MANAGE`);
/// see [`set_priority`]. Returns 0.
pub(super) fn thread_set_priority(h: u64, priority: u64) -> Result<u64, Error> {
    let h = handle_arg(h)?;
    let caller = sched::current_process().ok_or(Error::BadHandle)?;
    let thread = thread_object(&caller.handles.lock(), h, rights::MANAGE)?;
    set_priority(&thread, priority)?;
    Ok(0)
}

/// Sets user thread `thread`'s priority: `Invalid` above `PRIORITY_MAX`, `AccessDenied` above
/// its job's ceiling (`Job::effective_max_priority`, the lowest of the job's and its
/// ancestors'). Both are checked before `sched::set_priority`, which asserts the level.
pub(crate) fn set_priority(thread: &Arc<Thread>, priority: u64) -> Result<(), Error> {
    if priority > PRIORITY_MAX {
        return Err(Error::Invalid);
    }
    // A handle never names a kernel thread.
    let process = thread.process.as_ref().ok_or(Error::WrongType)?;
    if priority > u64::from(process.job.effective_max_priority()) {
        return Err(Error::AccessDenied);
    }
    sched::set_priority(thread, priority as u8);
    Ok(())
}

/// `futex_wait(addr, expected, deadline_ns)`: waits on the futex at `addr` of the caller's
/// process while its word holds `expected` (see `sumi_abi::SYS_FUTEX_WAIT` and
/// [`futex::wait`]). Returns 0 once woken. Caller-only: it reads the caller's own memory and
/// needs no handle. `Invalid` if `expected` does not fit 32 bits; `Fault` for a kernel thread,
/// which has no user memory.
pub(super) fn futex_wait(addr: u64, expected: u64, deadline_ns: u64) -> Result<u64, Error> {
    let expected = u32::try_from(expected).map_err(|_| Error::Invalid)?;
    let pid = sched::current_process().ok_or(Error::Fault)?.pid;
    futex::wait(pid, addr, expected, wait::deadline_arg(deadline_ns))?;
    Ok(0)
}

/// `futex_wake(addr, count)`: wakes up to `count` threads of the caller's process waiting on
/// the futex at `addr`, oldest first, and returns how many it woke (see
/// `sumi_abi::SYS_FUTEX_WAKE` and [`futex::wake`]). Caller-only. `Fault` for a kernel thread.
pub(super) fn futex_wake(addr: u64, count: u64) -> Result<u64, Error> {
    let pid = sched::current_process().ok_or(Error::Fault)?.pid;
    futex::wake(pid, addr, count)
}

#[cfg(feature = "ktest")]
mod tests {
    use alloc::sync::Arc;
    use alloc::vec;
    use alloc::vec::Vec;
    use core::sync::atomic::Ordering;

    use sumi_abi::{JobLimits, KILL_BY_MANAGE, PROCESS_RIGHTS, SIG_EXITED, SIG_READABLE};

    use crate::arch::x86_64::smp;
    use crate::klog::kinfo;
    use crate::ktest::ktest;
    use crate::object::channel::{self, END_RIGHTS, End, Message, Received};
    use crate::object::handle::HandleTable;
    use crate::object::job::Job;
    use crate::object::wait::{self, Waitable};
    use crate::object::{DEBUG_LOG_RIGHTS, Object};
    use crate::sched::{self, ExitStatus, Thread, ThreadState};
    use crate::time;
    use crate::user::identity::Identity;
    use crate::user::process::{self, Process};
    use crate::user::{
        TEST_EXIT_ZERO_ELF, TEST_PRIO_SPIN_ELF, TEST_SPIN_ELF, TEST_THREAD_RACE_ELF,
        TEST_THREAD_RULES_ELF,
    };

    const KILLED: ExitStatus = ExitStatus::Killed {
        vector: KILL_BY_MANAGE,
    };
    const SECOND: u64 = 1_000_000_000;

    fn child_job(limits: JobLimits) -> crate::object::job::LiveJob {
        Job::new_child(&Job::root(), limits, false).expect("room for a job")
    }

    /// Starts `elf` as root in `job` with `handles` named by `names`.
    fn start(
        job: &Arc<Job>,
        elf: &[u8],
        name: &str,
        handles: Vec<(Object, u32)>,
        names: &[u8],
    ) -> Arc<Process> {
        process::spawn(job, elf, name, Identity::ROOT, handles, names)
            .expect("the program loads")
            .1
    }

    /// Starts `thread_race` or `thread_rules` in `job` in `mode`: its bootstrap holds the debug
    /// log named `mode`.
    fn start_mode(job: &Arc<Job>, elf: &[u8], mode: &str) -> Arc<Process> {
        let mut names = Vec::from(mode.as_bytes());
        names.push(0);
        start(
            job,
            elf,
            mode,
            vec![(Object::DebugLog, DEBUG_LOG_RIGHTS)],
            &names,
        )
    }

    /// Waits at most `ns` for `process` to end; returns how it did.
    fn ended_within(process: &Arc<Process>, ns: u64) -> Option<ExitStatus> {
        let me = Waitable::Process(process.clone());
        wait::wait_one(&me, SIG_EXITED, wait::deadline_after(ns)).ok()?;
        process.status()
    }

    /// Waits at most `ns` for `thread` to end and be reaped; returns how it ended.
    fn thread_ended_within(thread: &Arc<Thread>, ns: u64) -> Option<ExitStatus> {
        let me = Waitable::Thread(thread.clone());
        wait::wait_one(&me, SIG_EXITED, wait::deadline_after(ns)).ok()?;
        thread.exit_signal().status()
    }

    /// Writes `bytes` to `end` (charged to the job that created its channel).
    fn send(end: &End, bytes: &[u8]) {
        let job = Job::root();
        let mut m = Message::new(end, Identity::ROOT.stamp(1, 1), bytes.len(), 0).expect("room");
        m.bytes_mut().copy_from_slice(bytes);
        end.write(m, &mut HandleTable::new(&job), &[])
            .expect("the peer is open");
    }

    /// Waits at most five seconds for a message on `end` and reads it, its handles going into
    /// `table`; `None` if none came (the program ended, or hangs).
    fn receive(end: &Arc<End>, table: &mut HandleTable) -> Option<Received> {
        let readable = Waitable::Channel(end.clone());
        let ready = wait::wait_one(&readable, SIG_READABLE, wait::deadline_after(5 * SECOND));
        drop(readable);
        ready.ok().filter(|s| s & SIG_READABLE != 0)?;
        end.read(table, 64, 4).ok()
    }

    /// A channel whose other end goes to a program as `ctl` (with `END_RIGHTS`).
    fn control(job: &Arc<Job>) -> (Arc<End>, (Object, u32)) {
        let (ours, theirs) = channel::create(job).expect("room for a channel");
        (ours, (Object::Channel(theirs), END_RIGHTS))
    }

    ktest!(a_thread_is_charged_and_released, {
        let job = child_job(JobLimits::UNLIMITED);
        let prepared = process::prepare(
            &job,
            TEST_EXIT_ZERO_ELF,
            "exit_zero",
            Identity::ROOT,
            0,
            b"",
            0,
        )
        .expect("it loads");
        let (before, held) = (job.usage(), crate::mm::heap::held(&job));
        // The first thread is charged with the process.
        assert_eq!(before.threads, 1);
        let thread =
            sched::new_user_thread(prepared.process().clone(), 0x40_0000, 0x1000, [0; 3], 16)
                .expect("room for a thread");
        let with = job.usage();
        assert_eq!(with.threads, before.threads + 1);
        assert_eq!(
            with.frames,
            before.frames + crate::mm::kstack::STACK_SIZE / 4096
        );
        // Its share of the thread table, and the pages its parts take (no more than their
        // headroom).
        let taken = crate::mm::heap::held(&job) - held;
        assert!(taken <= sched::user_thread_headroom());
        assert_eq!(
            with.kernel_bytes,
            before.kernel_bytes + sched::THREAD_TABLE_SHARE + taken
        );
        drop(thread);
        assert_eq!(job.usage(), before);
        drop(prepared);
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(thread_rules_hold, {
        // `proc`: any process handle will do.
        let job = child_job(JobLimits {
            max_priority: 20,
            ..JobLimits::UNLIMITED
        });
        let other = start(&job, TEST_EXIT_ZERO_ELF, "exit_zero", vec![], b"");
        let rules = start(
            &job,
            TEST_THREAD_RULES_ELF,
            "thread_rules",
            vec![
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
                (Object::Process(other.clone()), PROCESS_RIGHTS),
            ],
            b"debug_log\0proc\0",
        );
        assert_eq!(
            ended_within(&rules, 30 * SECOND),
            Some(ExitStatus::Exited(0)),
            "the number of the first rule that failed"
        );
        assert_eq!(ended_within(&other, SECOND), Some(ExitStatus::Exited(0)));
        drop((rules, other));
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(thread_limit_counts_every_thread, {
        // Main and two more: a fourth does not fit, and the failed call leaves no trace.
        let job = child_job(JobLimits {
            threads: 3,
            ..JobLimits::UNLIMITED
        });
        let (ours, ctl) = control(&job);
        let p = start(
            &job,
            TEST_THREAD_RULES_ELF,
            "thread_rules",
            vec![(Object::DebugLog, DEBUG_LOG_RIGHTS), ctl],
            b"limit\0ctl\0",
        );
        let mut table = HandleTable::new(&Job::root());
        let ready = receive(&ours, &mut table).expect("ready");
        assert_eq!(ready.bytes(), b"ready", "{:?}", p.status());
        drop(ready);
        let usage = job.usage();
        assert_eq!(usage.threads, 3);
        send(&ours, b"go");
        let done = receive(&ours, &mut table).expect("done");
        assert_eq!(done.bytes(), b"done");
        drop(done);
        assert_eq!(job.usage(), usage, "the failed thread_create left a charge");
        send(&ours, b"go");
        assert_eq!(ended_within(&p, 10 * SECOND), Some(ExitStatus::Exited(0)));
        drop((p, ours));
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(fault_kills_whole_process, {
        let job = child_job(JobLimits::UNLIMITED);
        let (ours, ctl) = control(&job);
        let (go, theirs) = channel::create(&job).expect("room for a channel");
        let p = start(
            &job,
            TEST_THREAD_RULES_ELF,
            "thread_rules",
            vec![
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
                ctl,
                (Object::Channel(theirs), END_RIGHTS),
            ],
            b"fault\0ctl\0go\0",
        );
        let mut table = HandleTable::new(&Job::root());
        let threads = receive(&ours, &mut table).expect("the thread handles");
        assert_eq!(threads.bytes(), b"threads");
        let [one, two] = [0, 1].map(|i| match table.get(threads.handles()[i], 0) {
            Ok((Object::Thread(t), _)) => t,
            other => panic!("not a thread handle: {other:?}"),
        });
        drop(threads);
        // Thread 1 is blocked in `wait_one` when thread 2 faults: the kill must wake it.
        let deadline = time::nanos_since_boot() + 5 * SECOND;
        while sched::thread_state(one.id) != Some(ThreadState::Blocked) {
            assert!(
                time::nanos_since_boot() < deadline,
                "thread 1 never blocked: {:?}",
                sched::thread_state(one.id)
            );
            sched::sleep(1_000_000);
        }
        send(&go, b"go");
        assert_eq!(
            ended_within(&p, 5 * SECOND),
            Some(ExitStatus::Killed { vector: 14 })
        );
        assert_eq!(thread_ended_within(&one, SECOND), Some(KILLED));
        assert_eq!(
            thread_ended_within(&two, SECOND),
            Some(ExitStatus::Killed { vector: 14 })
        );
        drop((one, two, table, p, ours, go));
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(exit_ends_all_threads, {
        let job = child_job(JobLimits::UNLIMITED);
        let (ours, ctl) = control(&job);
        let p = start(
            &job,
            TEST_THREAD_RULES_ELF,
            "thread_rules",
            vec![(Object::DebugLog, DEBUG_LOG_RIGHTS), ctl],
            b"exit\0ctl\0",
        );
        let mut table = HandleTable::new(&Job::root());
        let report = receive(&ours, &mut table).expect("the report");
        let bytes = report.bytes();
        assert_eq!(bytes.len(), 20, "{:?}", p.status());
        let cores: Vec<u32> = (0..3)
            .map(|i| u32::from_le_bytes(bytes[4 * i..4 * i + 4].try_into().expect("4 bytes")))
            .collect();
        let exit_at = u64::from_le_bytes(bytes[12..20].try_into().expect("8 bytes"));
        drop(report);
        assert_eq!(ended_within(&p, 5 * SECOND), Some(ExitStatus::Exited(7)));
        let took = time::nanos_since_boot() - exit_at;
        let tick = SECOND / u64::from(crate::arch::x86_64::apic::TIMER_HZ);
        kinfo!(tag: "user", "exit_ends_all_threads: spinners on cores {cores:?}, ended {took} ns after exit(7)");
        if smp::cores() >= 4 {
            assert!(
                cores[0] != cores[1] && cores[1] != cores[2] && cores[0] != cores[2],
                "the spinners shared a core: {cores:?}"
            );
        }
        assert!(
            took <= 5 * tick,
            "the process ended {took} ns after exit(7)"
        );
        drop((p, ours));
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(last_thread_exit_ends_process, {
        let job = child_job(JobLimits::UNLIMITED);
        let p = start_mode(&job, TEST_THREAD_RULES_ELF, "last");
        assert_eq!(ended_within(&p, 10 * SECOND), Some(ExitStatus::Exited(9)));
        drop(p);
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(close_while_other_thread_waits, {
        // `wait_one` through a closed handle, `port_wait` through a closed port, and
        // `wait_one` through a handle moved out in a message: each ends with `BadHandle`.
        let job = child_job(JobLimits::UNLIMITED);
        let p = start_mode(&job, TEST_THREAD_RULES_ELF, "close");
        assert_eq!(
            ended_within(&p, 30 * SECOND),
            Some(ExitStatus::Exited(0)),
            "10+, 20+, 30+: the wait_one, port_wait and moved case failed"
        );
        drop(p);
        assert_eq!(job.usage(), JobLimits::default());
    });

    /// Rounds of [`create_racing_exit`].
    const CREATE_ROUNDS: u32 = 200;

    ktest!(create_racing_exit, {
        let job = child_job(JobLimits::UNLIMITED);
        let start_ns = time::nanos_since_boot();
        let refused = process::REFUSED_ENDING.load(Ordering::Relaxed);
        for round in 0..CREATE_ROUNDS {
            let p = start_mode(&job, TEST_THREAD_RACE_ELF, "create");
            assert_eq!(
                ended_within(&p, 10 * SECOND),
                Some(ExitStatus::Exited(0)),
                "round {round}"
            );
            assert_eq!(
                sched::registered_in(&p),
                0,
                "round {round}: a thread is left"
            );
            drop(p);
            assert_eq!(job.usage(), JobLimits::default(), "round {round}");
        }
        let ms = (time::nanos_since_boot() - start_ns) / 1_000_000;
        let refused = process::REFUSED_ENDING.load(Ordering::Relaxed) - refused;
        kinfo!(tag: "user", "create_racing_exit: {CREATE_ROUNDS} rounds in {ms} ms, {refused} creates refused as the process was ending");
        // The race must be hit, or the test proves nothing (198 to 200 of 200 rounds so far).
        assert!(
            refused > 0,
            "no create was refused as its process was ending"
        );
    });

    /// Rounds of [`exit_while_sibling_in_syscall`].
    const SYSCALL_ROUNDS: u32 = 20;

    ktest!(exit_while_sibling_in_syscall, {
        let job = child_job(JobLimits::UNLIMITED);
        let in_syscall = sched::KILLED_IN_SYSCALL.load(Ordering::Relaxed);
        for round in 0..SYSCALL_ROUNDS {
            let p = start_mode(&job, TEST_THREAD_RACE_ELF, "syscall");
            assert_eq!(
                ended_within(&p, 10 * SECOND),
                Some(ExitStatus::Exited(0)),
                "round {round}"
            );
            // Both threads were reaped, and the process ended only after the second.
            assert_eq!(p.reaps(), (2, 2), "round {round}");
            assert_eq!(sched::registered_in(&p), 0, "round {round}");
            drop(p);
            assert_eq!(job.usage(), JobLimits::default(), "round {round}");
        }
        let in_syscall = sched::KILLED_IN_SYSCALL.load(Ordering::Relaxed) - in_syscall;
        kinfo!(tag: "user", "exit_while_sibling_in_syscall: {SYSCALL_ROUNDS} rounds, thread A killed in a system call in {in_syscall}");
        // The race must be hit, or the test proves nothing (20 of 20 rounds so far).
        assert!(in_syscall > 0, "no thread was killed inside a system call");
    });

    ktest!(unmap_race_faults_cleanly, {
        let job = child_job(JobLimits::UNLIMITED);
        let p = start_mode(&job, TEST_THREAD_RACE_ELF, "unmap");
        assert_eq!(
            ended_within(&p, 90 * SECOND),
            Some(ExitStatus::Exited(0)),
            "the number of the first check that failed"
        );
        drop(p);
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(spinners_at_31_do_not_stop_teardown, {
        // Four threads at 31, the root job's ceiling, take every core for 300 ms. A process
        // at 16 can never run meanwhile, but it can be killed and torn down: a killed thread
        // runs at the kernel's level, and so does the reaper.
        let spin_job = child_job(JobLimits::UNLIMITED);
        let spinners: Vec<Arc<Process>> = (0..4)
            .map(|_| start(&spin_job, TEST_PRIO_SPIN_ELF, "prio_spin", vec![], b""))
            .collect();
        let deadline = time::nanos_since_boot() + 5 * SECOND;
        let at_31 = |p: &Arc<Process>| {
            sched::lookup(p.thread_id()).is_some_and(|t| sched::priority(&t) == 31)
        };
        while !spinners.iter().all(at_31) {
            assert!(
                time::nanos_since_boot() < deadline,
                "the spinners never reached 31"
            );
            sched::sleep(1_000_000);
        }
        let job = child_job(JobLimits::UNLIMITED);
        let victim = start(&job, TEST_SPIN_ELF, "spin", vec![], b"");
        // Its thread is queued at 16, behind the spinners.
        victim.kill();
        let killed_at = time::nanos_since_boot();
        assert_eq!(ended_within(&victim, SECOND), Some(KILLED));
        let took = time::nanos_since_boot() - killed_at;
        drop(victim);
        assert_eq!(job.usage(), JobLimits::default());
        let running = spinners.iter().filter(|s| s.status().is_none()).count();
        kinfo!(tag: "sched", "spinners_at_31: torn down {took} ns after the kill, {running} spinners still running");
        assert_eq!(running, 4, "a spinner stopped before the teardown was done");
        for s in &spinners {
            assert_eq!(ended_within(s, 5 * SECOND), Some(ExitStatus::Exited(0)));
        }
        drop(spinners);
        assert_eq!(spin_job.usage(), JobLimits::default());
    });
}
