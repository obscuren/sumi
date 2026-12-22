//! Streams: the kernel object pipes are built on (design spec §11.3, invariant C6).
//!
//! A stream has two ends. Each direction has a byte ring of [`STREAM_CAPACITY`] bytes: what
//! one end writes the other reads, in order, never more than the ring holds. Ends carry
//! `DUPLICATE`, so an end may have many handles in many processes; it dies when its last one
//! closes (its `Drop` runs once, wherever the handles went), and only then does its peer see
//! `SIG_PEER_CLOSED`. So a pipe's reader sees end of input only once every duplicate of the
//! write end is gone (Review Focus 3).
//!
//! # Rules
//!
//! - **Rings.** `rings[s]` is the inbound ring of end `s`: end `1 - s` writes it, end `s`
//!   reads it. A one-way stream ([`create_one_way`], phase 11) has only `rings[1]`: end 0
//!   writes, end 1 reads, and the other direction is `AccessDenied`. A write puts in as
//!   much as fits and returns the count (`ShouldWait` when none fits, `PeerClosed` once the
//!   reader is gone); a read takes what is there, up to the buffer (`ShouldWait` when empty
//!   and the writer lives, `PeerClosed` when empty and it is gone: end of input, after
//!   everything it wrote has been read). Zero bytes is `Ok(0)`, in a direction the end has:
//!   the missing one is `AccessDenied` whatever the length, checked first.
//! - **Rounds.** A read or write moves at most [`BOUNCE_BYTES`] (4 KiB) per round through a
//!   kernel buffer on the caller's stack, so the copy from or to user memory happens with no
//!   spinning lock held and interrupts on, and the ring's lock is held only to copy one
//!   round between the ring and that buffer: constant work, whatever the caller asked for
//!   (invariant L7). A call moves at most what the ring held (a read) or had room for (a
//!   write) when it began, so it takes at most [`ROUNDS_MAX`] (16) rounds, every one full but
//!   the last, however fast a peer on another core keeps pace and however large `len` is
//!   (review finding I1): the turn it holds, a Mutex a kill does not end, is given back
//!   within that bound.
//! - **A fault loses nothing** (pre-flight ruling F22; invariant W3's rule for ports, applied
//!   to streams). The readers of one ring take turns ([`Core`]'s `readers`, a sleeping
//!   [`Mutex`]): a round copies ring → buffer without consuming, then buffer → user, and
//!   consumes under the ring's lock only once that copy succeeded. A fault consumes nothing:
//!   the call returns the count it already delivered, or `Fault` if none. The writers of one
//!   ring take turns the same way (`writers`): a round sizes itself to the room (which only
//!   grows while its writer holds its turn), copies user → buffer, and publishes only once
//!   that copy succeeded; a fault publishes nothing for that round. So one write call's bytes
//!   go in together, never interleaved with another writer's.
//! - **A peek is a read that takes nothing** ([`End::peek_with`], phase 11 M5): the same
//!   checks, errors, reader's turn and rounds, through the same loop ([`End::deliver`]), but
//!   each round is copied from behind the one before and stays in the ring. The room does not
//!   change, so a peek raises no signal and wakes nobody, and the next read gets the same
//!   bytes.
//! - **Accounting.** A stream (its shared state, both rings and both ends; a one-way stream's
//!   one ring, [`ONE_WAY_HEADROOM`]) is charged to the job that created it, whoever writes,
//!   until both ends are gone and nothing watches it ([`create`], [`STREAM_HEADROOM`]).
//!   Nothing is charged after creation (bytes in flight live in the rings, already paid
//!   for), so the stream keeps no reference to the job: its heap pages do (see `heap`'s
//!   "Jobs"). Each ring is an allocation of its own of exactly [`STREAM_CAPACITY`] bytes, a
//!   64 KiB buddy block (pre-flight ruling F21: inside a larger struct it would round up to
//!   128 KiB).
//! - **Signals.** An end asserts `SIG_READABLE` while its inbound ring holds a byte,
//!   `SIG_WRITABLE` while its peer is open and the peer's ring has room, and
//!   `SIG_PEER_CLOSED` once its peer is gone. Every change that can raise a signal wakes the
//!   waiters and notifies the observations of the end it raises it on, once the ring's lock is
//!   let go: a write that makes a ring non-empty (readable), a read that frees room in a full
//!   ring (writable), a close (peer closed). A notify posts what the end asserts when it
//!   posts, read again under the observer list's lock (`wait`'s "Dropping what a post
//!   upgraded"). No system call holds a handle table's lock around any of it: the calls look
//!   the end up, let the table go, then read or write.
//!
//! # Locks
//!
//! An end's reader or writer turn (a sleeping [`Mutex`], taken with interrupts on), then the
//! stream's state lock ([`Core`]'s `state`, an `IrqSpinLock`): the Mutex before any spinning
//! lock (L6 item 8). The state lock is an object's own state lock (L6 item 7): never held
//! while a waiter list or an observer list is taken, and taken under an observer list's lock
//! by a notify reading the signals. A thread holds at most one of a stream's turns at a time,
//! and nothing that blocks happens while it holds one: user copies never sleep (`usercopy`),
//! and a round that finds no room or no bytes returns rather than waits. So a turn is given
//! back within the system call that took it, after at most [`ROUNDS_MAX`] rounds.

use crate::arch::interrupts;
use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;

use core::sync::atomic::{AtomicU64, Ordering};

use sumi_abi::{
    Error, SIG_PEER_CLOSED, SIG_READABLE, SIG_WRITABLE, STREAM_CAPACITY, STREAM_ONE_WAY,
};

use super::job::Job;
use super::wait::{OBSERVER_LIST_HEADROOM, ObserverList, WaiterList};
use crate::mm::heap;
use crate::sync::{IrqSpinLock, Mutex};

/// The most bytes one round of a read or write moves through the kernel's buffer.
pub const BOUNCE_BYTES: usize = 4096;
/// The most rounds one read or write takes: it moves at most one ring's worth (what the ring
/// held, or had room for, when the call began), in full rounds but the last. Only the tests
/// use it as a number; the code keeps to it by moving at most one ring's worth.
#[cfg_attr(not(feature = "ktest"), allow(dead_code))]
pub const ROUNDS_MAX: usize = STREAM_CAPACITY.div_ceil(BOUNCE_BYTES);

