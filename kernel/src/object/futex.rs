//! Futexes: a thread waits while a 32-bit word of its process's memory holds a value, until
//! another thread of the process wakes it (spec §8.5). They are what user-space locks (the
//! `sumi-rt` mutex, later `std`'s) sleep on.
//!
//! # Buckets
//!
//! The kernel allocates nothing for a futex. A fixed table of [`BUCKETS`], hashed on (pid,
//! address), each holds a FIFO of the threads waiting on any futex that hashes there: nodes
//! on the waiters' kernel stacks, linked by raw pointer, each recording (pid, address,
//! thread). A node matches a wake only on both the pid and the address, so the same address
//! in another process, which may hash to the same bucket, never matches. The pid, not a
//! pointer to the process, is the key: pids are never reused, while an allocation may be.
//!
//! # No lost wakeups
//!
//! [`wait`] reads the word and links its node under the bucket's lock, so the check and the
//! decision to wait are one step as far as [`wake`] is concerned. A waker changes the word
//! first and then wakes; its wake takes the same lock, so it either comes before the check
//! (which sees the new value: `ValueChanged`) or finds the node. A wake unlinks the node and
//! marks it woken under the lock, then wakes its thread through `sched::wake_waiter` (still
//! under the lock, so the thread cannot have left). The waiter blocks through
//! `sched::block_on`, whose check (under the bucket lock again) is "my node was unlinked": a
//! wake that comes before the thread has blocked makes that check pass, or makes it check
//! again instead of blocking. So a wake between the check of the word and the block is
//! never lost.
//!
//! The word is read with interrupts off, under the bucket's spinning lock, by
//! `usercopy::read_u32`: a 32-bit load inside `uaccess`'s fixup table. A fault on it (another
//! thread unmapped the page) resumes at the fixup and reports `Fault`; the fault path takes
//! no lock, never maps a page and never sleeps, and the read takes no address-space lock.
//!
//! # Leaving a wait
//!
//! Every way out of [`wait`] leaves the node unlinked before its frame (and so the node) is
//! gone: a wake unlinked it, or the waiter unlinks it itself under the bucket lock when its
//! deadline passes or its process is killed. A wake that arrives as the deadline passes
//! counts: the wait returns as woken, so the wake is not lost to a thread that gives up. A
//! killed waiter gives up like every other wait ([`wait::KILLED`]) and ends at its system
//! call's return. A thread cannot end inside the wait, so nothing else ever finds a stale
//! node.
//!
//! # Locks
//!
//! A bucket is a waiter list: first in the order, before a core's timer queue, a thread's own
//! lock and a core's run queue (`sched`), which a wake takes under it. A bucket is never taken
//! under any other lock, no two buckets are held at once, and nothing else (no thread list,
//! handle table or address-space lock) is taken under one.

use alloc::sync::Arc;
use core::ptr;
#[cfg(feature = "ktest")]
use core::sync::atomic::{AtomicU64, Ordering};

use sumi_abi::Error;
use sumi_elf::USER_TOP;

use super::wait;
use crate::sched::{self, Thread, Wake};
use crate::sync::IrqSpinLock;
use crate::user::usercopy;

/// How many buckets the table has (a power of two).
const BUCKET_COUNT: usize = 64;

/// The waiter lists of every futex, hashed on (pid, address) by [`bucket`].
pub static BUCKETS: [IrqSpinLock<FutexBucket>; BUCKET_COUNT] =
    [const { IrqSpinLock::new(FutexBucket::new()) }; BUCKET_COUNT];

/// The threads waiting on the futexes that hash to one bucket: a FIFO of nodes on their
/// kernel stacks, oldest at the head.
pub struct FutexBucket {
    head: *mut Node,
    tail: *mut Node,
}

// SAFETY: a bucket's pointers are only followed under its lock (every bucket is in an
// `IrqSpinLock`), and point at nodes that their threads keep alive and in place until they
// are unlinked under that same lock, by whichever core.
unsafe impl Send for FutexBucket {}

/// One thread waiting on one futex.
struct Node {
    pid: u64,
    addr: u64,
    /// The waiting thread, alive while the node is linked: it unlinks the node, or waits for
    /// the waker that did to release the bucket's lock, before it leaves [`wait`].
    thread: *const Thread,
    prev: *mut Node,
    next: *mut Node,
    /// Whether the node is in its bucket. A wake clears it as it unlinks the node.
    linked: bool,
}

