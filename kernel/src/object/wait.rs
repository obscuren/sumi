//! Signals, blocking waits with deadlines, and wait sets.
//!
//! # Signals
//!
//! An object with signals ([`Waitable`]) asserts a set of `SIG_*` bits, computed from its
//! state on demand ([`Waitable::signals`]). A channel end asserts `SIG_READABLE` while its
//! inbound queue holds a message, `SIG_WRITABLE` while its peer is open with room in its
//! queue, and `SIG_PEER_CLOSED` once its peer is closed.
//!
//! # Waiting without lost wakeups
//!
//! Each such object has a [`WaiterList`]: the threads waiting on it. A waiter
//! ([`sched::block_on`]) first links a node into the list of every object it waits on, *then*
//! checks the signals, and blocks only if none it wants is asserted. Whoever changes an
//! object's state does so first and calls [`WaiterList::wake_all`] afterwards. So a change
//! either comes before the check, which sees it, or its `wake_all` finds the node and wakes the
//! waiter (or, if it has not blocked yet, makes it check again instead of blocking). A woken
//! waiter unlinks and checks again, so a spurious wakeup only costs a check. A deadline is
//! checked by the timer tick, which wakes the waiter; its check then reports `TimedOut`.
//!
//! The nodes live on the waiting thread's kernel stack and the lists link them by raw
//! pointer, so waiting allocates nothing. A node stays linked only while its thread is inside
//! `block_on`; a thread that exits from there (inside its check) is unlinked by `sched` before
//! its stack can be freed.
//!
//! # Wait sets
//!
//! A [`WaitSet`] holds up to [`WAITSET_MAX`] entries: an object, the signals that make the
//! entry ready, and a key. Entries hold their objects weakly, so a set never keeps an object
//! alive (a channel end closes when its last handle does, whatever sets it is in); an entry
//! whose object is gone is dropped from the set when the set is next used. Waiting on a set
//! takes strong references to the live entries' objects for the duration of the wait and
//! waits on all of them at once, and on the set's own list, which is woken when entries are
//! added or removed. Entries are charged to the job of the set's creator.
//!
//! # Locks
//!
//! An object's own lock (a channel core, a wait set's entries), then waiter lists, then
//! `sched`'s THREADS and run queue. `wake_all` is called after the object's lock is released.
//! No waiter-list lock is taken under THREADS.

use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::fmt;
use core::ptr;
use core::sync::atomic::{AtomicUsize, Ordering};

use sumi_abi::{Error, WAIT_FOREVER, WAITSET_MAX, rights};

use super::Object;
use super::channel::End;
use super::job::{Charge, ChargeKind, Job};
use crate::sched::{self, ThreadId, Wake};
use crate::sync::IrqSpinLock;
use crate::time;

/// The most waiter lists one wait links into: every entry of a full wait set, and the set's
/// own list.
pub const MAX_WAIT_LISTS: usize = WAITSET_MAX + 1;

/// The rights a new wait set's handle gets.
pub const WAITSET_RIGHTS: u32 = rights::WAIT | rights::DUPLICATE | rights::TRANSFER;

/// What a wait set costs, besides its entries: the `WaitSet` in its `Arc`.
const WAITSET_BYTES: u64 = (size_of::<WaitSet>() + 2 * size_of::<usize>()) as u64;

/// The absolute deadline (nanoseconds since boot) for a system call's relative `timeout_ns`,
/// taken once at the call's entry: `None` for [`WAIT_FOREVER`], now for 0 (check once).
pub fn deadline_after(timeout_ns: u64) -> Option<u64> {
    (timeout_ns != WAIT_FOREVER).then(|| time::nanos_since_boot().saturating_add(timeout_ns))
}

/// The threads waiting on one object: an intrusive list of nodes on their kernel stacks.
pub struct WaiterList {
    head: IrqSpinLock<NodePtr>,
}

/// A link in a [`WaiterList`]; null ends the list.
#[derive(Clone, Copy)]
struct NodePtr(*mut WaitNode);

