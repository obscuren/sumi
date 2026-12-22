//! A socket's control channel, shared by every thread that uses the socket.
//!
//! What `netd` says (replies, events, the answers to `Accept`) all comes on the one channel,
//! and any thread may be the one a message is for. So:
//!
//! - **What was read is kept in one [`State`]**, behind a lock, and the channel is read only
//!   with the lock held. Whoever reads a message sorts it: a reply to the request it answers,
//!   an event into the error state or the inbox.
//! - **One thread at most, the waiter, waits on the channel** in the kernel. While there is
//!   one nobody else reads the channel, so no thread takes the message whose signal the
//!   waiter sleeps on. The others sleep on a futex, [`Control::turn`].
//! - **Whoever changed something tells the others.** A thread that sorted a message, or was
//!   the waiter and is not any more, marks the state as changed; letting go of the lock
//!   ([`Held`]) then moves `turn` on and wakes every sleeper. Each looks again for what it
//!   wants, and the first that finds no waiter becomes it. This happens on every way out (an
//!   answer, a deadline, an error), since it is `Held`'s `Drop` that does it.
//! - **No wakeup is lost.** A thread reads `turn` with the lock held, after it looked for what
//!   it wants, and `turn` moves only with the lock held. A change made after that look has
//!   moved `turn` by the time the thread sleeps, so `futex_wait` returns at once, or wakes it.
//! - **The lock is never held while a thread waits.** [`Held::unlocked`] is the one place
//!   where a thread waits, and it lets go first. Reads and writes of a TCP socket's streams do
//!   not take the lock at all until a stream has ended.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicU32, Ordering};

use sumi_abi::{Error, SIG_PEER_CLOSED, SIG_READABLE, SIG_WRITABLE, WAIT_FOREVER};
use sumi_proto::header::Header;
use sumi_proto::net::{
    self, Bind, EchoReply, Ipv4, LocalAddr, LocalAddrReply, Opt, PeerAddr, PeerAddrReply, Received,
    SetOption,
};
use sumi_proto::{OK, Status};

use crate::lock::{Mutex, MutexGuard};
use crate::socket::{Datagram, SendEnd};
use crate::{ErrorState, Failure, Handle, Kernel, Message, NetError, SMALL, close_all, encode};

/// The most datagrams or echo replies a socket keeps unread, and the most bytes of payload
/// they may hold together; later ones are dropped (UDP and ICMP are lossy), so a peer cannot
/// grow the client's heap without bound (at most 256 KiB, not 256 of the largest datagrams).
pub const INBOX_MAX: usize = 256;
pub const INBOX_BYTES: usize = 256 << 10;

/// How long [`Control::bind`] goes on trying to read an answer that holds a listen grant when
/// the read fails, as it does while the program has no room for it (its job's memory or its
/// handle table is full), and how long it pauses between tries. Long enough for a passing
/// shortage; past it a service had better fail and be started again than wait for ever.
const GRANT_READ_NS: u64 = 10_000_000_000;
const GRANT_READ_PAUSE_NS: u64 = 10_000_000;

/// An event kept for a later `recv`. A UDP socket's are all datagrams, an echo socket's all
/// echo replies.
pub(crate) enum Inbound {
    Datagram(Datagram),
    Echo(EchoReply),
}

impl Inbound {
    /// The payload bytes it holds, as [`INBOX_BYTES`] counts them.
    fn bytes(&self) -> usize {
        match self {
            Inbound::Datagram(d) => d.bytes.len(),
            Inbound::Echo(r) => r.payload.len(),
        }
    }
}

/// The events kept for a later `recv`, within [`INBOX_MAX`] and [`INBOX_BYTES`].
#[derive(Default)]
pub(crate) struct Inbox {
    queue: VecDeque<Inbound>,
    bytes: usize,
}

impl Inbox {
    /// Keeps `inbound` if it fits; else it is dropped.
    fn push(&mut self, inbound: Inbound) {
        let bytes = inbound.bytes();
        if self.queue.len() < INBOX_MAX && self.bytes + bytes <= INBOX_BYTES {
            self.bytes += bytes;
            self.queue.push_back(inbound);
        }
    }

    pub(crate) fn pop(&mut self) -> Option<Inbound> {
        let inbound = self.queue.pop_front()?;
        self.bytes -= inbound.bytes();
        Some(inbound)
    }

