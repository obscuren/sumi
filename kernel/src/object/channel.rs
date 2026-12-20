//! Channels: the only IPC in Sumi.
//!
//! A channel has two ends. A message written on one end is read from the other, oldest first:
//! up to [`MSG_MAX_BYTES`] bytes and [`MSG_MAX_HANDLES`] handles, which leave the writer's
//! handle table and enter the reader's. The kernel stamps every message with the writer's
//! identity ([`Stamp`]); the writer has no say in it.
//!
//! # Rules
//!
//! - **Queues.** Each end has an inbound queue of at most [`CHANNEL_QUEUE_MAX`] messages: what
//!   its peer wrote, oldest first.
//! - **All or nothing.** A write checks every listed handle (it exists, has `TRANSFER`, is not
//!   the end being written on, is listed once, and would not make an end hold itself; see
//!   below), the limits, the peer, the queue space and the job charge before anything moves;
//!   only then do the handles leave the writer's table. A read is two steps: it looks at the
//!   head of the queue ([`End::peek`]: the sizes, and the payload, which the caller copies out
//!   with no lock held while the message stays queued), then takes the message if it is still
//!   the head ([`End::take`]): its handles go into the reader's table, the caller reports to
//!   its memory under the locks, and only then does the message leave the queue. If the table
//!   has no room or the report fails, the message stays, whole, at the head.
//! - **Accounting.** A channel (its shared state and both ends) is charged to the creator's
//!   job, and so is every message queued in it (payload, handle slots and list entry),
//!   whichever end wrote it, until it is read or freed (spec §7.4): a client that creates a
//!   connection pays for the replies it leaves unread, not the service. A write is `NoMemory`
//!   when the creator's job has no room for the message, or has been killed (a killed job
//!   takes no new charges, see `job`).
//! - **Closing.** When an end closes (its last reference is dropped), its inbound queue is
//!   freed (nobody can read it any more). What it wrote stays in its peer's queue: the peer
//!   reads all of it, and only then gets `PeerClosed`. A write to a closed peer is
//!   `PeerClosed`.
//! - **Signals.** An end asserts `SIG_READABLE` while its inbound queue is not empty,
//!   `SIG_WRITABLE` while its peer is open and the peer's queue has room, and
//!   `SIG_PEER_CLOSED` once the peer is closed. Each end has a waiter list and an observer list
//!   (`wait_async`, see `wait`) in the shared state; every change that can raise a signal wakes
//!   the one and notifies the other, after the channel lock is released: a write those of the
//!   peer (readable), a read that frees a slot in a full queue the peer's (writable), and a
//!   close the peer's (peer closed). A write or read runs under the caller's handle-table lock,
//!   which keeps interrupts off, so it does neither there: it returns both ([`Notify`]), and
//!   the caller fires them once it has released every lock (see [`Notify`]). Another thread
//!   may withdraw a signal before that notify runs (a read empties the queue the write
//!   filled), so a notify posts what the end asserts when it posts, read again under the
//!   observer list's lock ([`EndWatch::notify`]), never what it asserted at the change.
//!
//! # Ownership, cycles and teardown
//!
//! Ends never carry `DUPLICATE`, so each end has exactly one owner at a time: a handle-table
//! slot, or a message in some end's inbound queue. The second kind is recorded per end, as
//! "in flight in inbound queue `s` of channel `c`" (`State::owners`), set when a write queues
//! the end and cleared when a read moves it into a table (both under [`OWNER_LOCK`]) or when
//! the end closes (under its channel's lock alone; see [`State::owners`]).
//!
//! An end's inbound queue is freed when that end closes, so an end E queued in R's inbound
//! queue lives as long as R. A write that would make an end (transitively) own itself would
//! leak it, so it is refused: writing E into the queue of R is `Invalid` if R is E, or if
//! R's chain of owners (R in flight in Z's queue, Z in flight in ...) reaches E. The walk
//! stops after [`MAX_OWNER_DEPTH`] owners; a deeper chain is `Invalid` too. Plain bytes and
//! non-channel handles need no walk.
//!
//! Ends hold their channel's shared state ([`Core`]) strongly and never each other, so an
//! end's memory is freed when it closes. Messages can nest channel ends to any depth, so
//! closing one tears the nest down iteratively ([`teardown`]), never by recursion.
//!
//! # Locks
//!
//! Handle table, then [`OWNER_LOCK`], then channel cores, then waiter lists (see `wait`), then
//! the heap. An end's observer list comes before its channel's core too: a notify reads the
//! end's signals under the list's lock ([`EndWatch::notify`]), and no core lock is held while
//! an observer list is taken. `OWNER_LOCK` and observer lists are never held together.
//!
//! `OWNER_LOCK` serialises every change that puts an end in flight or takes it out into a
//! table (writes and reads of messages that carry channel ends, bootstrap sends), so the
//! cycle check sees a stable chain; the walk takes one core lock at a time. A message that
//! carries no channel end changes no chain, so its write and read take only the channel's own
//! core lock, and channels used on different cores at once do not contend for a global lock.
//! A read looks at the head of its queue first, and only if that message carries ends does it
//! release the core lock, take `OWNER_LOCK` and look again. Several core locks are only ever
//! held together under `OWNER_LOCK`; closing an end takes its own core lock alone, so core
//! locks cannot deadlock. All of these turn interrupts off, so no address-space lock is taken
//! under any of them (see the `space` field of `Process`).
//!
//! Any thread may write, read or close any end it holds, on any core, at the same time as the
//! threads at the other end. So nothing here drops the last reference to an end, or to a
//! channel's shared state, under a spinning lock (the handle table, `OWNER_LOCK`, a core lock):
//! the ends a write inspects are clones of what the caller's locked table holds, and the
//! shared states the cycle walk upgrades (each may become the last reference, if its ends
//! close on another core meanwhile) are kept in an [`OwnerChain`] that the caller drops after
//! unlocking. An end's teardown asserts that interrupts are on.

use crate::arch::interrupts;
use alloc::collections::LinkedList;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::fmt;

use sumi_abi::{
    CHANNEL_QUEUE_MAX, Error, Handle, MSG_MAX_BYTES, MSG_MAX_HANDLES, MsgInfo, SIG_PEER_CLOSED,
    SIG_READABLE, SIG_WRITABLE, SPAWN_MAX_HANDLES, SPAWN_NAMES_MAX, Stamp, rights,
};

use super::Object;
use super::handle::HandleTable;
use super::job::{Job, entry_headroom};
use super::wait::{Notify, OBSERVER_LIST_HEADROOM, ObserverList, WaiterList};
use crate::mm::heap;
use crate::sync::{IrqSpinGuard, IrqSpinLock};

/// The rights each end of a new channel gets. Never `DUPLICATE`: an end has one holder.
pub const END_RIGHTS: u32 = rights::READ | rights::WRITE | rights::WAIT | rights::TRANSFER;

/// The most owners the cycle check walks above the receiving end; a deeper chain is refused.
pub const MAX_OWNER_DEPTH: usize = 64;

/// Serialises every write, read and bootstrap send that moves channel ends, so the cycle
/// check sees a stable chain of owners (see the module docs). Named for what it guards, not to
/// be confused with the `TRANSFER` right.
static OWNER_LOCK: IrqSpinLock<()> = IrqSpinLock::new(());

/// Most rounds [`End::read`] (ktest builds) retries after other readers took its message.
#[cfg(feature = "ktest")]
const READ_ROUNDS_MAX: u32 = 1000;

/// How many times the thread [`OWNER_LOCKS_BY`] names has taken [`OWNER_LOCK`] (ktest builds).
/// Counted for one thread only, so that channel operations of other threads, on other cores,
/// do not show in a test's count.
#[cfg(feature = "ktest")]
static OWNER_LOCKS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// The thread whose [`OWNER_LOCK`]s are counted (0: none).
#[cfg(feature = "ktest")]
static OWNER_LOCKS_BY: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Takes [`OWNER_LOCK`] (and counts it, in ktest builds).
fn lock_owners() -> IrqSpinGuard<'static, ()> {
    #[cfg(feature = "ktest")]
    {
        use core::sync::atomic::Ordering::Relaxed;
        let by = OWNER_LOCKS_BY.load(Relaxed);
        if by != 0 && by == crate::sched::current_id() {
            OWNER_LOCKS.fetch_add(1, Relaxed);
        }
    }
    OWNER_LOCK.lock()
}

/// The headroom of the shared state of a channel (`mm::heap::charging`): the `Core` in its
/// `Arc`, and its two observer lists.
const CORE_HEADROOM: u64 = heap::arc_headroom::<Core>() + 2 * OBSERVER_LIST_HEADROOM;
/// The headroom of each end: the `End` in its `Arc`.
pub const END_HEADROOM: u64 = heap::arc_headroom::<End>();
/// The headroom of a channel with no message queued: its shared state and both ends, which
/// `create` allocates in one scope.
pub const CHANNEL_HEADROOM: u64 = CORE_HEADROOM + 2 * END_HEADROOM;
/// The bytes a channel with no message queued takes of its pages (`heap::block_size`): its
/// shared state, its two observer lists and its two ends; for per-handle bounds.
#[cfg(feature = "ktest")]
pub const CHANNEL_BLOCKS: u64 = heap::arc_block::<Core>()
    + 2 * heap::arc_block::<ObserverList>()
    + 2 * heap::arc_block::<End>();