impl FutexBucket {
    const fn new() -> FutexBucket {
        FutexBucket {
            head: ptr::null_mut(),
            tail: ptr::null_mut(),
        }
    }

    /// Links `node` at the tail.
    ///
    /// # Safety
    /// `node` is valid, not linked anywhere, and stays valid and in place until
    /// [`remove`](FutexBucket::remove) unlinks it from this bucket.
    unsafe fn push_back(&mut self, node: *mut Node) {
        // SAFETY: `node` is valid (the caller's contract), and so is the tail, if any, as a
        // linked node of this bucket, whose lock the caller holds (`&mut self`).
        unsafe {
            (*node).prev = self.tail;
            (*node).next = ptr::null_mut();
            (*node).linked = true;
            match self.tail.as_mut() {
                Some(tail) => tail.next = node,
                None => self.head = node,
            }
        }
        self.tail = node;
    }

    /// Unlinks `node`, which is linked in this bucket.
    ///
    /// # Safety
    /// `node` is linked in this bucket.
    unsafe fn remove(&mut self, node: *mut Node) {
        // SAFETY: `node` and its neighbours are linked nodes of this bucket, valid while the
        // caller holds its lock (`&mut self`).
        unsafe {
            assert!((*node).linked, "futex: unlinking a node that is not linked");
            let (prev, next) = ((*node).prev, (*node).next);
            match prev.as_mut() {
                Some(prev) => prev.next = next,
                None => self.head = next,
            }
            match next.as_mut() {
                Some(next) => next.prev = prev,
                None => self.tail = prev,
            }
            (*node).prev = ptr::null_mut();
            (*node).next = ptr::null_mut();
            (*node).linked = false;
        }
    }

    /// How many nodes match (`pid`, `addr`), and how many the bucket holds in all.
    #[cfg(feature = "ktest")]
    fn count(&self, pid: u64, addr: u64) -> (usize, usize) {
        let (mut matching, mut all, mut at) = (0, 0, self.head);
        // SAFETY: under the bucket's lock (`&self` comes from its guard), every linked node is
        // valid.
        while let Some(node) = unsafe { at.as_ref() } {
            all += 1;
            if node.pid == pid && node.addr == addr {
                matching += 1;
            }
            at = node.next;
        }
        (matching, all)
    }
}

/// The bucket of the futex at `addr` in process `pid`.
fn bucket(pid: u64, addr: u64) -> &'static IrqSpinLock<FutexBucket> {
    // Mix both (the low two bits of an aligned address are 0) and take the top bits.
    let key = pid.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (addr >> 2);
    let hash = key.wrapping_mul(0xBF58_476D_1CE4_E5B9) >> (64 - BUCKET_COUNT.trailing_zeros());
    &BUCKETS[hash as usize]
}

/// How long [`wait`] spins between reading the word and linking its node (ktest builds): it
/// widens the window in which a wake must not slip by, so that `futex_no_lost_wakeup` fails if
/// the check is ever made outside the bucket lock. 0: no wait.
#[cfg(feature = "ktest")]
pub static CHECK_DELAY_NS: AtomicU64 = AtomicU64::new(0);

/// Spins for [`CHECK_DELAY_NS`] (interrupts are off: bounded by the setting alone).
#[cfg(feature = "ktest")]
fn check_delay() {
    // Relaxed: a setting, ordered by nothing else.
    let delay = CHECK_DELAY_NS.load(Ordering::Relaxed);
    if delay != 0 {
        let start = crate::time::nanos_since_boot();
        while crate::time::nanos_since_boot().saturating_sub(start) < delay {
            core::hint::spin_loop();
        }
    }
}

/// `Invalid` unless `addr` is a 4-byte-aligned user address.
fn check_addr(addr: u64) -> Result<(), Error> {
    if addr.is_multiple_of(4) && addr < USER_TOP {
        Ok(())
    } else {
        Err(Error::Invalid)
    }
}