    /// The next datagram, taken.
    pub(crate) fn pop_datagram(&mut self) -> Option<Datagram> {
        loop {
            if let Inbound::Datagram(d) = self.pop()? {
                return Some(d);
            }
        }
    }

    /// A copy of the next datagram, which stays.
    pub(crate) fn peek_datagram(&self) -> Option<Datagram> {
        self.queue.iter().find_map(|inbound| match inbound {
            Inbound::Datagram(d) => Some(d.clone()),
            Inbound::Echo(_) => None,
        })
    }
}

/// A handle the client owns: closed when this drops.
pub(crate) struct Owned<K: Kernel> {
    pub(crate) k: K,
    pub(crate) h: Handle,
}

impl<K: Kernel> Drop for Owned<K> {
    fn drop(&mut self) {
        self.k.close(self.h);
    }
}

/// An `Accept` a listener has sent and no thread has taken the answer of yet, with the
/// client's ends of the objects sent with it (closed if this drops).
pub(crate) struct KeptAccept<K: Kernel> {
    pub(crate) txid: u32,
    pub(crate) rx: Owned<K>,
    pub(crate) tx: SendEnd<K>,
    pub(crate) control: Owned<K>,
    /// The answer's status and message, once it came.
    pub(crate) answer: Option<(Status, Vec<u8>)>,
}

/// An answered `Accept`, with the answer's status and message.
pub(crate) type Answered<K> = (KeptAccept<K>, (Status, Vec<u8>));

/// What the threads that use a socket share: what was read from its control channel and not
/// taken yet, and who waits.
pub(crate) struct State<K: Kernel> {
    pub(crate) inbox: Inbox,
    /// The requests waiting for a reply, by `txid`; `Some` once it came.
    replies: BTreeMap<u32, Option<(Status, Message)>>,
    /// A listener's `Accept`s, oldest first.
    pub(crate) accepts: Vec<KeptAccept<K>>,
    /// How many threads are in `accept`.
    pub(crate) accepting: usize,
    /// The last refusal among the replies nobody waits for (a split UDP socket's sends).
    pub(crate) refused: Option<Status>,
    /// A thread waits on the channel in the kernel, and alone may read it.
    waiter: bool,
    /// How many threads sleep on [`Control::turn`], or are about to.
    sleepers: usize,
    /// Something a sleeper may wait for happened since `turn` last moved.
    changed: bool,
}

impl<K: Kernel> State<K> {
    /// The oldest answered `Accept` and its answer, no longer kept.
    pub(crate) fn take_answered(&mut self) -> Option<Answered<K>> {
        let i = self.accepts.iter().position(|a| a.answer.is_some())?;
        let mut accept = self.accepts.remove(i);
        let answer = accept.answer.take()?;
        Some((accept, answer))
    }
}

/// How long a call goes on waiting.
pub(crate) struct Wait {
    deadline_ns: u64,
    /// The deadline was seen to pass: look once more at what there is, then give up.
    spent: bool,
}

impl Wait {
    /// A wait for a message until `deadline_ns`.
    pub(crate) fn until(deadline_ns: u64) -> Wait {
        Wait {
            deadline_ns,
            spent: false,
        }
    }

    /// Whether the deadline was seen to pass.
    pub(crate) fn spent(&self) -> bool {
        self.spent
    }
}

/// A socket's control channel (the client end), its error state, and what its threads share.
pub(crate) struct Control<K: Kernel> {
    pub(crate) k: K,
    pub(crate) socket: Owned<K>,
    pub(crate) errors: Arc<ErrorState>,
    state: Mutex<State<K>, K>,
    /// The futex the threads other than the waiter sleep on. It moves on (with the lock held)
    /// whenever something changed.
    turn: AtomicU32,
}

/// [`Control`]'s state, with the lock held. Dropping it wakes the sleepers if something
/// changed.
pub(crate) struct Held<'a, K: Kernel> {
    control: &'a Control<K>,
    /// `None` only while [`Held::unlocked`] runs.
    state: Option<MutexGuard<'a, State<K>, K>>,
}

impl<K: Kernel> Deref for Held<'_, K> {
    type Target = State<K>;

    fn deref(&self) -> &State<K> {
        self.state.as_ref().expect("the lock is held")
    }
}

impl<K: Kernel> DerefMut for Held<'_, K> {
    fn deref_mut(&mut self) -> &mut State<K> {
        self.state.as_mut().expect("the lock is held")
    }
}

impl<K: Kernel> Drop for Held<'_, K> {
    fn drop(&mut self) {
        self.release();
    }
}