/// The headroom of a stream's shared state: the `Core` in its `Arc`, and its two observer
/// lists.
const CORE_HEADROOM: u64 = heap::arc_headroom::<Core>() + 2 * OBSERVER_LIST_HEADROOM;
/// The headroom of one ring's storage: a block of its own (order 4, exactly 64 KiB).
const RING_HEADROOM: u64 = heap::array_headroom::<u8>(STREAM_CAPACITY);
/// The headroom of each end: the `End` in its `Arc`.
const END_HEADROOM: u64 = heap::arc_headroom::<End>();
/// The headroom of a whole stream, which [`create`] allocates in one scope: its shared state,
/// both rings and both ends.
pub const STREAM_HEADROOM: u64 = CORE_HEADROOM + 2 * RING_HEADROOM + 2 * END_HEADROOM;
/// The headroom of a one-way stream ([`create_one_way`]): its shared state, its one ring and
/// both ends.
pub const ONE_WAY_HEADROOM: u64 = CORE_HEADROOM + RING_HEADROOM + 2 * END_HEADROOM;

/// The next stream's id: ids are never reused for the kernel's life (a `u64` does not run
/// out).
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// The state both ends of a stream share.
struct Core {
    /// The stream's id, the same for both ends ([`End::id`]).
    id: u64,
    /// `end_ids[s]`: the id of end `s` alone (`handle_info`, invariant H9; [`End::end_id`]),
    /// from [`super::new_end_ids`], the counter channel ends take theirs from too.
    end_ids: [u64; 2],
    /// Its creation flags: 0, or [`STREAM_ONE_WAY`] (end 0 writes, end 1 reads).
    flags: u32,
    state: IrqSpinLock<State>,
    /// `readers[s]`: the turn of the readers of ring `s` (reads on end `s`).
    readers: [Mutex<()>; 2],
    /// `writers[s]`: the turn of the writers into ring `s` (writes on end `1 - s`).
    writers: [Mutex<()>; 2],
    /// `waiters[s]`: the threads waiting on end `s`.
    waiters: [WaiterList; 2],
    /// `observers[s]`: the observations of end `s` (shared: an observation keeps its list
    /// alive, not the stream).
    observers: [Arc<ObserverList>; 2],
}

struct State {
    /// `rings[s]`: the inbound ring of end `s`; `None` for end 0 of a one-way stream, which
    /// only writes.
    rings: [Option<Ring>; 2],
    /// Whether end `s` is still open.
    open: [bool; 2],
}

/// One direction's bytes: `len` bytes from `head`, wrapping at the end of `bytes`.
struct Ring {
    /// Exactly [`STREAM_CAPACITY`] bytes, an allocation of its own.
    bytes: Box<[u8]>,
    head: usize,
    len: usize,
}

impl Ring {
    /// An empty ring, allocated in the caller's charging scope. `NoMemory` if the heap has no
    /// free 64 KiB block.
    fn new() -> Result<Ring, Error> {
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(STREAM_CAPACITY)
            .map_err(|_| Error::NoMemory)?;
        bytes.resize(STREAM_CAPACITY, 0);
        Ok(Ring {
            // Its capacity is its length: no reallocation.
            bytes: bytes.into_boxed_slice(),
            head: 0,
            len: 0,
        })
    }

    fn room(&self) -> usize {
        STREAM_CAPACITY - self.len
    }

    fn is_full(&self) -> bool {
        self.len == STREAM_CAPACITY
    }

    /// Copies the `out.len()` bytes that follow the oldest `skip` into `out` (together at most
    /// `len`), leaving them in the ring. At most two copies: up to the end of the storage,
    /// then from its start.
    fn peek(&self, skip: usize, out: &mut [u8]) {
        let n = out.len();
        assert!(skip + n <= self.len, "stream: peeked past the bytes held");
        let from = (self.head + skip) % STREAM_CAPACITY;
        let first = n.min(STREAM_CAPACITY - from);
        out[..first].copy_from_slice(&self.bytes[from..from + first]);
        out[first..].copy_from_slice(&self.bytes[..n - first]);
    }

    /// Takes the oldest `n` bytes (at most `len`) off the ring.
    fn consume(&mut self, n: usize) {
        assert!(n <= self.len, "stream: consumed past the bytes held");
        self.head = (self.head + n) % STREAM_CAPACITY;
        self.len -= n;
    }

    /// Puts `src` (at most the room) after the bytes held. At most two copies, as in `peek`.
    fn push(&mut self, src: &[u8]) {
        let n = src.len();
        assert!(n <= self.room(), "stream: pushed past the room");
        let tail = (self.head + self.len) % STREAM_CAPACITY;
        let first = n.min(STREAM_CAPACITY - tail);
        self.bytes[tail..tail + first].copy_from_slice(&src[..first]);
        self.bytes[..n - first].copy_from_slice(&src[first..]);
        self.len += n;
    }
}

/// One end of a stream. It dies (closes) when its last reference is dropped: its last handle,
/// wherever its duplicates went.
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

/// Creates a stream charged to `job` (kernel bytes: its state, both rings and both ends, in
/// one charging scope of [`STREAM_HEADROOM`]); returns its two ends. `NoMemory` if the job has
/// no room, or the heap no free 64 KiB block; nothing stays charged then.
pub fn create(job: &Arc<Job>) -> Result<(Arc<End>, Arc<End>), Error> {
    heap::charging(job, STREAM_HEADROOM, || {
        // A ring made before the other one fails is freed here, inside the scope.
        let rings = [Some(Ring::new()?), Some(Ring::new()?)];
        Ok(make(rings, 0))
    })?
}

/// Creates a one-way stream charged to `job` (phase 11: its state, its one ring and both ends,
/// in one charging scope of [`ONE_WAY_HEADROOM`]): end 0 writes and end 1 reads; the other
/// direction has no ring, and a read on end 0 or a write on end 1 is `AccessDenied` (the
/// handles' rights already refuse them: `stream_create`). `NoMemory` as for [`create`].
pub fn create_one_way(job: &Arc<Job>) -> Result<(Arc<End>, Arc<End>), Error> {
    heap::charging(job, ONE_WAY_HEADROOM, || {
        let rings = [None, Some(Ring::new()?)];
        Ok(make(rings, STREAM_ONE_WAY as u32))
    })?
}

/// The two ends of a new stream with these rings and flags, in the caller's charging scope.
fn make(rings: [Option<Ring>; 2], flags: u32) -> (Arc<End>, Arc<End>) {
    let core = Arc::new(Core {
        id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
        end_ids: super::new_end_ids(),
        flags,
        state: IrqSpinLock::new(State {
            rings,
            open: [true, true],
        }),
        readers: [Mutex::new(()), Mutex::new(())],
        writers: [Mutex::new(()), Mutex::new(())],
        waiters: [WaiterList::new(), WaiterList::new()],
        observers: [ObserverList::new(), ObserverList::new()],
    });
    let a = Arc::new(End {
        core: core.clone(),
        side: 0,
    });
    (a, Arc::new(End { core, side: 1 }))
}