/// Waits on the futex at `addr` in process `pid`, the calling thread's: `ValueChanged` at once
/// unless the word there holds `expected`, otherwise blocks until [`wake`] wakes it (`Ok`),
/// `deadline` (absolute, nanoseconds since boot; `None` for none) passes (`TimedOut`), or the
/// process is killed ([`wait::KILLED`]). `Invalid` if `addr` is not an aligned user address,
/// `Fault` if the word is not readable user memory. See the module docs.
pub fn wait(pid: u64, addr: u64, expected: u32, deadline: Option<u64>) -> Result<(), Error> {
    check_addr(addr)?;
    let bucket = bucket(pid, addr);
    // Not the last reference when it is dropped: the running thread holds its own.
    let me = sched::current();
    let mut storage = Node {
        pid,
        addr,
        thread: Arc::as_ptr(&me),
        prev: ptr::null_mut(),
        next: ptr::null_mut(),
        linked: false,
    };
    // From here on the node is reached only through this pointer (here and, once linked,
    // from its bucket), and `storage` is neither moved nor touched.
    let node = ptr::from_mut(&mut storage);
    {
        let mut b = bucket.lock();
        // Under the bucket lock, so that no wake comes between the check and the link.
        if usercopy::read_u32(addr)? != expected {
            return Err(Error::ValueChanged);
        }
        #[cfg(feature = "ktest")]
        check_delay();
        // SAFETY: the node is new and in this frame, which it does not leave linked: every
        // way out below unlinks it (or finds a wake did) under the bucket lock.
        unsafe { b.push_back(node) };
    }
    loop {
        // Woken: a wake unlinked the node. Under the lock that wake held.
        let woken = || {
            let _b = bucket.lock();
            // SAFETY: the node is valid (in this frame); `linked` is written only under the
            // bucket lock, held here.
            (!unsafe { (*node).linked }).then_some(())
        };
        match sched::block_on(&[], deadline, woken) {
            Wake::Ready(()) => break,
            Wake::Woken => {}
            Wake::TimedOut => return leave(bucket, node, Err(Error::TimedOut)),
            Wake::Killed => {
                // Woken or not, the thread ends at its system call's return.
                let _ = leave(bucket, node, Ok(()));
                return Err(wait::KILLED);
            }
        }
    }
    Ok(())
}

/// Ends a wait that gave up (its deadline passed, or it was killed): unlinks the node unless a
/// wake has already, and returns `gave_up`, or `Ok` if a wake came first.
fn leave(
    bucket: &IrqSpinLock<FutexBucket>,
    node: *mut Node,
    gave_up: Result<(), Error>,
) -> Result<(), Error> {
    let mut b = bucket.lock();
    // SAFETY: the node is valid (in the caller's frame); `linked` is read, and the node
    // unlinked if it is linked (in this bucket), under the bucket lock.
    unsafe {
        if (*node).linked {
            b.remove(node);
            gave_up
        } else {
            Ok(())
        }
    }
}

/// Wakes up to `count` threads of process `pid` waiting on the futex at `addr`, oldest first;
/// returns how many it woke. `Invalid` if `addr` is not an aligned user address. Reads no
/// memory.
pub fn wake(pid: u64, addr: u64, count: u64) -> Result<u64, Error> {
    check_addr(addr)?;
    let mut b = bucket(pid, addr).lock();
    let mut woken = 0;
    let mut at = b.head;
    while !at.is_null() && woken < count {
        // SAFETY: a linked node of this bucket, valid under its lock (held). Its thread is
        // alive while it is linked, and stays so until this lock is released: it leaves its
        // wait only after taking the lock.
        unsafe {
            let next = (*at).next;
            if (*at).pid == pid && (*at).addr == addr {
                b.remove(at);
                sched::wake_waiter(&*(*at).thread);
                woken += 1;
            }
            at = next;
        }
    }
    Ok(woken)
}

/// How many threads of `pid` wait on the futex at `addr`, and how many nodes its bucket holds
/// in all (ktest builds).
#[cfg(feature = "ktest")]
pub fn waiters(pid: u64, addr: u64) -> (usize, usize) {
    bucket(pid, addr).lock().count(pid, addr)
}

#[cfg(feature = "ktest")]
mod tests {
    use alloc::sync::Arc;
    use alloc::vec;
    use alloc::vec::Vec;

    use sumi_abi::{JobLimits, KILL_BY_MANAGE, SIG_EXITED, SIG_READABLE};

    use super::*;
    use crate::arch::x86_64::smp;
    use crate::klog::kinfo;
    use crate::ktest::ktest;
    use crate::object::channel::{self, END_RIGHTS, End, Message, Received};
    use crate::object::handle::HandleTable;
    use crate::object::job::Job;
    use crate::object::wait::Waitable;
    use crate::object::{DEBUG_LOG_RIGHTS, Object};
    use crate::sched::ExitStatus;
    use crate::time;
    use crate::user::TEST_FUTEX_RULES_ELF;
    use crate::user::identity::Identity;
    use crate::user::process::{self, Process};