impl<K: Kernel> Held<'_, K> {
    /// Lets go of the lock, and wakes the sleepers if something changed.
    fn release(&mut self) {
        let Some(mut state) = self.state.take() else {
            return;
        };
        let control = self.control;
        // With nobody asleep there is nobody to tell: a thread looks before it sleeps.
        let wake = core::mem::take(&mut state.changed) && state.sleepers > 0;
        if wake {
            // Relaxed: the lock orders it, and `futex_wait` reads the word itself.
            control.turn.fetch_add(1, Ordering::Relaxed);
        }
        drop(state);
        // After letting go, so that who wakes finds the lock free.
        if wake {
            control.k.futex_wake(&control.turn, u64::MAX);
        }
    }

    /// Runs `wait`, which may block, without the lock.
    fn unlocked<R>(&mut self, wait: impl FnOnce() -> R) -> R {
        self.release();
        let result = wait();
        self.state = Some(self.control.state.lock());
        result
    }

    /// Goes one step on while what the caller wants is not there: reads and sorts a message,
    /// or waits until there may be one, or until another thread has changed something. The
    /// caller then looks again. An error ends the call: [`NetError::Deadline`] once the
    /// wait's deadline has passed and nothing is queued, [`NetError::Reset`] once `netd` has
    /// closed the channel, any other failure to read it as itself.
    pub(crate) fn next(&mut self, wait: &mut Wait) -> Result<(), NetError> {
        self.step(wait, SIG_READABLE | SIG_PEER_CLOSED)
    }

    /// As [`next`](Self::next), for a caller that found the channel full: room in it is
    /// something to look at too.
    ///
    /// Room comes as `netd` takes requests, which it does only while it can answer them, so
    /// this goes on reading. If there is a waiter this thread sleeps like any other: `netd`
    /// answers nearly everything that fills the channel (all but a listener's 32 `Accept`s at
    /// most, of the 64 messages a channel holds), so the waiter has something to sort soon.
    pub(crate) fn next_or_room(&mut self, wait: &mut Wait) -> Result<(), NetError> {
        self.step(wait, SIG_READABLE | SIG_WRITABLE | SIG_PEER_CLOSED)
    }

    /// [`next`](Self::next), waiting on the channel for `signals`.
    fn step(&mut self, wait: &mut Wait, signals: u32) -> Result<(), NetError> {
        let control = self.control;
        if self.waiter {
            return self.sleep(wait);
        }
        match control.k.channel_read(control.socket.h) {
            Ok(m) => {
                self.sort(m);
                Ok(())
            }
            Err(Error::ShouldWait) => {
                self.waiter = true;
                let waited = self.unlocked(|| {
                    control
                        .k
                        .wait_one(control.socket.h, signals, wait.deadline_ns)
                });
                self.waiter = false;
                // Whether this thread leaves now or waits again, the others look whether one
                // of them must take over.
                self.changed = true;
                waited.map(|_| ()).map_err(NetError::from_error)
            }
            Err(e) => Err(self.unreadable(e)),
        }
    }

    /// Sleeps until another thread has changed something, while there is a waiter.
    fn sleep(&mut self, wait: &mut Wait) -> Result<(), NetError> {
        if wait.spent {
            return Err(NetError::Deadline);
        }
        let control = self.control;
        // With the lock held, and after the caller looked: see the module's docs.
        let turn = control.turn.load(Ordering::Relaxed);
        self.sleepers += 1;
        let woken = self.unlocked(|| control.k.futex_wait(&control.turn, turn, wait.deadline_ns));
        self.sleepers -= 1;
        match woken {
            // Others' messages may go on moving `turn`: they do not keep this thread here
            // past its deadline.
            Ok(()) | Err(Error::ValueChanged) => {
                wait.spent =
                    wait.deadline_ns != WAIT_FOREVER && control.k.clock_ns() >= wait.deadline_ns;
                Ok(())
            }
            // The caller looks once more: something may have come as the deadline passed.
            Err(Error::TimedOut) => {
                wait.spent = true;
                Ok(())
            }
            Err(e) => Err(NetError::from_error(e)),
        }
    }

    /// The channel cannot be read: what that means. Only `PeerClosed` is `netd` gone, and
    /// then no `Accept` still waiting is ever answered.
    fn unreadable(&mut self, e: Error) -> NetError {
        if e == Error::PeerClosed {
            self.control.errors.set_gone();
            self.accepts.retain(|a| a.answer.is_some());
            self.changed = true;
        }
        NetError::from_error(e)
    }

    /// Reads every queued message without waiting, unless there is a waiter, which reads them
    /// itself. The error is the channel's, if it cannot be read.
    fn drain(&mut self) -> Result<(), NetError> {
        while !self.waiter {
            match self.control.k.channel_read(self.control.socket.h) {
                Ok(m) => self.sort(m),
                Err(Error::ShouldWait) => break,
                Err(e) => return Err(self.unreadable(e)),
            }
        }
        Ok(())
    }

    /// Sorts a message read from the channel: an event (`txid` 0), the reply to a request or
    /// an `Accept` that waits for it, or a reply nobody waits for, which is discarded, its
    /// handles closed.
    fn sort(&mut self, m: Message) {
        self.changed = true;
        let control = self.control;
        let k = &control.k;
        let h = match Header::decode(&m.bytes) {
            Ok(h) => h,
            // Shorter than a header.
            Err(_) => return close_all(k, &m.handles),
        };
        if h.txid == 0 {
            close_all(k, &m.handles);
            return self.event(h, &m.bytes);
        }
        if let Some(reply @ None) = self.replies.get_mut(&h.txid) {
            *reply = Some((h.status, m));
            return;
        }
        // An `Accept`'s answer carries no handles.
        close_all(k, &m.handles);
        let asked = |a: &&mut KeptAccept<K>| a.txid == h.txid && a.answer.is_none();
        if let Some(accept) = self.accepts.iter_mut().find(asked) {
            accept.answer = Some((h.status, m.bytes));
        } else if h.status != OK {
            self.refused = Some(h.status);
        }
    }

    /// Takes an event into the error state or the inbox. An event of any other ordinal, or
    /// one that does not decode, is dropped.
    fn event(&mut self, h: Header, bytes: &[u8]) {
        let control = self.control;
        let errors = &control.errors;
        match h.ordinal {
            net::ERROR => {
                if let Ok(e) = net::Error::decode(bytes) {
                    errors.set_error(e.kind);
                }
            }
            net::CONNECTED => {
                if net::Connected::decode(bytes).is_ok() {
                    errors.set_connected();
                }
            }
            net::RECEIVED => {
                if let Ok(r) = Received::decode(bytes) {
                    self.inbox.push(Inbound::Datagram(Datagram {
                        addr: r.addr,
                        port: r.port,
                        bytes: r.bytes,
                    }));
                }
            }
            net::ECHO_REPLY => {
                if let Ok(r) = EchoReply::decode(bytes) {
                    self.inbox.push(Inbound::Echo(r));
                }
            }
            _ => {}
        }
    }

    /// Waits for the reply to `txid`: its status and the message, its handles the caller's. A
    /// wait that fails gives the reply up: it is discarded when it comes.
    fn reply(mut self, txid: u32, deadline_ns: u64) -> Result<(Status, Message), NetError> {
        let mut wait = Wait::until(deadline_ns);
        loop {
            if let Some(reply) = self.take_reply(txid) {
                return Ok(reply);
            }
            if let Err(e) = self.next(&mut wait) {
                self.give_up(txid);
                return Err(e);
            }
        }
    }

    /// As [`reply`](Self::reply), for a reply that brings back a handle the caller cannot do
    /// without. A read that fails leaves the message in the channel with its handles, so
    /// unless `netd` is gone or the deadline has passed it is tried again, until the deadline
    /// or for [`GRANT_READ_NS`], whichever ends first; then the error is the read's.
    fn reply_with_grant(
        mut self,
        txid: u32,
        deadline_ns: u64,
    ) -> Result<(Status, Message), NetError> {
        let mut wait = Wait::until(deadline_ns);
        // When to stop trying, while reads fail.
        let mut until = None;
        loop {
            if let Some(reply) = self.take_reply(txid) {
                return Ok(reply);
            }
            let e = match self.next(&mut wait) {
                Ok(()) => {
                    until = None;
                    continue;
                }
                Err(e) => e,
            };
            let now = self.control.k.clock_ns();
            let until = *until.get_or_insert(now.saturating_add(GRANT_READ_NS).min(deadline_ns));
            if matches!(e, NetError::Reset | NetError::Deadline) || now >= until {
                self.give_up(txid);
                return Err(e);
            }
            self.pause(now.saturating_add(GRANT_READ_PAUSE_NS).min(until));
        }
    }

    /// Sleeps until `deadline_ns`, without the lock.
    fn pause(&mut self, deadline_ns: u64) {
        let k = &self.control.k;
        // Nobody knows the word, so nobody wakes it: only the deadline ends this.
        let word = AtomicU32::new(0);
        let _ = self.unlocked(|| k.futex_wait(&word, 0, deadline_ns));
    }

    /// The reply to `txid`, if it came: no longer waited for.
    fn take_reply(&mut self, txid: u32) -> Option<(Status, Message)> {
        self.replies.get(&txid)?.as_ref()?;
        self.replies.remove(&txid).flatten()
    }

    /// Waits for the reply to `txid` no more.
    fn give_up(&mut self, txid: u32) {
        if let Some((_, m)) = self.replies.remove(&txid).flatten() {
            close_all(&self.control.k, &m.handles);
        }
    }
}