/// The signals end `side` asserts, from its stream's state.
fn signals(state: &State, side: usize) -> u32 {
    let peer = 1 - side;
    let mut signals = 0;
    if state.rings[side].as_ref().is_some_and(|r| r.len > 0) {
        signals |= SIG_READABLE;
    }
    if !state.open[peer] {
        signals |= SIG_PEER_CLOSED;
    } else if state.rings[peer].as_ref().is_some_and(|r| !r.is_full()) {
        signals |= SIG_WRITABLE;
    }
    signals
}

impl Core {
    /// The signals end `side` asserts, or `None` once it is closed.
    fn signals(&self, side: usize) -> Option<u32> {
        let state = self.state.lock();
        state.open[side].then(|| signals(&state, side))
    }

    /// Wakes the waiters of end `side` and posts its observations for what it asserts now.
    /// With no spinning lock held (a notify asserts interrupts are on).
    fn changed(&self, side: usize) {
        self.waiters[side].wake_all();
        self.observers[side].notify_unlocked_with(|| self.signals(side).unwrap_or(0));
    }
}

/// How a call that moved `done` bytes before `error` ends: with the count if it moved any,
/// with the error otherwise.
fn partial(done: usize, error: Error) -> Result<usize, Error> {
    if done > 0 { Ok(done) } else { Err(error) }
}

impl End {
    fn peer(&self) -> usize {
        1 - self.side
    }

    /// The stream's id: the same for both ends, never another stream's.
    pub fn id(&self) -> u64 {
        self.core.id
    }

    /// This end's own id (`handle_info`, invariant H9): never another end's, of a stream or a
    /// channel, and fixed at creation. Unlike [`End::id`], the two ends' differ.
    pub fn end_id(&self) -> u64 {
        self.core.end_ids[self.side]
    }

    /// The other end's own id, recorded at creation: the same whether or not it is still open.
    pub fn peer_id(&self) -> u64 {
        self.core.end_ids[self.peer()]
    }

    /// Which end this is: 0 or 1.
    pub fn side(&self) -> usize {
        self.side
    }

    /// The stream's creation flags (0 or [`STREAM_ONE_WAY`]).
    pub fn flags(&self) -> u32 {
        self.core.flags
    }

