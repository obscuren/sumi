//! Signals, blocking waits with deadlines, and wait sets.
//!
//! # Signals
//!
//! An object with signals ([`Waitable`]) asserts a set of `SIG_*` bits, computed from its
//! state on demand ([`Waitable::signals`]). A channel end asserts `SIG_READABLE` while its
//! inbound queue holds a message, `SIG_WRITABLE` while its peer is open with room in its
//! queue, and `SIG_PEER_CLOSED` once its peer is closed. A process asserts `SIG_EXITED` once
//! it has ended and released what it held, and a thread once it has ended and been reaped
//! ([`ExitSignal`]).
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
//! absolute (nanoseconds since boot, the clock `clock_get` returns) and checked by the timer
//! tick through its core's timer queue (`sched::timer`), which wakes the waiter; its check
//! then reports `TimedOut`. A
//! waiter whose process is killed is woken the same way and gives up the wait (see
//! `sched::block_on`), so that its system call returns and the thread ends there.
//!
//! The nodes live on the waiting thread's kernel stack and the lists link them by raw
//! pointer, so waiting allocates nothing. A node stays linked only while its thread is inside
//! `block_on`; a thread that exits from there (inside its check) is unlinked by `sched` before
//! its stack can be freed. The waiter and whoever changes the object may run on different
//! cores; the list's lock orders the link before the wake or the change before the check.
//!
//! # Waits never keep an object open
//!
//! A wait through a handle, the `wait_one` system call ([`wait_handle`]), holds what a
//! wait-set waiter holds ([`Watch`]: for a channel end, the channel's shared state, not the
//! end), plus the handle it was given, and every check first confirms that the handle still
//! names the object (rulings R15 and R17, applied to single waits). Closing a handle, or
//! moving it out of the table (into a message or a new process), wakes the object's waiters
//! ([`wake_waiters_of`]): a wait through that handle ends with `BadHandle`, and the object
//! closes when its last holder lets go, whoever else is waiting on it. (The kernel's own waits,
//! [`wait_one`], hold the object they wait on.) A wait on a wait set through a handle
//! (`waitset_wait`, [`WaitSet::wait_through`]) checks its handle the same way, and closing or
//! moving that handle wakes it too.
//!
//! # Dropping what a check upgraded
//!
//! Every check of whether a handle still names an object upgrades a weak reference to the
//! process whose table holds it ([`still_named`]). Meanwhile another core may drop that
//! process's other references, so the upgraded one can be the last, and a process's teardown
//! does work that needs interrupts on (it frees memory and shoots down TLB entries). Checks
//! run under the wait set's lock or inside `block_on`'s check, both with interrupts off, so
//! `still_named` hands the reference to its caller, which keeps it in a fixed array
//! ([`Upgraded`]) and drops it once interrupts are on again and no spinning lock is held.
//!
//! # Wait sets
//!
//! A [`WaitSet`] holds up to [`WAITSET_MAX`] entries. An entry names its object through the
//! handle it was added with, in the adding process's table, and is reported only while that
//! handle still names it (ruling R17): once the handle is closed or transferred, the entry is
//! dead, is never reported again, and is dropped from the set when the set is next used or a
//! check finds it. A handle value is never reissued, so "the handle still names an object"
//! means "it names the same object". Entries hold no reference to their object at all, so a
//! set never keeps one alive, and they hold the adding process only weakly.
//!
//! A wait on a set takes a snapshot of the entries and, for its length, watches each entry's
//! object without keeping it open ([`Watch`]: for a channel end, the channel's shared state,
//! where its waiter list lives). It waits on all of their lists at once and on the set's own
//! list. Adding or removing an entry bumps the set's generation (under its lock) before waking
//! that list, and a wait whose snapshot is older starts over, so a change made between the
//! snapshot and the wait is never missed. An entry whose object closes during a wait wakes it
//! (a closing end wakes its own list), and the wait starts over without it.
//!
//! A set and its entry slots are charged to the job of the set's creator. A slot is charged
//! for the entry and for what the entry can keep allocated: the adding process's `Arc`
//! allocation, which its weak reference pins once the process is gone.
//!
//! # Locks
//!
//! A wait set's entries, then handle tables (checking that an entry's handle still names its
//! object), then an object's own lock (a channel core), then waiter lists, then a core's timer
//! queue, a thread's own lock and a core's run queue (`sched`). `wake_all` is called after the
//! object's lock is released. No waiter-list lock is taken under a timer queue's or a thread's
//! lock. No last reference to a process, channel end, memory object or thread is dropped under
//! any of these (see "Dropping what a check upgraded").

use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::fmt;
use core::ptr;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use sumi_abi::{Error, Handle, SIG_EXITED, WAIT_FOREVER, WAITSET_MAX, rights};

use super::Object;
use super::channel::{End, EndWatch};
use super::job::{Charge, ChargeKind, Job};
use crate::sched::{self, ExitStatus, Thread, Wake};
use crate::sync::IrqSpinLock;
use crate::time;
use crate::user::process::{PROCESS_ARC_BYTES, Process};

/// The most waiter lists one wait links into: every entry of a full wait set, and the set's
/// own list.
pub const MAX_WAIT_LISTS: usize = WAITSET_MAX + 1;

/// The most nodes one wait links: one per list.
const MAX_NODES: usize = MAX_WAIT_LISTS;

/// The rights a new wait set's handle gets.
pub const WAITSET_RIGHTS: u32 = rights::WAIT | rights::DUPLICATE | rights::TRANSFER;