impl<K: Kernel> Control<K> {
    /// The control channel whose client end is `socket`.
    pub(crate) fn new(socket: Owned<K>) -> Control<K> {
        let state = State {
            inbox: Inbox::default(),
            replies: BTreeMap::new(),
            accepts: Vec::new(),
            accepting: 0,
            refused: None,
            waiter: false,
            sleepers: 0,
            changed: false,
        };
        Control {
            k: socket.k.clone(),
            state: Mutex::new(socket.k.clone(), state),
            socket,
            errors: Arc::new(ErrorState::default()),
            turn: AtomicU32::new(0),
        }
    }

    /// The shared state, with the lock held.
    pub(crate) fn enter(&self) -> Held<'_, K> {
        Held {
            control: self,
            state: Some(self.state.lock()),
        }
    }

    /// Waits until `deadline_ns` for `take` to find what it wants in the state.
    pub(crate) fn until<R>(
        &self,
        deadline_ns: u64,
        mut take: impl FnMut(&mut State<K>) -> Option<Result<R, NetError>>,
    ) -> Result<R, NetError> {
        let mut state = self.enter();
        let mut wait = Wait::until(deadline_ns);
        loop {
            if let Some(found) = take(&mut state) {
                return found;
            }
            state.next(&mut wait)?;
        }
    }

    /// Reads what is queued without waiting. A channel that cannot be read is not an error
    /// here: [`ErrorState`] says if `netd` is gone.
    pub(crate) fn poll(&self) {
        let _ = self.enter().drain();
    }

    /// What ended a stream with no error of its own: the `Error` event's error, [`NetError::Reset`]
    /// if `netd` is gone, else `None` (a clean end). `netd` queues the event before it closes
    /// the stream, so it is in the state or in the channel by now.
    ///
    /// A failure to find out (the channel cannot be read for now, the deadline) is the outer
    /// error, and says nothing of the connection.
    pub(crate) fn end_verdict(&self, deadline_ns: u64) -> Result<Option<NetError>, NetError> {
        let mut state = self.enter();
        let mut wait = Wait::until(deadline_ns);
        loop {
            let drained = state.drain();
            if let Some(kind) = self.errors.error() {
                return Ok(Some(NetError::from_kind(kind)));
            }
            match drained {
                Ok(()) => {}
                Err(NetError::Reset) => return Ok(Some(NetError::Reset)),
                Err(e) => return Err(e),
            }
            if !state.waiter {
                return Ok(None);
            }
            // The channel is the waiter's to read. With nothing in it there is no event;
            // else the waiter is about to sort what there is, or to leave it to this thread.
            let signals = SIG_READABLE | SIG_PEER_CLOSED;
            match self.k.wait_one(self.socket.h, signals, 0) {
                Ok(_) => state.sleep(&mut wait)?,
                Err(Error::TimedOut) => return Ok(None),
                Err(e) => return Err(NetError::from_error(e)),
            }
        }
    }

    /// Writes the request `msg` with `handles` on the channel, without waiting: its `txid`, or
    /// `None` if the channel is full. Unless it was sent, `handles` are still the caller's.
    /// `netd` gone is marked, though what it said before is still in the channel.
    pub(crate) fn write(
        &self,
        msg: &mut [u8],
        handles: &[Handle],
    ) -> Result<Option<u32>, NetError> {
        match crate::send(&self.k, self.socket.h, msg, handles) {
            Ok(txid) => Ok(Some(txid)),
            Err(Failure::Kernel(Error::ShouldWait)) => Ok(None),
            Err(f) => {
                if f == Failure::Kernel(Error::PeerClosed) {
                    self.errors.set_gone();
                }
                Err(f.into())
            }
        }
    }

    /// Sends the request `msg` with `handles`, waiting until `deadline_ns` for room if the
    /// channel is full: its `txid`, to wait for with [`Held::reply`]. On failure nothing was
    /// sent and `handles` are still the caller's.
    fn ask(
        &self,
        msg: &mut [u8],
        handles: &[Handle],
        deadline_ns: u64,
    ) -> Result<(Held<'_, K>, u32), NetError> {
        let mut state = self.enter();
        let mut wait = Wait::until(deadline_ns);
        let txid = loop {
            match self.write(msg, handles)? {
                Some(txid) => break txid,
                None => state.next_or_room(&mut wait)?,
            }
        };
        // The lock was held since the write: nobody can have read the reply.
        state.replies.insert(txid, None);
        Ok((state, txid))
    }

    /// Asks the request `msg` with `handles` (consumed: sent, or closed) and waits for its
    /// reply: the reply's bytes (handles that came with it are closed), or its status' error.
    fn request(
        &self,
        msg: Result<Vec<u8>, Status>,
        handles: &[Handle],
        deadline_ns: u64,
    ) -> Result<Vec<u8>, NetError> {
        let asked = msg
            .map_err(NetError::from_status)
            .and_then(|mut msg| self.ask(&mut msg, handles, deadline_ns));
        let (state, txid) = match asked {
            Ok(asked) => asked,
            Err(e) => {
                close_all(&self.k, handles);
                return Err(e);
            }
        };
        let (status, reply) = state.reply(txid, deadline_ns)?;
        close_all(&self.k, &reply.handles);
        if status == OK {
            Ok(reply.bytes)
        } else {
            Err(NetError::from_status(status))
        }
    }

    /// A request answered by a bare status header.
    pub(crate) fn request_ok(
        &self,
        msg: Result<Vec<u8>, Status>,
        handles: &[Handle],
        deadline_ns: u64,
    ) -> Result<(), NetError> {
        self.request(msg, handles, deadline_ns).map(|_| ())
    }

    pub(crate) fn local_addr(&self, deadline_ns: u64) -> Result<(Ipv4, u16), NetError> {
        let msg = encode(SMALL, |b| LocalAddr.encode(b));
        let reply = self.request(msg, &[], deadline_ns)?;
        let a = LocalAddrReply::decode(&reply).map_err(NetError::from_status)?;
        Ok((a.addr, a.port))
    }

    pub(crate) fn peer_addr(&self, deadline_ns: u64) -> Result<(Ipv4, u16), NetError> {
        let msg = encode(SMALL, |b| PeerAddr.encode(b));
        let reply = self.request(msg, &[], deadline_ns)?;
        let a = PeerAddrReply::decode(&reply).map_err(NetError::from_status)?;
        Ok((a.addr, a.port))
    }

    pub(crate) fn set_option(
        &self,
        option: Opt,
        value: u32,
        deadline_ns: u64,
    ) -> Result<(), NetError> {
        let msg = encode(SMALL, |b| SetOption { option, value }.encode(b));
        self.request_ok(msg, &[], deadline_ns)
    }

    /// `Bind`, showing the listen grant `grant` if it holds one (spec §5.4). `netd` hands the
    /// grant back in its reply, `OK` or a refusal, and it is put back in `grant`; a `Bind` that
    /// could not be sent leaves it there untouched. `grant` is empty afterwards only if the
    /// `Bind` was sent and its answer never read: the deadline passed, `netd` is gone, or the
    /// program had no room for the answer all the while [`Held::reply_with_grant`] tried.
    pub(crate) fn bind(
        &self,
        addr: Ipv4,
        port: u16,
        grant: &mut Option<Handle>,
        deadline_ns: u64,
    ) -> Result<(), NetError> {
        let mut msg =
            encode(SMALL, |b| Bind { addr, port }.encode(b)).map_err(NetError::from_status)?;
        let (state, txid) = self.ask(&mut msg, grant.as_slice(), deadline_ns)?;
        let sent = grant.take().is_some();
        let (status, reply) = if sent {
            state.reply_with_grant(txid, deadline_ns)?
        } else {
            state.reply(txid, deadline_ns)?
        };
        let mut back = reply.handles.into_iter();
        if sent {
            *grant = back.next();
        }
        back.for_each(|x| self.k.close(x));
        if status == OK {
            Ok(())
        } else {
            Err(NetError::from_status(status))
        }
    }
}