    /// Whether this end may write (its peer has an inbound ring) and may read (it has one
    /// itself), from the creation flags and the side, with no lock: [`create_one_way`] gives
    /// end 0 no ring, so end 0 only writes and end 1 only reads; [`create`] gives both one.
    fn directions(&self) -> (bool, bool) {
        if self.core.flags & STREAM_ONE_WAY as u32 == 0 {
            (true, true)
        } else {
            (self.side == 0, self.side == 1)
        }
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

    /// What a waiter through a handle holds of this end while it waits: its signals and
    /// waiter list, without keeping the end open.
    pub fn watch(&self) -> StreamWatch {
        StreamWatch {
            core: self.core.clone(),
            side: self.side,
        }
    }

    /// Writes as much of `src` as fits into the peer's ring ([`End::write_with`]).
    #[cfg_attr(not(feature = "ktest"), allow(dead_code))]
    pub fn write(&self, src: &[u8]) -> Result<usize, Error> {
        self.write_with(src.len(), |at, buf| {
            buf.copy_from_slice(&src[at..at + buf.len()]);
            Ok(())
        })
    }

    /// Reads what this end's ring holds into `dst`, up to its length ([`End::read_with`]).
    #[cfg_attr(not(feature = "ktest"), allow(dead_code))]
    pub fn read(&self, dst: &mut [u8]) -> Result<usize, Error> {
        self.read_with(dst.len(), |at, bytes| {
            dst[at..at + bytes.len()].copy_from_slice(bytes);
            Ok(())
        })
    }

    /// Writes up to `len` bytes into the peer's ring, as many as fit, and returns how many it
    /// wrote: at most the room the ring had when the call began, so at most
    /// [`ROUNDS_MAX`] rounds, however fast a reader makes room meanwhile (the next call takes
    /// the rest). `source(at, buf)` fills `buf` with the bytes from offset `at` of what is
    /// written, one round of at most [`BOUNCE_BYTES`] at a time, with no spinning lock held
    /// (a system call copies from user memory there). Takes this ring's writer turn for the
    /// whole call, so its bytes go in together.
    ///
    /// `AccessDenied` first, whatever `len`, if this end has no direction to write in (the
    /// read end of a one-way stream). Then `Ok(0)` for `len` 0. Otherwise errors, only when
    /// nothing was written: `PeerClosed` if the peer is gone; `ShouldWait` if the ring is
    /// full; an error from `source` (a fault), which publishes nothing of its round. Once some
    /// bytes are in, any of these ends the call with their count instead.
    pub fn write_with(
        &self,
        len: usize,
        mut source: impl FnMut(usize, &mut [u8]) -> Result<(), Error>,
    ) -> Result<usize, Error> {
        if !self.directions().0 {
            return Err(Error::AccessDenied);
        }
        if len == 0 {
            return Ok(0);
        }
        let to = self.peer();
        let _turn = self.core.writers[to].lock();
        let mut bounce = [0u8; BOUNCE_BYTES];
        let mut done = 0;
        // Lowered to the room at the first round.
        let mut limit = len;
        while done < limit {
            let room = {
                let state = self.core.state.lock();
                if !state.open[to] {
                    return partial(done, Error::PeerClosed);
                }
                state.rings[to].as_ref().map_or(0, Ring::room)
            };
            if room == 0 {
                return partial(done, Error::ShouldWait);
            }
            if done == 0 {
                limit = len.min(room);
            }
            // The room only grows while this writer holds its turn (only reads change the
            // ring meanwhile), so it is at least `limit - done` now, and the round still fits
            // when it goes in: every round but the last is a full one.
            let round = &mut bounce[..BOUNCE_BYTES.min(limit - done)];
            if let Err(e) = source(done, round) {
                return partial(done, e);
            }
            let was_empty = {
                let mut state = self.core.state.lock();
                if !state.open[to] {
                    return partial(done, Error::PeerClosed);
                }
                let Some(ring) = state.rings[to].as_mut() else {
                    unreachable!("stream: a ring checked at the start went away")
                };
                let was_empty = ring.len == 0;
                // At most 4 KiB copied with interrupts off: constant work (L7).
                ring.push(round);
                was_empty
            };
            done += round.len();
            if was_empty {
                // The peer is readable now.
                self.core.changed(to);
            }
        }
        Ok(done)
    }

    /// Reads up to `len` bytes from this end's ring and returns how many it read: what was
    /// there when the call began, up to `len`, so at most [`ROUNDS_MAX`] rounds, however fast
    /// a writer adds bytes meanwhile (the next call takes them). `sink(at, bytes)` takes the
    /// bytes for offset `at` of what is read, one round of at most [`BOUNCE_BYTES`] at a time,
    /// with no spinning lock held (a system call copies to user memory there); the round
    /// leaves the ring only once `sink` took it. Takes this ring's reader turn for the whole
    /// call.
    ///
    /// `AccessDenied` first, whatever `len`, if this end has no direction to read from (the
    /// write end of a one-way stream). Then `Ok(0)` for `len` 0. Otherwise errors, only when
    /// nothing was read: `ShouldWait` if the ring is empty and the peer lives; `PeerClosed` if
    /// it is empty and the peer is gone (end of input); an error from `sink` (a fault), which
    /// takes nothing off the ring. Once some bytes are read, any of these ends the call with
    /// their count instead.
    pub fn read_with(
        &self,
        len: usize,
        sink: impl FnMut(usize, &[u8]) -> Result<(), Error>,
    ) -> Result<usize, Error> {
        self.deliver(len, true, sink)
    }

    /// Copies what [`End::read_with`] would read, up to `len` bytes, and leaves it in the ring:
    /// the next read, or peek, gets the same bytes. The same checks, errors, rounds and turn;
    /// the room does not change, so nothing is signalled and nobody is woken.
    pub fn peek_with(
        &self,
        len: usize,
        sink: impl FnMut(usize, &[u8]) -> Result<(), Error>,
    ) -> Result<usize, Error> {
        self.deliver(len, false, sink)
    }

    /// The loop of [`End::read_with`] (`consume`) and [`End::peek_with`] (not): gives `sink`
    /// the oldest bytes of this end's ring, a round at a time, and takes each round off the
    /// ring once `sink` took it, if `consume`.
    fn deliver(
        &self,
        len: usize,
        consume: bool,
        mut sink: impl FnMut(usize, &[u8]) -> Result<(), Error>,
    ) -> Result<usize, Error> {
        if !self.directions().1 {
            return Err(Error::AccessDenied);
        }
        if len == 0 {
            return Ok(0);
        }
        let from = self.side;
        let _turn = self.core.readers[from].lock();
        let mut bounce = [0u8; BOUNCE_BYTES];
        let mut done = 0;
        // Lowered to the bytes held at the first round.
        let mut limit = len;
        while done < limit {
            let n = {
                let state = self.core.state.lock();
                let Some(ring) = state.rings[from].as_ref() else {
                    unreachable!("stream: a ring checked at the start went away")
                };
                if ring.len == 0 {
                    let empty = if state.open[self.peer()] {
                        Error::ShouldWait
                    } else {
                        Error::PeerClosed
                    };
                    return partial(done, empty);
                }
                if done == 0 {
                    limit = len.min(ring.len);
                }
                // The bytes held only grow while this reader holds its turn (only writes
                // change the ring meanwhile), so at least `limit - done` more are there: every
                // round but the last is a full one.
                let n = BOUNCE_BYTES.min(limit - done);
                // What went before is still in the ring if it was only peeked at.
                let skip = if consume { 0 } else { done };
                // At most 4 KiB copied with interrupts off: constant work (L7).
                ring.peek(skip, &mut bounce[..n]);
                n
            };
            if let Err(e) = sink(done, &bounce[..n]) {
                return partial(done, e);
            }
            done += n;
            if !consume {
                continue;
            }
            let was_full = {
                let mut state = self.core.state.lock();
                let Some(ring) = state.rings[from].as_mut() else {
                    unreachable!("stream: a ring checked at the start went away")
                };
                let was_full = ring.is_full();
                // Still the bytes peeked: only this reader takes bytes off while it holds its
                // turn, and writers only add after them.
                ring.consume(n);
                was_full
            };
            if was_full {
                // The peer is writable again.
                self.core.changed(self.peer());
            }
        }
        Ok(done)
    }
}

impl Drop for End {
    /// Marks this end closed: its peer asserts `SIG_PEER_CLOSED` from now on, and its waiters
    /// are woken and observations notified. This end's own waiters are woken too: only
    /// waiters that watch it without holding it can be on its list now (`wait_one` waiters
    /// through `wait::wait_handle`), and they find it closed (`BadHandle`). Its own
    /// observations were all cancelled when the handles they were made through left their
    /// tables. The rings stay until the shared state goes (both ends, and every watch).
    /// Notifying needs interrupts on, so an end is never closed under a spinning lock
    /// (asserted, a real `assert!`).
    fn drop(&mut self) {
        assert!(
            interrupts::are_enabled(),
            "stream: end closed with interrupts off"
        );
        self.core.state.lock().open[self.side] = false;
        self.core.changed(self.peer());
        self.core.waiters[self.side].wake_all();
    }
}

/// A stream end as a waiter through a handle sees it for the length of a wait
/// ([`End::watch`]): it keeps the stream's shared state, and so the end's waiter list, alive,
/// but not the end, which still closes when its last holder lets go.
pub struct StreamWatch {
    core: Arc<Core>,
    side: usize,
}

impl StreamWatch {
    /// The signals the end asserts, or `None` once it is closed.
    pub fn signals(&self) -> Option<u32> {
        self.core.signals(self.side)
    }

    /// The threads waiting on the end.
    pub fn waiters(&self) -> &WaiterList {
        &self.core.waiters[self.side]
    }
}

#[cfg(feature = "ktest")]
mod tests {
    use alloc::vec;
    use alloc::vec::Vec;

    use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use sumi_abi::JobLimits;

    use super::*;
    use crate::arch::{percpu, smp};
    use crate::ktest::ktest;
    use crate::sched::{self, ExitStatus};
    use crate::time;

    fn job() -> crate::object::job::LiveJob {
        Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).expect("room for a job")
    }

    /// `n` bytes of a pattern that does not repeat every power of two.
    fn pattern(from: usize, n: usize) -> Vec<u8> {
        (from..from + n).map(|i| (i % 251) as u8).collect()
    }

    ktest!(stream_charged_to_creator, {
        // Both rings (2 × 64 KiB) and the rest are charged to the creating job as kernel
        // bytes, exactly the pages they pin, and all of it goes back once both ends are gone.
        let job = job();
        let before = job.usage().kernel_bytes;
        let (a, b) = create(&job).expect("room for a stream");
        let charged = job.usage().kernel_bytes;
        assert!(
            charged >= before + 2 * STREAM_CAPACITY as u64,
            "charged {charged}, from {before}"
        );
        assert_eq!(charged, heap::held(&job), "charged exactly its pages");
        // Bytes in flight cost nothing more: the rings are already paid for.
        assert_eq!(a.write(&[7; 1000]), Ok(1000));
        assert_eq!(job.usage().kernel_bytes, charged);
        drop(a);
        assert_eq!(job.usage().kernel_bytes, charged, "the shared state stays");
        drop(b);
        heap::settle_releases();
        assert_eq!(job.usage().kernel_bytes, before);
        assert_eq!(job.usage(), JobLimits::default());
        assert_eq!(heap::overruns(), 0);
    });