/// The headroom of a message besides its payload and its handles: its entry in a queue and
/// the `Arc` that shares its payload.
const MESSAGE_HEADROOM: u64 = entry_headroom::<Body>() + PAYLOAD_HEADROOM;
/// The `Vec` of a message's payload in its `Arc`.
const PAYLOAD_HEADROOM: u64 = heap::arc_headroom::<Vec<u8>>();

/// The state both ends of a channel share.
struct Core {
    /// `ids[s]`: the id of end `s` (`handle_info`, invariant H9), from
    /// [`super::new_end_ids`]: never reused for the kernel's life, fixed at creation.
    ids: [u64; 2],
    state: IrqSpinLock<State>,
    /// `waiters[s]`: the threads waiting on end `s`.
    waiters: [WaiterList; 2],
    /// `observers[s]`: the observations of end `s` (shared: an observation keeps its list
    /// alive, not the channel).
    observers: [Arc<ObserverList>; 2],
    /// The job that created the channel: its parts, and its messages, are allocated for it.
    creator: Arc<Job>,
}

struct State {
    /// `queues[s]`: the inbound queue of end `s`, oldest first (written on end `1 - s`).
    queues: [LinkedList<Body>; 2],
    /// Whether end `s` is still open.
    open: [bool; 2],
    /// `owners[s]`: where end `s` is in flight, as (channel, side) of the inbound queue that
    /// holds it, or `None` while a handle table holds it (or it is closed). Set, and cleared by
    /// a read, only under [`OWNER_LOCK`]. Closing end `s` clears it without that lock: the end
    /// is then being dropped from wherever it was, so a cycle walk that stops at it (as at any
    /// end not in flight) misses nothing, since the queue it was in is being freed with
    /// everything in it.
    owners: [Option<Owner>; 2],
}

/// An inbound queue an end is in flight in: that of side `.1` of channel `.0`.
type Owner = (Weak<Core>, usize);

/// One end of a channel. It closes when its last reference is dropped.
pub struct End {
    core: Arc<Core>,
    /// 0 or 1.
    side: usize,
}

impl fmt::Debug for End {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("End")
            .field("side", &self.side)
            .finish_non_exhaustive()
    }
}

/// A message: built by the writer's side for the channel's creator's job, its queue entry
/// included, then queued by [`End::write`], which links the entry without allocating.
pub struct Message {
    /// The message in the queue entry it was allocated with (one element).
    entry: LinkedList<Body>,
    /// The job it is allocated for: the channel's creator.
    job: Arc<Job>,
}

/// A message's contents, in its entry in an inbound queue.
struct Body {
    stamp: Stamp,
    /// The payload. Shared, and never changed, once the message is queued: a reader copies it
    /// out with no lock held while the message is still queued ([`End::peek`]), and knows the
    /// message by it ([`End::take`]).
    bytes: Arc<Vec<u8>>,
    /// The handles it carries; room for `room` was allocated.
    handles: Vec<(Object, u32)>,
    room: usize,
}

impl Message {
    /// A zero-filled message of `len` bytes with room for `nhandles` handles, stamped with
    /// `stamp`, to write on `end`: allocated for the job that created `end`'s channel, in a
    /// charging scope of [`Message::headroom`] taken before anything is allocated, whoever
    /// writes it (spec §7.4). `Invalid` past [`MSG_MAX_BYTES`]
    /// or [`MSG_MAX_HANDLES`]; `NoMemory` if that job has no room, or has been killed.
    pub fn new(end: &End, stamp: Stamp, len: usize, nhandles: usize) -> Result<Self, Error> {
        if len > MSG_MAX_BYTES || nhandles > MSG_MAX_HANDLES {
            return Err(Error::Invalid);
        }
        let job = end.creator();
        heap::charging_live(
            job,
            Message::headroom(len, nhandles),
            Error::NoMemory,
            || Message::build(job, stamp, len, nhandles),
        )?
    }

    /// The headroom of a message of `len` bytes with room for `nhandles` handles: besides
    /// [`MESSAGE_HEADROOM`], its payload buffer and its handle slots.
    pub const fn headroom(len: usize, nhandles: usize) -> u64 {
        MESSAGE_HEADROOM
            + heap::array_headroom::<u8>(len)
            + heap::array_headroom::<(Object, u32)>(nhandles)
    }

    /// A message for the channel `job` is creating, without the limits (the caller keeps to
    /// its own): a bootstrap message.
    fn alloc(job: &Arc<Job>, stamp: Stamp, len: usize, nhandles: usize) -> Result<Self, Error> {
        heap::charging(job, Message::headroom(len, nhandles), || {
            Message::build(job, stamp, len, nhandles)
        })?
    }

    /// Allocates a message for `job`, in its charging scope.
    fn build(job: &Arc<Job>, stamp: Stamp, len: usize, nhandles: usize) -> Result<Self, Error> {
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(len).map_err(|_| Error::NoMemory)?;
        bytes.resize(len, 0);
        let mut handles = Vec::new();
        handles
            .try_reserve_exact(nhandles)
            .map_err(|_| Error::NoMemory)?;
        let mut entry = LinkedList::new();
        entry.push_back(Body {
            stamp,
            bytes: Arc::new(bytes),
            handles,
            room: nhandles,
        });
        Ok(Message {
            entry,
            job: job.clone(),
        })
    }

    /// The payload, to fill in before writing.
    pub fn bytes_mut(&mut self) -> &mut [u8] {
        let body = self.entry.front_mut().expect("a message holds its body");
        Arc::get_mut(&mut body.bytes)
            .expect("channel: a message's payload is shared only once queued")
    }

    /// How many handles it has room for.
    fn room(&self) -> usize {
        self.entry.front().map_or(0, |body| body.room)
    }
}

impl Body {
    /// Whether it carries a channel end.
    fn carries_ends(&self) -> bool {
        self.handles
            .iter()
            .any(|(object, _)| matches!(object, Object::Channel(_)))
    }

    fn info(&self) -> MsgInfo {
        MsgInfo {
            stamp: self.stamp,
            bytes: self.bytes.len() as u32,
            handles: self.handles.len() as u32,
        }
    }
}

/// The message at the head of an end's inbound queue, as [`End::peek`] found it: its payload,
/// which stays readable with no lock held (it never changes), and by which [`End::take`] knows
/// the message.
pub struct Peeked {
    bytes: Arc<Vec<u8>>,
    /// How many handles the message carries.
    handles: usize,
}

impl Peeked {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// How many handles the message carries: what [`End::take`]'s `report` will be given.
    pub fn handles(&self) -> usize {
        self.handles
    }
}

/// A message taken by [`End::take`] (or [`End::read`]). Its handles are already in the
/// reader's table; its bytes stay charged to the channel's creator until this is dropped,
/// which the reader does once it holds no lock. A system call reports the message through `take`'s
/// `report`; kernel readers (in tests) look at it here.
#[cfg_attr(not(feature = "ktest"), allow(dead_code))]
pub struct Received {
    pub info: MsgInfo,
    message: Body,
    /// Room for a bootstrap message's handles, the most any message carries.
    handles: [Handle; SPAWN_MAX_HANDLES],
}

#[cfg(feature = "ktest")]
impl Received {
    pub fn bytes(&self) -> &[u8] {
        &self.message.bytes
    }

    /// The reader's new handles, in the order they were written.
    pub fn handles(&self) -> &[Handle] {
        &self.handles[..self.info.handles as usize]
    }
}

/// Creates a channel, charged to `job`; returns its two ends, each with an id of its own
/// ([`End::id`]). `NoMemory` if the job has no room.
pub fn create(job: &Arc<Job>) -> Result<(Arc<End>, Arc<End>), Error> {
    heap::charging(job, CHANNEL_HEADROOM, || {
        let core = Arc::new(Core {
            ids: super::new_end_ids(),
            state: IrqSpinLock::new(State {
                queues: [LinkedList::new(), LinkedList::new()],
                open: [true, true],
                owners: [None, None],
            }),
            waiters: [WaiterList::new(), WaiterList::new()],
            observers: [ObserverList::new(), ObserverList::new()],
            creator: job.clone(),
        });
        let end = |side| {
            Arc::new(End {
                core: core.clone(),
                side,
            })
        };
        (end(0), end(1))
    })
}

impl End {
    fn peer(&self) -> usize {
        1 - self.side
    }

