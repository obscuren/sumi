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
//! # Waking in batches
//!
//! A bucket's chain holds every waiter hashed there, at any address and of any process, so
//! its length is up to users. A [`wake`] walks it at most [`WAKE_BATCH`] nodes per hold of
//! the bucket's lock (which keeps interrupts off), and lets go of the lock between batches,
//! leaving a place-holder node of its own (on its stack, matching nothing) where it stopped:
//! nodes before and after it may leave meanwhile, and the walk goes on after the place-holder.
//! It wakes only waiters linked before it began: each node records the bucket's count of links
//! when it linked, and the walk stops at the first node newer than the wake. A waiter that
//! links later read the word after the waker changed it (the change comes before the wake,
//! and the wake took the bucket's lock before the waiter did), so it needs no wake, and
//! nothing can keep a wake going for ever. So no hold of a bucket's lock grows with how many
//! threads wait there (invariant L7); the whole walk does, with interrupts on between batches,
//! as Linux's does under its bucket's lock.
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
//! handle table or address-space lock) is taken under one. Every hold is constant work: a
//! wait's check and link, a leave's unlink, and at most [`WAKE_BATCH`] nodes of a wake's walk.

use alloc::sync::Arc;
use core::ptr;
#[cfg(feature = "ktest")]
use core::sync::atomic::{AtomicU64, Ordering};

use sumi_abi::Error;
use sumi_elf::USER_TOP;

use super::wait::{self, WAKE_BATCH};
use crate::sched::{self, Thread, Wake};
use crate::sync::IrqSpinLock;
use crate::user::usercopy;

/// How many buckets the table has (a power of two).
const BUCKET_COUNT: usize = 64;

/// The waiter lists of every futex, hashed on (pid, address) by [`bucket`].
pub static BUCKETS: [IrqSpinLock<FutexBucket>; BUCKET_COUNT] =
    [const { IrqSpinLock::new(FutexBucket::new()) }; BUCKET_COUNT];

/// The threads waiting on the futexes that hash to one bucket: a FIFO of nodes on their
/// kernel stacks, oldest at the head, and the place-holders of wakes between two batches (see
/// "Waking in batches").
pub struct FutexBucket {
    head: *mut Node,
    tail: *mut Node,
    /// How many nodes have been linked at the tail: a node records it as it links, so a wake
    /// can tell the nodes linked before it began from those linked since.
    links: u64,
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
    /// The bucket's count of links when the node linked at the tail.
    seq: u64,
    /// A wake's place-holder between two batches, not a waiter: it matches nothing.
    place: bool,
}

impl Node {
    /// The node of `thread` waiting on the futex at `addr` in process `pid`, not linked yet.
    fn waiter(pid: u64, addr: u64, thread: *const Thread) -> Node {
        Node {
            pid,
            addr,
            thread,
            prev: ptr::null_mut(),
            next: ptr::null_mut(),
            linked: false,
            seq: 0,
            place: false,
        }
    }

    /// A wake's place-holder, not linked yet.
    fn place() -> Node {
        Node {
            place: true,
            ..Node::waiter(0, 0, ptr::null())
        }
    }

    /// Whether this node is a waiter on the futex at `addr` in process `pid`.
    fn matches(&self, pid: u64, addr: u64) -> bool {
        !self.place && self.pid == pid && self.addr == addr
    }
}

impl FutexBucket {
    const fn new() -> FutexBucket {
        FutexBucket {
            head: ptr::null_mut(),
            tail: ptr::null_mut(),
            links: 0,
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
            (*node).seq = self.links;
            match self.tail.as_mut() {
                Some(tail) => tail.next = node,
                None => self.head = node,
            }
        }
        self.links += 1;
        self.tail = node;
    }