    ktest!(stream_refused_without_room, {
        // A job whose kernel-bytes cap cannot hold two rings gets `NoMemory`, never a panic,
        // and nothing stays charged.
        let job = Job::new_child(
            &Job::root(),
            JobLimits {
                kernel_bytes: 2 * STREAM_CAPACITY as u64,
                ..JobLimits::UNLIMITED
            },
            false,
        )
        .expect("room for a job");
        assert_eq!(create(&job).map(|_| ()), Err(Error::NoMemory));
        assert_eq!(job.usage(), JobLimits::default());
        assert_eq!(heap::overruns(), 0);
    });

    ktest!(stream_moves_bytes_in_order, {
        // Partial writes at the ring's capacity, wrap-around, `ShouldWait` both ways, and end
        // of input only after everything written was read.
        let job = job();
        let (a, b) = create(&job).expect("room for a stream");
        let mut buf = vec![0u8; 3 * STREAM_CAPACITY];
        assert_eq!(b.read(&mut buf), Err(Error::ShouldWait));
        assert_eq!(a.signals(), SIG_WRITABLE);
        assert_eq!(a.write(&[]), Ok(0));
        let first = pattern(0, 70_000);
        assert_eq!(a.write(&first), Ok(STREAM_CAPACITY));
        assert_eq!(a.write(&first[STREAM_CAPACITY..]), Err(Error::ShouldWait));
        assert_eq!(a.signals(), 0, "full: not writable");
        assert_eq!(b.signals(), SIG_READABLE | SIG_WRITABLE);
        // Reading 10 lets exactly 10 more in, at the ring's end (wrapping).
        assert_eq!(b.read(&mut buf[..10]), Ok(10));
        assert_eq!(buf[..10], first[..10]);
        assert_eq!(a.write(&first[STREAM_CAPACITY..]), Ok(10));
        assert_eq!(
            a.write(&first[STREAM_CAPACITY + 10..]),
            Err(Error::ShouldWait)
        );
        // The rest comes out in order, across the wrap.
        assert_eq!(b.read(&mut buf), Ok(STREAM_CAPACITY));
        assert_eq!(buf[..STREAM_CAPACITY], first[10..STREAM_CAPACITY + 10]);
        assert_eq!(b.read(&mut buf), Err(Error::ShouldWait));
        // Closed with bytes in the ring: the reader reads them, then `PeerClosed`.
        assert_eq!(a.write(b"last words"), Ok(10));
        drop(a);
        assert_eq!(b.signals(), SIG_READABLE | SIG_PEER_CLOSED);
        assert_eq!(b.read(&mut buf), Ok(10));
        assert_eq!(&buf[..10], b"last words");
        assert_eq!(b.read(&mut buf), Err(Error::PeerClosed));
        assert_eq!(b.write(b"anyone?"), Err(Error::PeerClosed));
        assert_eq!(b.read(&mut []), Ok(0));
    });

    ktest!(stream_fault_loses_nothing, {
        // Pre-flight ruling F22: a read whose copy out faults takes nothing off the ring, and
        // a write whose copy in faults puts nothing of that round in; after a round that
        // went through, the fault ends the call with its count.
        let job = job();
        let (a, b) = create(&job).expect("room for a stream");
        let bytes = pattern(0, 5000);
        assert_eq!(
            a.write_with(bytes.len(), |_, _| Err(Error::Fault)),
            Err(Error::Fault)
        );
        assert_eq!(b.signals(), SIG_WRITABLE, "nothing was published");
        let mut rounds = 0;
        let wrote = a.write_with(bytes.len(), |at, buf| {
            rounds += 1;
            if rounds == 2 {
                return Err(Error::Fault);
            }
            buf.copy_from_slice(&bytes[at..at + buf.len()]);
            Ok(())
        });
        assert_eq!(wrote, Ok(BOUNCE_BYTES), "the first round went in");
        assert_eq!(a.write(&bytes[BOUNCE_BYTES..]), Ok(5000 - BOUNCE_BYTES));
        // Reads: a fault in the first round keeps everything.
        assert_eq!(
            b.read_with(5000, |_, _| Err(Error::Fault)),
            Err(Error::Fault)
        );
        let mut got = vec![0u8; 5000];
        let mut rounds = 0;
        let read = b.read_with(5000, |at, chunk| {
            rounds += 1;
            if rounds == 2 {
                return Err(Error::Fault);
            }
            got[at..at + chunk.len()].copy_from_slice(chunk);
            Ok(())
        });
        assert_eq!(read, Ok(BOUNCE_BYTES), "the first round was delivered");
        assert_eq!(b.read(&mut got[BOUNCE_BYTES..]), Ok(5000 - BOUNCE_BYTES));
        assert_eq!(got, bytes, "nothing lost, nothing twice");
    });

    /// Peeks at what `end`'s ring holds into `dst`, up to its length ([`End::peek_with`]).
    fn peek(end: &End, dst: &mut [u8]) -> Result<usize, Error> {
        end.peek_with(dst.len(), |at, bytes| {
            dst[at..at + bytes.len()].copy_from_slice(bytes);
            Ok(())
        })
    }

    ktest!(peek_leaves_the_bytes, {
        // A peek shows the oldest bytes, as often as asked, and the read after it gets them
        // all; one that faults ends as a read does, and takes nothing either.
        let job = job();
        let (a, b) = create(&job).expect("room for a stream");
        assert_eq!(a.write(b"abc"), Ok(3));
        let mut buf = [0u8; 8];
        for _ in 0..2 {
            assert_eq!(peek(&b, &mut buf[..2]), Ok(2));
            assert_eq!(&buf[..2], b"ab");
        }
        assert_eq!(b.peek_with(3, |_, _| Err(Error::Fault)), Err(Error::Fault));
        assert_eq!(b.signals(), SIG_READABLE | SIG_WRITABLE);
        assert_eq!(b.read(&mut buf[..3]), Ok(3));
        assert_eq!(&buf[..3], b"abc");
        assert_eq!(b.signals(), SIG_WRITABLE, "the read took them");
    });