// SAFETY: a `NodePtr` is only followed under the lock of the list it is in, and points at a
// node that its thread keeps alive and in place until it unlinks it under that same lock.
unsafe impl Send for NodePtr {}

/// One thread waiting on one list.
struct WaitNode {
    thread: ThreadId,
    /// The list it is linked into.
    list: *const WaiterList,
    next: *mut WaitNode,
}

impl WaiterList {
    pub const fn new() -> WaiterList {
        WaiterList {
            head: IrqSpinLock::new(NodePtr(ptr::null_mut())),
        }
    }

    /// Wakes every thread waiting on this list; each checks its condition again. Call after
    /// changing the state the waiters check, with the lock guarding it released.
    pub fn wake_all(&self) {
        let head = self.head.lock();
        let mut at = head.0;
        while !at.is_null() {
            // SAFETY: a linked node stays valid and in place until it is unlinked, which needs
            // this list's lock, held here.
            let node = unsafe { &*at };
            sched::wake_waiter(node.thread);
            at = node.next;
        }
    }

    /// How many nodes are linked.
    #[cfg(feature = "ktest")]
    pub fn linked_count(&self) -> usize {
        let head = self.head.lock();
        let (mut n, mut at) = (0, head.0);
        while !at.is_null() {
            n += 1;
            // SAFETY: as in `wake_all`.
            at = unsafe { (*at).next };
        }
        n
    }
}

impl Default for WaiterList {
    fn default() -> WaiterList {
        WaiterList::new()
    }
}

/// The nodes one wait links into its lists. Lives on the waiting thread's stack, in
/// [`sched::block_on`].
pub struct WaitNodes {
    nodes: [WaitNode; MAX_WAIT_LISTS],
}

/// The nodes of a [`WaitNodes`] that [`WaitNodes::link`] linked, to pass to [`unlink`].
#[derive(Clone, Copy)]
pub struct Linked {
    first: *mut WaitNode,
    len: usize,
}

// SAFETY: a `Linked` is only used to unlink its nodes, by the thread whose stack they are on
// (`sched` keeps it in that thread's record, so the thread's exit can unlink them too).
unsafe impl Send for Linked {}

impl WaitNodes {
    pub const fn new() -> WaitNodes {
        const UNLINKED: WaitNode = WaitNode {
            thread: 0,
            list: ptr::null(),
            next: ptr::null_mut(),
        };
        WaitNodes {
            nodes: [UNLINKED; MAX_WAIT_LISTS],
        }
    }

    /// Links one node for `thread` into each of `lists` (at most [`MAX_WAIT_LISTS`]).
    ///
    /// # Safety
    ///
    /// Until the result is passed to [`unlink`], `self` must not be moved, used or dropped,
    /// and every list in `lists` must stay alive.
    pub unsafe fn link(&mut self, thread: ThreadId, lists: &[&WaiterList]) -> Linked {
        assert!(lists.len() <= MAX_WAIT_LISTS, "wait: too many lists");
        let first = self.nodes.as_mut_ptr();
        for (i, &list) in lists.iter().enumerate() {
            // SAFETY: `i < MAX_WAIT_LISTS`, so this is a node of `self.nodes`.
            let node = unsafe { first.add(i) };
            let mut head = list.head.lock();
            // SAFETY: `node` is not linked anywhere yet, so nothing else refers to it.
            unsafe {
                node.write(WaitNode {
                    thread,
                    list: ptr::from_ref(list),
                    next: head.0,
                })
            };
            head.0 = node;
        }
        Linked {
            first,
            len: lists.len(),
        }
    }
}

impl Default for WaitNodes {
    fn default() -> WaitNodes {
        WaitNodes::new()
    }
}