    /// Links `node` just before `at`.
    ///
    /// # Safety
    /// `at` is linked in this bucket; `node` is valid, not linked anywhere, and stays valid and
    /// in place until [`remove`](FutexBucket::remove) unlinks it from this bucket.
    unsafe fn insert_before(&mut self, at: *mut Node, node: *mut Node) {
        // SAFETY: `node` is valid (the caller's contract); `at` and its predecessor, if any, are
        // linked nodes of this bucket, whose lock the caller holds (`&mut self`).
        unsafe {
            let prev = (*at).prev;
            (*node).prev = prev;
            (*node).next = at;
            (*node).linked = true;
            match prev.as_mut() {
                Some(prev) => prev.next = node,
                None => self.head = node,
            }
            (*at).prev = node;
        }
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
            if !node.place {
                all += 1;
            }
            if node.matches(pid, addr) {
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
    wait_while(pid, addr, deadline, || {
        Ok(usercopy::read_u32(addr)? == expected)
    })
}

/// [`wait`] on a word in kernel memory, for kernel threads (ktest builds): the futex is still
/// named by (`pid`, `addr`), but the check reads `word`.
#[cfg(feature = "ktest")]
pub fn wait_kernel(
    pid: u64,
    addr: u64,
    word: &core::sync::atomic::AtomicU32,
    expected: u32,
    deadline: Option<u64>,
) -> Result<(), Error> {
    check_addr(addr)?;
    wait_while(pid, addr, deadline, || {
        Ok(word.load(Ordering::SeqCst) == expected)
    })
}

/// The wait of [`wait`]: `holds` (called under the bucket's lock, with interrupts off) says
/// whether the word still holds the expected value.
fn wait_while(
    pid: u64,
    addr: u64,
    deadline: Option<u64>,
    holds: impl FnOnce() -> Result<bool, Error>,
) -> Result<(), Error> {
    let bucket = bucket(pid, addr);
    // Not the last reference when it is dropped: the running thread holds its own.
    let me = sched::current();
    let mut storage = Node::waiter(pid, addr, Arc::as_ptr(&me));
    // From here on the node is reached only through this pointer (here and, once linked,
    // from its bucket), and `storage` is neither moved nor touched.
    let node = ptr::from_mut(&mut storage);
    {
        let mut b = bucket.lock();
        // Under the bucket lock, so that no wake comes between the check and the link.
        if !holds()? {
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

/// Wakes up to `count` threads of process `pid` waiting on the futex at `addr`, oldest first,
/// of those waiting when the call began; returns how many it woke. `Invalid` if `addr` is not
/// an aligned user address. Reads no memory. Walks the bucket in batches of at most
/// [`WAKE_BATCH`] nodes per hold of its lock (see "Waking in batches").
pub fn wake(pid: u64, addr: u64, count: u64) -> Result<u64, Error> {
    check_addr(addr)?;
    let bucket = bucket(pid, addr);
    // Holds the walk's place while the lock is let go between batches: in this frame, linked
    // only then, and unlinked as soon as the lock is taken again.
    let mut place = Node::place();
    let place = ptr::from_mut(&mut place);
    let mut woken = 0;
    let mut b = bucket.lock();
    // Nodes linked from now on are not this wake's (see "Waking in batches").
    let began = b.links;
    let mut at = b.head;
    let mut batch = 0;
    loop {
        // SAFETY: a linked node of this bucket (not null: checked first), valid under its lock
        // (held). A waiter linked since the wake began, and every node after it, are newer.
        if at.is_null() || woken == count || unsafe { !(*at).place && (*at).seq >= began } {
            break;
        }
        if batch == WAKE_BATCH {
            // SAFETY: `at` is linked in this bucket, whose lock is held; `place` is in this
            // frame, linked nowhere, and unlinked below before the frame ends. While the lock
            // is let go, only this wake unlinks it (others step over a place-holder, and
            // waiters unlink only their own nodes).
            unsafe { b.insert_before(at, place) };
            drop(b);
            b = bucket.lock();
            // SAFETY: linked above, under this lock again: its successor is linked here or
            // null.
            unsafe {
                at = (*place).next;
                b.remove(place);
            }
            batch = 0;
            continue;
        }
        batch += 1;
        #[cfg(feature = "ktest")]
        sched::budget::step();
        // SAFETY: a linked node of this bucket, valid under its lock (held). Its thread, if it
        // is a waiter, is alive while it is linked, and stays so until this lock is released:
        // it leaves its wait only after taking the lock.
        unsafe {
            let next = (*at).next;
            if (*at).matches(pid, addr) {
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
    use core::sync::atomic::{AtomicU32, AtomicUsize};

    use sumi_abi::{JobLimits, KILL_BY_MANAGE, SIG_EXITED, SIG_READABLE};

    use super::*;
    use crate::arch::x86_64::smp;
    use crate::klog::kinfo;
    use crate::ktest::ktest;
    use crate::object::channel::{self, END_RIGHTS, End, Message, Received};
    use crate::object::handle::HandleTable;
    use crate::object::job::Job;
    use crate::object::wait::WAKE_BATCH;
    use crate::object::wait::Waitable;
    use crate::object::{DEBUG_LOG_RIGHTS, Object};
    use crate::sched::ExitStatus;
    use crate::sched::budget;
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

    /// Waits at most 30 seconds until `n` threads of `pid` wait on each futex of `addrs`
    /// (summed).
    fn await_waiters(pid: u64, addrs: &[u64], n: usize) {
        let deadline = time::nanos_since_boot() + 30 * SECOND;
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
        let mut nodes = [1u64, 2].map(|pid| Node::waiter(pid, 0x40_0000, ptr::null()));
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

    /// The pid `futex_wake_holds_bounded` parks its waiters under, and the pid of its probe:
    /// no process has either (pids count up from 1 and are never reused).
    const PARKED_PID: u64 = u64::MAX - 1;
    const PROBE_PID: u64 = u64::MAX - 2;
    /// Addresses, all hashing to one bucket, and waiters on each, in
    /// `futex_wake_holds_bounded`: 256 waiters in one bucket.
    const PARKED_ADDRS: usize = 16;
    const PER_ADDR: usize = 16;
    const PARKED: usize = PARKED_ADDRS * PER_ADDR;

    /// The addresses the parked waiters wait on, and which one the next waiter takes.
    static PARKED_AT: IrqSpinLock<Vec<u64>> = IrqSpinLock::new(Vec::new());
    static NEXT_PARKED: AtomicUsize = AtomicUsize::new(0);
    /// The word the parked waiters check (always 0, so they all wait).
    static PARKED_WORD: AtomicU32 = AtomicU32::new(0);
    /// Parked waiters woken by a wake, and those whose wait ended otherwise.
    static PARKED_WOKEN: AtomicUsize = AtomicUsize::new(0);
    static PARKED_FAILED: AtomicUsize = AtomicUsize::new(0);

    /// A parked waiter: waits on its address under [`PARKED_PID`], at most 120 s.
    fn parked_waiter() {
        // SeqCst throughout: read by the test thread once it has seen every waiter counted.
        let i = NEXT_PARKED.fetch_add(1, Ordering::SeqCst);
        let addr = PARKED_AT.lock()[i % PARKED_ADDRS];
        let deadline = wait::deadline_after(120 * SECOND);
        match wait_kernel(PARKED_PID, addr, &PARKED_WORD, 0, deadline) {
            Ok(()) => PARKED_WOKEN.fetch_add(1, Ordering::SeqCst),
            Err(_) => PARKED_FAILED.fetch_add(1, Ordering::SeqCst),
        };
    }

    /// The first `n` aligned user addresses from 0x1000 up whose futex in process `pid` hashes
    /// to `target`.
    fn colliding(pid: u64, target: &IrqSpinLock<FutexBucket>, n: usize) -> Vec<u64> {
        (0x1000u64..)
            .step_by(4)
            .filter(|&a| ptr::eq(bucket(pid, a), target))
            .take(n)
            .collect()
    }

    ktest!(futex_wake_holds_bounded, {
        // 256 threads of one "process" wait on 16 addresses that all hash to one bucket. A
        // wake by another "process" at an address in that bucket matches none of them, and a
        // wake of theirs matches only some: neither may hold the bucket's lock (interrupts
        // off) for more than `WAKE_BATCH` nodes, however many wait there (invariant L7).
        let target = bucket(PARKED_PID, 0x1000);
        *PARKED_AT.lock() = colliding(PARKED_PID, target, PARKED_ADDRS);
        let probe = colliding(PROBE_PID, target, 1)[0];
        let addrs = PARKED_AT.lock().clone();
        NEXT_PARKED.store(0, Ordering::SeqCst);
        PARKED_WOKEN.store(0, Ordering::SeqCst);
        PARKED_FAILED.store(0, Ordering::SeqCst);
        let ids: Vec<_> = (0..PARKED)
            .map(|_| sched::spawn_kernel(parked_waiter, "futex-parked").expect("room"))
            .collect();
        await_waiters(PARKED_PID, &addrs, PARKED);

        budget::reset_max_hold();
        budget::measure_holds_here(true);
        let none = wake(PROBE_PID, probe, u64::MAX);
        budget::measure_holds_here(false);
        let probe_hold = budget::max_hold();
        assert_eq!(none, Ok(0), "the probe matched another process's waiters");

        budget::reset_max_hold();
        budget::measure_holds_here(true);
        let some = wake(PARKED_PID, addrs[0], 5);
        let rest: u64 = addrs
            .iter()
            .map(|&a| wake(PARKED_PID, a, u64::MAX).unwrap())
            .sum();
        budget::measure_holds_here(false);
        let wake_hold = budget::max_hold();
        kinfo!(tag: "budget", "with {PARKED} futex waiters in one bucket: a wake held it for at most {probe_hold} steps (no match), {wake_hold} (matches)");
        assert_eq!(some, Ok(5));
        assert_eq!(rest, (PARKED - 5) as u64);
        for hold in [probe_hold, wake_hold] {
            assert!(
                (1..=WAKE_BATCH as u64).contains(&hold),
                "a futex wake held its bucket for {hold} steps"
            );
        }
        for id in ids {
            sched::join(id);
        }
        assert_eq!(
            PARKED_FAILED.load(Ordering::SeqCst),
            0,
            "a wait was not woken"
        );
        assert_eq!(PARKED_WOKEN.load(Ordering::SeqCst), PARKED);
        for &addr in &addrs {
            assert_eq!(waiters(PARKED_PID, addr).0, 0);
        }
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