    /// This end's id (`handle_info`, invariant H9): never another end's, fixed at creation.
    pub fn id(&self) -> u64 {
        self.core.ids[self.side]
    }

    /// The other end's id, recorded at creation: the same whether or not it is still open.
    pub fn peer_id(&self) -> u64 {
        self.core.ids[self.peer()]
    }

    /// The signals this end asserts now (see the module docs).
    pub fn signals(&self) -> u32 {
        signals(&self.core.state.lock(), self.side)
    }

    /// The threads waiting on this end.
    pub fn waiters(&self) -> &WaiterList {
        &self.core.waiters[self.side]
    }

    /// The observations of this end.
    pub fn observers(&self) -> &Arc<ObserverList> {
        &self.core.observers[self.side]
    }

    /// The job that created the channel, which its messages are charged to.
    pub fn creator(&self) -> &Arc<Job> {
        &self.core.creator
    }

    /// What a waiter through a handle holds of this end while it waits: its signals and
    /// waiter list, without keeping the end open.
    pub fn watch(&self) -> EndWatch {
        EndWatch {
            core: self.core.clone(),
            side: self.side,
        }
    }

    /// The peer as [`End::watch`] sees it, for a notify of its observations.
    fn watch_peer(&self) -> EndWatch {
        EndWatch {
            core: self.core.clone(),
            side: self.peer(),
        }
    }

    /// [`End::write_keeping`] for a table no other thread can reach (one that is not behind a
    /// lock): what the cycle check kept is dropped here. Only tests have such tables (ktest
    /// builds); system calls write from a locked table.
    #[cfg(feature = "ktest")]
    pub fn write(
        &self,
        message: Message,
        table: &mut HandleTable,
        handles: &[Handle],
    ) -> Result<(), Error> {
        let mut chain = OwnerChain::new();
        self.write_keeping(message, table, handles, &mut chain)
            .map(Notify::fire)
    }

    /// Queues `message` (made for this end by [`Message::new`]) in the peer's inbound queue,
    /// moving the `handles` from `table` (the writer's, locked by the caller) into it. All or
    /// nothing: on any error nothing is queued, every handle stays in `table` and the message
    /// is dropped (releasing its charge).
    /// Takes [`OWNER_LOCK`] only if a listed handle names a channel end. The channel states
    /// the cycle check walked go into `chain`, which the caller drops after it has released
    /// the table's lock (see the module docs). Returns the wake of the peer's waiters and the
    /// notify of its observations, which the caller fires after releasing the table's lock
    /// (and everything else).
    ///
    /// Errors: `Invalid` for more handles than the message has room for, a handle listed
    /// twice, a handle naming this end, or an end that would come to own itself (see the
    /// module docs); `BadHandle` or `AccessDenied` (no `TRANSFER`) for a listed handle;
    /// `PeerClosed`; `ShouldWait` if the peer's queue is full.
    pub fn write_keeping(
        &self,
        message: Message,
        table: &mut HandleTable,
        handles: &[Handle],
        chain: &mut OwnerChain,
    ) -> Result<Notify, Error> {
        if handles.len() > message.room() {
            return Err(Error::Invalid);
        }
        assert!(
            Arc::ptr_eq(&message.job, self.creator()),
            "channel: a message allocated for another job than the channel's creator"
        );
        let peer = self.peer();
        // `table` is locked by the caller, so what its handles name cannot change from here on.
        let moves_ends = handles.iter().any(|&h| table.names_channel(h));
        let _owners = moves_ends.then(lock_owners);
        let mut walked = false;
        for (i, &h) in handles.iter().enumerate() {
            // A clone; the table keeps the object, so dropping it here tears nothing down.
            let (object, _) = table.get(h, rights::TRANSFER)?;
            if handles[..i].contains(&h) {
                return Err(Error::Invalid);
            }
            if let Object::Channel(end) = &object {
                if core::ptr::eq(&**end, self) {
                    return Err(Error::Invalid);
                }
                // The chain above the receiving queue is the same for every end: walk it once.
                if !walked {
                    owner_chain(&self.core, peer, chain)?;
                    walked = true;
                }
                if chain.holds(end) {
                    return Err(Error::Invalid);
                }
            }
        }
        // The queue entry was allocated with the message, before the channel lock is taken.
        let Message { mut entry, .. } = message;
        let mut state = self.core.state.lock();
        if !state.open[peer] {
            return Err(Error::PeerClosed);
        }
        if state.queues[peer].len() >= CHANNEL_QUEUE_MAX {
            return Err(Error::ShouldWait);
        }
        // Everything is checked, and `table` stays locked: the handles move.
        let message = entry.front_mut().expect("the entry holds the message");
        for &h in handles {
            let moved = table.remove(h).expect("checked above, under the same lock");
            if let Object::Channel(end) = &moved.0 {
                // Another channel's core (this end and its peer were refused above); nesting
                // core locks is allowed under OWNER_LOCK.
                end.core.state.lock().owners[end.side] = Some((Arc::downgrade(&self.core), peer));
            }
            // Within the room reserved by `Message::new`, so this does not allocate.
            message.handles.push(moved);
        }
        state.queues[peer].append(&mut entry);
        drop(state);
        // The peer is readable now: its waiters are woken, and its observations notified, when
        // the caller fires this, past the table's lock.
        Ok(Notify::end(self.watch_peer()))
    }

    /// Looks at the oldest message queued for this end, without taking it: the first step of a
    /// read, which copies the payload out with no lock held before anything changes (see
    /// [`End::take`]). Takes only the channel's lock.
    ///
    /// Errors: `ShouldWait` if nothing is queued and the peer is open, `PeerClosed` if it is
    /// closed; `Invalid`, with the message's info, if it has more than `buf_len` bytes or
    /// `handles_cap` handles.
    pub fn peek(
        &self,
        buf_len: usize,
        handles_cap: usize,
    ) -> Result<Peeked, (Error, Option<MsgInfo>)> {
        let state = self.core.state.lock();
        let Some(message) = state.queues[self.side].front() else {
            let empty = if state.open[self.peer()] {
                Error::ShouldWait
            } else {
                Error::PeerClosed
            };
            return Err((empty, None));
        };
        let info = message.info();
        if message.bytes.len() > buf_len || message.handles.len() > handles_cap {
            return Err((Error::Invalid, Some(info)));
        }
        Ok(Peeked {
            bytes: message.bytes.clone(),
            handles: message.handles.len(),
        })
    }

    /// Takes the message `peeked` found, if it is still the oldest queued for this end: puts
    /// its handles into `table` (the reader's, locked by the caller), then calls `report` with
    /// its info and the new handles, and only if that succeeds takes it off the queue. This is
    /// the commit point of a read: `report` writes the small results to the reader's memory
    /// under these locks (`channel_read`). All or nothing: if a handle does not fit (`NoMemory`)
    /// or `report` fails (its error), the handles come out of `table` again and the message
    /// stays at the head of its queue, holding its handles all along (the table only ever got
    /// clones), so nobody, not even a waiter, sees it gone meanwhile. `table` keeps any room it
    /// grew to (a table never shrinks; see `handle`).
    ///
    /// With the message, returns the wake of the peer's waiters and the notify of its
    /// observations (writable again, if the queue was full), which the caller fires after
    /// releasing the table's lock.
    ///
    /// `Ok(None)` if `peeked` is no longer at the head: another thread of the reader's process
    /// took it meanwhile (only a read takes a message off the queue, and `peeked` keeps its
    /// payload, by which the message is known, alive). The caller peeks again.
    pub fn take(
        &self,
        table: &mut HandleTable,
        peeked: &Peeked,
        report: impl FnOnce(&MsgInfo, &[Handle]) -> Result<(), Error>,
    ) -> Result<Option<(Received, Notify)>, Error> {
        // [`OWNER_LOCK`] only if the message at the head carries channel ends. It comes before
        // core locks, so: look; if it is needed, let go, take it and look again (the head may
        // have changed meanwhile). At most twice round.
        let mut owners = None;
        let mut state = loop {
            let state = self.core.state.lock();
            let carries_ends = state.queues[self.side]
                .front()
                .is_some_and(Body::carries_ends);
            if owners.is_some() || !carries_ends {
                break state;
            }
            drop(state);
            owners = Some(lock_owners());
        };
        let Some(message) = state.queues[self.side].front() else {
            return Ok(None);
        };
        if !Arc::ptr_eq(&message.bytes, &peeked.bytes) {
            return Ok(None);
        }
        // The message `peek` checked the sizes of.
        let info = message.info();
        let n = message.handles.len();
        let mut handles = [Handle(0); SPAWN_MAX_HANDLES];
        // Takes back what went in. These are clones of objects the message still holds, so
        // dropping them tears nothing down.
        let take_back = |table: &mut HandleTable, inserted: &[Handle]| {
            for &h in inserted {
                let _ = table.remove(h);
            }
        };
        for (i, (object, rights)) in message.handles.iter().enumerate() {
            match table.insert(object.clone(), *rights) {
                Ok(h) => handles[i] = h,
                Err(e) => {
                    take_back(table, &handles[..i]);
                    return Err(e);
                }
            }
        }
        if let Err(e) = report(&info, &handles[..n]) {
            take_back(table, &handles[..n]);
            return Err(e);
        }
        let was_full = state.queues[self.side].len() >= CHANNEL_QUEUE_MAX;
        let mut message = state.queues[self.side]
            .pop_front()
            .expect("the queue held this message above");
        drop(state);
        let notify = if was_full {
            // The peer is writable again: woken and notified when the caller fires this.
            Notify::end(self.watch_peer())
        } else {
            Notify::none()
        };
        // `table` (locked by the caller) holds clones of every handle now, so these drops tear
        // nothing down. The channel ends among them are no longer in flight; `owners` is held
        // if there are any.
        for (object, _) in message.handles.drain(..) {
            if let Object::Channel(end) = object {
                end.core.state.lock().owners[end.side] = None;
            }
        }
        drop(owners);
        Ok(Some((
            Received {
                info,
                message,
                handles,
            },
            notify,
        )))
    }