/// Unlinks the nodes [`WaitNodes::link`] linked.
///
/// # Safety
///
/// `linked` came from [`WaitNodes::link`] and has not been unlinked, and that call's
/// requirements still hold (its nodes are in place and its lists alive).
pub unsafe fn unlink(linked: Linked) {
    for i in 0..linked.len {
        // SAFETY: the first `len` nodes were linked and are still in place.
        let node = unsafe { linked.first.add(i) };
        // SAFETY: `list` was set by `link` and the list is alive; only this thread writes it.
        let list = unsafe { &*(*node).list };
        let mut head = list.head.lock();
        let mut at: *mut *mut WaitNode = &raw mut head.0;
        // SAFETY: under the list's lock every node linked into it is valid, and `node` is one
        // of them, so the walk reaches it before the end of the list.
        unsafe {
            while *at != node {
                assert!(!(*at).is_null(), "wait: a node is missing from its list");
                at = &raw mut (**at).next;
            }
            *at = (*node).next;
        }
    }
}

/// A strong reference to an object with signals.
pub enum Waitable {
    Channel(Arc<End>),
}

/// A weak reference to an object with signals: what a wait-set entry holds.
enum WeakWaitable {
    Channel(Weak<End>),
}

impl Waitable {
    /// `object` as a waitable object, or `None` if it has no signals (the debug log, a wait
    /// set).
    pub fn from_object(object: Object) -> Option<Waitable> {
        match object {
            Object::Channel(end) => Some(Waitable::Channel(end)),
            Object::DebugLog | Object::WaitSet(_) => None,
        }
    }

    /// The signals the object asserts now.
    pub fn signals(&self) -> u32 {
        match self {
            Waitable::Channel(end) => end.signals(),
        }
    }

    /// The threads waiting on the object.
    pub fn waiters(&self) -> &WaiterList {
        match self {
            Waitable::Channel(end) => end.waiters(),
        }
    }

    fn downgrade(&self) -> WeakWaitable {
        match self {
            Waitable::Channel(end) => WeakWaitable::Channel(Arc::downgrade(end)),
        }
    }
}

impl WeakWaitable {
    fn upgrade(&self) -> Option<Waitable> {
        match self {
            WeakWaitable::Channel(end) => end.upgrade().map(Waitable::Channel),
        }
    }

    fn is_alive(&self) -> bool {
        match self {
            WeakWaitable::Channel(end) => end.strong_count() > 0,
        }
    }
}

/// Blocks until `object` asserts any of `signals` and returns all the signals it asserts, or
/// returns `TimedOut` once `deadline` (nanoseconds since boot) has passed with none of them
/// asserted. `None` waits forever; a deadline already passed checks once. With `signals` 0
/// it only waits for the deadline.
pub fn wait_one(object: &Waitable, signals: u32, deadline: Option<u64>) -> Result<u32, Error> {
    loop {
        let ready = || {
            let asserted = object.signals();
            (asserted & signals != 0).then_some(asserted)
        };
        match sched::block_on(&[object.waiters()], deadline, ready) {
            Wake::Ready(asserted) => return Ok(asserted),
            Wake::TimedOut => return Err(Error::TimedOut),
            Wake::Woken => {}
        }
    }
}

/// A set of objects to wait on at once, each entry ready while its object asserts any of the
/// entry's signals.
pub struct WaitSet {
    entries: IrqSpinLock<Entries>,
    /// Woken when entries are added or removed, so a waiter picks up the change.
    waiters: WaiterList,
    /// Where the next wait starts looking, so ready entries take turns.
    next: AtomicUsize,
    /// [`WAITSET_BYTES`], to the creator's job.
    _charge: Charge,
}

struct Entries {
    list: Vec<Entry>,
    /// The capacity of `list`, in bytes, charged to the creator's job.
    charge: Charge,
}

struct Entry {
    object: WeakWaitable,
    signals: u32,
    key: u64,
}

impl fmt::Debug for WaitSet {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("WaitSet").finish_non_exhaustive()
    }
}