    ktest!(peek_past_a_bounce, {
        // A full ring whose bytes wrap in the middle of a round, peeked at whole: the bytes
        // written, in order, in rounds of at most `BOUNCE_BYTES`, and then the same ones read.
        let job = job();
        let (a, b) = create(&job).expect("room for a stream");
        let mut got = vec![0u8; STREAM_CAPACITY + 1];
        let skipped = BOUNCE_BYTES + 10;
        assert_eq!(a.write(&pattern(0, skipped)), Ok(skipped));
        assert_eq!(b.read(&mut got), Ok(skipped));
        let bytes = pattern(skipped, STREAM_CAPACITY);
        assert_eq!(a.write(&bytes), Ok(STREAM_CAPACITY));
        let mut rounds = 0;
        let peeked = b.peek_with(got.len(), |at, chunk| {
            rounds += 1;
            assert!(chunk.len() <= BOUNCE_BYTES);
            got[at..at + chunk.len()].copy_from_slice(chunk);
            Ok(())
        });
        assert_eq!(peeked, Ok(STREAM_CAPACITY));
        assert_eq!(rounds, ROUNDS_MAX);
        assert!(got[..STREAM_CAPACITY] == bytes[..], "peeked other bytes");
        // A fault in the second round ends the peek with the first one's count.
        let faulted = b.peek_with(STREAM_CAPACITY, |at, _| {
            if at == 0 { Ok(()) } else { Err(Error::Fault) }
        });
        assert_eq!(faulted, Ok(BOUNCE_BYTES));
        got.fill(0);
        assert_eq!(b.read(&mut got), Ok(STREAM_CAPACITY));
        assert!(got[..STREAM_CAPACITY] == bytes[..], "read other bytes");
        assert_eq!(b.read(&mut got), Err(Error::ShouldWait));
    });

    ktest!(peek_copies_what_was_there, {
        // The ring grows in the middle of a peek: the call copies what the ring held when it
        // began and no more, and the bytes written meanwhile are there for the next one.
        let job = job();
        let (a, b) = create(&job).expect("room for a stream");
        let held = 2 * BOUNCE_BYTES + 10;
        let bytes = pattern(0, held + 100);
        assert_eq!(a.write(&bytes[..held]), Ok(held));
        let mut got = vec![0u8; held + 200];
        let peeked = b.peek_with(got.len(), |at, chunk| {
            if at == 0 {
                // From here this thread has both turns, which no system call does; nobody else
                // uses this stream.
                assert_eq!(a.write(&bytes[held..]), Ok(100));
            }
            got[at..at + chunk.len()].copy_from_slice(chunk);
            Ok(())
        });
        assert_eq!(peeked, Ok(held));
        assert!(got[..held] == bytes[..held], "peeked other bytes");
        assert!(got[held..].iter().all(|&b| b == 0), "peeked past the start");
        assert_eq!(peek(&b, &mut got), Ok(bytes.len()));
        assert!(got[..bytes.len()] == bytes[..], "the next peek got others");
        assert_eq!(b.read(&mut got), Ok(bytes.len()));
        assert!(got[..bytes.len()] == bytes[..], "read other bytes");
    });

    ktest!(peek_outlives_the_writer, {
        // The writer closes in the middle of a peek: the peek still copies all the ring held,
        // the read after it gets the same bytes, and only then is it end of input.
        let job = job();
        let (w, r) = create_one_way(&job).expect("room for a stream");
        let bytes = pattern(0, 2 * BOUNCE_BYTES + 10);
        assert_eq!(w.write(&bytes), Ok(bytes.len()));
        let mut writer = Some(w);
        let mut got = vec![0u8; bytes.len()];
        let peeked = r.peek_with(got.len(), |at, chunk| {
            drop(writer.take());
            got[at..at + chunk.len()].copy_from_slice(chunk);
            Ok(())
        });
        assert_eq!(peeked, Ok(bytes.len()));
        assert!(got == bytes, "peeked other bytes");
        assert_eq!(r.signals(), SIG_READABLE | SIG_PEER_CLOSED);
        got.fill(0);
        assert_eq!(r.read(&mut got), Ok(bytes.len()));
        assert!(got == bytes, "read other bytes");
        assert_eq!(peek(&r, &mut got), Err(Error::PeerClosed));
    });

    ktest!(peek_errors_as_read, {
        // `ShouldWait` while empty and the writer lives, `PeerClosed` once empty and it is
        // gone (not before), `AccessDenied` first on an end with no direction to read from,
        // and `Ok(0)` for zero bytes otherwise.
        let job = job();
        let (w, r) = create_one_way(&job).expect("room for a stream");
        let mut buf = [0u8; 8];
        assert_eq!(peek(&r, &mut buf), Err(Error::ShouldWait));
        assert_eq!(peek(&r, &mut []), Ok(0));
        assert_eq!(peek(&w, &mut buf), Err(Error::AccessDenied));
        assert_eq!(peek(&w, &mut []), Err(Error::AccessDenied));
        assert_eq!(w.write(b"last"), Ok(4));
        drop(w);
        assert_eq!(peek(&r, &mut buf), Ok(4));
        assert_eq!(&buf[..4], b"last");
        assert_eq!(r.read(&mut buf), Ok(4));
        assert_eq!(peek(&r, &mut buf), Err(Error::PeerClosed));
        assert_eq!(peek(&r, &mut []), Ok(0));
    });

    ktest!(peek_keeps_a_full_ring_full, {
        // A peek makes no room: the writer stays unwritable until a read takes bytes.
        let job = job();
        let (a, b) = create(&job).expect("room for a stream");
        assert_eq!(a.write(&pattern(0, STREAM_CAPACITY)), Ok(STREAM_CAPACITY));
        assert_eq!(a.signals(), 0, "full: not writable");
        let mut buf = vec![0u8; STREAM_CAPACITY];
        assert_eq!(peek(&b, &mut buf), Ok(STREAM_CAPACITY));
        assert_eq!(a.signals() & SIG_WRITABLE, 0, "a peek made room");
        assert_eq!(a.write(b"x"), Err(Error::ShouldWait));
        assert_eq!(b.read(&mut buf[..1]), Ok(1));
        assert_eq!(a.signals(), SIG_WRITABLE);
    });

    /// The end [`peer`] reads or writes, and how it does.
    static PEER: IrqSpinLock<Option<Arc<End>>> = IrqSpinLock::new(None);
    /// Whether [`peer`] drains its end (else it fills it).
    static PEER_DRAINS: AtomicBool = AtomicBool::new(false);
    static PEER_STARTED: AtomicBool = AtomicBool::new(false);
    static PEER_STOP: AtomicBool = AtomicBool::new(false);
    /// The bytes [`peer`] moved.
    static PEER_MOVED: AtomicUsize = AtomicUsize::new(0);