    /// Takes the oldest message queued for this end, putting its handles into `table` (the
    /// reader's, locked by the caller): [`End::peek`], then [`End::take`] with nothing to
    /// report, for readers in the kernel (ktest builds; system calls read in steps, see
    /// `channel_read`). All or nothing, with the errors of both.
    #[cfg(feature = "ktest")]
    pub fn read(
        &self,
        table: &mut HandleTable,
        buf_len: usize,
        handles_cap: usize,
    ) -> Result<Received, (Error, Option<MsgInfo>)> {
        // Round again only if another thread took the message peeked at: each round is a
        // message read. Tests have no reader racing this one for long, so a thousand lost
        // rounds mean a bug.
        for _ in 0..READ_ROUNDS_MAX {
            let peeked = self.peek(buf_len, handles_cap)?;
            match self.take(table, &peeked, |_, _| Ok(())) {
                Ok(Some((received, notify))) => {
                    notify.fire();
                    return Ok(received);
                }
                Ok(None) => continue,
                Err(e) => return Err((e, None)),
            }
        }
        panic!("channel: End::read lost {READ_ROUNDS_MAX} rounds to other readers");
    }

    /// Marks this end closed and takes its inbound queue: once it is closed, nobody can read
    /// it. What it wrote stays with its peer, whose waiters are woken and observations
    /// notified (peer closed). Its own waiters are woken too: only waiters that watch it
    /// without holding it can be on its list now (`wait_one` waiters through
    /// `wait::wait_handle`), and they find it closed (`BadHandle`). Its own observations were
    /// all cancelled when the handles they were made through left their tables.
    fn close(&self) -> LinkedList<Body> {
        let mut state = self.core.state.lock();
        let was_open = core::mem::replace(&mut state.open[self.side], false);
        state.owners[self.side] = None;
        let queue = core::mem::take(&mut state.queues[self.side]);
        drop(state);
        if was_open {
            self.core.waiters[self.peer()].wake_all();
            self.watch_peer().notify();
            self.core.waiters[self.side].wake_all();
        }
        queue
    }
}

impl Drop for End {
    /// Closing an end tears down what is queued for it, other processes' ends and memory
    /// objects included, whose teardown needs interrupts on; so an end is never closed under a
    /// spinning lock. Asserted (a real `assert!`: the kernel is built without debug
    /// assertions).
    fn drop(&mut self) {
        assert!(
            interrupts::are_enabled(),
            "channel: end closed with interrupts off"
        );
        teardown(self.close());
    }
}

/// The bootstrap channel of a new process: a channel whose reading end the process gets as
/// `Handle(1)`, with one message queued for it. It is built, and everything charged, before
/// the process starts ([`Bootstrap::new`]); the handles go in only when nothing can fail any
/// more ([`Bootstrap::send`]). The writing end is closed then, so the message is the only one
/// the process will ever read from it.
pub struct Bootstrap {
    reader: Arc<End>,
    /// Never written through: held only so that it closes when the bootstrap is dropped.
    _writer: Arc<End>,
    /// Queued in a list entry of its own, allocated in advance.
    entry: LinkedList<Body>,
    /// Where the start-up bytes begin in the message: after the names.
    names_len: usize,
}

impl Bootstrap {
    /// A channel charged to `job` and a message for it stamped `stamp`, holding `names` and
    /// then `startup_len` zero bytes for the start-up message ([`Bootstrap::startup_mut`]
    /// fills them in), with room for `nhandles` handles, all charged to `job`: one allocation
    /// of the whole message, never a copy on a kernel stack. A bootstrap message may carry up
    /// to [`SPAWN_MAX_HANDLES`] handles, [`SPAWN_NAMES_MAX`] bytes of names and
    /// [`MSG_MAX_BYTES`] bytes in all (`Invalid` past them). `NoMemory` if the job has no
    /// room; nothing stays charged then.
    pub fn new(
        job: &Arc<Job>,
        stamp: Stamp,
        names: &[u8],
        startup_len: usize,
        nhandles: usize,
    ) -> Result<Bootstrap, Error> {
        let len = names.len().checked_add(startup_len).ok_or(Error::Invalid)?;
        if nhandles > SPAWN_MAX_HANDLES || names.len() > SPAWN_NAMES_MAX || len > MSG_MAX_BYTES {
            return Err(Error::Invalid);
        }
        let mut message = Message::alloc(job, stamp, len, nhandles)?;
        message.bytes_mut()[..names.len()].copy_from_slice(names);
        let (reader, writer) = create(job)?;
        Ok(Bootstrap {
            reader,
            _writer: writer,
            entry: message.entry,
            names_len: names.len(),
        })
    }

    /// The start-up bytes of the message, after the names: zero until filled in, here, before
    /// [`Bootstrap::send`].
    pub fn startup_mut(&mut self) -> &mut [u8] {
        let body = self.entry.front_mut().expect("the entry holds the message");
        let bytes = Arc::get_mut(&mut body.bytes)
            .expect("channel: a bootstrap's payload is shared only once queued");
        &mut bytes[self.names_len..]
    }

    /// The end the new process reads its bootstrap from.
    pub fn reader(&self) -> Arc<End> {
        self.reader.clone()
    }

    /// Queues the message for the reader with `handles` in it, in order, and closes the
    /// writing end. Allocates nothing and cannot fail. The handles must fit the room
    /// [`Bootstrap::new`] made; channel ends among them are in flight in the reader's queue
    /// from now on. The reader is a new end nothing else holds, so no end can come to own
    /// itself here.
    pub fn send(mut self, handles: impl IntoIterator<Item = (Object, u32)>) {
        let reader = &self.reader;
        {
            let _owners = lock_owners();
            let message = self.entry.front_mut().expect("the entry holds the message");
            for (object, rights) in handles {
                assert!(
                    message.handles.len() < message.room,
                    "channel: more bootstrap handles than room"
                );
                if let Object::Channel(end) = &object {
                    end.core.state.lock().owners[end.side] =
                        Some((Arc::downgrade(&reader.core), reader.side));
                }
                message.handles.push((object, rights));
            }
            let mut state = reader.core.state.lock();
            state.queues[reader.side].append(&mut self.entry);
        }
        // `self` drops here: the writer closes (the reader sees its peer closed once it has
        // read the message), and the reader's other holder, the process's table, stays.
    }
}

/// The signals end `side` asserts, from its channel's state.
fn signals(state: &State, side: usize) -> u32 {
    let peer = 1 - side;
    let mut signals = 0;
    if !state.queues[side].is_empty() {
        signals |= SIG_READABLE;
    }
    if !state.open[peer] {
        signals |= SIG_PEER_CLOSED;
    } else if state.queues[peer].len() < CHANNEL_QUEUE_MAX {
        signals |= SIG_WRITABLE;
    }
    signals
}

/// A channel end as a waiter through a handle sees it for the length of a wait ([`End::watch`]): it
/// keeps the channel's shared state, and so the end's waiter list, alive, but not the end,
/// which still closes when its last holder lets go. The state is charged to the channel's
/// creator for as long as it lives.
pub struct EndWatch {
    core: Arc<Core>,
    side: usize,
}

impl EndWatch {
    /// The signals the end asserts, or `None` once it is closed.
    pub fn signals(&self) -> Option<u32> {
        let state = self.core.state.lock();
        state.open[self.side].then(|| signals(&state, self.side))
    }

    /// The threads waiting on the end.
    pub fn waiters(&self) -> &WaiterList {
        &self.core.waiters[self.side]
    }