impl WaitSet {
    /// An empty wait set; it and its entries are charged to `job`. `NoMemory` if the job has
    /// no room.
    pub fn new(job: &Arc<Job>) -> Result<Arc<WaitSet>, Error> {
        let charge = Job::charge(job, ChargeKind::KernelBytes, WAITSET_BYTES)?;
        Ok(Arc::new(WaitSet {
            entries: IrqSpinLock::new(Entries {
                list: Vec::new(),
                charge: Charge::zero(job, ChargeKind::KernelBytes),
            }),
            waiters: WaiterList::new(),
            next: AtomicUsize::new(0),
            _charge: charge,
        }))
    }

    /// Adds an entry: ready while `object` asserts any of `signals`, reported as `key`. Holds
    /// `object` weakly. `Invalid` if `key` is in the set already; `NoMemory` if the set holds
    /// [`WAITSET_MAX`] entries (after dropping those whose objects are gone) or the job has no
    /// room for more.
    pub fn add(&self, object: &Waitable, signals: u32, key: u64) -> Result<(), Error> {
        let mut entries = self.entries.lock();
        let Entries { list, charge } = &mut *entries;
        // Dropping a dead entry drops a weak reference only: no teardown under the lock.
        list.retain(|e| e.object.is_alive());
        if list.iter().any(|e| e.key == key) {
            return Err(Error::Invalid);
        }
        if list.len() >= WAITSET_MAX {
            return Err(Error::NoMemory);
        }
        if list.len() == list.capacity() {
            // Grow in steps (4, 8, ..., 64 entries), each charged before it is allocated.
            let add = list.capacity().max(4).min(WAITSET_MAX - list.capacity());
            let bytes = (add * size_of::<Entry>()) as u64;
            charge.grow(bytes)?;
            if list.try_reserve_exact(add).is_err() {
                charge.shrink(bytes);
                return Err(Error::NoMemory);
            }
        }
        list.push(Entry {
            object: object.downgrade(),
            signals,
            key,
        });
        drop(entries);
        self.waiters.wake_all();
        Ok(())
    }

    /// Removes the entry with `key`; `Invalid` if there is none (an entry whose object is
    /// gone has left already).
    pub fn remove(&self, key: u64) -> Result<(), Error> {
        let mut entries = self.entries.lock();
        let list = &mut entries.list;
        list.retain(|e| e.object.is_alive());
        let i = list
            .iter()
            .position(|e| e.key == key)
            .ok_or(Error::Invalid)?;
        list.remove(i);
        drop(entries);
        self.waiters.wake_all();
        Ok(())
    }

    /// Blocks until an entry is ready and returns its key and the signals its object asserts,
    /// or returns `TimedOut` once `deadline` has passed with none ready (as for
    /// [`wait_one`]). When several are ready, successive waits take turns.
    pub fn wait(&self, deadline: Option<u64>) -> Result<(u64, u32), Error> {
        loop {
            // Strong references to the live entries' objects, for this round of the wait;
            // dropped at its end, outside every lock.
            let mut live: [Option<(Waitable, u32, u64)>; WAITSET_MAX] =
                [const { None }; WAITSET_MAX];
            let mut n = 0;
            self.entries
                .lock()
                .list
                .retain(|e| match e.object.upgrade() {
                    Some(object) => {
                        live[n] = Some((object, e.signals, e.key));
                        n += 1;
                        true
                    }
                    None => false,
                });
            let mut lists = [&self.waiters; MAX_WAIT_LISTS];
            for (list, (object, _, _)) in lists[1..].iter_mut().zip(live.iter().flatten()) {
                *list = object.waiters();
            }
            let start = self.next.load(Ordering::Relaxed);
            let ready = || {
                (0..n).map(|i| (start + i) % n).find_map(|i| {
                    let (object, signals, key) = live[i].as_ref()?;
                    let asserted = object.signals();
                    (asserted & signals != 0).then_some((i, *key, asserted))
                })
            };
            match sched::block_on(&lists[..=n], deadline, ready) {
                Wake::Ready((i, key, asserted)) => {
                    self.next.store(i + 1, Ordering::Relaxed);
                    return Ok((key, asserted));
                }
                Wake::TimedOut => return Err(Error::TimedOut),
                Wake::Woken => {}
            }
        }
    }