    const SECOND: u64 = 1_000_000_000;

    /// Keeps pace with the test from another core: reads (or writes) its end as fast as it
    /// can until told to stop (at most 10 s).
    fn peer() {
        let end = PEER.lock().take().expect("an end");
        let drains = PEER_DRAINS.load(Ordering::SeqCst);
        let mut buf = [3u8; BOUNCE_BYTES];
        let start = time::nanos_since_boot();
        PEER_STARTED.store(true, Ordering::SeqCst);
        while !PEER_STOP.load(Ordering::SeqCst) && time::nanos_since_boot() - start < 10 * SECOND {
            let moved = if drains {
                end.read(&mut buf)
            } else {
                end.write(&buf)
            };
            if let Ok(n) = moved {
                PEER_MOVED.fetch_add(n, Ordering::SeqCst);
            }
            sched::yield_now();
        }
        drop(end);
        sched::exit(0)
    }

    /// Starts [`peer`] on another core with `end`, and waits until it runs.
    fn start_peer(end: Arc<End>, drains: bool) -> sched::ThreadId {
        PEER_DRAINS.store(drains, Ordering::SeqCst);
        PEER_STARTED.store(false, Ordering::SeqCst);
        PEER_STOP.store(false, Ordering::SeqCst);
        PEER_MOVED.store(0, Ordering::SeqCst);
        *PEER.lock() = Some(end);
        let here = interrupts::without_interrupts(percpu::index);
        let there = (here + 1) % smp::cores();
        let id = sched::spawn_kernel_on(there, peer, "stream-peer").expect("a thread");
        let start = time::nanos_since_boot();
        while !PEER_STARTED.load(Ordering::SeqCst) {
            assert!(
                time::nanos_since_boot() - start < 5 * SECOND,
                "the peer never ran"
            );
            sched::sleep(1_000_000);
        }
        id
    }

    /// Stops [`peer`] and returns how many bytes it moved.
    fn stop_peer(id: sched::ThreadId) -> usize {
        PEER_STOP.store(true, Ordering::SeqCst);
        assert_eq!(sched::join_within(id, 15 * SECOND), ExitStatus::Exited(0));
        PEER_MOVED.load(Ordering::SeqCst)
    }

    ktest!(stream_call_bounded_by_one_ring, {
        // Review finding I1: one call moves at most what the ring had room for (a write) or
        // held (a read) at its first round, however fast a peer on another core keeps pace:
        // at most 16 rounds, so a stream turn (an unkillable Mutex) is held for a bounded
        // time whatever `len` asks. Each round here sleeps a little, so the peer has time to
        // make room (or bytes) again before the next one.
        let job = job();
        let (a, b) = create(&job).expect("room for a stream");
        let asked = 3 * STREAM_CAPACITY;

        // A write of three rings' worth, `b` drained on another core meanwhile.
        let id = start_peer(b.clone(), true);
        let mut rounds = 0;
        let wrote = a.write_with(asked, |_, buf| {
            rounds += 1;
            buf.fill(1);
            sched::sleep(1_000_000);
            Ok(())
        });
        let drained = stop_peer(id);
        assert!(drained > 0, "the peer drained nothing meanwhile");
        let wrote = wrote.expect("the write");
        assert!(
            wrote <= STREAM_CAPACITY && rounds <= ROUNDS_MAX,
            "one write moved {wrote} bytes in {rounds} rounds"
        );
        // Empty the ring for the read.
        while b.read(&mut [0; BOUNCE_BYTES]).is_ok() {}

        // A read of three rings' worth from a full ring, refilled on another core meanwhile.
        assert_eq!(a.write(&vec![2; STREAM_CAPACITY]), Ok(STREAM_CAPACITY));
        let id = start_peer(a.clone(), false);
        let mut rounds = 0;
        let read = b.read_with(asked, |_, _| {
            rounds += 1;
            sched::sleep(1_000_000);
            Ok(())
        });
        let filled = stop_peer(id);
        assert!(filled > 0, "the peer filled nothing meanwhile");
        let read = read.expect("the read");
        assert!(
            read <= STREAM_CAPACITY && rounds <= ROUNDS_MAX,
            "one read moved {read} bytes in {rounds} rounds"
        );
        drop((a, b));
    });

    /// The ends [`writer`] threads take, one each; the last one's tag is 1, the first's 0.
    static WRITERS: IrqSpinLock<Vec<Arc<End>>> = IrqSpinLock::new(Vec::new());
    /// What each [`writer`] writes, in writes of [`WRITE_BYTES`].
    const WRITER_TOTAL: usize = 3 * STREAM_CAPACITY;
    /// One write: more than one bounce round (carried note 5: more than 4 KiB).
    const WRITE_BYTES: usize = BOUNCE_BYTES + 904;

    /// Writer `tag`'s byte number `i`: its parity is the writer's.
    fn tagged(tag: usize, i: usize) -> u8 {
        ((i % 120) * 2 + tag) as u8
    }

    /// One of two writers on one write end: writes [`WRITER_TOTAL`] tagged bytes in writes of
    /// [`WRITE_BYTES`], then lets its end go. Exits with 0, or 1 if it could not in 10 s.
    fn writer() {
        let (end, tag) = {
            let mut writers = WRITERS.lock();
            let end = writers.pop().expect("an end");
            (end, writers.len())
        };
        let bytes: Vec<u8> = (0..WRITER_TOTAL).map(|i| tagged(tag, i)).collect();
        let mut at = 0;
        let start = time::nanos_since_boot();
        while at < WRITER_TOTAL && time::nanos_since_boot() - start < 10 * SECOND {
            let to = (at + WRITE_BYTES).min(WRITER_TOTAL);
            if let Ok(n) = end.write(&bytes[at..to]) {
                at += n;
            }
            sched::yield_now();
        }
        drop(end);
        sched::exit(if at == WRITER_TOTAL { 0 } else { 1 })
    }