    /// Posts the end's observations for the signals it asserts now: read under the observer
    /// list's lock, so a signal withdrawn since the change that called for this notify (a
    /// read that emptied the queue a write filled) is not posted, and a packet's `data[1]` is
    /// what the end asserts when it is posted (spec §5.3). Nothing once the end is closed (its
    /// observations were cancelled with its handles). Call holding no spinning lock (see
    /// [`ObserverList::notify_unlocked_with`]). The channel's lock is taken under the observer
    /// list's (see the module's "Locks").
    pub fn notify(&self) {
        self.core.observers[self.side].notify_unlocked_with(|| self.signals().unwrap_or(0));
    }
}

/// The inbound queues a write's cycle check walked (see [`owner_chain`]): it holds their
/// channels' shared states, one of which may turn out to be the last reference to its state
/// (its ends closing on another core meanwhile). Dropped by the writer once it holds no
/// spinning lock (see [`End::write_keeping`]).
pub struct OwnerChain {
    /// The queues, from the receiving one up; `None` past the end of the chain.
    links: [Option<(Arc<Core>, usize)>; MAX_OWNER_DEPTH + 1],
    /// The owner past [`MAX_OWNER_DEPTH`], if the chain is that long (kept, not dropped, too).
    beyond: Option<(Arc<Core>, usize)>,
}

impl OwnerChain {
    pub const fn new() -> OwnerChain {
        OwnerChain {
            links: [const { None }; MAX_OWNER_DEPTH + 1],
            beyond: None,
        }
    }

    /// Whether `end`'s inbound queue is on the chain: putting `end` into the first queue would
    /// make it own itself.
    fn holds(&self, end: &End) -> bool {
        self.links
            .iter()
            .flatten()
            .any(|(core, side)| Arc::ptr_eq(core, &end.core) && *side == end.side)
    }
}

impl Default for OwnerChain {
    fn default() -> OwnerChain {
        OwnerChain::new()
    }
}

/// Fills `chain` with inbound queue `side` of `core` and the chain of its owners: the queue
/// that queue's end is in flight in, the queue that one's end is in flight in, and so on. An
/// end put into the first queue would own itself if its own queue is on the chain. Walks at
/// most [`MAX_OWNER_DEPTH`] owners; a longer chain is `Invalid`. Call under [`OWNER_LOCK`],
/// with no core lock held; every shared state it upgrades stays in `chain`.
fn owner_chain(core: &Arc<Core>, side: usize, chain: &mut OwnerChain) -> Result<(), Error> {
    let mut next = Some((core.clone(), side));
    for link in &mut chain.links {
        let Some(at) = next.take() else {
            return Ok(());
        };
        let owner = at.0.state.lock().owners[at.1].clone();
        // An owner that is gone is being torn down, and its queue with it: the chain ends.
        next = owner.and_then(|(core, side)| Some((core.upgrade()?, side)));
        *link = Some(at);
    }
    match next {
        None => Ok(()),
        Some(beyond) => {
            chain.beyond = Some(beyond);
            Err(Error::Invalid)
        }
    }
}

/// Frees `pending` and everything queued behind the channel ends in it, iteratively: an end
/// whose last reference is in a message is opened up here (its queues join `pending`) before
/// it is dropped, so its own `drop` finds nothing left to free and never recurses.
fn teardown(mut pending: LinkedList<Body>) {
    while let Some(mut message) = pending.pop_front() {
        for (object, _) in message.handles.drain(..) {
            if let Object::Channel(end) = object
                && let Some(end) = Arc::into_inner(end)
            {
                pending.append(&mut end.close());
            }
        }
    }
}

#[cfg(feature = "ktest")]
mod tests {
    use alloc::vec::Vec;

    use core::sync::atomic::Ordering;

    use sumi_abi::{CHANNEL_QUEUE_MAX, JobLimits, MSG_MAX_BYTES, MSG_MAX_HANDLES, PACKET_SIGNAL};

    use super::*;
    use crate::arch::{percpu, smp};
    use crate::ktest::ktest;
    use crate::object::job::{ChargeKind, KERNEL_BYTES_MIN};
    use crate::object::port::Port;
    use crate::object::wait::observe;
    use crate::object::wait::tests::{FIRE_HOLD_BY, FIRE_IN_WINDOW, FIRE_RELEASE, hold, process};
    use crate::sched::ExitStatus;
    use crate::time;
    use crate::user::identity::Identity;

    const SECOND: u64 = 1_000_000_000;

    const LOG: u32 = rights::WRITE | rights::TRANSFER;