    /// How many entries the set holds, counting those whose objects are gone.
    #[cfg(feature = "ktest")]
    pub fn entry_count(&self) -> usize {
        self.entries.lock().list.len()
    }
}

#[cfg(feature = "ktest")]
mod tests {
    use alloc::sync::Arc;

    use sumi_abi::{
        Error, JobLimits, MSG_MAX_BYTES, SIG_PEER_CLOSED, SIG_READABLE, SIG_WRITABLE, WAITSET_MAX,
    };

    use super::*;
    use crate::ktest::ktest;
    use crate::object::channel::{self, END_RIGHTS, End, Message};
    use crate::object::handle::HandleTable;
    use crate::object::job::Job;
    use crate::object::{Object, debug_log_initial};
    use crate::sched::{self, ExitStatus, ThreadId, ThreadState};
    use crate::sync::IrqSpinLock;
    use crate::time;
    use crate::user::TEST_WAIT_RULES_ELF;
    use crate::user::identity::Identity;
    use crate::user::loader::spawn_user;

    fn job() -> Arc<Job> {
        Job::new_child(&Job::root(), JobLimits::UNLIMITED).expect("room for a job")
    }

    /// Writes `bytes` on `end`, charged to `job`.
    fn write(job: &Arc<Job>, end: &End, bytes: &[u8]) {
        let mut m = Message::new(job, Identity::ROOT.stamp(1), bytes.len(), 0).expect("room");
        m.bytes_mut().copy_from_slice(bytes);
        let mut t = HandleTable::new(job);
        end.write(m, &mut t, &[]).expect("the write");
    }

    /// Yields until `done` holds; false if thread `id` exits first.
    fn until(id: ThreadId, mut done: impl FnMut() -> bool) -> bool {
        loop {
            if done() {
                return true;
            }
            if matches!(sched::thread_state(id), Some(ThreadState::Exited(_)) | None) {
                return false;
            }
            sched::yield_now();
        }
    }

    /// Yields until thread `id` is blocked; false if it exits first.
    fn until_blocked(id: ThreadId) -> bool {
        until(id, || sched::thread_state(id) == Some(ThreadState::Blocked))
    }

    /// Yields until a message is queued for `end`, then reads it; `None` if thread `id` exits
    /// first.
    fn next_message(id: ThreadId, end: &End) -> Option<alloc::vec::Vec<u8>> {
        let mut t = HandleTable::new(&Job::root());
        let mut got = None;
        until(id, || {
            match end.read(&mut t, MSG_MAX_BYTES, 0, |_| Ok(())) {
                Ok(r) => {
                    got = Some(r.bytes().to_vec());
                    true
                }
                Err(_) => false,
            }
        });
        got
    }

    ktest!(wait_rules_hold, {
        let job = job();
        let (mine, theirs) = channel::create(&job).expect("room for a channel");
        let id = {
            // The program's table gets a clone of `theirs`; this one goes at the end of the
            // block, so the program is the end's only holder.
            let initial = [
                debug_log_initial()[0].clone(),
                (Object::Channel(theirs), END_RIGHTS),
            ];
            spawn_user(
                &job,
                TEST_WAIT_RULES_ELF,
                "wait_rules",
                Identity::ROOT,
                &initial,
            )
            .expect("wait_rules loads")
        };
        // It blocks in channel_read_blocking after writing `ready`.
        if next_message(id, &mine).as_deref() == Some(b"ready") && until_blocked(id) {
            write(&job, &mine, b"ping");
            // It blocks in waitset_wait after writing `set`; closing this end wakes it.
            if next_message(id, &mine).as_deref() == Some(b"set") && until_blocked(id) {
                drop(mine);
            }
        }
        assert_eq!(
            sched::join(id),
            ExitStatus::Exited(0),
            "number of the first wait rule that failed"
        );
        assert_eq!(job.usage(), JobLimits::default());
    });