/// What a wait set costs, besides its entries: the `WaitSet` in its `Arc`.
const WAITSET_BYTES: u64 = (size_of::<WaitSet>() + 2 * size_of::<usize>()) as u64;

/// What each slot of a wait set's entry list is charged: the entry, and the allocation its
/// weak reference to the adding process can keep alive once that process is gone.
const SLOT_BYTES: u64 = size_of::<Entry>() as u64 + PROCESS_ARC_BYTES;

/// A system call's `deadline_ns` as a wait's deadline: `None` (no deadline) for
/// [`WAIT_FOREVER`]; any other value is absolute, in nanoseconds since boot, and one already
/// past (0 included) checks once.
pub fn deadline_arg(deadline_ns: u64) -> Option<u64> {
    (deadline_ns != WAIT_FOREVER).then_some(deadline_ns)
}

/// The deadline `ns` nanoseconds from now; none if that is [`WAIT_FOREVER`] or beyond.
#[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests
pub fn deadline_after(ns: u64) -> Option<u64> {
    deadline_arg(time::nanos_since_boot().saturating_add(ns))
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
    /// The waiting thread, alive while the node is linked: it unlinks the node before it can
    /// exit (see `sched::block_on`).
    thread: *const Thread,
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
        self.for_each_waiter(sched::wake_waiter);
    }

    /// Calls `f` for every thread waiting on this list, holding the list's lock.
    pub fn for_each_waiter(&self, mut f: impl FnMut(&Thread)) {
        let head = self.head.lock();
        let mut at = head.0;
        while !at.is_null() {
            // SAFETY: a linked node stays valid and in place until it is unlinked, which needs
            // this list's lock, held here.
            let node = unsafe { &*at };
            // SAFETY: its thread is alive while the node is linked (see `WaitNode::thread`).
            f(unsafe { &*node.thread });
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
    nodes: [WaitNode; MAX_NODES],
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
            thread: ptr::null(),
            list: ptr::null(),
            next: ptr::null_mut(),
        };
        WaitNodes {
            nodes: [UNLINKED; MAX_NODES],
        }
    }

    /// Links one node for `thread` into each of `lists` (at most [`MAX_WAIT_LISTS`]).
    ///
    /// # Safety
    ///
    /// Until the result is passed to [`unlink`], `self` must not be moved, used or dropped,
    /// every list in `lists` must stay alive, and so must `thread`.
    pub unsafe fn link(&mut self, thread: &Thread, lists: &[&WaiterList]) -> Linked {
        assert!(lists.len() <= MAX_NODES, "wait: too many lists");
        let first = self.nodes.as_mut_ptr();
        for (i, &list) in lists.iter().enumerate() {
            // SAFETY: `i < MAX_NODES`, so this is a node of `self.nodes`.
            let node = unsafe { first.add(i) };
            let mut head = list.head.lock();
            // SAFETY: `node` is not linked anywhere yet, so nothing else refers to it.
            unsafe {
                node.write(WaitNode {
                    thread: ptr::from_ref(thread),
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

/// How a process or a thread ended, and the threads waiting for it to (`SIG_EXITED`). Shared
/// between the object and whoever ends it, so that the one raising `SIG_EXITED` can let go of
/// the object first: whoever sees the signal then finds everything the object was charged
/// released, but what its own handles keep (see `sched::reap` and `Process::thread_reaped`).
pub struct ExitSignal {
    status: IrqSpinLock<Option<ExitStatus>>,
    waiters: WaiterList,
}

/// What an [`ExitSignal`] takes in its `Arc`.
pub const EXIT_SIGNAL_BYTES: u64 = (size_of::<ExitSignal>() + 2 * size_of::<usize>()) as u64;

impl ExitSignal {
    /// A signal not raised yet.
    pub fn new() -> Arc<ExitSignal> {
        Arc::new(ExitSignal {
            status: IrqSpinLock::new(None),
            waiters: WaiterList::new(),
        })
    }

    /// How it ended; `None` until [`raise`](ExitSignal::raise).
    pub fn status(&self) -> Option<ExitStatus> {
        *self.status.lock()
    }

    /// `SIG_EXITED` once raised.
    pub fn signals(&self) -> u32 {
        if self.status().is_some() {
            SIG_EXITED
        } else {
            0
        }
    }

    /// The threads waiting for it.
    pub fn waiters(&self) -> &WaiterList {
        &self.waiters
    }

    /// Records `status` (the first one only) and wakes the waiters.
    pub fn raise(&self, status: ExitStatus) {
        self.status.lock().get_or_insert(status);
        self.waiters.wake_all();
    }
}

/// A strong reference to an object with signals.
pub enum Waitable {
    Channel(Arc<End>),
    Process(Arc<Process>),
    Thread(Arc<Thread>),
}

/// An object with signals as a waiter through a handle (a wait set's, or [`wait_handle`])
/// holds it while it waits: its signals and waiter list, without keeping the object itself
/// alive or open. (A process or a thread is held, since its waiter list is part of it: holding
/// it keeps only its status alive, since everything it uses is released when it ends, and
/// closing a handle to one closes nothing.)
pub enum Watch {
    Channel(EndWatch),
    Process(Arc<Process>),
    Thread(Arc<Thread>),
}

impl Watch {
    /// The signals the object asserts, or `None` once it is closed.
    pub fn signals(&self) -> Option<u32> {
        match self {
            Watch::Channel(end) => end.signals(),
            Watch::Process(process) => Some(process.signals()),
            Watch::Thread(thread) => Some(thread.exit_signal().signals()),
        }
    }

    /// The threads waiting on the object.
    pub fn waiters(&self) -> &WaiterList {
        match self {
            Watch::Channel(end) => end.waiters(),
            Watch::Process(process) => process.waiters(),
            Watch::Thread(thread) => thread.exit_signal().waiters(),
        }
    }
}

impl Waitable {
    /// `object` as a waitable object, or `None` if it has no signals (the debug log, a wait
    /// set, a memory object, a job, an authority).
    pub fn from_object(object: Object) -> Option<Waitable> {
        match object {
            Object::Channel(end) => Some(Waitable::Channel(end)),
            Object::Process(process) => Some(Waitable::Process(process)),
            Object::Thread(thread) => Some(Waitable::Thread(thread)),
            Object::DebugLog
            | Object::WaitSet(_)
            | Object::Memory(_)
            | Object::Job(_)
            | Object::IdentityAuthority(_)
            | Object::DebugAuthority(_) => None,
        }
    }

    /// The signals the object asserts now.
    pub fn signals(&self) -> u32 {
        match self {
            Waitable::Channel(end) => end.signals(),
            Waitable::Process(process) => process.signals(),
            Waitable::Thread(thread) => thread.exit_signal().signals(),
        }
    }

    /// The threads waiting on the object.
    pub fn waiters(&self) -> &WaiterList {
        match self {
            Waitable::Channel(end) => end.waiters(),
            Waitable::Process(process) => process.waiters(),
            Waitable::Thread(thread) => thread.exit_signal().waiters(),
        }
    }

    /// The object as a wait-set waiter watches it.
    pub fn watch(&self) -> Watch {
        match self {
            Waitable::Channel(end) => Watch::Channel(end.watch()),
            Waitable::Process(process) => Watch::Process(process.clone()),
            Waitable::Thread(thread) => Watch::Thread(thread.clone()),
        }
    }
}

/// What a wait reports when its thread's process was killed. The system call returns it, but
/// the thread ends at the system call's return (`sched::exit_if_killed`), so user space never
/// sees it.
pub const KILLED: Error = Error::TimedOut;

/// Blocks until `object` asserts any of `signals` and returns all the signals it asserts, or
/// returns `TimedOut` once `deadline` (absolute, nanoseconds since boot) has passed with none
/// of them asserted. `None` waits forever; a deadline already passed checks once. With
/// `signals` 0 it only waits for the deadline. A killed thread gives up at once (see
/// [`KILLED`]).
pub fn wait_one(object: &Waitable, signals: u32, deadline: Option<u64>) -> Result<u32, Error> {
    loop {
        let ready = || {
            let asserted = object.signals();
            (asserted & signals != 0).then_some(asserted)
        };
        match sched::block_on(&[object.waiters()], deadline, ready) {
            Wake::Ready(asserted) => return Ok(asserted),
            Wake::TimedOut => return Err(Error::TimedOut),
            Wake::Killed => return Err(KILLED),
            Wake::Woken => {}
        }
    }
}

/// A set of objects to wait on at once, each entry ready while its object asserts any of the
/// entry's signals.
pub struct WaitSet {
    entries: IrqSpinLock<Entries>,
    /// Bumped, under the entries lock, by every add and remove: a wait whose snapshot of the
    /// entries is older starts over.
    generation: AtomicU64,
    /// Woken after every add and remove, so a waiter picks up the change.
    waiters: WaiterList,
    /// Where the next wait starts looking, so ready entries take turns.
    next: AtomicUsize,
    /// [`WAITSET_BYTES`], to the creator's job.
    _charge: Charge,
}

struct Entries {
    list: Vec<Entry>,
    /// [`SLOT_BYTES`] per slot of `list`'s capacity, charged to the creator's job.
    charge: Charge,
}

struct Entry {
    /// The process whose table holds `handle`.
    process: Weak<Process>,
    /// The handle the entry was added through.
    handle: Handle,
    signals: u32,
    key: u64,
}

/// An [`Entry`] as a wait round copied it: its process, handle, signals and key.
type Snapshot = (Weak<Process>, Handle, u32, u64);

/// The processes the checks of one pass over a wait set's entries upgraded (at most one per
/// entry), dropped by the caller once it holds no spinning lock and has interrupts on (see
/// "Dropping what a check upgraded").
type Upgraded = [Option<Arc<Process>>; WAITSET_MAX];

/// Drops the entries of `list` (at most [`WAITSET_MAX`]) that no longer count: whose handle no
/// longer names their object in the adding process's table (ruling R17). The processes the
/// checks upgraded go into `kept`.
fn retain_valid(list: &mut Vec<Entry>, kept: &mut Upgraded) {
    let mut slots = kept.iter_mut();
    list.retain(|e| {
        let (named, process) = still_named(&e.process, e.handle);
        *slots.next().expect("wait: more entries than WAITSET_MAX") = process;
        named
    });
}

/// Whether `handle` still names an object in the table of `process`, and the reference to
/// `process` upgraded for the check, if any: the caller drops it, after releasing any spinning
/// lock it holds and with interrupts on, since it may be the last (see "Dropping what a check
/// upgraded"). Takes the table's lock.
#[must_use]
fn still_named(process: &Weak<Process>, handle: Handle) -> (bool, Option<Arc<Process>>) {
    let Some(process) = process.upgrade() else {
        return (false, None);
    };
    #[cfg(feature = "ktest")]
    tests::after_upgrade();
    (names(&process, handle), Some(process))
}

/// Whether `handle` names an object in the table of `process`. Takes that table's lock.
fn names(process: &Process, handle: Handle) -> bool {
    process.handles.lock().names(handle)
}

/// What a wait watches for the object `handle` names in the table of `process`: `None` if
/// the handle names nothing (or an object without signals). Takes the table's lock, and drops
/// what it took from the table after releasing it.
fn resolve_in(process: &Process, handle: Handle) -> Option<Watch> {
    let object = process.handles.lock().get(handle, 0).ok()?.0;
    Some(Waitable::from_object(object)?.watch())
}

/// [`resolve_in`] for the entry with `handle` in the table of `process`. Called with no lock
/// held and interrupts on: the upgraded process is dropped here.
fn resolve(process: &Weak<Process>, handle: Handle) -> Option<Watch> {
    let process = process.upgrade()?;
    resolve_in(&process, handle)
}

/// Wakes the threads waiting on `object`, if it has signals, or on it as a wait set. Called
/// when a handle to it leaves a table (closed, or moved into a message or a new process): a
/// wait through that handle ends with `BadHandle` ([`wait_handle`],
/// [`WaitSet::wait_through`]), and a wait set drops the entry added through it. Call after the
/// handle left the table, with no lock held.
pub fn wake_waiters_of(object: &Object) {
    match object {
        Object::Channel(end) => end.waiters().wake_all(),
        Object::Process(process) => process.waiters().wake_all(),
        Object::Thread(thread) => thread.exit_signal().waiters().wake_all(),
        Object::WaitSet(set) => set.waiters.wake_all(),
        Object::DebugLog
        | Object::Memory(_)
        | Object::Job(_)
        | Object::IdentityAuthority(_)
        | Object::DebugAuthority(_) => {}
    }
}

/// [`wait_one`] through `handle` in the table of `process` (the `wait_one` system call, for a
/// thread of `process`, which keeps it alive), without keeping the object open (see "Waits
/// never keep an object open"): it waits on the object's [`Watch`], and each check first
/// confirms that `handle` still names it. `BadHandle` if it does not (any more), at the start
/// or once a close or move of the handle wakes the wait. The caller has checked the handle's
/// type and rights.
pub fn wait_handle(
    process: &Process,
    handle: Handle,
    signals: u32,
    deadline: Option<u64>,
) -> Result<u32, Error> {
    let watch = resolve_in(process, handle).ok_or(Error::BadHandle)?;
    loop {
        let ready = || {
            if !names(process, handle) {
                return Some(Err(Error::BadHandle));
            }
            match watch.signals() {
                // Closed: its last holder let go, so the handle is gone by now too.
                None => Some(Err(Error::BadHandle)),
                Some(asserted) if asserted & signals != 0 => Some(Ok(asserted)),
                Some(_) => None,
            }
        };
        match sched::block_on(&[watch.waiters()], deadline, ready) {
            Wake::Ready(result) => return result,
            Wake::TimedOut => return Err(Error::TimedOut),
            Wake::Killed => return Err(KILLED),
            Wake::Woken => {}
        }
    }
}

/// What a wait set's check found.
enum Check {
    /// Entry `.0` is ready: its key and the signals its object asserts.
    Ready(usize, u64, u32),
    /// The entries changed since the snapshot, or one has died: take a new snapshot.
    Again,
    /// The handle the wait goes through no longer names the set (see
    /// [`WaitSet::wait_through`]).
    Closed,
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
            generation: AtomicU64::new(0),
            waiters: WaiterList::new(),
            next: AtomicUsize::new(0),
            _charge: charge,
        }))
    }

    /// Adds an entry for the object `handle` names in the table of `process`: ready while the
    /// object asserts any of `signals`, reported as `key`, for as long as `handle` names it
    /// there. The caller has checked the handle's rights. `BadHandle` if `handle` names
    /// nothing, `WrongType` if its object has no signals; `Invalid` if `key` is in the set
    /// already; `NoMemory` if the set holds [`WAITSET_MAX`] entries (after dropping dead
    /// ones) or the job has no room for more.
    pub fn add(
        &self,
        process: &Arc<Process>,
        handle: Handle,
        signals: u32,
        key: u64,
    ) -> Result<(), Error> {
        // A clone, dropped after the table's lock is released.
        let object = process.handles.lock().get(handle, 0)?.0;
        if Waitable::from_object(object).is_none() {
            return Err(Error::WrongType);
        }
        // Declared before the lock, so dropped after it is released (on every return).
        let mut kept: Upgraded = [const { None }; WAITSET_MAX];
        let mut entries = self.entries.lock();
        let Entries { list, charge } = &mut *entries;
        retain_valid(list, &mut kept);
        if list.iter().any(|e| e.key == key) {
            return Err(Error::Invalid);
        }
        if list.len() >= WAITSET_MAX {
            return Err(Error::NoMemory);
        }
        if list.len() == list.capacity() {
            // Grow in steps (4, 8, ..., 64 slots), each charged before it is allocated.
            // `try_reserve_exact` makes the capacity exactly what was asked for.
            let add = list.capacity().max(4).min(WAITSET_MAX - list.capacity());
            let bytes = add as u64 * SLOT_BYTES;
            charge.grow(bytes)?;
            if list.try_reserve_exact(add).is_err() {
                charge.shrink(bytes);
                return Err(Error::NoMemory);
            }
        }
        list.push(Entry {
            process: Arc::downgrade(process),
            handle,
            signals,
            key,
        });
        self.generation.fetch_add(1, Ordering::Release);
        drop(entries);
        self.waiters.wake_all();
        Ok(())
    }

    /// Removes the entry with `key`; `Invalid` if there is none (a dead entry has left
    /// already).
    pub fn remove(&self, key: u64) -> Result<(), Error> {
        // Declared before the lock, so dropped after it is released (on every return).
        let mut kept: Upgraded = [const { None }; WAITSET_MAX];
        let mut entries = self.entries.lock();
        let list = &mut entries.list;
        retain_valid(list, &mut kept);
        let i = list
            .iter()
            .position(|e| e.key == key)
            .ok_or(Error::Invalid)?;
        list.remove(i);
        self.generation.fetch_add(1, Ordering::Release);
        drop(entries);
        self.waiters.wake_all();
        Ok(())
    }

    /// Blocks until an entry is ready and returns its key and the signals its object asserts,
    /// or returns `TimedOut` once `deadline` has passed with none ready (as for
    /// [`wait_one`]). When several are ready, successive waits take turns. A killed thread
    /// gives up at once, like [`wait_one`].
    #[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests
    pub fn wait(&self, deadline: Option<u64>) -> Result<(u64, u32), Error> {
        self.wait_checking(deadline, None)
    }

    /// [`WaitSet::wait`] through `handle` in the table of `process` (the `waitset_wait` system
    /// call, for a thread of `process`), the way [`wait_handle`] waits through a handle: every
    /// check first confirms that `handle` is still in the table, and closing or moving it
    /// wakes the wait ([`wake_waiters_of`]), which then ends with `BadHandle`. A handle value
    /// is never reissued, so a handle still in the table still names this set. (The wait holds
    /// the set itself, which keeps nothing else open: a set holds no reference to its entries'
    /// objects.)
    pub fn wait_through(
        &self,
        process: &Process,
        handle: Handle,
        deadline: Option<u64>,
    ) -> Result<(u64, u32), Error> {
        self.wait_checking(deadline, Some((process, handle)))
    }

    /// [`WaitSet::wait`], through `through` if given (see [`WaitSet::wait_through`]).
    fn wait_checking(
        &self,
        deadline: Option<u64>,
        through: Option<(&Process, Handle)>,
    ) -> Result<(u64, u32), Error> {
        let named = || through.is_none_or(|(process, handle)| names(process, handle));
        loop {
            if !named() {
                return Err(Error::BadHandle);
            }
            // This round's snapshot of the live entries, and the generation it was taken at.
            let mut snapshot: [Option<Snapshot>; WAITSET_MAX] = [const { None }; WAITSET_MAX];
            let mut n = 0;
            // What the checks upgraded, under the entries lock and in `ready` (interrupts
            // off): dropped at the end of the round.
            let mut kept: Upgraded = [const { None }; WAITSET_MAX];
            let mut checked: Upgraded = [const { None }; WAITSET_MAX];
            let generation = {
                let mut entries = self.entries.lock();
                retain_valid(&mut entries.list, &mut kept);
                for e in &entries.list {
                    snapshot[n] = Some((e.process.clone(), e.handle, e.signals, e.key));
                    n += 1;
                }
                self.generation.load(Ordering::Acquire)
            };
            #[cfg(feature = "ktest")]
            tests::after_snapshot();
            // What this round watches; `None` for an entry that died since the snapshot. All
            // of it is dropped at the end of the round, with no lock held and interrupts on.
            let mut watches: [Option<Watch>; WAITSET_MAX] = [const { None }; WAITSET_MAX];
            for (watch, (process, handle, _, _)) in
                watches.iter_mut().zip(snapshot.iter().flatten())
            {
                *watch = resolve(process, *handle);
            }
            let mut lists = [&self.waiters; MAX_WAIT_LISTS];
            for (list, watch) in lists[1..].iter_mut().zip(watches.iter().flatten()) {
                *list = watch.waiters();
            }
            let nlists = 1 + watches.iter().flatten().count();
            let start = self.next.load(Ordering::Relaxed);
            let ready = || {
                if !named() {
                    return Some(Check::Closed);
                }
                if self.generation.load(Ordering::Acquire) != generation {
                    return Some(Check::Again);
                }
                for i in (0..n).map(|i| (start + i) % n) {
                    let (Some((process, handle, signals, key)), Some(watch)) =
                        (&snapshot[i], &watches[i])
                    else {
                        return Some(Check::Again);
                    };
                    // Reported only while its handle still names the object (R17).
                    let (named, upgraded) = still_named(process, *handle);
                    checked[i] = upgraded;
                    if !named {
                        return Some(Check::Again);
                    }
                    match watch.signals() {
                        None => return Some(Check::Again),
                        Some(asserted) if asserted & signals != 0 => {
                            return Some(Check::Ready(i, *key, asserted));
                        }
                        Some(_) => {}
                    }
                }
                None
            };
            match sched::block_on(&lists[..nlists], deadline, ready) {
                Wake::Ready(Check::Ready(i, key, asserted)) => {
                    self.next.store(i + 1, Ordering::Relaxed);
                    return Ok((key, asserted));
                }
                Wake::Ready(Check::Closed) => return Err(Error::BadHandle),
                Wake::TimedOut => return Err(Error::TimedOut),
                Wake::Killed => return Err(KILLED),
                Wake::Ready(Check::Again) | Wake::Woken => {}
            }
        }
    }

    /// How many entries the set holds, dead ones included.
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
    use crate::mm::vmm::AddressSpace;
    use crate::object::channel::{self, END_RIGHTS, End, Message};
    use crate::object::handle::HandleTable;
    use crate::object::job::Job;
    use crate::object::{DEBUG_LOG_RIGHTS, Object};
    use crate::sched::{self, ExitStatus, ThreadId, ThreadState};
    use crate::sync::IrqSpinLock;
    use crate::time;
    use crate::user::TEST_WAIT_RULES_ELF;
    use crate::user::identity::Identity;
    use crate::user::process;

    fn job() -> Arc<Job> {
        Job::new_child(&Job::root(), JobLimits::UNLIMITED).expect("room for a job")
    }

    /// A process of `job` with no thread, to hold the handles wait-set entries are added
    /// through.
    fn process(job: &Arc<Job>) -> Arc<Process> {
        let space = AddressSpace::new_user(job).expect("a PML4 frame");
        let slot = Process::reserve(job).expect("room for a process");
        Process::new(
            slot,
            "ws-test",
            Identity::ROOT,
            space,
            HandleTable::new(job),
        )
        .expect("room for a process")
    }

    /// Puts `end` into the table of `p`; returns its handle there.
    fn hold(p: &Process, end: Arc<End>) -> Handle {
        p.handles
            .lock()
            .insert(Object::Channel(end), END_RIGHTS)
            .expect("room for a handle")
    }

    /// Closes `h` in the table of `p`, after releasing the table's lock.
    fn close(p: &Process, h: Handle) {
        let closed = p.handles.lock().remove(h).expect("a handle");
        drop(closed);
    }

    /// Writes `bytes` on `end`, charged to `job`.
    fn write(job: &Arc<Job>, end: &End, bytes: &[u8]) {
        let mut m = Message::new(job, Identity::ROOT.stamp(1), bytes.len(), 0).expect("room");
        m.bytes_mut().copy_from_slice(bytes);
        let mut t = HandleTable::new(job);
        end.write(m, &mut t, &[]).expect("the write");
    }

    /// Sleeps until `done` holds; false if thread `id` exits first. (Sleeps, not yields:
    /// this thread's kernel level would keep the CPU from a user thread it waits for.)
    fn until(id: ThreadId, mut done: impl FnMut() -> bool) -> bool {
        loop {
            if done() {
                return true;
            }
            if matches!(sched::thread_state(id), Some(ThreadState::Exited(_)) | None) {
                return false;
            }
            sched::sleep(1_000_000);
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
        until(id, || match end.read(&mut t, MSG_MAX_BYTES, 0) {
            Ok(r) => {
                got = Some(r.bytes().to_vec());
                true
            }
            Err(_) => false,
        });
        got
    }

    ktest!(wait_rules_hold, {
        let job = job();
        let (mine, theirs) = channel::create(&job).expect("room for a channel");
        // `theirs` moves into the program's bootstrap: the program is the end's only holder.
        let (_, program) = process::spawn(
            &job,
            TEST_WAIT_RULES_ELF,
            "wait_rules",
            Identity::ROOT,
            alloc::vec![
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
                (Object::Channel(theirs), END_RIGHTS),
            ],
            b"debug_log\0partner\0",
        )
        .expect("wait_rules loads");
        let id = program.thread_id();
        // It blocks in channel_read_blocking after writing `ready`.
        if next_message(id, &mine).as_deref() == Some(b"ready") && until_blocked(id) {
            write(&job, &mine, b"ping");
            // It blocks in waitset_wait after writing `set`; closing this end wakes it.
            if next_message(id, &mine).as_deref() == Some(b"set") && until_blocked(id) {
                drop(mine);
            }
        }
        assert_eq!(
            program.wait_exit(),
            ExitStatus::Exited(0),
            "number of the first wait rule that failed"
        );
        drop(program);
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
        let waiter = sched::lookup(id).expect("the waiter is registered");
        let wakes = waiter.wakes.load(Ordering::SeqCst);
        // A wakeup with nothing asserted: the waiter checks, finds nothing and blocks again.
        // It may run at once on another core, so only the wakeup itself is checked here.
        b.waiters().wake_all();
        assert_eq!(
            waiter.wakes.load(Ordering::SeqCst),
            wakes + 1,
            "the waiter was woken"
        );
        drop(waiter);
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
        let ms = time::nanos_since_boot().saturating_sub(start) / 1_000_000;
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
        let p = process(&job);
        let (h1, h2) = (hold(&p, b1), hold(&p, b2));
        set.add(&p, h1, SIG_READABLE, 7).unwrap();
        set.add(&p, h2, SIG_READABLE, 9).unwrap();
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
        let p = process(&job);
        let hb = hold(&p, b);
        let before = job.usage();
        let set = WaitSet::new(&job).expect("room for a set");
        for key in 0..WAITSET_MAX as u64 {
            set.add(&p, hb, SIG_READABLE, key).unwrap();
        }
        assert_eq!(set.add(&p, hb, SIG_READABLE, 1000), Err(Error::NoMemory));
        assert_eq!(set.add(&p, hb, SIG_READABLE, 3), Err(Error::Invalid));
        // Every slot is charged for the entry and for what it can keep allocated.
        assert_eq!(
            job.usage().kernel_bytes - before.kernel_bytes,
            WAITSET_BYTES + WAITSET_MAX as u64 * SLOT_BYTES
        );
        set.remove(3).unwrap();
        assert_eq!(set.remove(3), Err(Error::Invalid));
        set.add(&p, hb, SIG_READABLE, 1000).unwrap();
        drop(set);
        assert_eq!(job.usage(), before, "the set and its entries are released");
    });

    ktest!(waitset_entries_do_not_keep_objects_alive, {
        let job = job();
        let (a, b) = channel::create(&job).expect("room for a channel");
        let (c, d) = channel::create(&job).expect("room for a channel");
        let p = process(&job);
        let (hb, hd) = (hold(&p, b), hold(&p, d));
        let set = WaitSet::new(&job).expect("room for a set");
        set.add(&p, hb, SIG_READABLE, 1).unwrap();
        set.add(&p, hd, SIG_READABLE, 2).unwrap();
        // Closing the only handle closes the end, its peer sees it, and the entry is gone.
        close(&p, hb);
        assert_eq!(a.signals(), SIG_PEER_CLOSED);
        assert_eq!(set.remove(1), Err(Error::Invalid));
        // A dead entry also leaves when a wait finds it.
        close(&p, hd);
        assert_eq!(c.signals(), SIG_PEER_CLOSED);
        assert_eq!(set.wait(Some(0)), Err(Error::TimedOut));
        assert_eq!(set.entry_count(), 0);
        // Objects without signals cannot be added or waited on.
        let log = p
            .handles
            .lock()
            .insert(Object::DebugLog, rights::WRITE)
            .unwrap();
        assert_eq!(set.add(&p, log, SIG_READABLE, 3), Err(Error::WrongType));
        assert_eq!(
            set.add(&p, Handle(0), SIG_READABLE, 3),
            Err(Error::BadHandle)
        );
        assert!(Waitable::from_object(Object::DebugLog).is_none());
        assert!(Waitable::from_object(Object::WaitSet(set)).is_none());
    });

    ktest!(blocked_set_waiter_keeps_no_entry_open, {
        let job = job();
        let (c, d) = channel::create(&job).expect("room for a channel");
        let p = process(&job);
        let hd = hold(&p, d);
        let set = WaitSet::new(&job).expect("room for a set");
        set.add(&p, hd, SIG_READABLE, 1).unwrap();
        *SET.lock() = Some(set.clone());
        let id = sched::spawn_kernel(wait_on_set, "set-waiter").expect("a thread");
        assert!(until_blocked(id), "the waiter ended without blocking");
        // The waiter does not hold `d` open: closing its only handle closes it, and wakes the
        // waiter, which drops the entry and waits on.
        close(&p, hd);
        assert_eq!(c.signals(), SIG_PEER_CLOSED);
        assert!(
            until(id, || set.entry_count() == 0
                && sched::thread_state(id) == Some(ThreadState::Blocked)),
            "the waiter ended"
        );
        let (e, f) = channel::create(&job).expect("room for a channel");
        write(&job, &e, b"hi");
        let hf = hold(&p, f);
        set.add(&p, hf, SIG_READABLE, 2).unwrap();
        assert_eq!(
            sched::join(id),
            ExitStatus::Exited((2 << 32) | i64::from(SIG_READABLE | SIG_WRITABLE))
        );
    });

    /// A wait set, and the process and handle of the entry to add to it.
    type Add = (Arc<WaitSet>, Arc<Process>, Handle);

    static HOOK_ADD: IrqSpinLock<Option<Add>> = IrqSpinLock::new(None);

    /// Adds the entry in [`HOOK_ADD`] with key 5.
    fn add_key_5() {
        let (set, p, h) = HOOK_ADD.lock().take().expect("what to add");
        set.add(&p, h, SIG_READABLE, 5).unwrap();
    }

    ktest!(waitset_sees_an_add_made_as_it_starts, {
        let job = job();
        let (a, b) = channel::create(&job).expect("room for a channel");
        write(&job, &a, b"hi");
        let p = process(&job);
        let hb = hold(&p, b);
        let set = WaitSet::new(&job).expect("room for a set");
        // A ready entry is added after the wait took its (empty) snapshot, before it waits:
        // its wake finds nobody linked, so the wait must notice the change by itself.
        *HOOK_ADD.lock() = Some((set.clone(), p.clone(), hb));
        *AFTER_SNAPSHOT.lock() = Some(add_key_5);
        let start = time::nanos_since_boot();
        let got = set.wait(Some(start + 2_000_000_000));
        let ms = time::nanos_since_boot().saturating_sub(start) / 1_000_000;
        assert_eq!(got, Ok((5, SIG_READABLE | SIG_WRITABLE)));
        assert!(ms < 1000, "found only after {ms} ms, by the deadline");
    });

    ktest!(waitset_entry_follows_its_handle, {
        let job = job();
        let (e, f) = channel::create(&job).expect("room for a channel");
        let (x, y) = channel::create(&job).expect("room for a channel");
        let (p, q) = (process(&job), process(&job));
        let hf = hold(&p, f);
        let set = WaitSet::new(&job).expect("room for a set");
        set.add(&p, hf, SIG_READABLE, 5).unwrap();
        // `f` moves to another process through a channel; `hf` no longer names it.
        let m = Message::new(&job, Identity::ROOT.stamp(1), 0, 1).unwrap();
        // The table is locked: what the cycle check kept is dropped after it is released.
        let mut chain = channel::OwnerChain::new();
        x.write_keeping(m, &mut p.handles.lock(), &[hf], &mut chain)
            .unwrap();
        drop(chain);
        let got = y
            .read(&mut q.handles.lock(), 0, 1)
            .map_err(|(e, _)| e)
            .expect("the end arrives");
        let moved = got.handles()[0];
        drop(got);
        // It becomes readable, but the set never reports it, and drops the entry.
        write(&job, &e, b"hi");
        let (object, _) = q.handles.lock().get(moved, 0).unwrap();
        assert_eq!(
            Waitable::from_object(object).unwrap().signals() & SIG_READABLE,
            SIG_READABLE
        );
        let start = time::nanos_since_boot();
        assert_eq!(set.wait(Some(start + 20_000_000)), Err(Error::TimedOut));
        assert_eq!(set.entry_count(), 0);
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

    /// Hands a process and a handle in its table to a kernel thread.
    static WAIT_IN: IrqSpinLock<Option<(Arc<Process>, Handle)>> = IrqSpinLock::new(None);
    static CLOSE_IN: IrqSpinLock<Option<(Arc<Process>, Handle)>> = IrqSpinLock::new(None);

    /// Waits, without a deadline, through the handle in [`WAIT_IN`] (as `wait_one` does for a
    /// user thread of that process) for READABLE; exits with [`code`].
    fn wait_through_handle() {
        let (p, h) = WAIT_IN.lock().take().expect("a handle to wait through");
        let result = wait_handle(&p, h, SIG_READABLE, None);
        drop(p);
        sched::exit(code(result))
    }

    /// Closes the handle in [`CLOSE_IN`] (as `handle_close` does for a user thread of that
    /// process).
    fn close_from_thread() {
        let (p, h) = CLOSE_IN.lock().take().expect("a handle to close");
        p.close_handle(h).expect("the handle is open");
    }

    /// Sleeps until thread `id` has exited, at most `ns`; whether it did.
    fn exited_within(id: ThreadId, ns: u64) -> bool {
        let start = time::nanos_since_boot();
        loop {
            match sched::thread_state(id) {
                Some(ThreadState::Exited(_)) | None => return true,
                _ if time::nanos_since_boot().saturating_sub(start) >= ns => return false,
                _ => sched::sleep(1_000_000),
            }
        }
    }

    ktest!(close_wakes_waiter, {
        let job = job();
        let (a, b) = channel::create(&job).expect("room for a channel");
        // A kernel helper process; `b` is in its table only.
        let p = process(&job);
        let hb = hold(&p, b);
        *WAIT_IN.lock() = Some((p.clone(), hb));
        let waiter = sched::spawn_kernel(wait_through_handle, "handle-waiter").expect("a thread");
        assert!(until_blocked(waiter), "the waiter ended without blocking");
        // Another thread closes the handle the waiter waits through.
        *CLOSE_IN.lock() = Some((p.clone(), hb));
        let closer = sched::spawn_kernel(close_from_thread, "closer").expect("a thread");
        assert!(exited_within(closer, 2_000_000_000), "the close hung");
        assert_eq!(sched::join(closer), ExitStatus::Exited(0));
        assert!(
            exited_within(waiter, 2_000_000_000),
            "closing the handle did not end the wait"
        );
        assert_eq!(
            sched::join(waiter),
            ExitStatus::Exited(code(Err(Error::BadHandle)))
        );
        // The waiter did not keep the end open.
        assert_eq!(a.signals() & SIG_PEER_CLOSED, SIG_PEER_CLOSED);
        drop(p);
        drop(a);
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(close_wakes_waiter_while_the_object_stays_open, {
        let job = job();
        let (a, b) = channel::create(&job).expect("room for a channel");
        let p = process(&job);
        // The kernel keeps `b` open: closing the handle closes nothing, so only the close's
        // own wake can end the wait.
        let hb = hold(&p, b.clone());
        *WAIT_IN.lock() = Some((p.clone(), hb));
        let waiter = sched::spawn_kernel(wait_through_handle, "handle-waiter").expect("a thread");
        assert!(until_blocked(waiter), "the waiter ended without blocking");
        p.close_handle(hb).expect("the handle is open");
        assert!(
            exited_within(waiter, 2_000_000_000),
            "closing the handle did not end the wait"
        );
        assert_eq!(
            sched::join(waiter),
            ExitStatus::Exited(code(Err(Error::BadHandle)))
        );
        assert_eq!(a.signals() & SIG_PEER_CLOSED, 0, "b is still open");
        drop(b);
        assert_eq!(a.signals() & SIG_PEER_CLOSED, SIG_PEER_CLOSED);
    });

    /// Dropped right after `still_named` has upgraded its weak reference (once armed).
    static DROP_AFTER_UPGRADE: IrqSpinLock<Option<Arc<Process>>> = IrqSpinLock::new(None);

    pub(super) fn after_upgrade() {
        let p = DROP_AFTER_UPGRADE.lock().take();
        drop(p);
    }

    ktest!(no_drop_under_spinlock, {
        let job = job();
        let (a, b) = channel::create(&job).expect("room for a channel");
        let p = process(&job);
        let hb = hold(&p, b);
        let set = WaitSet::new(&job).expect("room for a set");
        set.add(&p, hb, SIG_READABLE, 1).unwrap();
        let weak = Arc::downgrade(&p);
        // The set holds `p` weakly. Its last other reference goes right after `still_named`
        // upgrades, inside `remove`'s check of the entries under the set's IrqSpinLock: the
        // upgraded reference becomes the last. Its teardown asserts that interrupts are on.
        *DROP_AFTER_UPGRADE.lock() = Some(p);
        assert_eq!(set.remove(1), Ok(()));
        assert!(DROP_AFTER_UPGRADE.lock().is_none(), "the hook ran");
        assert!(weak.upgrade().is_none(), "the process was torn down");
        assert_eq!(a.signals() & SIG_PEER_CLOSED, SIG_PEER_CLOSED);
        assert!(job.pids().is_empty());
        drop((set, a));
        assert_eq!(job.usage(), JobLimits::default());
    });

    /// Run once by the next [`WaitSet::wait`], between taking its snapshot of the entries
    /// and waiting: a window that another thread's add or remove may fall into.
    static AFTER_SNAPSHOT: IrqSpinLock<Option<fn()>> = IrqSpinLock::new(None);

    pub(super) fn after_snapshot() {
        let hook = AFTER_SNAPSHOT.lock().take();
        if let Some(hook) = hook {
            hook();
        }
    }
}