    fn job() -> crate::object::job::LiveJob {
        Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).expect("room for a job")
    }

    /// A table charged to `job` that already has room for 64 handles, so its growth (which
    /// it keeps, by design) does not show in the job's usage later (ruling R13).
    fn warm_table(job: &Arc<Job>) -> HandleTable {
        let mut t = HandleTable::new(job);
        let hs: Vec<Handle> = (0..64)
            .map(|_| t.insert(Object::DebugLog, LOG).unwrap())
            .collect();
        for h in hs {
            t.remove(h).unwrap();
        }
        t
    }

    fn stamp() -> Stamp {
        Identity::ROOT.stamp(1, 1)
    }

    /// A message to write on `end` holding `bytes`, with room for `nhandles` handles.
    fn message(end: &End, bytes: &[u8], nhandles: usize) -> Message {
        let mut m = Message::new(end, stamp(), bytes.len(), nhandles).expect("room");
        m.bytes_mut().copy_from_slice(bytes);
        m
    }

    /// Writes `bytes` and `handles` (with room for `nhandles`) on the end `h` names in `t`.
    fn send(
        t: &mut HandleTable,
        h: Handle,
        bytes: &[u8],
        nhandles: usize,
        handles: &[Handle],
    ) -> Result<(), Error> {
        let e = end(t, h);
        e.write(message(&e, bytes, nhandles), t, handles)
    }

    /// The channel end `h` names in `t`.
    fn end(t: &HandleTable, h: Handle) -> Arc<End> {
        match t.get(h, 0).expect("a handle").0 {
            Object::Channel(end) => end,
            other => panic!("not a channel: {other:?}"),
        }
    }

    /// Puts both ends of a new channel of `job` into `t`.
    fn channel(job: &Arc<Job>, t: &mut HandleTable) -> (Handle, Handle) {
        let (a, b) = create(job).expect("room for a channel");
        let ha = t.insert(Object::Channel(a), END_RIGHTS).unwrap();
        let hb = t.insert(Object::Channel(b), END_RIGHTS).unwrap();
        (ha, hb)
    }

    fn read_all(end: &End, t: &mut HandleTable) -> Result<Received, Error> {
        end.read(t, MSG_MAX_BYTES, MSG_MAX_HANDLES)
            .map_err(|(e, _)| e)
    }

    ktest!(stamp_carries_the_app, {
        // A, a new app below the root; B, a job inside A's app. A process in B is stamped
        // with A's id as its app, and with its own pid.
        let a = Job::new_child(&Job::root(), JobLimits::UNLIMITED, true).expect("room for a job");
        let b = Job::new_child(&a, JobLimits::UNLIMITED, false).expect("room for a job");
        let (ours, theirs) = create(&Job::root()).expect("room for a channel");
        let (id, pid) = crate::user::tests::spawn_chan_send(&b, theirs);
        assert_eq!(
            crate::sched::join(id),
            ExitStatus::Exited(0),
            "the write's result"
        );
        let mut table = HandleTable::new(&Job::root());
        let got = ours.read(&mut table, 0, 0).expect("a message");
        let stamp = got.info.stamp;
        assert_eq!((stamp.pid, stamp.app), (pid, a.id()));
        assert_ne!(a.id(), Job::root().app());
        // The kernel's own messages carry app 0, as they carry pid 0.
        let kernel = Identity::ROOT.stamp(0, 0);
        assert_eq!((kernel.pid, kernel.app), (0, 0));
    });

    ktest!(channel_end_ids_pair_up, {
        // `handle_info` (invariant H9): each end its own non-zero id and the other's as its
        // peer; another channel's ends have others; `describe` tells the same; the peer is kept
        // after the other end closes.
        let job = job();
        let (a, b) = create(&job).expect("room for a channel");
        let (c, d) = create(&job).expect("room for a channel");
        assert!(a.id() != 0 && b.id() != 0 && a.id() != b.id());
        assert_eq!((a.peer_id(), b.peer_id()), (b.id(), a.id()));
        for id in [c.id(), d.id()] {
            assert!(id != a.id() && id != b.id());
        }
        assert_eq!(
            Object::Channel(a.clone()).describe(),
            (sumi_abi::HANDLE_KIND_CHANNEL, a.id(), b.id())
        );
        let (a_id, b_id) = (a.id(), b.id());
        drop(b);
        assert_eq!((a.id(), a.peer_id()), (a_id, b_id));
        drop((a, c, d));
    });

    ktest!(round_trip_moves_handles, {
        let job = job();
        let mut t = warm_table(&job);
        let (ha, hb) = channel(&job, &mut t);
        let log = t.insert(Object::DebugLog, LOG).unwrap();
        send(&mut t, ha, b"hi", 1, &[log]).unwrap();
        assert_eq!(t.get(log, 0).err(), Some(Error::BadHandle));
        let got = read_all(&end(&t, hb), &mut t).unwrap();
        assert_eq!((got.info.bytes, got.info.handles), (2, 1));
        assert_eq!(got.bytes(), b"hi");
        assert_eq!(got.info.stamp, stamp());
        let (object, rights) = t.get(got.handles()[0], 0).unwrap();
        assert!(matches!(object, Object::DebugLog));
        assert_eq!(rights, LOG);
    });

    ktest!(failed_write_is_atomic, {
        // Drives the kernel channel API on a pre-grown table (ruling R13).
        let job = job();
        let mut t = warm_table(&job);
        let (ha, hb) = channel(&job, &mut t);
        let a = end(&t, ha);
        let valid = t.insert(Object::DebugLog, LOG).unwrap();
        let stale = t.insert(Object::DebugLog, LOG).unwrap();
        t.remove(stale).unwrap();
        let no_transfer = t.insert(Object::DebugLog, rights::WRITE).unwrap();
        let before = job.usage();
        let unchanged = |t: &HandleTable, job: &Arc<Job>, usage: JobLimits| {
            assert!(t.get(valid, LOG).is_ok(), "the valid handle stays");
            assert!(t.get(no_transfer, rights::WRITE).is_ok());
            assert_eq!(job.usage(), usage);
        };
        // A valid handle and a stale one.
        assert_eq!(
            a.write(message(&a, b"x", 2), &mut t, &[valid, stale]),
            Err(Error::BadHandle)
        );
        unchanged(&t, &job, before);
        // A handle without TRANSFER.
        assert_eq!(
            a.write(message(&a, b"x", 2), &mut t, &[valid, no_transfer]),
            Err(Error::AccessDenied)
        );
        unchanged(&t, &job, before);
        // The end itself, and a handle listed twice.
        assert_eq!(
            a.write(message(&a, b"x", 2), &mut t, &[valid, ha]),
            Err(Error::Invalid)
        );
        assert!(t.get(ha, 0).is_ok());
        assert_eq!(
            a.write(message(&a, b"x", 2), &mut t, &[valid, valid]),
            Err(Error::Invalid)
        );
        unchanged(&t, &job, before);
        // More handles than the message has room for, and the limits.
        assert_eq!(
            a.write(message(&a, b"x", 1), &mut t, &[valid, valid]),
            Err(Error::Invalid)
        );
        assert_eq!(
            Message::new(&a, stamp(), MSG_MAX_BYTES + 1, 0).err(),
            Some(Error::Invalid)
        );
        assert_eq!(
            Message::new(&a, stamp(), 0, MSG_MAX_HANDLES + 1).err(),
            Some(Error::Invalid)
        );
        unchanged(&t, &job, before);
        // No room for the message in the job that created the channel (its cap filled once
        // the channel is made).
        let tight = Job::new_child(
            &job,
            JobLimits {
                kernel_bytes: KERNEL_BYTES_MIN,
                ..JobLimits::UNLIMITED
            },
            false,
        )
        .unwrap();
        let tight_ends = create(&tight).expect("room for the channel");
        assert_eq!(
            tight.usage().kernel_bytes,
            heap::held(&tight),
            "`create` charges other than the pages it holds"
        );
        let rest = KERNEL_BYTES_MIN - tight.usage().kernel_bytes;
        let _fill = Job::charge(&tight, ChargeKind::KernelBytes, rest).unwrap();
        let before = job.usage();
        assert_eq!(
            Message::new(&tight_ends.0, stamp(), 1, 0).err(),
            Some(Error::NoMemory)
        );
        unchanged(&t, &job, before);
        // A full queue.
        for _ in 0..CHANNEL_QUEUE_MAX {
            a.write(message(&a, b"q", 0), &mut t, &[]).unwrap();
        }
        let full = job.usage();
        assert_eq!(
            a.write(message(&a, b"x", 1), &mut t, &[valid]),
            Err(Error::ShouldWait)
        );
        unchanged(&t, &job, full);
        // The peer closed (which also frees what it had not read).
        let closed = t.remove(hb).unwrap();
        drop(closed);
        assert!(job.usage().kernel_bytes <= before.kernel_bytes);
        let closed = job.usage();
        assert_eq!(
            a.write(message(&a, b"x", 1), &mut t, &[valid]),
            Err(Error::PeerClosed)
        );
        unchanged(&t, &job, closed);
        drop((tight_ends, tight));
    });

    ktest!(channel_cycles_do_not_leak, {
        // Drives the kernel channel API on a pre-grown table (ruling R13).
        let job = job();
        let mut t = warm_table(&job);
        let before = job.usage();
        let close = |t: &mut HandleTable, h: Handle| drop(t.remove(h).unwrap());
        // b written on a lands in b's own inbound queue: refused, and b stays.
        let (ha, hb) = channel(&job, &mut t);
        assert_eq!(send(&mut t, ha, b"", 1, &[hb]), Err(Error::Invalid));
        // An end written on itself: refused.
        assert_eq!(send(&mut t, ha, b"", 1, &[ha]), Err(Error::Invalid));
        assert!(t.get(ha, 0).is_ok() && t.get(hb, 0).is_ok());
        // Across channels: d into b's queue (written on a), then b into d's queue (written on
        // c) would make b and d hold each other.
        let (hc, hd) = channel(&job, &mut t);
        send(&mut t, ha, b"", 1, &[hd]).unwrap();
        let usage = job.usage();
        assert_eq!(send(&mut t, hc, b"", 1, &[hb]), Err(Error::Invalid));
        assert!(t.get(hb, 0).is_ok(), "b stays with the writer");
        assert_eq!(job.usage(), usage);
        // The legitimate nesting (d inside b's queue) is freed once a and b close.
        close(&mut t, ha);
        // Page-granular: what a frees may share pages with what is still alive.
        assert!(job.usage().kernel_bytes <= usage.kernel_bytes);
        close(&mut t, hb);
        close(&mut t, hc);
        assert_eq!(job.usage().kernel_bytes, before.kernel_bytes);
        assert_eq!(job.usage(), before);
    });

    ktest!(cycle_check_walks_and_is_bounded, {
        let job = job();
        let mut t = warm_table(&job);
        // A chain two deep: q sits in v's queue (written on u); writing v on p would put v in
        // q's queue, so q and v would hold each other.
        let (p, q) = channel(&job, &mut t);
        let (u, v) = channel(&job, &mut t);
        send(&mut t, u, b"", 1, &[q]).unwrap();
        assert_eq!(send(&mut t, p, b"", 1, &[v]), Err(Error::Invalid));
        assert!(t.get(v, 0).is_ok());
        // A chain 70 deep: the receiving end of the first channel sits inside the receiving
        // end of the second, and so on. Writing an end on the first channel would need a
        // walk past MAX_OWNER_DEPTH: refused, though plain bytes still go through.
        let (first_w, first_r) = channel(&job, &mut t);
        let mut r = first_r;
        for _ in 0..70 {
            let (nw, nr) = channel(&job, &mut t);
            send(&mut t, nw, b"", 1, &[r]).unwrap();
            drop(t.remove(nw).unwrap());
            r = nr;
        }
        let (x, _) = channel(&job, &mut t);
        assert_eq!(send(&mut t, first_w, b"", 1, &[x]), Err(Error::Invalid));
        assert!(t.get(x, 0).is_ok());
        assert_eq!(send(&mut t, first_w, b"ok", 0, &[]), Ok(()));
    });

    ktest!(write_then_close_is_delivered, {
        let job = job();
        let mut t = warm_table(&job);
        let before = job.usage();
        let (ha, hb) = channel(&job, &mut t);
        let log = t.insert(Object::DebugLog, LOG).unwrap();
        send(&mut t, ha, b"last words", 1, &[log]).unwrap();
        drop(t.remove(ha).unwrap());
        let b = end(&t, hb);
        let got = read_all(&b, &mut t).unwrap();
        assert_eq!(got.bytes(), b"last words");
        assert_eq!(got.info.handles, 1);
        let received = got.handles()[0];
        let (object, rights) = t.get(received, 0).unwrap();
        assert!(matches!(object, Object::DebugLog));
        assert_eq!(rights, LOG);
        drop(got);
        assert_eq!(read_all(&b, &mut t).err(), Some(Error::PeerClosed));
        drop(b);
        drop(t.remove(hb).unwrap());
        drop(t.remove(received).unwrap());
        assert_eq!(job.usage(), before);
    });

    ktest!(deep_nesting_drops_without_recursion, {
        // Each channel carries both ends of the one before it, 5000 deep. Dropping that
        // recursively would overflow the kernel stack; teardown must be iterative.
        let job = job();
        let mut t = warm_table(&job);
        let before = job.usage();
        let (mut ha, mut hb) = channel(&job, &mut t);
        for _ in 0..5000 {
            let (na, nb) = channel(&job, &mut t);
            send(&mut t, na, b"", 2, &[ha, hb]).unwrap();
            (ha, hb) = (na, nb);
        }
        let closed = [t.remove(ha).unwrap(), t.remove(hb).unwrap()];
        drop(closed);
        assert_eq!(job.usage(), before);
    });

    ktest!(read_is_all_or_nothing, {
        let job = job();
        let mut t = warm_table(&job);
        let (ha, hb) = channel(&job, &mut t);
        let (a, b) = (end(&t, ha), end(&t, hb));
        let log = t.insert(Object::DebugLog, LOG).unwrap();
        let (hc, hd) = channel(&job, &mut t);
        a.write(message(&a, b"0123456789", 2), &mut t, &[log, hc])
            .unwrap();
        // Too small: Invalid with the sizes; the message stays.
        let Err((Error::Invalid, Some(info))) = b.peek(9, 2) else {
            panic!("a 9-byte buffer took a 10-byte message");
        };
        assert_eq!((info.bytes, info.handles, info.stamp), (10, 2, stamp()));
        let Err((Error::Invalid, Some(_))) = b.peek(10, 1) else {
            panic!("room for one handle took two");
        };
        let peeked = b.peek(10, 2).unwrap_or_else(|_| panic!("the message fits"));
        assert_eq!(peeked.bytes(), b"0123456789");
        // A table with no room at all: its job's cap filled (made before the usage is taken: a
        // job is charged too).
        let tight = Job::new_child(
            &job,
            JobLimits {
                kernel_bytes: KERNEL_BYTES_MIN,
                ..JobLimits::UNLIMITED
            },
            false,
        )
        .unwrap();
        let fill = Job::charge(&tight, ChargeKind::KernelBytes, KERNEL_BYTES_MIN).unwrap();
        let mut full = HandleTable::new(&tight);
        // The report fails (the reader's memory faulted): its error; the handles that went in
        // come out again, the message stays first, still readable, and nothing changed in the
        // job's usage.
        let usage = job.usage();
        let mut seen = [Handle(0); 2];
        let failed = b.take(&mut t, &peeked, |info, handles| {
            assert_eq!((info.bytes, info.handles), (10, 2));
            seen.copy_from_slice(handles);
            Err(Error::Fault)
        });
        assert_eq!(failed.err(), Some(Error::Fault));
        for h in seen {
            assert_eq!(
                t.get(h, 0).err(),
                Some(Error::BadHandle),
                "{h:?} was taken back"
            );
        }
        assert_eq!(b.signals() & SIG_READABLE, SIG_READABLE);
        assert_eq!(job.usage(), usage);
        // The reader's table cannot take the handles: NoMemory, nothing inserted, and it
        // stays.
        let no_room = b.take(&mut full, &peeked, |_, _| panic!("nothing to report"));
        assert_eq!(no_room.err(), Some(Error::NoMemory));
        assert_eq!(job.usage(), usage);
        drop((full, fill));
        // Taken by someone else meanwhile: `None`, and nothing changes.
        let got = read_all(&b, &mut t).unwrap();
        assert_eq!(got.bytes(), b"0123456789");
        assert!(t.get(got.handles()[0], rights::WRITE).is_ok());
        let usage = job.usage();
        let stale = b.take(&mut t, &peeked, |_, _| panic!("nothing to report"));
        assert!(matches!(stale, Ok(None)));
        assert_eq!(job.usage(), usage);
        // The end that travelled works where it landed.
        let c = end(&t, got.handles()[1]);
        c.write(message(&c, b"hi", 0), &mut t, &[]).unwrap();
        assert_eq!(read_all(&end(&t, hd), &mut t).unwrap().bytes(), b"hi");
        let Err((Error::ShouldWait, None)) = b.peek(10, 1) else {
            panic!("read from an empty queue");
        };
    });

    ktest!(owner_lock_only_with_ends, {
        use core::sync::atomic::Ordering;
        let job = job();
        let mut t = warm_table(&job);
        let (ha, hb) = channel(&job, &mut t);
        let (a, b) = (end(&t, ha), end(&t, hb));
        let log = t.insert(Object::DebugLog, LOG).unwrap();
        // Counts this thread's only: channel operations on other cores do not show.
        OWNER_LOCKS_BY.store(crate::sched::current_id(), Ordering::SeqCst);
        let before = OWNER_LOCKS.load(Ordering::SeqCst);
        // Plain messages, and messages carrying no channel end, move no end: no owner lock.
        for _ in 0..100 {
            a.write(message(&a, b"plain", 0), &mut t, &[]).unwrap();
            assert_eq!(read_all(&b, &mut t).unwrap().bytes(), b"plain");
        }
        a.write(message(&a, b"log", 1), &mut t, &[log]).unwrap();
        assert_eq!(read_all(&b, &mut t).unwrap().info.handles, 1);
        assert_eq!(OWNER_LOCKS.load(Ordering::SeqCst) - before, 0);
        // A message carrying an end takes it, on the write and on the read.
        let (hc, _hd) = channel(&job, &mut t);
        a.write(message(&a, b"", 1), &mut t, &[hc]).unwrap();
        let got = read_all(&b, &mut t).unwrap();
        assert_eq!(got.info.handles, 1);
        let taken = OWNER_LOCKS.load(Ordering::SeqCst) - before;
        OWNER_LOCKS_BY.store(0, Ordering::SeqCst);
        assert!(taken >= 2, "the owner lock was taken {taken} times");
    });

    ktest!(message_is_charged_until_read, {
        // The writer's table is another job's: the message is charged to the channel's
        // creator all the same (spec §7.4).
        let (creator, writer) = (job(), job());
        let mut t = warm_table(&writer);
        let (a, b) = create(&creator).expect("room for a channel");
        let (before, writer_before) = (creator.usage(), writer.usage());
        b.write(message(&b, &[7; 1000], 0), &mut t, &[]).unwrap();
        let queued = creator.usage().kernel_bytes - before.kernel_bytes;
        assert!(queued >= 1000, "{queued}");
        assert_eq!(writer.usage(), writer_before, "the writer pays nothing");
        let got = read_all(&a, &mut t).unwrap();
        // Charged until the reader is done with the bytes: their page (a 1 KiB object, a
        // class the channel's own objects do not use) stays the creator's.
        assert!(creator.usage().kernel_bytes >= before.kernel_bytes + heap::PAGE_BYTES);
        assert_eq!(creator.usage().kernel_bytes, heap::held(&creator));
        drop(got);
        assert_eq!(creator.usage(), before);
        assert_eq!(writer.usage(), writer_before);
    });

    ktest!(charges_cover_the_heap_taken, {
        // A job filled to its kernel-bytes cap with messages whose sizes the heap rounds up
        // (to a 256-byte or 1 KiB object, a 4 KiB or 8 KiB block) holds no more heap than it is
        // charged: a job within its cap cannot take more of the shared heap than it pays for.
        const CAP: u64 = 1 << 20;
        // Partly used slab pages, and the other cores' allocations meanwhile.
        const SLACK: usize = 64 << 10;
        let capped = Job::new_child(
            &Job::root(),
            JobLimits {
                kernel_bytes: CAP,
                ..JobLimits::UNLIMITED
            },
            false,
        )
        .expect("room for a job");
        let (a, _b) = create(&capped).expect("room for a channel");
        let mut held: Vec<Message> = Vec::with_capacity(4096);
        let (charged_before, free_before) = (capped.usage().kernel_bytes, heap::free_bytes());
        for len in [2049, 4097, 129, 600].into_iter().cycle() {
            match Message::new(&a, stamp(), len, 0) {
                Ok(m) => held.push(m),
                Err(e) => {
                    assert_eq!(e, Error::NoMemory);
                    break;
                }
            }
            assert!(held.len() < held.capacity(), "the cap was never reached");
        }
        let charged = (capped.usage().kernel_bytes - charged_before) as usize;
        let taken = free_before.saturating_sub(heap::free_bytes());
        crate::klog::kinfo!(tag: "heap", "{} messages: {charged} bytes charged, {taken} bytes of heap taken", held.len());
        assert!(
            charged as u64 > CAP - 2 * Message::headroom(4097, 0),
            "filled to the cap"
        );
        assert!(
            taken <= charged + SLACK,
            "{taken} bytes of heap taken for {charged} charged"
        );
        drop(held);
        assert_eq!(capped.usage().kernel_bytes, charged_before);
    });

    ktest!(message_charged_to_creator, {
        const BIG: usize = MSG_MAX_BYTES;
        let ja = Job::new_child(
            &Job::root(),
            JobLimits {
                kernel_bytes: 1 << 20,
                ..JobLimits::UNLIMITED
            },
            false,
        )
        .expect("room for a job");
        let jb = job();
        // JB's table, pre-grown so that its own growth does not show (ruling R13).
        let mut tb = warm_table(&jb);
        let (a, b) = create(&ja).expect("room for a channel");
        let (start_a, start_b) = (ja.usage(), jb.usage());
        // Writes through the end JB holds are allocated for JA (each at least its 64 KiB
        // payload block), and JB holds nothing more.
        // Filled in place: 64 KiB would not fit on the kernel stack.
        let big = |end: &End, fill: u8| {
            let mut m = Message::new(end, stamp(), BIG, 0).expect("room");
            m.bytes_mut().fill(fill);
            m
        };
        for i in 1..=3 {
            b.write(big(&b, i as u8), &mut tb, &[]).unwrap();
            assert!(ja.usage().kernel_bytes >= start_a.kernel_bytes + i * BIG as u64);
            assert_eq!(ja.usage().kernel_bytes, heap::held(&ja));
            assert_eq!(jb.usage(), start_b);
        }
        // JA's cap filled to just short of another message's headroom: the fourth is refused,
        // whoever writes.
        let short = (1 << 20) - (Message::headroom(BIG, 0) - 1);
        let fill = Job::charge(
            &ja,
            ChargeKind::KernelBytes,
            short - ja.usage().kernel_bytes,
        )
        .unwrap();
        assert_eq!(
            Message::new(&b, stamp(), BIG, 0).err(),
            Some(Error::NoMemory)
        );
        assert_eq!(
            Message::new(&a, stamp(), BIG, 0).err(),
            Some(Error::NoMemory)
        );
        // Reading one frees its block once the reader is done with it: the next fits.
        drop(read_all(&a, &mut tb).unwrap());
        b.write(big(&b, 4), &mut tb, &[]).unwrap();
        for _ in 0..3 {
            drop(read_all(&a, &mut tb).unwrap());
        }
        drop(fill);
        // The creator's own end charges the same job.
        a.write(message(&a, b"back", 0), &mut tb, &[]).unwrap();
        assert_eq!(ja.usage().kernel_bytes, heap::held(&ja));
        drop(read_all(&b, &mut tb).unwrap());
        assert_eq!(ja.usage(), start_a);
        // A killed creator takes no new charges, though it has room (pre-flight F14).
        ja.kill();
        assert_eq!(Message::new(&b, stamp(), 1, 0).err(), Some(Error::NoMemory));
        assert_eq!(ja.usage(), start_a);
        assert_eq!(jb.usage(), start_b);
        // Closing both ends returns JA's usage to where it started.
        drop((a, b));
        assert_eq!(ja.usage(), JobLimits::default());
    });

    /// The end [`late_writer`] writes on.
    static LATE: IrqSpinLock<Option<Arc<End>>> = IrqSpinLock::new(None);

    /// Writes one message on the end in [`LATE`], its notify held back (see
    /// `wait::tests::hold_before_fire`) until the test lets it go.
    fn late_writer() {
        let a = LATE.lock().take().expect("an end");
        let job = Job::root();
        FIRE_HOLD_BY.store(crate::sched::current_id(), Ordering::SeqCst);
        let mut t = HandleTable::new(&job);
        a.write(message(&a, b"late", 0), &mut t, &[])
            .expect("the write");
        drop((a, t));
        crate::sched::exit(0)
    }

    ktest!(late_write_notify_posts_current_signals, {
        // A write's notify runs after its locks are released. A read in between, then a fresh
        // observation of READABLE, must not get a packet for the message already read: the
        // notify posts what the end asserts when it posts (spec §5.3, `data[1]`).
        let job = job();
        let (a, b) = create(&job).expect("room for a channel");
        let p = process(&job);
        let hb = hold(&p, b.clone());
        let port = Port::new(&job).expect("room for a port");
        let object = Object::Channel(b.clone());
        let mut t = HandleTable::new(&job);
        FIRE_RELEASE.store(false, Ordering::SeqCst);
        *LATE.lock() = Some(a.clone());
        let here = interrupts::without_interrupts(percpu::index);
        let there = (here + 1) % smp::cores();
        let id =
            crate::sched::spawn_kernel_on(there, late_writer, "late-writer").expect("a thread");
        let start = time::nanos_since_boot();
        while !FIRE_IN_WINDOW.load(Ordering::SeqCst) {
            assert!(
                time::nanos_since_boot() - start < 5 * SECOND,
                "the write never reached its notify"
            );
            crate::sched::sleep(1_000_000);
        }
        // In the window: the message is queued, its notify not fired yet. It is read, and the
        // end observed afresh: nothing is readable, so nothing is posted.
        assert_eq!(read_all(&b, &mut t).unwrap().bytes(), b"late");
        observe(&object, &p, hb, SIG_READABLE, &port, 9, &job).expect("room");
        assert_eq!(port.len(), 0);
        assert!(
            FIRE_IN_WINDOW.load(Ordering::SeqCst),
            "the notify left its window early"
        );
        FIRE_RELEASE.store(true, Ordering::SeqCst);
        assert_eq!(
            crate::sched::join_within(id, 10 * SECOND),
            ExitStatus::Exited(0)
        );
        assert_eq!(
            port.len(),
            0,
            "a late notify posted READABLE for an empty end"
        );
        // The observation is still armed: the next write posts it, with what the end asserts.
        a.write(message(&a, b"now", 0), &mut t, &[]).unwrap();
        let got = port.wait(Some(0)).expect("the write posts");
        assert_eq!((got.key, got.kind), (9, PACKET_SIGNAL));
        assert_eq!(got.data[0], u64::from(SIG_READABLE));
        assert_eq!(got.data[1], u64::from(SIG_READABLE | SIG_WRITABLE));
        drop(read_all(&b, &mut t).unwrap());
        drop(object);
        p.close_handle(hb).expect("the handle is open");
        drop((a, b, port, p, t));
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(message_outlives_its_job, {
        // A message in flight holds the job that pays for it (the channel's creator) after
        // everything else of the job is gone, and stays charged to it, and up its chain, until
        // it is read and freed; then the job goes, and nothing is left charged.
        let parent = job();
        let j = Job::new_child(&parent, JobLimits::UNLIMITED, false).expect("room for a job");
        let weak = Arc::downgrade(&j);
        let (a, b) = create(&j).expect("room for a channel");
        let mut t = HandleTable::new(&parent);
        a.write(message(&a, b"in flight", 0), &mut t, &[]).unwrap();
        drop(a);
        let charged = j.usage().kernel_bytes;
        assert!(charged > 0);
        assert_eq!(charged, heap::held(&j));
        drop(j);
        heap::settle_releases();
        let j = weak.upgrade().expect("its pages hold the job");
        assert_eq!(j.usage().kernel_bytes, charged, "still charged");
        assert_eq!(
            parent.usage().kernel_bytes,
            heap::held(&parent) + charged,
            "and its parent with it"
        );
        drop(j);
        let got = read_all(&b, &mut t).unwrap();
        assert_eq!(got.bytes(), b"in flight");
        drop((got, b));
        heap::settle_releases();
        assert!(weak.upgrade().is_none(), "the last page let go of the job");
        // The job's block, in its parent's pages, goes with the last weak reference.
        drop((t, weak));
        assert_eq!(parent.usage(), JobLimits::default());
    });

    ktest!(killed_jobs_leave_nothing_uncharged, {
        // A's channel has an end, with a message queued for it, in B's hands; B's channel has
        // an end in A's hands. A is killed and its process goes: what B holds of A's stays
        // charged to A, which it keeps alive; what A held of B's is freed, and B's charge with
        // it. Once B lets go, A goes and nothing is left charged anywhere: no page outlives
        // its charge, and no charge outlives its pages.
        let (a, b) = (job(), job());
        let weak = Arc::downgrade(&a);
        let (pa, pb) = (process(&a), process(&b));
        let mut t = HandleTable::new(&b);
        let (ax, ay) = create(&a).expect("room for a channel");
        let (bx, by) = create(&b).expect("room for a channel");
        ax.write(message(&ax, b"to b", 0), &mut t, &[]).unwrap();
        bx.write(message(&bx, b"to a", 0), &mut t, &[]).unwrap();
        hold(&pb, ay);
        hold(&pa, by);
        drop((ax, bx));
        let b_before = b.usage().kernel_bytes;
        a.kill();
        drop((pa, a));
        heap::settle_releases();
        let a = weak.upgrade().expect("its pages in B's hands hold it");
        assert!(a.is_killed());
        assert!(a.usage().kernel_bytes > 0);
        assert_eq!(
            a.usage().kernel_bytes,
            heap::held(&a),
            "charged its pages exactly"
        );
        assert!(
            b.usage().kernel_bytes < b_before,
            "B's channel went with A's process"
        );
        assert_eq!(
            b.usage().kernel_bytes,
            heap::held(&b),
            "charged its pages exactly"
        );
        drop((a, pb));
        heap::settle_releases();
        assert!(weak.upgrade().is_none(), "the last page let go of A");
        drop(t);
        assert_eq!(b.usage(), JobLimits::default());
        assert_eq!(heap::overruns(), 0);
    });
}