    /// Hands objects to a kernel thread (whose entry takes no arguments).
    static END: IrqSpinLock<Option<Arc<End>>> = IrqSpinLock::new(None);
    static SET: IrqSpinLock<Option<Arc<WaitSet>>> = IrqSpinLock::new(None);

    /// A wait result as an exit code: the signals, or the error's (negative) code.
    fn code(result: Result<u32, Error>) -> i64 {
        result.map_or_else(|e| e as i64, i64::from)
    }

    /// Waits without a deadline on the end in [`END`] for READABLE or PEER_CLOSED; exits with
    /// [`code`].
    fn wait_on_end() {
        let end = END.lock().take().expect("an end to wait on");
        let result = wait_one(
            &Waitable::Channel(end),
            SIG_READABLE | SIG_PEER_CLOSED,
            None,
        );
        sched::exit(code(result))
    }

    /// Starts [`wait_on_end`] on `end` and returns once it is blocked.
    fn spawn_waiter(end: &Arc<End>) -> ThreadId {
        *END.lock() = Some(end.clone());
        let id = sched::spawn_kernel(wait_on_end, "waiter").expect("a thread");
        assert!(until_blocked(id), "the waiter ended without blocking");
        id
    }

    ktest!(wait_returns_when_readable, {
        let job = job();
        let (a, b) = channel::create(&job).expect("room for a channel");
        let id = spawn_waiter(&b);
        write(&job, &a, b"hi");
        assert_eq!(
            sched::join(id),
            ExitStatus::Exited(i64::from(SIG_READABLE | SIG_WRITABLE))
        );
        // Already asserted: no blocking at all, even when polling.
        let b = Waitable::Channel(b);
        assert_eq!(
            wait_one(&b, SIG_READABLE, Some(0)),
            Ok(SIG_READABLE | SIG_WRITABLE)
        );
    });

    ktest!(wait_wakes_on_peer_close, {
        let job = job();
        let (a, b) = channel::create(&job).expect("room for a channel");
        let id = spawn_waiter(&b);
        drop(a);
        assert_eq!(
            sched::join(id),
            ExitStatus::Exited(i64::from(SIG_PEER_CLOSED))
        );
    });

    ktest!(woken_waiter_rechecks, {
        let job = job();
        let (a, b) = channel::create(&job).expect("room for a channel");
        let id = spawn_waiter(&b);
        // A wakeup with nothing asserted: the waiter checks, finds nothing and blocks again.
        b.waiters().wake_all();
        sched::yield_now();
        assert!(
            until_blocked(id),
            "the waiter returned on a spurious wakeup"
        );
        write(&job, &a, b"hi");
        assert_eq!(
            sched::join(id),
            ExitStatus::Exited(i64::from(SIG_READABLE | SIG_WRITABLE))
        );
    });

    ktest!(wait_times_out, {
        let job = job();
        let (_a, b) = channel::create(&job).expect("room for a channel");
        let b = Waitable::Channel(b);
        let start = time::nanos_since_boot();
        assert_eq!(
            wait_one(&b, SIG_READABLE, Some(start + 20_000_000)),
            Err(Error::TimedOut)
        );
        let ms = (time::nanos_since_boot() - start) / 1_000_000;
        assert!((20..200).contains(&ms), "timed out after {ms} ms");
        // A deadline already passed polls once.
        assert_eq!(wait_one(&b, SIG_READABLE, Some(0)), Err(Error::TimedOut));
        assert_eq!(wait_one(&b, SIG_WRITABLE, Some(0)), Ok(SIG_WRITABLE));
    });

    /// Waits without a deadline on the set in [`SET`]; exits with `key << 32 | signals`, or
    /// the error's code.
    fn wait_on_set() {
        let set = SET.lock().take().expect("a set to wait on");
        let code = match set.wait(None) {
            Ok((key, signals)) => ((key << 32) | u64::from(signals)) as i64,
            Err(e) => e as i64,
        };
        sched::exit(code)
    }