    ktest!(stream_two_writers_lose_nothing, {
        // Carried note 5 (7a final review): two writers on one write end (two handles to it,
        // as the programs of one job share its stdout), on two other cores, each writing more
        // than a bounce round at a time. Each one's bytes come out whole and in its order, and
        // end of input comes only after both have let the end go.
        let job = job();
        let (a, b) = create(&job).expect("room for a stream");
        *WRITERS.lock() = vec![a.clone(), a.clone()];
        drop(a);
        let here = interrupts::without_interrupts(percpu::index);
        let ids = [1, 2].map(|k| {
            let there = (here + k) % smp::cores();
            sched::spawn_kernel_on(there, writer, "stream-writer").expect("a thread")
        });
        let mut counts = [0usize; 2];
        let mut buf = vec![0u8; 2 * WRITE_BYTES];
        let start = time::nanos_since_boot();
        loop {
            match b.read(&mut buf) {
                Ok(n) => {
                    for &byte in &buf[..n] {
                        let tag = usize::from(byte & 1);
                        assert_eq!(
                            byte,
                            tagged(tag, counts[tag]),
                            "writer {tag}'s byte {} out of order",
                            counts[tag]
                        );
                        counts[tag] += 1;
                    }
                }
                Err(Error::ShouldWait) => sched::sleep(100_000),
                Err(Error::PeerClosed) => break,
                Err(e) => panic!("read: {e:?}"),
            }
            assert!(
                time::nanos_since_boot() - start < 20 * SECOND,
                "the writers took too long: {counts:?}"
            );
        }
        for id in ids {
            assert_eq!(sched::join_within(id, 15 * SECOND), ExitStatus::Exited(0));
        }
        assert_eq!(counts, [WRITER_TOTAL; 2], "every byte of both, once");
        assert!(WRITERS.lock().is_empty());
    });
    ktest!(one_way_stream_charges_one_ring, {
        // Phase 11 M2: one ring, so at least one ring's bytes and less than two rings'.
        let job = job();
        let before = job.usage().kernel_bytes;
        let (w, r) = create_one_way(&job).expect("room for a stream");
        let charged = job.usage().kernel_bytes;
        assert!(
            charged >= before + STREAM_CAPACITY as u64,
            "charged {charged}, from {before}"
        );
        assert!(
            charged < before + 2 * STREAM_CAPACITY as u64,
            "charged {charged}, from {before}: two rings"
        );
        assert_eq!(charged, heap::held(&job), "charged exactly its pages");
        drop((w, r));
        heap::settle_releases();
        assert_eq!(job.usage().kernel_bytes, before);
        assert_eq!(heap::overruns(), 0);
    });

    ktest!(one_way_stream_moves_bytes_one_way, {
        // End 0 writes, end 1 reads, in order; end 1 is never writable, end 0 never readable,
        // and each refuses the other direction, even for zero bytes.
        let job = job();
        let (w, r) = create_one_way(&job).expect("room for a stream");
        assert_eq!(w.signals(), SIG_WRITABLE);
        assert_eq!(r.signals(), 0);
        let bytes = pattern(0, 70_000);
        assert_eq!(w.write(&bytes), Ok(STREAM_CAPACITY));
        assert_eq!(w.signals(), 0, "full: not writable");
        assert_eq!(r.signals(), SIG_READABLE, "the read end is never writable");
        assert_eq!(r.write(&[1]), Err(Error::AccessDenied));
        let mut buf = vec![0u8; STREAM_CAPACITY];
        assert_eq!(w.read(&mut buf), Err(Error::AccessDenied));
        // Invariant C6: the missing direction is refused even for zero bytes, while the
        // direction an end has takes zero bytes as `Ok(0)`.
        assert_eq!(r.write(&[]), Err(Error::AccessDenied));
        assert_eq!(w.read(&mut []), Err(Error::AccessDenied));
        assert_eq!(w.write(&[]), Ok(0));
        assert_eq!(r.read(&mut []), Ok(0));
        assert_eq!(r.read(&mut buf[..10]), Ok(10));
        assert_eq!(buf[..10], bytes[..10]);
        assert_eq!(w.signals(), SIG_WRITABLE);
        assert_eq!(
            w.write(&bytes[STREAM_CAPACITY..STREAM_CAPACITY + 10]),
            Ok(10)
        );
        assert_eq!(r.read(&mut buf), Ok(STREAM_CAPACITY));
        assert_eq!(buf[..STREAM_CAPACITY - 10], bytes[10..STREAM_CAPACITY]);
        assert_eq!(
            buf[STREAM_CAPACITY - 10..],
            bytes[STREAM_CAPACITY..STREAM_CAPACITY + 10]
        );
        assert_eq!(r.read(&mut buf), Err(Error::ShouldWait));
        assert_eq!(w.signals() & SIG_READABLE, 0);
        assert_eq!(r.signals() & SIG_WRITABLE, 0);
    });

    ktest!(one_way_eof_when_writer_gone, {
        // The read end reads what was written, then end of input; the write end sees its
        // reader go as `PeerClosed`.
        let job = job();
        let (w, r) = create_one_way(&job).expect("room for a stream");
        assert_eq!(w.write(b"last"), Ok(4));
        drop(w);
        assert_eq!(r.signals(), SIG_READABLE | SIG_PEER_CLOSED);
        let mut buf = [0u8; 8];
        assert_eq!(r.read(&mut buf), Ok(4));
        assert_eq!(&buf[..4], b"last");
        assert_eq!(r.read(&mut buf), Err(Error::PeerClosed));
        let (w, r) = create_one_way(&job).expect("room for a stream");
        drop(r);
        assert_eq!(w.signals(), SIG_PEER_CLOSED);
        assert_eq!(w.write(b"x"), Err(Error::PeerClosed));
    });

    ktest!(stream_ids_differ_and_match, {
        // Each stream has its own id, both ends of one the same; flags and sides as made.
        let job = job();
        let (a, b) = create(&job).expect("room for a stream");
        let (w, r) = create_one_way(&job).expect("room for a stream");
        assert_eq!(a.id(), b.id());
        assert_eq!(w.id(), r.id());
        assert_ne!(a.id(), w.id());
        assert_eq!((a.side(), b.side(), w.side(), r.side()), (0, 1, 0, 1));
        assert_eq!((a.flags(), w.flags()), (0, sumi_abi::STREAM_ONE_WAY as u32));
    });

    ktest!(stream_end_ids_pair_up, {
        // `handle_info` (invariant H9): each end its own non-zero id, the peer the other's,
        // another stream's ends others still, and the peer kept after the other end closes.
        let job = job();
        let (a, b) = create(&job).expect("room for a stream");
        let (w, r) = create_one_way(&job).expect("room for a stream");
        assert!(a.end_id() != 0 && b.end_id() != 0);
        assert_ne!(a.end_id(), b.end_id());
        assert_eq!((a.peer_id(), b.peer_id()), (b.end_id(), a.end_id()));
        assert_eq!((w.peer_id(), r.peer_id()), (r.end_id(), w.end_id()));
        for id in [w.end_id(), r.end_id()] {
            assert!(id != a.end_id() && id != b.end_id());
        }
        let (w_id, r_id) = (w.end_id(), r.end_id());
        drop(r);
        assert_eq!((w.end_id(), w.peer_id()), (w_id, r_id));
    });
}