    const SECOND: u64 = 1_000_000_000;

    /// Starts `futex_rules` in a new job, in `mode`, with a control channel; returns the job,
    /// the process and our end of the channel.
    fn start(mode: &str) -> (Arc<Job>, Arc<Process>, Arc<End>) {
        let job =
            Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).expect("room for a job");
        let (ours, theirs) = channel::create(&job).expect("room for a channel");
        let mut names = Vec::from(mode.as_bytes());
        names.extend_from_slice(b"\0ctl\0debug_log\0");
        let handles = vec![
            (Object::DebugLog, DEBUG_LOG_RIGHTS),
            (Object::Channel(theirs), END_RIGHTS),
            (Object::DebugLog, DEBUG_LOG_RIGHTS),
        ];
        let (_, p) = process::spawn(
            &job,
            TEST_FUTEX_RULES_ELF,
            "futex_rules",
            Identity::ROOT,
            handles,
            &names,
        )
        .expect("the program loads");
        (job, p, ours)
    }

    /// Waits at most `ns` for `process` to end; returns how it did.
    fn ended_within(process: &Arc<Process>, ns: u64) -> Option<ExitStatus> {
        let me = Waitable::Process(process.clone());
        wait::wait_one(&me, SIG_EXITED, wait::deadline_after(ns)).ok()?;
        process.status()
    }

    /// Waits at most `ns` for a message on `end` and reads it; `None` if none came.
    fn receive(end: &Arc<End>, ns: u64) -> Option<Received> {
        let readable = Waitable::Channel(end.clone());
        let ready = wait::wait_one(&readable, SIG_READABLE, wait::deadline_after(ns));
        drop(readable);
        ready.ok().filter(|s| s & SIG_READABLE != 0)?;
        end.read(&mut HandleTable::new(&Job::root()), 64, 4).ok()
    }

    /// Writes `bytes` to `end`.
    fn send(end: &End, bytes: &[u8]) {
        let job = Job::root();
        let mut m = Message::new(end, Identity::ROOT.stamp(1, 1), bytes.len(), 0).expect("room");
        m.bytes_mut().copy_from_slice(bytes);
        end.write(m, &mut HandleTable::new(&job), &[])
            .expect("the peer is open");
    }

    /// The little-endian `u64`s of a report, after its 8-byte tag if `tagged`.
    fn words(bytes: &[u8], tagged: bool) -> Vec<u64> {
        let from = if tagged { 8 } else { 0 };
        let (chunks, _) = bytes[from..].as_chunks::<8>();
        chunks.iter().map(|&c| u64::from_le_bytes(c)).collect()
    }

    /// Waits at most five seconds until `n` threads of `pid` wait on each futex of `addrs`
    /// (summed).
    fn await_waiters(pid: u64, addrs: &[u64], n: usize) {
        let deadline = time::nanos_since_boot() + 5 * SECOND;
        loop {
            let seen: usize = addrs.iter().map(|&a| waiters(pid, a).0).sum();
            if seen == n {
                return;
            }
            assert!(
                time::nanos_since_boot() < deadline,
                "{seen} futex waiters, not {n}"
            );
            sched::sleep(1_000_000);
        }
    }

    ktest!(futex_buckets_match_pid_and_address, {
        // Two processes' waits on one address may share a bucket, but never match.
        let mut nodes = [1u64, 2].map(|pid| Node {
            pid,
            addr: 0x40_0000,
            thread: ptr::null(),
            prev: ptr::null_mut(),
            next: ptr::null_mut(),
            linked: false,
        });
        let mut b = FutexBucket::new();
        let [one, two] = nodes.each_mut().map(ptr::from_mut);
        // SAFETY: both nodes are in `nodes`, which outlives the bucket's use here.
        unsafe {
            b.push_back(one);
            b.push_back(two);
        }
        assert_eq!(b.count(1, 0x40_0000), (1, 2));
        assert_eq!(b.count(2, 0x40_0000), (1, 2));
        assert_eq!(b.count(1, 0x40_0004), (0, 2));
        // SAFETY: both are linked in `b`.
        unsafe {
            b.remove(one);
            assert_eq!((b.head, b.tail), (two, two));
            b.remove(two);
        }
        assert!(b.head.is_null() && b.tail.is_null());
        // The hash spreads one address of many processes over the table.
        let used: usize = (0..BUCKET_COUNT as u64)
            .map(|pid| bucket(pid, 0x40_0000) as *const _ as usize)
            .collect::<alloc::collections::BTreeSet<_>>()
            .len();
        assert!(used > BUCKET_COUNT / 4, "{used} buckets for 64 processes");
    });

    ktest!(futex_rules_hold, {
        let (job, p, ctl) = start("rules");
        let report = receive(&ctl, 10 * SECOND).expect("the waiters' futex");
        assert_eq!(&report.bytes()[..8], b"waiting\0", "{:?}", p.status());
        let gate = words(report.bytes(), true);
        drop(report);
        // The program starts its three waiters one at a time: each is blocked on the futex
        // (behind those before it) before the next starts, and all three before it wakes any.
        for n in 1..=3 {
            await_waiters(p.pid, &gate, n);
            send(&ctl, b"go");
        }
        assert_eq!(
            ended_within(&p, 30 * SECOND),
            Some(ExitStatus::Exited(0)),
            "the number of the first rule that failed"
        );
        assert_eq!(waiters(p.pid, gate[0]).0, 0);
        drop((p, ctl));
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(futex_mutex_counter_exact, {
        let (job, p, ctl) = start("mutex");
        let report = receive(&ctl, 120 * SECOND).expect("the counter");
        let [counter, cores] = words(report.bytes(), false)[..] else {
            panic!("a report of {} bytes", report.bytes().len());
        };
        drop(report);
        kinfo!(tag: "user", "futex_mutex_counter_exact: counter {counter}, cores {cores:#b}");
        assert_eq!(ended_within(&p, 5 * SECOND), Some(ExitStatus::Exited(0)));
        assert_eq!(counter, 80_000);
        if smp::cores() >= 2 {
            assert!(
                cores.count_ones() >= 2,
                "the adders ran on one core: {cores:#b}"
            );
        }
        drop((p, ctl));
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(futex_no_lost_wakeup, {
        // Each check of the word is followed by 20 µs before the node is linked: a wake made
        // meanwhile on another core must still find the waiter.
        CHECK_DELAY_NS.store(20_000, Ordering::Relaxed);
        let start_ns = time::nanos_since_boot();
        let (job, p, ctl) = start("pingpong");
        // The program gives up after 60 s, so a lost wakeup fails it within that.
        let status = ended_within(&p, 90 * SECOND);
        CHECK_DELAY_NS.store(0, Ordering::Relaxed);
        let ms = (time::nanos_since_boot() - start_ns) / 1_000_000;
        assert_eq!(
            status,
            Some(ExitStatus::Exited(0)),
            "12: a wait timed out (a lost wakeup); 4: the other thread failed; see the program"
        );
        let report = receive(&ctl, SECOND).expect("the report");
        let [woken, changed, ping, pong] = words(report.bytes(), false)[..] else {
            panic!("a report of {} bytes", report.bytes().len());
        };
        drop(report);
        kinfo!(tag: "user", "futex_no_lost_wakeup: 5000 rounds in {ms} ms, {woken} waits woken, {changed} found the word changed, cores {ping:#b} and {pong:#b}");
        assert!(woken > 0, "no wait ever blocked");
        drop((p, ctl));
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(kill_while_futex_waiting, {
        let (job, p, ctl) = start("kill");
        let report = receive(&ctl, 10 * SECOND).expect("the futexes");
        assert_eq!(&report.bytes()[..8], b"waiting\0", "{:?}", p.status());
        let addrs = words(report.bytes(), true);
        drop(report);
        assert_eq!(addrs.len(), 3);
        // All three threads blocked: one without a deadline, one with, and the main thread.
        await_waiters(p.pid, &addrs, 3);
        p.kill();
        assert_eq!(
            ended_within(&p, 5 * SECOND),
            Some(ExitStatus::Killed {
                vector: KILL_BY_MANAGE
            })
        );
        // Every node left its bucket.
        for &addr in &addrs {
            assert_eq!(waiters(p.pid, addr), (0, 0), "addr {addr:#x}");
        }
        drop((p, ctl));
        assert_eq!(job.usage(), JobLimits::default());
    });
}