    ktest!(waitset_reports_the_ready_key, {
        let job = job();
        let (a1, b1) = channel::create(&job).expect("room for a channel");
        let (a2, b2) = channel::create(&job).expect("room for a channel");
        let set = WaitSet::new(&job).expect("room for a set");
        // Held here: the set's entries do not keep them open.
        let (b1, b2) = (Waitable::Channel(b1), Waitable::Channel(b2));
        set.add(&b1, SIG_READABLE, 7).unwrap();
        set.add(&b2, SIG_READABLE, 9).unwrap();
        *SET.lock() = Some(set.clone());
        let id = sched::spawn_kernel(wait_on_set, "set-waiter").expect("a thread");
        assert!(until_blocked(id), "the waiter ended without blocking");
        write(&job, &a2, b"hi");
        assert_eq!(
            sched::join(id),
            ExitStatus::Exited((9 << 32) | i64::from(SIG_READABLE | SIG_WRITABLE))
        );
        // Both ready: successive waits take turns.
        write(&job, &a1, b"hi");
        let keys = [0; 4].map(|_| set.wait(Some(0)).expect("a ready entry").0);
        assert!(keys.contains(&7) && keys.contains(&9), "{keys:?}");
    });

    ktest!(waitset_full_is_nomemory, {
        let job = job();
        let (_a, b) = channel::create(&job).expect("room for a channel");
        let before = job.usage();
        let set = WaitSet::new(&job).expect("room for a set");
        let b = Waitable::Channel(b);
        for key in 0..WAITSET_MAX as u64 {
            set.add(&b, SIG_READABLE, key).unwrap();
        }
        assert_eq!(set.add(&b, SIG_READABLE, 1000), Err(Error::NoMemory));
        assert_eq!(set.add(&b, SIG_READABLE, 3), Err(Error::Invalid));
        set.remove(3).unwrap();
        assert_eq!(set.remove(3), Err(Error::Invalid));
        set.add(&b, SIG_READABLE, 1000).unwrap();
        assert!(job.usage().kernel_bytes > before.kernel_bytes);
        drop(set);
        assert_eq!(job.usage(), before, "the set and its entries are released");
    });

    ktest!(waitset_entries_do_not_keep_objects_alive, {
        let job = job();
        let (a, b) = channel::create(&job).expect("room for a channel");
        let (c, d) = channel::create(&job).expect("room for a channel");
        let set = WaitSet::new(&job).expect("room for a set");
        set.add(&Waitable::Channel(b), SIG_READABLE, 1).unwrap();
        set.add(&Waitable::Channel(d.clone()), SIG_READABLE, 2)
            .unwrap();
        // `b` had no other holder: it is closed, its peer sees it, and its entry is gone.
        assert_eq!(a.signals(), SIG_PEER_CLOSED);
        assert_eq!(set.remove(1), Err(Error::Invalid));
        // A dead entry also leaves when a wait finds it.
        drop(d);
        assert_eq!(c.signals(), SIG_PEER_CLOSED);
        assert_eq!(set.wait(Some(0)), Err(Error::TimedOut));
        assert_eq!(set.entry_count(), 0);
        // Objects without signals cannot be waited on.
        assert!(Waitable::from_object(Object::DebugLog).is_none());
        assert!(Waitable::from_object(Object::WaitSet(set)).is_none());
    });

    static LIST: WaiterList = WaiterList::new();

    /// Exits from inside a wait, while linked into [`LIST`].
    fn exit_while_linked() {
        let _ = sched::block_on(&[&LIST], None, || -> Option<()> { sched::exit(5) });
    }

    ktest!(exit_while_waiting_unlinks, {
        let id = sched::spawn_kernel(exit_while_linked, "exits-linked").expect("a thread");
        // Reaping frees its stack, where its node was.
        assert_eq!(sched::join(id), ExitStatus::Exited(5));
        assert_eq!(LIST.linked_count(), 0);
        LIST.wake_all();
    });
}
