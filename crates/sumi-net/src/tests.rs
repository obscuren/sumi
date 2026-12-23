//! Host tests of the client against a fake kernel. The fake keeps one handle table for every
//! "process"; a scripted `netd` sees each message the client writes, the moment it is written,
//! and answers by queuing replies and events. It has two modes:
//!
//! - [`Fake::new`]: for one thread. Nothing ever blocks: a wait on a signal that is not
//!   asserted is `TimedOut` at once, and a sleep on a futex moves the clock to its deadline.
//! - [`Fake::threaded`]: for real threads (`threads`). A wait blocks until what it waits for
//!   happens, or until the test moves the clock (`World::now`) to its deadline.

mod threads;

use std::boxed::Box;
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::vec;
use std::vec::Vec;

use sumi_abi::{
    Error, Handle, SIG_PEER_CLOSED, SIG_READABLE, SIG_WRITABLE, STREAM_CAPACITY,
    STREAM_READ_END_RIGHTS, STREAM_WRITE_END_RIGHTS, rights,
};
use sumi_proto::dir::{OnOpen, Open};
use sumi_proto::header::Header;
use sumi_proto::net::{
    self, Accepted, Bind, Connect, Connected, ErrKind, Iface, Kind, Listen, LocalAddrReply,
    Received, SendTo, SetOption, Socket, StatusReply,
};
use sumi_proto::net::{
    Configure, Failed, FileState, GrantList, Proto, Renew, Save, Setting, SocketList, SocketRow,
};
use sumi_proto::{BAD_MESSAGE, BUSY, NOT_FOUND, OK, Status, UNAVAILABLE, dns, from_error, kind};

use crate::control::GRANT_READ_PAUSE_NS;
use crate::{
    ConfigureGrant, INBOX_BYTES, INBOX_MAX, Kernel, Message, Net, NetError, Opt, TcpListener,
    TcpStream, UdpSocket,
};

const FOREVER: u64 = u64::MAX;
const PEER: net::Ipv4 = [10, 0, 2, 2];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Obj {
    Chan(usize),
    Stream(usize),
}

#[derive(Clone, Copy, Debug)]
struct End {
    obj: Obj,
    side: usize,
    rights: u32,
}

#[derive(Default)]
struct Chan {
    /// `queue[s]`: the messages side `s` reads.
    queue: [VecDeque<Message>; 2],
    open: [bool; 2],
}

#[derive(Default)]
struct Stream {
    buf: VecDeque<u8>,
    open: [bool; 2],
}

/// What the client wrote: the channel end it wrote on, the bytes, and the handles (moved to
/// `netd`: their new numbers) with the object end each is.
#[derive(Clone, Debug)]
struct Written {
    on: Handle,
    bytes: Vec<u8>,
    handles: Vec<Handle>,
    objs: Vec<(Obj, usize)>,
}

impl Written {
    fn header(&self) -> Header {
        Header::decode(&self.bytes).unwrap()
    }
}

type Script = Box<dyn FnMut(&mut World, &Written) + Send>;

#[derive(Default)]
struct World {
    next: u64,
    handles: BTreeMap<u64, End>,
    chans: Vec<Chan>,
    streams: Vec<Stream>,
    written: Vec<Written>,
    /// Kept by the script: the control channels' server ends `netd` got, in order.
    controls: Vec<Handle>,
    /// Kept by the script: the stream ends `netd` got (rx write end, tx read end), per socket.
    ends: Vec<(Handle, Handle)>,
    /// A channel end whose reads fail with this error (a failure other than `netd` gone).
    read_error: BTreeMap<u64, Error>,
    /// The time from which reads fail no more, if they ever stop.
    read_error_ends: Option<u64>,
    /// The time from which one read goes through although reads fail.
    one_read_at: Option<u64>,
    /// What `netd` sends as the client's next waits begin, on the channel each waits on: the
    /// messages of the first wait, then those of the next.
    arrivals: VecDeque<Vec<Vec<u8>>>,
    /// How many more channel writes find the queue full (`ShouldWait`).
    full_writes: usize,
    /// Channel ends whose peer's queue is full until a test says otherwise: a write is
    /// `ShouldWait`, and `SIG_WRITABLE` is not asserted.
    full: Vec<Handle>,
    /// The clock (`clock_ns`): stands still unless a test moves it.
    now: u64,
    /// Every wait the client made: the handle and the deadline it gave.
    waits: Vec<(Handle, u64)>,
    /// Kept by the script: requests it answers later, with the answer to give.
    held: Vec<(Written, Vec<u8>)>,
    /// The threads blocked in `wait_one` now, by the handle each waits on.
    blocked: Vec<Handle>,
    /// The threads asleep in `futex_wait` now, oldest first: the word's address, and a ticket
    /// that a wake takes away.
    asleep: Vec<(usize, u64)>,
    /// The last ticket given.
    tickets: u64,
}

impl World {
    fn handle(&mut self, obj: Obj, side: usize, rights: u32) -> Handle {
        self.next += 1;
        self.handles.insert(self.next, End { obj, side, rights });
        Handle(self.next)
    }

    fn end(&self, h: Handle) -> Result<End, Error> {
        self.handles.get(&h.0).copied().ok_or(Error::BadHandle)
    }

    fn new_channel(&mut self) -> (Handle, Handle) {
        let i = self.chans.len();
        self.chans.push(Chan {
            open: [true, true],
            ..Chan::default()
        });
        let all = rights::READ | rights::WRITE | rights::WAIT | rights::TRANSFER;
        (
            self.handle(Obj::Chan(i), 0, all),
            self.handle(Obj::Chan(i), 1, all),
        )
    }

    /// Moves `h` to a new handle number, as a channel message moves a handle between
    /// processes: the old number is no longer valid (sending or closing it again is caught).
    fn move_handle(&mut self, h: Handle) -> Result<Handle, Error> {
        let e = self.handles.remove(&h.0).ok_or(Error::BadHandle)?;
        Ok(self.handle(e.obj, e.side, e.rights))
    }

    /// Queues `bytes` and `handles` (moved) for the reader of the channel end `h` itself (a
    /// reply on the end the client wrote on).
    fn deliver_to(&mut self, h: Handle, bytes: Vec<u8>, handles: Vec<Handle>) {
        let End { obj, side, .. } = self.end(h).unwrap();
        let Obj::Chan(i) = obj else {
            panic!("not a channel")
        };
        let handles = handles
            .into_iter()
            .map(|x| self.move_handle(x).expect("netd holds what it hands back"))
            .collect();
        self.chans[i].queue[side].push_back(Message { bytes, handles });
    }

    /// Queues a message for the peer of the channel end `h` (an event `netd` sends on a
    /// control channel's server end).
    fn send_from(&mut self, h: Handle, bytes: Vec<u8>) {
        let End { obj, side, .. } = self.end(h).unwrap();
        let Obj::Chan(i) = obj else {
            panic!("not a channel")
        };
        self.chans[i].queue[side ^ 1].push_back(Message {
            bytes,
            handles: vec![],
        });
    }

    fn close(&mut self, h: Handle) {
        if let Some(End { obj, side, .. }) = self.handles.remove(&h.0) {
            match obj {
                Obj::Chan(i) => {
                    self.chans[i].open[side] = false;
                    // What nobody can read any more goes, with the handles in it.
                    for m in std::mem::take(&mut self.chans[i].queue[side]) {
                        m.handles.into_iter().for_each(|x| self.close(x));
                    }
                }
                Obj::Stream(i) => self.streams[i].open[side] = false,
            }
        }
    }

    fn peer_open(&self, e: End) -> bool {
        match e.obj {
            Obj::Chan(i) => self.chans[i].open[e.side ^ 1],
            Obj::Stream(i) => self.streams[i].open[e.side ^ 1],
        }
    }

    fn stream_write(&mut self, h: Handle, bytes: &[u8]) -> Result<usize, Error> {
        let e = self.end(h)?;
        let Obj::Stream(i) = e.obj else {
            return Err(Error::WrongType);
        };
        if e.rights & rights::WRITE == 0 {
            return Err(Error::AccessDenied);
        }
        if !self.peer_open(e) {
            return Err(Error::PeerClosed);
        }
        let s = &mut self.streams[i];
        let room = STREAM_CAPACITY - s.buf.len();
        if room == 0 {
            return Err(Error::ShouldWait);
        }
        let n = bytes.len().min(room);
        s.buf.extend(&bytes[..n]);
        Ok(n)
    }

    /// Reads from a stream end; unless `take`, the bytes stay.
    fn stream_read(&mut self, h: Handle, buf: &mut [u8], take: bool) -> Result<usize, Error> {
        let e = self.end(h)?;
        let Obj::Stream(i) = e.obj else {
            return Err(Error::WrongType);
        };
        if e.rights & rights::READ == 0 {
            return Err(Error::AccessDenied);
        }
        let open = self.peer_open(e);
        let s = &mut self.streams[i];
        if s.buf.is_empty() {
            return Err(if open {
                Error::ShouldWait
            } else {
                Error::PeerClosed
            });
        }
        let n = buf.len().min(s.buf.len());
        for (d, b) in buf.iter_mut().zip(&s.buf) {
            *d = *b;
        }
        if take {
            s.buf.drain(..n);
        }
        Ok(n)
    }

    /// The signals the object of `h` asserts.
    fn asserted(&self, h: Handle) -> Result<u32, Error> {
        let e = self.end(h)?;
        let peer = self.peer_open(e);
        let mut asserted = if peer { 0 } else { SIG_PEER_CLOSED };
        if matches!(e.obj, Obj::Chan(_)) && peer && !self.full.contains(&h) {
            // `full_writes` ends by the next write.
            asserted |= SIG_WRITABLE;
        }
        match e.obj {
            Obj::Chan(i) if !self.chans[i].queue[e.side].is_empty() => asserted |= SIG_READABLE,
            Obj::Stream(i) if e.side == 1 && !self.streams[i].buf.is_empty() => {
                asserted |= SIG_READABLE
            }
            Obj::Stream(i)
                if e.side == 0 && peer && self.streams[i].buf.len() < STREAM_CAPACITY =>
            {
                asserted |= SIG_WRITABLE
            }
            _ => {}
        }
        Ok(asserted)
    }

    /// The requests of `ordinal` written so far.
    fn count(&self, ordinal: u32) -> usize {
        self.written
            .iter()
            .filter(|m| m.header().ordinal == ordinal)
            .count()
    }

    /// Answers the request the script held at `i`.
    fn answer_held(&mut self, i: usize) {
        let (req, answer) = self.held.remove(i);
        body_reply(self, &req, answer);
    }
}

/// The fake kernel: a shared world and the scripted `netd`.
#[derive(Clone)]
struct Fake {
    world: Arc<Mutex<World>>,
    script: Arc<Mutex<Script>>,
    /// Notified after every change to the world.
    changed: Arc<Condvar>,
    /// Whether waits block (the threaded mode).
    blocks: bool,
}

impl Fake {
    fn new(script: impl FnMut(&mut World, &Written) + Send + 'static) -> Fake {
        Fake {
            world: Arc::new(Mutex::new(World::default())),
            script: Arc::new(Mutex::new(Box::new(script))),
            changed: Arc::new(Condvar::new()),
            blocks: false,
        }
    }

    /// A fake whose waits block, for tests with real threads.
    fn threaded(script: impl FnMut(&mut World, &Written) + Send + 'static) -> Fake {
        Fake {
            blocks: true,
            ..Fake::new(script)
        }
    }

    /// The world. (A test that failed with it locked still closes its sockets as it unwinds:
    /// that must not panic again.)
    fn lock(&self) -> MutexGuard<'_, World> {
        self.world.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait_for_change<'a>(&self, w: MutexGuard<'a, World>) -> MutexGuard<'a, World> {
        self.changed.wait(w).unwrap_or_else(PoisonError::into_inner)
    }

    fn with<R>(&self, f: impl FnOnce(&mut World) -> R) -> R {
        let result = f(&mut self.lock());
        self.changed.notify_all();
        result
    }

    /// Blocks until the world changes: `None` in the mode for one thread, where nothing can
    /// change it, and once the clock is at `deadline_ns`.
    fn blocked<'a>(
        &self,
        w: MutexGuard<'a, World>,
        deadline_ns: u64,
    ) -> Option<MutexGuard<'a, World>> {
        if !self.blocks || w.now >= deadline_ns {
            return None;
        }
        Some(self.wait_for_change(w))
    }

    /// In the threaded mode, lets other threads run at the edges of a kernel call, now and
    /// then for longer, so that calls meet in many orders.
    fn jitter(&self) {
        static ROLLS: AtomicU32 = AtomicU32::new(1);
        if !self.blocks {
            return;
        }
        let roll = ROLLS
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_mul(0x9E37_79B9)
            >> 27;
        match roll {
            0 => std::thread::sleep(std::time::Duration::from_micros(20)),
            1..=9 => (0..roll).for_each(|_| std::thread::yield_now()),
            _ => {}
        }
    }

    /// A `Net` over a fresh fake connection.
    fn net(&self) -> Net<Fake> {
        let (client, _server) = self.with(|w| w.new_channel());
        Net::from_connection(self.clone(), client)
    }
}

impl Kernel for Fake {
    fn channel_create(&self) -> Result<(Handle, Handle), Error> {
        Ok(self.with(|w| w.new_channel()))
    }

    fn stream_create_one_way(&self) -> Result<(Handle, Handle), Error> {
        Ok(self.with(|w| {
            let i = w.streams.len();
            w.streams.push(Stream {
                buf: VecDeque::new(),
                open: [true, true],
            });
            (
                w.handle(Obj::Stream(i), 0, STREAM_WRITE_END_RIGHTS),
                w.handle(Obj::Stream(i), 1, STREAM_READ_END_RIGHTS),
            )
        }))
    }

    fn channel_write(&self, h: Handle, bytes: &[u8], handles: &[Handle]) -> Result<(), Error> {
        self.jitter();
        // `netd` sees the message at once: requests reach it in the order they are written.
        let mut script = self.script.lock().unwrap_or_else(PoisonError::into_inner);
        self.with(|w| {
            let e = w.end(h)?;
            if !matches!(e.obj, Obj::Chan(_)) {
                return Err(Error::WrongType);
            }
            for x in handles {
                w.end(*x)?;
            }
            if !w.peer_open(e) {
                return Err(Error::PeerClosed);
            }
            if w.full.contains(&h) {
                return Err(Error::ShouldWait);
            }
            if w.full_writes > 0 {
                w.full_writes -= 1;
                return Err(Error::ShouldWait);
            }
            // The handles move to `netd`: `written` names them by their new numbers, and the
            // client's are no longer valid.
            let moved = handles
                .iter()
                .map(|&x| w.move_handle(x))
                .collect::<Result<Vec<_>, _>>()?;
            let objs = moved.iter().map(|&x| ident(w, x)).collect();
            let written = Written {
                on: h,
                bytes: bytes.to_vec(),
                handles: moved,
                objs,
            };
            w.written.push(written.clone());
            script(w, &written);
            Ok(())
        })?;
        drop(script);
        self.jitter();
        Ok(())
    }

    fn channel_read(&self, h: Handle) -> Result<Message, Error> {
        self.jitter();
        self.with(|w| {
            let e = w.end(h)?;
            let failing = w.read_error_ends.is_none_or(|end| w.now < end);
            if let Some(&err) = w.read_error.get(&h.0).filter(|_| failing) {
                let now = w.now;
                if w.one_read_at.take_if(|at| now >= *at).is_none() {
                    return Err(err);
                }
            }
            let Obj::Chan(i) = e.obj else {
                return Err(Error::WrongType);
            };
            if let Some(m) = w.chans[i].queue[e.side].pop_front() {
                return Ok(m);
            }
            if w.peer_open(e) {
                Err(Error::ShouldWait)
            } else {
                Err(Error::PeerClosed)
            }
        })
    }

    fn stream_read(&self, h: Handle, buf: &mut [u8]) -> Result<usize, Error> {
        self.jitter();
        self.with(|w| w.stream_read(h, buf, true))
    }

    fn stream_peek(&self, h: Handle, buf: &mut [u8]) -> Result<usize, Error> {
        self.jitter();
        self.with(|w| w.stream_read(h, buf, false))
    }

    fn stream_write(&self, h: Handle, bytes: &[u8]) -> Result<usize, Error> {
        self.jitter();
        self.with(|w| w.stream_write(h, bytes))
    }

    fn wait_one(&self, h: Handle, signals: u32, deadline_ns: u64) -> Result<u32, Error> {
        self.jitter();
        let mut w = self.lock();
        w.waits.push((h, deadline_ns));
        for bytes in w.arrivals.pop_front().unwrap_or_default() {
            w.deliver_to(h, bytes, vec![]);
        }
        let mut listed = false;
        let result = loop {
            // The wait follows the handle: closed by another thread, it is `BadHandle`.
            match w.asserted(h) {
                Ok(asserted) if asserted & signals == 0 => {}
                other => break other,
            }
            if self.blocks && w.now < deadline_ns && !listed {
                listed = true;
                w.blocked.push(h);
                self.changed.notify_all();
            }
            match self.blocked(w, deadline_ns) {
                Some(again) => w = again,
                None => {
                    w = self.lock();
                    break Err(Error::TimedOut);
                }
            }
        };
        if listed {
            let i = w.blocked.iter().position(|&x| x == h).unwrap();
            w.blocked.remove(i);
        }
        drop(w);
        self.jitter();
        result
    }

    fn futex_wait(&self, word: &AtomicU32, expected: u32, deadline_ns: u64) -> Result<(), Error> {
        self.jitter();
        let mut w = self.lock();
        // Checked with the world locked, as a wake is made: a wake after the word changed
        // finds this thread asleep, or the word changed.
        if word.load(Ordering::SeqCst) != expected {
            return Err(Error::ValueChanged);
        }
        w.tickets += 1;
        let mine = (word.as_ptr() as usize, w.tickets);
        w.asleep.push(mine);
        self.changed.notify_all();
        let result = loop {
            if !w.asleep.contains(&mine) {
                break Ok(());
            }
            match self.blocked(w, deadline_ns) {
                Some(again) => w = again,
                None => {
                    w = self.lock();
                    // A wake that came as the deadline passed counts.
                    let Some(i) = w.asleep.iter().position(|&x| x == mine) else {
                        break Ok(());
                    };
                    w.asleep.remove(i);
                    if !self.blocks {
                        // It slept until then: nobody else could have woken it.
                        assert_ne!(deadline_ns, FOREVER, "asleep for ever");
                        w.now = w.now.max(deadline_ns);
                    }
                    break Err(Error::TimedOut);
                }
            }
        };
        drop(w);
        self.jitter();
        result
    }

    fn futex_wake(&self, word: &AtomicU32, count: u64) {
        self.jitter();
        self.with(|w| {
            let mut left = count;
            w.asleep.retain(|&(addr, _)| {
                let woken = addr == word.as_ptr() as usize && left > 0;
                left -= u64::from(woken);
                !woken
            });
        });
    }

    fn clock_ns(&self) -> u64 {
        self.with(|w| w.now)
    }

    /// The client closes `h`: a handle it does not hold (closed already, or sent) is a bug.
    fn close(&self, h: Handle) {
        self.jitter();
        self.with(|w| {
            assert!(
                w.handles.contains_key(&h.0),
                "the client closed {h:?}, which it does not hold"
            );
            w.close(h);
        });
    }
}

/// The object end `h` is (a handle keeps it when it moves).
fn ident(w: &World, h: Handle) -> (Obj, usize) {
    let e = w.end(h).expect("a handle held");
    (e.obj, e.side)
}

fn ok_reply(w: &mut World, req: &Written) {
    let reply = req.header().reply(OK);
    let mut buf = [0u8; 16];
    reply.encode(&mut buf).unwrap();
    w.deliver_to(req.on, buf.to_vec(), vec![]);
}

fn status_reply(w: &mut World, req: &Written, status: Status) {
    let mut buf = [0u8; 16];
    req.header().reply(status).encode(&mut buf).unwrap();
    w.deliver_to(req.on, buf.to_vec(), vec![]);
}

/// A body reply: `encoded` is the reply message (txid 0), given the request's txid.
fn body_reply(w: &mut World, req: &Written, mut encoded: Vec<u8>) {
    sumi_proto::header::set_txid(&mut encoded, req.header().txid).unwrap();
    w.deliver_to(req.on, encoded, vec![]);
}

fn event<F: Fn(&mut [u8]) -> Result<usize, Status>>(f: F) -> Vec<u8> {
    let mut buf = vec![0u8; 70_000];
    let n = f(&mut buf).unwrap();
    buf.truncate(n);
    buf
}

fn error_event(kind: ErrKind) -> Vec<u8> {
    event(|b| net::Error { kind }.encode(b))
}

const LATE: LocalAddrReply = LocalAddrReply {
    addr: [9, 9, 9, 9],
    port: 9,
};

/// A reply to a request nobody waits for any more.
fn late_reply() -> Vec<u8> {
    let mut reply = event(|b| LATE.encode(b));
    sumi_proto::header::set_txid(&mut reply, u32::MAX).unwrap();
    reply
}

/// A bare status reply that hands `req`'s handles back, as `netd` answers every `Bind`.
fn handing_back(w: &mut World, req: &Written, status: Status) {
    let mut buf = [0u8; 16];
    req.header().reply(status).encode(&mut buf).unwrap();
    w.deliver_to(req.on, buf.to_vec(), req.handles.clone());
}

/// The usual `netd`: answers `Socket` and `Connect` with `OK`, keeps the handles, and sends
/// `Connected` after a TCP connect (or `connect_error`'s event instead); answers `Bind` `OK`,
/// handing its grant back.
fn netd(connect_error: Option<ErrKind>) -> impl FnMut(&mut World, &Written) + Send {
    move |w, req| match req.header().ordinal {
        net::BIND => handing_back(w, req, OK),
        net::SOCKET => {
            w.controls.push(req.handles[0]);
            ok_reply(w, req);
        }
        net::CONNECT => {
            ok_reply(w, req);
            if req.handles.len() == 2 {
                w.ends.push((req.handles[0], req.handles[1]));
                let ctl = *w.controls.last().unwrap();
                match connect_error {
                    None => w.send_from(ctl, event(|b| Connected.encode(b))),
                    Some(kind) => w.send_from(ctl, error_event(kind)),
                }
            }
        }
        _ => ok_reply(w, req),
    }
}

/// A connected stream, and what `netd` holds: its control server end and its stream ends.
fn connected() -> (Fake, TcpStream<Fake>, Handle, (Handle, Handle)) {
    let fake = Fake::new(netd(None));
    let net = fake.net();
    let stream = TcpStream::connect(&net, PEER, 80, FOREVER).unwrap();
    let (ctl, ends) = fake.with(|w| (w.controls[0], w.ends[0]));
    (fake, stream, ctl, ends)
}

#[test]
fn connect_sends_two_one_way_ends() {
    let (fake, stream, ctl, _) = connected();
    fake.with(|w| {
        let socket = &w.written[0];
        assert_eq!(socket.header().ordinal, net::SOCKET);
        assert_eq!(Socket::decode(&socket.bytes).unwrap().kind, Kind::TcpStream);
        assert_eq!(socket.handles, vec![ctl]);

        let connect = w
            .written
            .iter()
            .find(|m| m.header().ordinal == net::CONNECT)
            .unwrap();
        assert_eq!(
            Connect::decode(&connect.bytes).unwrap(),
            Connect {
                addr: PEER,
                port: 80
            }
        );
        assert_eq!(connect.handles.len(), Connect::HANDLES_TCP);
        let rx_far = w.end(connect.handles[0]).unwrap();
        let tx_far = w.end(connect.handles[1]).unwrap();
        // The receive stream's write end (end 0), then the send stream's read end (end 1),
        // of two different streams, each with exactly its one direction.
        assert_eq!((rx_far.side, rx_far.rights), (0, STREAM_WRITE_END_RIGHTS));
        assert_eq!((tx_far.side, tx_far.rights), (1, STREAM_READ_END_RIGHTS));
        assert_ne!(rx_far.obj, tx_far.obj);

        // The client keeps the receive stream's read end and the send stream's write end.
        let rx = w.end(stream.rx.h).unwrap();
        let tx = w.end(stream.tx.h).unwrap();
        assert_eq!((rx.obj, rx.side), (rx_far.obj, 1));
        assert_eq!((tx.obj, tx.side), (tx_far.obj, 0));
        // The control channel's client end is the peer of what netd got.
        let c = w.end(stream.control.socket.h).unwrap();
        let s = w.end(ctl).unwrap();
        assert_eq!((c.obj, c.side ^ 1), (s.obj, s.side));
    });
    assert!(stream.state().is_connected());
}

#[test]
fn bytes_flow_both_ways() {
    let (fake, stream, _, (rx_w, tx_r)) = connected();
    assert_eq!(stream.write(b"GET /", FOREVER), Ok(5));
    fake.with(|w| w.stream_write(rx_w, b"200").unwrap());
    let mut buf = [0u8; 8];
    assert_eq!(stream.read(&mut buf, FOREVER), Ok(3));
    assert_eq!(&buf[..3], b"200");
    let mut sent = [0u8; 8];
    assert_eq!(fake.stream_read(tx_r, &mut sent), Ok(5));
    // Nothing more yet: the wait runs out.
    assert_eq!(stream.read(&mut buf, 0), Err(NetError::Deadline));
}

/// What `netd` finds in the send stream whose read end is `tx_r`.
fn sent(fake: &Fake, tx_r: Handle) -> Vec<u8> {
    let mut buf = vec![0; STREAM_CAPACITY];
    let n = fake.stream_read(tx_r, &mut buf).unwrap_or(0);
    buf.truncate(n);
    buf
}

#[test]
fn a_vectored_write_sends_every_buffer() {
    let (fake, stream, _, (_, tx_r)) = connected();
    let bufs: [&[u8]; 5] = [b"", b"change", b"", b" cipher", b" alert"];
    assert_eq!(stream.write_vectored(bufs, FOREVER), Ok(19));
    assert_eq!(sent(&fake, tx_r), b"change cipher alert");
    // Nothing to write is written at once.
    assert_eq!(stream.write_vectored([], FOREVER), Ok(0));
    assert_eq!(stream.write_vectored([&b""[..], b""], FOREVER), Ok(0));
    assert_eq!(sent(&fake, tx_r), b"");
}

/// A buffer written in part is the last: what follows it may not go out before its rest.
#[test]
fn a_vectored_write_ends_with_a_short_one() {
    let (fake, stream, _, (_, tx_r)) = connected();
    let most = vec![1; STREAM_CAPACITY - 4];
    let bufs: [&[u8]; 3] = [&most, b"123456", b"after"];
    assert_eq!(stream.write_vectored(bufs, FOREVER), Ok(STREAM_CAPACITY));
    assert!(fake.with(|w| w.waits.iter().all(|&(h, _)| h != stream.tx.h)));
    assert!(sent(&fake, tx_r).ends_with(b"\x011234"));
}

/// The stream is full after the first buffer: the wait for the second is the call's own, and
/// once it ran out the first still counts. With nothing written, it is `write`'s error.
#[test]
fn a_vectored_write_has_one_deadline() {
    for deadline in [0, 500] {
        let (fake, stream, _, (_, tx_r)) = connected();
        let all = vec![1; STREAM_CAPACITY];
        let bufs: [&[u8]; 2] = [&all, b"more"];
        assert_eq!(stream.write_vectored(bufs, deadline), Ok(STREAM_CAPACITY));
        assert_eq!(
            stream.write_vectored(bufs, deadline),
            Err(NetError::Deadline)
        );
        let waited = |w: &mut World| {
            let on_tx = w.waits.iter().filter(|(h, _)| *h == stream.tx.h);
            on_tx.map(|&(_, until)| until).collect::<Vec<_>>()
        };
        assert_eq!(fake.with(waited), [deadline; 2]);
        assert_eq!(sent(&fake, tx_r), all);
    }
}

/// `netd` goes between two buffers: the first one's bytes count, and the next write has the
/// error.
#[test]
fn a_vectored_write_keeps_an_error_for_the_next() {
    let (fake, stream, ctl, (rx_w, tx_r)) = connected();
    let bufs = [&b"first"[..], b"second"].into_iter().enumerate();
    let bufs = bufs.map(|(i, buf)| {
        if i == 1 {
            fake.with(|w| [ctl, rx_w, tx_r].map(|h| w.close(h)));
        }
        buf
    });
    assert_eq!(stream.write_vectored(bufs, FOREVER), Ok(5));
    assert_eq!(
        stream.write_vectored([&b"x"[..], b"y"], FOREVER),
        Err(NetError::Reset)
    );
}

#[test]
fn error_event_becomes_reset_at_eof() {
    let (fake, stream, ctl, (rx_w, tx_r)) = connected();
    fake.with(|w| {
        w.stream_write(rx_w, b"partial").unwrap();
        // netd queues the event first, then closes its stream ends.
        w.send_from(ctl, error_event(ErrKind::Reset));
        w.close(rx_w);
        w.close(tx_r);
    });
    let mut buf = [0u8; 16];
    // What arrived before the reset is read first.
    assert_eq!(stream.read(&mut buf, FOREVER), Ok(7));
    assert_eq!(stream.read(&mut buf, FOREVER), Err(NetError::Reset));
    assert_eq!(stream.read(&mut buf, FOREVER), Err(NetError::Reset));
    assert_eq!(stream.write(b"x", FOREVER), Err(NetError::Reset));
    assert_eq!(stream.state().error(), Some(ErrKind::Reset));
}

#[test]
fn each_error_kind_maps_at_eof() {
    for (kind, err) in [
        (ErrKind::Refused, NetError::Refused),
        (ErrKind::TimedOut, NetError::TimedOut),
        (ErrKind::Unreachable, NetError::Unreachable),
    ] {
        let (fake, stream, ctl, (rx_w, _)) = connected();
        fake.with(|w| {
            w.send_from(ctl, error_event(kind));
            w.close(rx_w);
        });
        assert_eq!(stream.read(&mut [0u8; 4], FOREVER), Err(err));
    }
}

#[test]
fn clean_eof_without_event() {
    let (fake, stream, _, (rx_w, _)) = connected();
    fake.with(|w| {
        w.stream_write(rx_w, b"bye").unwrap();
        // The peer's FIN: netd closes its write end, and keeps the control channel.
        w.close(rx_w);
    });
    let mut buf = [0u8; 16];
    assert_eq!(stream.read(&mut buf, FOREVER), Ok(3));
    assert_eq!(stream.read(&mut buf, FOREVER), Ok(0));
    assert_eq!(stream.read(&mut buf, FOREVER), Ok(0));
    assert_eq!(stream.state().error(), None);
    // The client may still write: its send stream stands.
    assert_eq!(stream.write(b"ok", FOREVER), Ok(2));
}

#[test]
fn replies_and_events_are_kept_apart() {
    // netd answers LocalAddr with, in order: a stale reply (another txid), an Error event, the
    // real reply.
    let fake = Fake::new(
        move |w: &mut World, req: &Written| match req.header().ordinal {
            net::LOCAL_ADDR => {
                let ctl = *w.controls.last().unwrap();
                let mut stale = event(|b| {
                    LocalAddrReply {
                        addr: [9; 4],
                        port: 9,
                    }
                    .encode(b)
                });
                sumi_proto::header::set_txid(&mut stale, req.header().txid.wrapping_add(1000))
                    .unwrap();
                w.deliver_to(req.on, stale, vec![]);
                w.send_from(ctl, error_event(ErrKind::Reset));
                body_reply(
                    w,
                    req,
                    event(|b| {
                        LocalAddrReply {
                            addr: [10, 0, 2, 15],
                            port: 49152,
                        }
                        .encode(b)
                    }),
                );
            }
            _ => netd(None)(w, req),
        },
    );
    let net = fake.net();
    let stream = TcpStream::connect(&net, PEER, 80, FOREVER).unwrap();
    assert_eq!(stream.state().error(), None);
    assert_eq!(stream.local_addr(FOREVER), Ok(([10, 0, 2, 15], 49152)));
    // The event went to the error state, not into the reply.
    assert_eq!(stream.state().error(), Some(ErrKind::Reset));
    let rx_w = fake.with(|w| w.ends[0].0);
    fake.with(|w| w.close(rx_w));
    assert_eq!(stream.read(&mut [0u8; 4], FOREVER), Err(NetError::Reset));
}

#[test]
fn datagrams_wait_in_the_inbox_while_a_reply_is_awaited() {
    let fake = Fake::new(
        move |w: &mut World, req: &Written| match req.header().ordinal {
            net::SEND_TO => {
                let ctl = *w.controls.last().unwrap();
                let sent = SendTo::decode(&req.bytes).unwrap();
                // The answer comes back as an event before the send's reply.
                w.send_from(
                    ctl,
                    event(|b| {
                        Received {
                            addr: sent.addr,
                            port: sent.port,
                            bytes: b"pong".to_vec(),
                        }
                        .encode(b)
                    }),
                );
                ok_reply(w, req);
            }
            _ => netd(None)(w, req),
        },
    );
    let net = fake.net();
    let udp = UdpSocket::bind(&net, [0; 4], 0, &mut None, FOREVER).unwrap();
    udp.send_to([10, 0, 2, 3], 53, b"ping", FOREVER).unwrap();
    let got = udp.recv_from(FOREVER).unwrap();
    assert_eq!(
        (got.addr, got.port, &got.bytes[..]),
        ([10, 0, 2, 3], 53, &b"pong"[..])
    );
    assert_eq!(udp.recv_from(0), Err(NetError::Deadline));
    fake.with(|w| {
        let bind = w
            .written
            .iter()
            .find(|m| m.header().ordinal == net::BIND)
            .unwrap();
        assert!(bind.handles.is_empty());
        assert_eq!(Socket::decode(&w.written[0].bytes).unwrap().kind, Kind::Udp);
    });
}

#[test]
fn netd_gone_is_reset() {
    let (fake, stream, ctl, (rx_w, tx_r)) = connected();
    fake.with(|w| {
        // netd dies: everything it held closes, and no event was queued.
        w.close(ctl);
        w.close(rx_w);
        w.close(tx_r);
    });
    assert_eq!(stream.read(&mut [0u8; 4], FOREVER), Err(NetError::Reset));
    assert_eq!(stream.write(b"x", FOREVER), Err(NetError::Reset));
    assert!(stream.state().netd_gone());
    assert_eq!(stream.state().error(), None);
}

#[test]
fn shut_down_send_stream_is_closed_for_a_writer() {
    let (fake, stream, _, (_, tx_r)) = connected();
    fake.with(|w| w.close(tx_r));
    assert_eq!(stream.write(b"x", FOREVER), Err(NetError::Closed));
}

#[test]
fn shutdown_write_closes_the_send_stream() {
    let (fake, stream, _, (_, tx_r)) = connected();
    stream.shutdown(net::SHUT_WRITE, FOREVER).unwrap();
    fake.with(|w| {
        // netd's read end sees end of input.
        assert!(!w.peer_open(w.end(tx_r).unwrap()));
        let shut = w
            .written
            .iter()
            .find(|m| m.header().ordinal == net::SHUTDOWN)
            .unwrap();
        assert_eq!(
            net::Shutdown::decode(&shut.bytes).unwrap().how,
            net::SHUT_WRITE
        );
    });
    assert_eq!(stream.write(b"x", FOREVER), Err(NetError::Closed));
}

#[test]
fn refused_connect_is_refused_and_leaves_nothing_open() {
    let fake = Fake::new(netd(Some(ErrKind::Refused)));
    let net = fake.net();
    let before = fake.with(|w| w.handles.len());
    assert_eq!(
        TcpStream::connect(&net, PEER, 81, FOREVER).err(),
        Some(NetError::Refused)
    );
    fake.with(|w| {
        // netd's ends (control server end, two stream ends) are still in the table (netd
        // holds them); the client's three are gone.
        assert_eq!(w.handles.len(), before + 3);
    });
}

#[test]
fn connect_without_an_answer_runs_out() {
    // netd answers Connect but never says Connected.
    let fake = Fake::new(|w: &mut World, req: &Written| {
        if req.header().ordinal == net::SOCKET {
            w.controls.push(req.handles[0]);
        }
        ok_reply(w, req);
    });
    let net = fake.net();
    assert_eq!(
        TcpStream::connect(&net, PEER, 80, 0).err(),
        Some(NetError::Deadline)
    );
}

#[test]
fn statuses_map_to_errors() {
    for (status, err) in [
        (from_error(Error::AccessDenied), NetError::AccessDenied),
        (from_error(Error::NoMemory), NetError::NoMemory),
        (BUSY, NetError::Busy),
        (from_error(Error::Busy), NetError::Busy),
        (from_error(Error::Invalid), NetError::Invalid),
        (sumi_proto::BAD_MESSAGE, NetError::Invalid),
        (from_error(Error::PeerClosed), NetError::Reset),
        (NOT_FOUND, NetError::NotFound),
        (UNAVAILABLE, NetError::Unreachable),
        (sumi_proto::IO, NetError::Other(sumi_proto::IO)),
    ] {
        assert_eq!(NetError::from_status(status), err);
        let fake = Fake::new(
            move |w: &mut World, req: &Written| match req.header().ordinal {
                net::SOCKET => {
                    w.controls.push(req.handles[0]);
                    status_reply(w, req, status);
                }
                _ => ok_reply(w, req),
            },
        );
        let net = fake.net();
        assert_eq!(
            TcpStream::connect(&net, PEER, 80, FOREVER).err(),
            Some(err),
            "{status}"
        );
    }
}

#[test]
fn listen_backlog_zero_is_one_and_large_is_capped() {
    for (asked, sent) in [(0, 1), (1, 1), (5, 5), (128, net::MAX_BACKLOG)] {
        let fake = Fake::new(netd(None));
        let net = fake.net();
        let l = TcpListener::bind(&net, [127, 0, 0, 1], 8080, &mut None, FOREVER).unwrap();
        l.listen(asked, FOREVER).unwrap();
        fake.with(|w| {
            let m = w
                .written
                .iter()
                .find(|m| m.header().ordinal == net::LISTEN)
                .unwrap();
            assert_eq!(Listen::decode(&m.bytes).unwrap().backlog, sent);
        });
    }
}

/// The `Bind`s written so far.
fn binds(w: &World) -> Vec<Written> {
    w.written
        .iter()
        .filter(|m| m.header().ordinal == net::BIND)
        .cloned()
        .collect()
}

/// Task 8, reworked after the owner's 2026-12-20 ruling (`handle_info`): the `Socket` goes on
/// the plain connection; the `Bind` carries the grant; `netd` hands it back in the reply and
/// the caller holds it again afterwards, open, for the next socket (the same for UDP).
#[test]
fn bind_hands_over_the_grant() {
    let fake = Fake::new(netd(None));
    let net = fake.net();
    let (g, _keep) = fake.with(|w| w.new_channel());
    let gid = fake.with(|w| ident(w, g));
    let held = |grant: Option<Handle>| grant.map(|g| fake.with(|w| ident(w, g)));
    let mut grant = Some(g);
    let _l = TcpListener::bind(&net, [0; 4], 8080, &mut grant, FOREVER).unwrap();
    fake.with(|w| {
        let b = &binds(w)[0];
        assert_eq!(
            Bind::decode(&b.bytes).unwrap(),
            Bind {
                addr: [0; 4],
                port: 8080
            }
        );
        assert_eq!(b.objs, vec![gid], "the Bind carries the grant");
        assert_ne!(
            ident(w, w.written[0].on),
            gid,
            "the Socket goes on the plain connection"
        );
        assert_eq!(
            Socket::decode(&w.written[0].bytes).unwrap().kind,
            Kind::TcpListener
        );
    });
    // Handed back: the caller holds it again (under a new number, as a moved handle), open.
    assert_eq!(held(grant), Some(gid));
    let _u = UdpSocket::bind(&net, [0; 4], 53, &mut grant, FOREVER).unwrap();
    fake.with(|w| {
        let b = binds(w);
        assert_eq!(b.len(), 2);
        assert_eq!(b[1].objs, vec![gid]);
        let sockets: Vec<&Written> = w
            .written
            .iter()
            .filter(|m| m.header().ordinal == net::SOCKET)
            .collect();
        assert_eq!(Socket::decode(&sockets[1].bytes).unwrap().kind, Kind::Udp);
        assert!(sockets.iter().all(|m| ident(w, m.on) != gid));
    });
    assert_eq!(held(grant), Some(gid));
    // Without a grant the `Bind` carries nothing.
    let _p = TcpListener::bind(&net, [127, 0, 0, 1], 8081, &mut None, FOREVER).unwrap();
    fake.with(|w| assert!(binds(w)[2].handles.is_empty()));
}

/// A `Bind` `netd` refuses hands the grant back too: the error is the refusal's, and the
/// caller holds its grant, open, to try again.
#[test]
fn refused_bind_hands_the_grant_back() {
    let fake = Fake::new(|w: &mut World, req: &Written| match req.header().ordinal {
        net::BIND => handing_back(w, req, from_error(Error::AccessDenied)),
        _ => netd(None)(w, req),
    });
    let net = fake.net();
    let (g, _keep) = fake.with(|w| w.new_channel());
    let gid = fake.with(|w| ident(w, g));
    let held = |grant: Option<Handle>| grant.map(|g| fake.with(|w| ident(w, g)));
    let mut grant = Some(g);
    assert_eq!(
        TcpListener::bind(&net, [0; 4], 8080, &mut grant, FOREVER).err(),
        Some(NetError::AccessDenied)
    );
    assert_eq!(held(grant), Some(gid));
    assert_eq!(
        UdpSocket::bind(&net, [0; 4], 53, &mut grant, FOREVER).err(),
        Some(NetError::AccessDenied)
    );
    assert_eq!(held(grant), Some(gid));
}

#[test]
fn unsent_bind_leaves_the_grant_open() {
    // The control channel's peer is gone before Bind: the write fails, and the grant, never
    // sent, is still the caller's, open, to try again.
    let fake = Fake::new(|w: &mut World, req: &Written| {
        if req.header().ordinal == net::SOCKET {
            let ctl = req.handles[0];
            ok_reply(w, req);
            w.close(ctl);
        }
    });
    let net = fake.net();
    let (g, _keep) = fake.with(|w| w.new_channel());
    let mut grant = Some(g);
    assert_eq!(
        TcpListener::bind(&net, [0; 4], 8080, &mut grant, FOREVER).err(),
        Some(NetError::Reset)
    );
    assert_eq!(grant, Some(g));
    fake.with(|w| assert!(w.end(g).is_ok()));
}

/// A `netd` that answers `Bind` with `status`, handing its grant back, to a client whose reads
/// of the channel then fail with `NoMemory` until `ends`.
fn answer_unreadable(status: Status, ends: Option<u64>) -> Fake {
    Fake::new(move |w: &mut World, req: &Written| {
        if req.header().ordinal == net::BIND {
            handing_back(w, req, status);
            w.read_error.insert(req.on.0, Error::NoMemory);
            w.read_error_ends = ends;
        } else {
            netd(None)(w, req);
        }
    })
}

const SECOND: u64 = 1_000_000_000;

/// The client cannot read the answer to a `Bind` for a while (its job or handle table is
/// full): the grant waits in the channel, so `bind` tries again, and has it back with the
/// answer, `OK` or a refusal.
#[test]
fn grant_comes_back_once_the_answer_can_be_read() {
    let denied = from_error(Error::AccessDenied);
    for (status, want) in [(OK, None), (denied, Some(NetError::AccessDenied))] {
        for deadline in [FOREVER, 5 * SECOND] {
            for udp in [false, true] {
                let fake = answer_unreadable(status, Some(3 * SECOND));
                let net = fake.net();
                let (g, _keep) = fake.with(|w| w.new_channel());
                let gid = fake.with(|w| ident(w, g));
                let mut grant = Some(g);
                let error = if udp {
                    UdpSocket::bind(&net, [0; 4], 53, &mut grant, deadline).err()
                } else {
                    TcpListener::bind(&net, [0; 4], 80, &mut grant, deadline).err()
                };
                assert_eq!(error, want);
                assert_eq!(grant.map(|g| fake.with(|w| ident(w, g))), Some(gid));
                // It waited less than one pause longer than it had to.
                let now = fake.with(|w| w.now);
                let latest = 3 * SECOND + GRANT_READ_PAUSE_NS;
                assert!((3 * SECOND..latest).contains(&now), "{now}");
            }
        }
    }
}

/// An answer that can never be read ends `bind` with the read's error: at its deadline, or
/// 10 s after the first failure if that is sooner. The grant is lost, closed with the channel
/// it waited in, and the client holds nothing.
#[test]
fn unreadable_answer_loses_the_grant_in_the_end() {
    for (deadline, end) in [(FOREVER, 10), (60 * SECOND, 10), (4 * SECOND, 4), (0, 0)] {
        let fake = answer_unreadable(OK, None);
        let net = fake.net();
        let (g, keep) = fake.with(|w| w.new_channel());
        let before = fake.with(|w| w.handles.len());
        let mut grant = Some(g);
        let bound = TcpListener::bind(&net, [0; 4], 8080, &mut grant, deadline);
        assert_eq!(bound.err(), Some(NetError::NoMemory), "{deadline}");
        assert_eq!(grant, None);
        fake.with(|w| {
            assert_eq!(w.now, end * SECOND);
            assert!(!w.peer_open(w.end(keep).unwrap()));
            // The grant went, and `netd`'s end of the control channel came.
            assert_eq!(w.handles.len(), before);
        });
    }
}

/// The 10 s count from the first read that failed, also when one goes through meanwhile: here a
/// late reply, read after 8 s, and then the answer cannot be read either.
#[test]
fn a_read_that_goes_through_gives_no_fresh_start() {
    let fake = Fake::new(|w: &mut World, req: &Written| {
        if req.header().ordinal == net::BIND {
            w.deliver_to(req.on, late_reply(), vec![]);
            handing_back(w, req, OK);
            w.read_error.insert(req.on.0, Error::NoMemory);
            w.one_read_at = Some(8 * SECOND);
        } else {
            netd(None)(w, req);
        }
    });
    let mut grant = Some(fake.with(|w| w.new_channel()).0);
    let bound = TcpListener::bind(&fake.net(), [0; 4], 8080, &mut grant, FOREVER);
    assert_eq!(bound.err(), Some(NetError::NoMemory));
    assert_eq!(grant, None);
    fake.with(|w| assert_eq!((w.now, w.one_read_at), (10 * SECOND, None)));
}

/// Without a grant there is nothing to lose: `bind` fails at once.
#[test]
fn unreadable_answer_without_a_grant_fails_at_once() {
    let fake = answer_unreadable(OK, None);
    let bound = TcpListener::bind(&fake.net(), [127, 0, 0, 1], 8080, &mut None, FOREVER);
    assert_eq!(bound.err(), Some(NetError::NoMemory));
    fake.with(|w| assert_eq!((w.now, w.tickets), (0, 0)));
}

/// `netd` gone is no passing error: the grant is lost at once.
#[test]
fn netd_gone_after_the_bind_is_not_waited_out() {
    let fake = Fake::new(|w: &mut World, req: &Written| {
        if req.header().ordinal == net::BIND {
            let control = w.controls[0];
            w.close(control);
        } else {
            netd(None)(w, req);
        }
    });
    let mut grant = Some(fake.with(|w| w.new_channel()).0);
    let bound = TcpListener::bind(&fake.net(), [0; 4], 8080, &mut grant, FOREVER);
    assert_eq!(bound.err(), Some(NetError::Reset));
    assert_eq!(grant, None);
    fake.with(|w| assert_eq!((w.now, w.tickets), (0, 0)));
}

/// A `Bind` `netd` never answers (the deadline) took the grant with it: the caller holds
/// nothing afterwards rather than a handle that is no longer its own.
#[test]
fn unanswered_bind_loses_the_grant() {
    let fake = Fake::new(|w: &mut World, req: &Written| {
        if req.header().ordinal != net::BIND {
            netd(None)(w, req);
        }
    });
    let net = fake.net();
    let (g, _keep) = fake.with(|w| w.new_channel());
    let mut grant = Some(g);
    assert_eq!(
        TcpListener::bind(&net, [0; 4], 8080, &mut grant, 0).err(),
        Some(NetError::Deadline)
    );
    assert_eq!(grant, None);
}

#[test]
fn accept_sends_three_ends_and_gives_a_connected_stream() {
    let fake = Fake::new(|w: &mut World, req: &Written| match req.header().ordinal {
        net::ACCEPT => {
            w.controls.push(req.handles[0]);
            w.ends.push((req.handles[1], req.handles[2]));
            body_reply(
                w,
                req,
                event(|b| {
                    Accepted {
                        addr: PEER,
                        port: 5555,
                    }
                    .encode(b)
                }),
            );
        }
        _ => netd(None)(w, req),
    });
    let net = fake.net();
    let l = TcpListener::bind(&net, [127, 0, 0, 1], 8080, &mut None, FOREVER).unwrap();
    l.listen(4, FOREVER).unwrap();
    let (s, peer) = l.accept(FOREVER).unwrap();
    assert_eq!(peer, (PEER, 5555));
    assert!(s.state().is_connected());
    let (rx_w, tx_r) = fake.with(|w| {
        let m = w
            .written
            .iter()
            .find(|m| m.header().ordinal == net::ACCEPT)
            .unwrap();
        assert_eq!(m.handles.len(), net::Accept::HANDLES);
        let c = w.end(m.handles[0]).unwrap();
        let rx = w.end(m.handles[1]).unwrap();
        let tx = w.end(m.handles[2]).unwrap();
        assert!(matches!(c.obj, Obj::Chan(_)));
        assert_eq!((rx.side, rx.rights), (0, STREAM_WRITE_END_RIGHTS));
        assert_eq!((tx.side, tx.rights), (1, STREAM_READ_END_RIGHTS));
        assert_ne!(rx.obj, tx.obj);
        w.ends[0]
    });
    fake.with(|w| w.stream_write(rx_w, b"hi").unwrap());
    assert_eq!(s.read(&mut [0u8; 4], FOREVER), Ok(2));
    assert_eq!(s.write(b"yo", FOREVER), Ok(2));
    assert_eq!(fake.stream_read(tx_r, &mut [0u8; 4]), Ok(2));
}

#[test]
fn dropping_a_stream_closes_the_client_ends() {
    let (fake, stream, ctl, (rx_w, tx_r)) = connected();
    drop(stream);
    fake.with(|w| {
        assert!(!w.peer_open(w.end(ctl).unwrap()));
        assert!(!w.peer_open(w.end(rx_w).unwrap()));
        assert!(!w.peer_open(w.end(tx_r).unwrap()));
    });
}

#[test]
fn dropping_a_udp_socket_closes_its_channel() {
    let fake = Fake::new(netd(None));
    let s = UdpSocket::bind(&fake.net(), [0; 4], 0, &mut None, FOREVER).unwrap();
    assert_eq!(s.send_to(PEER, 53, b"q", FOREVER), Ok(()));
    let ctl = fake.with(|w| {
        let sent = SendTo::decode(&w.written.last().unwrap().bytes).unwrap();
        assert_eq!(
            (sent.addr, sent.port, sent.bytes),
            (PEER, 53, b"q".to_vec())
        );
        let ctl = w.controls[0];
        assert!(w.peer_open(w.end(ctl).unwrap()));
        ctl
    });
    drop(s);
    fake.with(|w| assert!(!w.peer_open(w.end(ctl).unwrap())));
}

#[test]
fn open_reaches_svc_net_through_the_view() {
    let fake = Fake::new(|w: &mut World, req: &Written| {
        let open = Open::decode(&req.bytes).unwrap();
        assert_eq!((open.path, open.flags), ("/svc/net", 0));
        let status = if open.path == "/svc/net" {
            OK
        } else {
            NOT_FOUND
        };
        let reply = event(|b| {
            OnOpen {
                status,
                kind: kind::SERVICE,
            }
            .encode(b)
        });
        w.send_from(req.handles[0], reply);
    });
    let (view, _ns) = fake.with(|w| w.new_channel());
    let net = Net::open(fake.clone(), view, FOREVER).unwrap();
    drop(net);
    // The view stays the caller's.
    fake.with(|w| assert!(w.end(view).is_ok()));
}

#[test]
fn open_without_svc_net_is_not_found_and_leaks_nothing() {
    let fake = Fake::new(|w: &mut World, req: &Written| {
        let reply = event(|b| {
            OnOpen {
                status: NOT_FOUND,
                kind: 0,
            }
            .encode(b)
        });
        w.send_from(req.handles[0], reply);
        w.close(req.handles[0]);
    });
    let (view, _ns) = fake.with(|w| w.new_channel());
    let before = fake.with(|w| w.handles.len());
    assert_eq!(
        Net::open(fake.clone(), view, FOREVER).err(),
        Some(NOT_FOUND)
    );
    fake.with(|w| assert_eq!(w.handles.len(), before));
}

/// The view's queue is full until the deadline: that is the deadline's error, and nothing is
/// left open. The view stays the caller's.
#[test]
fn open_without_room_runs_out_and_leaks_nothing() {
    let fake = Fake::new(|_: &mut World, _: &Written| panic!("nothing is sent"));
    let (view, _ns) = fake.with(|w| w.new_channel());
    fake.with(|w| w.full.push(view));
    let before = fake.with(|w| w.handles.len());
    let deadline = 5_000_000_000;
    assert_eq!(
        Net::open(fake.clone(), view, deadline).err(),
        Some(from_error(Error::TimedOut))
    );
    assert_eq!(
        crate::resolve(fake.clone(), view, "a", deadline),
        Err(NetError::Deadline)
    );
    fake.with(|w| {
        assert_eq!(w.waits, vec![(view, deadline); 2]);
        assert_eq!(w.handles.len(), before);
        assert!(w.end(view).is_ok());
    });
}

/// An option of a listener goes to `netd` on the listener's own channel; a refusal is its
/// error.
#[test]
fn listener_options_are_asked_of_netd() {
    let fake = Fake::new(|w: &mut World, req: &Written| {
        if req.header().ordinal == net::SET_OPTION {
            match SetOption::decode(&req.bytes).unwrap().value {
                0 => status_reply(w, req, from_error(Error::Invalid)),
                _ => ok_reply(w, req),
            }
        } else {
            netd(None)(w, req);
        }
    });
    let l = TcpListener::bind(&fake.net(), [127, 0, 0, 1], 8080, &mut None, FOREVER).unwrap();
    assert_eq!(l.set_option(Opt::Ttl, 7, FOREVER), Ok(()));
    assert_eq!(l.set_option(Opt::Ttl, 0, FOREVER), Err(NetError::Invalid));
    fake.with(|w| {
        let control = client_of(w, w.controls[0]);
        let asked: Vec<_> = w
            .written
            .iter()
            .filter(|m| m.header().ordinal == net::SET_OPTION)
            .map(|m| (m.on, SetOption::decode(&m.bytes).unwrap()))
            .collect();
        let option = Opt::Ttl;
        assert_eq!(
            asked,
            [7, 0].map(|value| (control, SetOption { option, value }))
        );
    });
}

#[test]
fn echo_replies_come_back_as_events() {
    let fake = Fake::new(|w: &mut World, req: &Written| match req.header().ordinal {
        net::ECHO => {
            let ctl = *w.controls.last().unwrap();
            let e = net::Echo::decode(&req.bytes).unwrap();
            ok_reply(w, req);
            w.send_from(
                ctl,
                event(|b| {
                    net::EchoReply {
                        addr: e.addr,
                        id: e.id,
                        seq: e.seq,
                        payload: e.payload.clone(),
                        rtt_us: 250,
                    }
                    .encode(b)
                }),
            );
        }
        _ => netd(None)(w, req),
    });
    let net = fake.net();
    let echo = crate::Echo::open(&net, FOREVER).unwrap();
    echo.send(PEER, 7, 1, b"abc", FOREVER).unwrap();
    let r = echo.recv(FOREVER).unwrap();
    assert_eq!(
        (r.addr, r.id, r.seq, &r.payload[..], r.rtt_us),
        (PEER, 7, 1, &b"abc"[..], 250)
    );
    assert_eq!(echo.recv(0).err(), Some(NetError::Deadline));
}

/// A UDP socket whose `send_to` is answered by `n` datagrams of `size` bytes each, all queued
/// before the reply.
fn flooded(n: usize, size: usize) -> (Fake, UdpSocket<Fake>) {
    let fake = Fake::new(
        move |w: &mut World, req: &Written| match req.header().ordinal {
            net::SEND_TO => {
                let ctl = *w.controls.last().unwrap();
                for i in 0..n {
                    let bytes = vec![i as u8; size];
                    w.send_from(
                        ctl,
                        event(|b| {
                            Received {
                                addr: PEER,
                                port: 53,
                                bytes: bytes.clone(),
                            }
                            .encode(b)
                        }),
                    );
                }
                ok_reply(w, req);
            }
            _ => netd(None)(w, req),
        },
    );
    let net = fake.net();
    let udp = UdpSocket::bind(&net, [0; 4], 0, &mut None, FOREVER).unwrap();
    (fake, udp)
}

/// Everything waiting in `udp`'s inbox, without waiting.
fn drain_inbox(udp: &UdpSocket<Fake>) -> Vec<Vec<u8>> {
    let mut got = Vec::new();
    while let Ok(d) = udp.recv_from(0) {
        got.push(d.bytes);
    }
    got
}

/// The inbox keeps at most [`INBOX_MAX`] datagrams: later ones are dropped, the first kept.
#[test]
fn inbox_overflow_drops_by_count() {
    let (_fake, udp) = flooded(INBOX_MAX + 20, 1);
    udp.send_to(PEER, 53, b"q", FOREVER).unwrap();
    let got = drain_inbox(&udp);
    assert_eq!(got.len(), INBOX_MAX);
    assert_eq!(got[0], [0u8]);
    assert_eq!(got[INBOX_MAX - 1], [(INBOX_MAX - 1) as u8]);
}

/// The inbox also keeps at most [`INBOX_BYTES`] of payload, so a peer sending the largest
/// datagrams cannot grow the client's heap to `INBOX_MAX` of them; once read, room comes back.
#[test]
fn inbox_keeps_a_byte_budget() {
    let size = 60_000;
    let (_fake, udp) = flooded(10, size);
    udp.send_to(PEER, 53, b"q", FOREVER).unwrap();
    let got = drain_inbox(&udp);
    assert_eq!(got.len(), INBOX_BYTES / size);
    assert!(got.iter().map(Vec::len).sum::<usize>() <= INBOX_BYTES);
    udp.send_to(PEER, 53, b"q", FOREVER).unwrap();
    assert_eq!(drain_inbox(&udp).len(), INBOX_BYTES / size);
}

/// A stale reply (another `txid`) that carries a handle has it closed, and the right reply
/// is still found.
#[test]
fn stale_reply_with_handles_closes_them() {
    let kept = Arc::new(Mutex::new(None));
    let k2 = kept.clone();
    let fake = Fake::new(
        move |w: &mut World, req: &Written| match req.header().ordinal {
            net::LOCAL_ADDR => {
                let (give, keep) = w.new_channel();
                *k2.lock().unwrap() = Some(keep);
                let mut stale = event(|b| {
                    LocalAddrReply {
                        addr: [9, 9, 9, 9],
                        port: 9,
                    }
                    .encode(b)
                });
                sumi_proto::header::set_txid(&mut stale, req.header().txid.wrapping_add(7))
                    .unwrap();
                w.deliver_to(req.on, stale, vec![give]);
                let right = event(|b| {
                    LocalAddrReply {
                        addr: [127, 0, 0, 1],
                        port: 7,
                    }
                    .encode(b)
                });
                body_reply(w, req, right);
            }
            _ => netd(None)(w, req),
        },
    );
    let net = fake.net();
    let udp = UdpSocket::bind(&net, [127, 0, 0, 1], 7, &mut None, FOREVER).unwrap();
    assert_eq!(udp.local_addr(FOREVER), Ok(([127, 0, 0, 1], 7)));
    let keep = kept.lock().unwrap().unwrap();
    fake.with(|w| {
        assert!(
            !w.peer_open(w.end(keep).unwrap()),
            "the stale handle is closed"
        )
    });
}

/// The answer to a request that ran out of time is not kept when it comes, nor what it carries:
/// the call that reads it closes the handle.
#[test]
fn an_answer_nobody_waits_for_any_more_is_closed() {
    let fake = Fake::new(|w: &mut World, req: &Written| match req.header().ordinal {
        net::LOCAL_ADDR => w.held.push((req.clone(), event(|b| LATE.encode(b)))),
        _ => netd(None)(w, req),
    });
    let s = UdpSocket::bind(&fake.net(), [0; 4], 0, &mut None, FOREVER).unwrap();
    assert_eq!(s.local_addr(0), Err(NetError::Deadline));
    let keep = fake.with(|w| {
        let (give, keep) = w.new_channel();
        let (req, mut answer) = w.held.remove(0);
        sumi_proto::header::set_txid(&mut answer, req.header().txid).unwrap();
        w.deliver_to(req.on, answer, vec![give]);
        keep
    });
    assert_eq!(s.recv_from(0), Err(NetError::Deadline));
    fake.with(|w| assert!(!w.peer_open(w.end(keep).unwrap()), "it is kept"));
}

/// No event carries a handle. One that comes with an event all the same is closed, and the event
/// counts.
#[test]
fn a_handle_sent_with_an_event_is_closed() {
    let fake = Fake::new(netd(None));
    let s = UdpSocket::bind(&fake.net(), [0; 4], 0, &mut None, FOREVER).unwrap();
    let datagram = Received {
        addr: PEER,
        port: 53,
        bytes: b"a".to_vec(),
    };
    let keep = fake.with(|w| {
        let (give, keep) = w.new_channel();
        let client = client_of(w, w.controls[0]);
        w.deliver_to(client, event(|b| datagram.encode(b)), vec![give]);
        keep
    });
    assert_eq!(s.recv_from(0).unwrap().bytes, b"a");
    fake.with(|w| assert!(!w.peer_open(w.end(keep).unwrap()), "it is kept"));
}

/// Messages for others that go on coming do not hold a thread past its deadline: once that has
/// passed it takes what has come, if it is its own, and waits no more.
#[test]
fn others_messages_hold_nobody_past_its_deadline() {
    let fake = Fake::new(netd(None));
    let s = UdpSocket::bind(&fake.net(), [0; 4], 0, &mut None, FOREVER).unwrap();
    let datagram = Received {
        addr: PEER,
        port: 53,
        bytes: b"a".to_vec(),
    };
    fake.with(|w| {
        w.now = 100;
        w.waits.clear();
        w.arrivals = vec![vec![late_reply()]; 1000].into();
    });
    assert_eq!(s.recv_from(100), Err(NetError::Deadline));
    fake.with(|w| {
        assert_eq!(w.waits.len(), 1);
        w.arrivals = vec![vec![late_reply(), event(|b| datagram.encode(b))]].into();
    });
    assert_eq!(s.recv_from(100).unwrap().bytes, b"a");
}

/// An `Accept` whose wait runs out stays with the listener, its objects open for the answer to
/// come; they close with the listener, so `netd`, which still holds the far three, finds them
/// gone and drops the request.
#[test]
fn accept_timeout_leaves_no_client_handles() {
    let fake = Fake::new(|w: &mut World, req: &Written| match req.header().ordinal {
        net::ACCEPT => w.ends.push((req.handles[0], req.handles[1])),
        _ => netd(None)(w, req),
    });
    let net = fake.net();
    let l = TcpListener::bind(&net, [127, 0, 0, 1], 8080, &mut None, FOREVER).unwrap();
    l.listen(4, FOREVER).unwrap();
    let before = fake.with(|w| w.handles.len());
    assert_eq!(l.accept(0).err(), Some(NetError::Deadline));
    let (control, rx_far) = fake.with(|w| w.ends[0]);
    fake.with(|w| {
        // `netd` holds the three ends it was handed, the listener the client's three.
        assert_eq!(w.handles.len(), before + 6);
        assert!(w.peer_open(w.end(control).unwrap()));
        assert!(w.peer_open(w.end(rx_far).unwrap()));
    });
    drop(l);
    fake.with(|w| {
        // The client's three are gone, and its end of the listener's own channel.
        assert_eq!(w.handles.len(), before + 3 - 1);
        assert!(!w.peer_open(w.end(control).unwrap()));
        assert!(!w.peer_open(w.end(rx_far).unwrap()));
    });
}

/// `Net::status` sends `GetStatus` on the plain connection and decodes the reply.
#[test]
fn status_is_asked_and_decoded() {
    let lo = Iface {
        name: "lo".into(),
        mac: [2, 0, 0, 0, 0, 1],
        up: true,
        addr: Some(([127, 0, 0, 1], 8)),
        gateway: None,
        dns: vec![],
        dhcp: false,
        lease_s: 0,
        rx_frames: 1,
        tx_frames: 2,
        rx_dropped: 3,
        driver_restarts: 0,
    };
    let reply = StatusReply {
        interfaces: vec![lo],
        file: FileState::Refused { line: 3 },
        answer_ping: false,
    };
    let r2 = reply.clone();
    let fake = Fake::new(
        move |w: &mut World, req: &Written| match req.header().ordinal {
            net::STATUS => body_reply(w, req, event(|b| r2.encode(b))),
            _ => ok_reply(w, req),
        },
    );
    let net = fake.net();
    assert_eq!(net.status(FOREVER), Ok(reply));
    fake.with(|w| assert_eq!(w.written[0].header().ordinal, net::STATUS));
}

/// A control channel read that fails for another reason than `netd` gone (`PeerClosed`) is
/// that error, and does not mark `netd` gone.
#[test]
fn only_peer_closed_means_netd_gone() {
    let fake = Fake::new(netd(None));
    let net = fake.net();
    let udp = UdpSocket::bind(&net, [0; 4], 0, &mut None, FOREVER).unwrap();
    let client = fake.with(|w| {
        let ctl = *w.controls.last().unwrap();
        let (obj, side) = ident(w, ctl);
        let client = w
            .handles
            .iter()
            .find(|(_, e)| e.obj == obj && e.side == side ^ 1)
            .map(|(&n, _)| n)
            .unwrap();
        w.read_error.insert(client, Error::NoMemory);
        client
    });
    assert_eq!(udp.recv_from(FOREVER), Err(NetError::NoMemory));
    assert!(!udp.state().netd_gone());
    fake.with(|w| {
        w.read_error.remove(&client);
        let ctl = *w.controls.last().unwrap();
        w.close(ctl);
    });
    assert_eq!(udp.recv_from(FOREVER), Err(NetError::Reset));
    assert!(udp.state().netd_gone());
}

/// The client end of the control channel whose server end `netd` holds as `ctl`.
fn client_of(w: &World, ctl: Handle) -> Handle {
    let (obj, side) = ident(w, ctl);
    w.handles
        .iter()
        .find(|(_, e)| e.obj == obj && e.side == side ^ 1)
        .map(|(&n, _)| Handle(n))
        .unwrap()
}

/// `recv_from` with a deadline already past takes a datagram or event already queued, else
/// is `Deadline`, and never waits past the deadline it was given; `handle` is the control
/// channel's client end.
#[test]
fn recv_from_past_deadline_polls() {
    let fake = Fake::new(netd(None));
    let net = fake.net();
    let udp = UdpSocket::bind(&net, [0; 4], 0, &mut None, FOREVER).unwrap();
    let ctl = fake.with(|w| {
        let ctl = *w.controls.last().unwrap();
        assert_eq!(udp.handle(), client_of(w, ctl));
        w.waits.clear();
        // A datagram arrives with no request made: it waits on the channel, not the inbox.
        w.send_from(
            ctl,
            event(|b| {
                Received {
                    addr: PEER,
                    port: 53,
                    bytes: b"answer".to_vec(),
                }
                .encode(b)
            }),
        );
        ctl
    });
    let got = udp.recv_from(0).unwrap();
    assert_eq!(
        (got.addr, got.port, &got.bytes[..]),
        (PEER, 53, &b"answer"[..])
    );
    assert_eq!(udp.recv_from(0), Err(NetError::Deadline));
    fake.with(|w| w.send_from(ctl, error_event(ErrKind::Unreachable)));
    assert_eq!(udp.recv_from(0), Err(NetError::Unreachable));
    fake.with(|w| {
        assert!(!w.waits.is_empty());
        assert!(
            w.waits.iter().all(|&(_, d)| d == 0),
            "every wait was given the past deadline: {:?}",
            w.waits
        );
    });
}

/// A fake that serves the view: an `Open` of `/svc/dns` is answered `open_status`, and a
/// `Resolve` on the new connection by `answer` (a status, with `Resolved` on `OK`).
fn dns_fake(open_status: Status, answer: Status, resolved: Option<dns::Resolved>) -> Fake {
    Fake::new(
        move |w: &mut World, req: &Written| match req.header().ordinal {
            sumi_proto::dir::OPEN => {
                let open = Open::decode(&req.bytes).unwrap();
                assert_eq!((open.path, open.flags), (dns::PATH, 0));
                let server = req.handles[0];
                w.controls.push(server);
                w.send_from(
                    server,
                    event(|b| {
                        OnOpen {
                            status: open_status,
                            kind: kind::SERVICE,
                        }
                        .encode(b)
                    }),
                );
            }
            dns::RESOLVE => match (&resolved, answer) {
                (Some(r), OK) => body_reply(w, req, event(|b| r.encode(b))),
                _ => status_reply(w, req, answer),
            },
            other => panic!("unexpected ordinal {other:#x}"),
        },
    )
}

/// `resolve` opens `/svc/dns`, asks once with the time left as `timeout_ms`, maps each status
/// to its error (`TIMED_OUT`, `dnsd`'s verdict, is `TimedOut`, not `Deadline`), and closes the
/// connection.
#[test]
fn resolve_maps_statuses() {
    const TIMED_OUT: Status = from_error(Error::TimedOut);
    const INVALID: Status = from_error(Error::Invalid);
    let answer = dns::Resolved {
        ttl_s: 60,
        addrs: vec![[93, 184, 216, 34]],
    };
    let now = 7_000_000_000;
    for (status, want) in [
        (OK, Ok(answer.clone())),
        (NOT_FOUND, Err(NetError::NotFound)),
        (TIMED_OUT, Err(NetError::TimedOut)),
        (UNAVAILABLE, Err(NetError::Unreachable)),
        (BUSY, Err(NetError::Busy)),
        (INVALID, Err(NetError::Invalid)),
    ] {
        let fake = dns_fake(OK, status, Some(answer.clone()));
        fake.with(|w| w.now = now);
        let (view, _ns) = fake.with(|w| w.new_channel());
        let before = fake.with(|w| w.handles.len());
        let got = crate::resolve(fake.clone(), view, "example.org", now + 5_000_000_000);
        assert_eq!(got, want, "{status}");
        fake.with(|w| {
            let ask = w
                .written
                .iter()
                .find(|m| m.header().ordinal == dns::RESOLVE)
                .unwrap();
            assert_eq!(
                dns::Resolve::decode(&ask.bytes).unwrap(),
                dns::Resolve {
                    name: "example.org".into(),
                    timeout_ms: 5_000
                }
            );
            // The connection is closed: only the server's end of it is left.
            let server = w.controls[0];
            assert!(!w.peer_open(w.end(server).unwrap()));
            assert_eq!(w.handles.len(), before + 1);
        });
    }

    // The time left is capped at 30 s; with none left nothing is asked.
    let fake = dns_fake(OK, NOT_FOUND, None);
    fake.with(|w| w.now = now);
    let (view, _ns) = fake.with(|w| w.new_channel());
    assert_eq!(
        crate::resolve(fake.clone(), view, "a", FOREVER),
        Err(NetError::NotFound)
    );
    assert_eq!(
        crate::resolve(fake.clone(), view, "a", now),
        Err(NetError::Deadline)
    );
    fake.with(|w| {
        let asks: Vec<_> = w
            .written
            .iter()
            .filter(|m| m.header().ordinal == dns::RESOLVE)
            .map(|m| dns::Resolve::decode(&m.bytes).unwrap().timeout_ms)
            .collect();
        assert_eq!(asks, vec![dns::TIMEOUT_MAX_MS]);
    });
    // Less than a millisecond left still asks for one, never 0 (which means 12 s).
    let fake = dns_fake(OK, NOT_FOUND, None);
    fake.with(|w| w.now = now);
    let (view, _ns) = fake.with(|w| w.new_channel());
    let _ = crate::resolve(fake.clone(), view, "a", now + 10);
    fake.with(|w| {
        let ask = w
            .written
            .iter()
            .find(|m| m.header().ordinal == dns::RESOLVE)
            .unwrap();
        assert_eq!(dns::Resolve::decode(&ask.bytes).unwrap().timeout_ms, 1);
    });

    // No `/svc/dns` in the view, or a name too long to send, is refused without a request.
    let fake = dns_fake(NOT_FOUND, OK, None);
    let (view, _ns) = fake.with(|w| w.new_channel());
    assert_eq!(
        crate::resolve(fake.clone(), view, "a", FOREVER),
        Err(NetError::Unreachable)
    );
    let long = "a".repeat(dns::NAME_MAX + 1);
    assert_eq!(
        crate::resolve(fake.clone(), view, &long, FOREVER),
        Err(NetError::Invalid)
    );
    fake.with(|w| {
        assert!(w.written.iter().all(|m| m.header().ordinal != dns::RESOLVE));
    });
}

/// An `Open` script for `/svc/dns` that answers `OnOpen` `OK`, keeps the server end in
/// `controls`, and then runs `after` on it (for example to close it).
fn dns_open_then(w: &mut World, req: &Written, after: impl FnOnce(&mut World, Handle)) {
    let server = req.handles[0];
    w.controls.push(server);
    w.send_from(
        server,
        event(|b| {
            OnOpen {
                status: OK,
                kind: kind::SERVICE,
            }
            .encode(b)
        }),
    );
    after(w, server);
}

/// `dnsd` closing its end part-way through the call (after the `Open`, before the request is
/// written; or after the request, with no reply) is `Unreachable` at once: no wait for the
/// deadline, and nothing left open.
#[test]
fn resolve_when_dnsd_closes_mid_call_is_unreachable() {
    // Gone after the request: the reply never comes.
    let fake = Fake::new(|w: &mut World, req: &Written| match req.header().ordinal {
        sumi_proto::dir::OPEN => dns_open_then(w, req, |_, _| {}),
        dns::RESOLVE => {
            let server = w.controls[0];
            w.close(server);
        }
        other => panic!("unexpected ordinal {other:#x}"),
    });
    let (view, _ns) = fake.with(|w| w.new_channel());
    let before = fake.with(|w| w.handles.len());
    assert_eq!(
        crate::resolve(fake.clone(), view, "example.org", FOREVER),
        Err(NetError::Unreachable)
    );
    fake.with(|w| {
        assert!(w.written.iter().any(|m| m.header().ordinal == dns::RESOLVE));
        // Both ends of the connection are gone; the view is still the caller's.
        assert_eq!(w.handles.len(), before);
        assert!(w.end(view).is_ok());
        // It never waited past seeing the peer closed: at most one wait, which returned.
        assert!(w.waits.len() <= 1, "waits: {:?}", w.waits);
    });

    // Gone between the `OnOpen` and the request: the write fails.
    let fake = Fake::new(|w: &mut World, req: &Written| {
        assert_eq!(req.header().ordinal, sumi_proto::dir::OPEN);
        dns_open_then(w, req, |w, server| w.close(server));
    });
    let (view, _ns) = fake.with(|w| w.new_channel());
    let before = fake.with(|w| w.handles.len());
    assert_eq!(
        crate::resolve(fake.clone(), view, "example.org", FOREVER),
        Err(NetError::Unreachable)
    );
    fake.with(|w| {
        assert!(w.written.iter().all(|m| m.header().ordinal != dns::RESOLVE));
        assert_eq!(w.handles.len(), before);
    });
}

/// When the open of `/svc/dns` fails part-way, every handle `resolve` made for it is closed:
/// the view's server is gone (the `Open` cannot be written: both new ends closed), the open is
/// refused, or no `OnOpen` comes before the deadline (the client end closed; the server keeps
/// only its own). A refusal that carries handles has them closed too.
#[test]
fn resolve_leaks_nothing_when_the_open_or_call_fails() {
    // The view's server is gone: the write of `Open` fails.
    let fake = Fake::new(|_: &mut World, _: &Written| panic!("nothing reaches a closed view"));
    let (view, ns) = fake.with(|w| w.new_channel());
    fake.with(|w| w.close(ns));
    let before = fake.with(|w| w.handles.len());
    assert_eq!(
        crate::resolve(fake.clone(), view, "a", FOREVER),
        Err(NetError::Unreachable)
    );
    fake.with(|w| assert_eq!(w.handles.len(), before));

    // The open is refused and the server end closed with it.
    let fake = Fake::new(|w: &mut World, req: &Written| {
        let server = req.handles[0];
        w.send_from(
            server,
            event(|b| {
                OnOpen {
                    status: from_error(Error::AccessDenied),
                    kind: 0,
                }
                .encode(b)
            }),
        );
        w.close(server);
    });
    let (view, _ns) = fake.with(|w| w.new_channel());
    let before = fake.with(|w| w.handles.len());
    assert_eq!(
        crate::resolve(fake.clone(), view, "a", FOREVER),
        Err(NetError::AccessDenied)
    );
    fake.with(|w| assert_eq!(w.handles.len(), before));

    // No `OnOpen` before the deadline: the caller's wait ran out.
    let fake = Fake::new(|w: &mut World, req: &Written| w.controls.push(req.handles[0]));
    let (view, _ns) = fake.with(|w| w.new_channel());
    let before = fake.with(|w| w.handles.len());
    assert_eq!(
        crate::resolve(fake.clone(), view, "a", 5_000_000_000),
        Err(NetError::Deadline)
    );
    fake.with(|w| {
        let server = w.controls[0];
        assert!(!w.peer_open(w.end(server).unwrap()));
        assert_eq!(w.handles.len(), before + 1);
    });

    // A refusal of the request that carries a handle: the handle is closed.
    let fake = Fake::new(|w: &mut World, req: &Written| match req.header().ordinal {
        sumi_proto::dir::OPEN => dns_open_then(w, req, |_, _| {}),
        dns::RESOLVE => {
            let (extra, peer) = w.new_channel();
            let mut buf = [0u8; 16];
            req.header().reply(NOT_FOUND).encode(&mut buf).unwrap();
            w.deliver_to(req.on, buf.to_vec(), vec![extra]);
            w.controls.push(peer);
        }
        other => panic!("unexpected ordinal {other:#x}"),
    });
    let (view, _ns) = fake.with(|w| w.new_channel());
    let before = fake.with(|w| w.handles.len());
    assert_eq!(
        crate::resolve(fake.clone(), view, "a", FOREVER),
        Err(NetError::NotFound)
    );
    fake.with(|w| {
        // Left: dnsd's server end of the connection and its end of the extra channel, whose
        // other end (the one handed over) the client closed.
        assert_eq!(w.handles.len(), before + 2);
        let peer = w.controls[1];
        assert!(!w.peer_open(w.end(peer).unwrap()));
    });
}

/// `grant_gone` is true once the grant's other end (`netd`'s) is closed, and polls: it never
/// waits.
#[test]
fn grant_gone_after_peer_closed() {
    let fake = Fake::new(netd(None));
    let (grant, netd_end) = fake.with(|w| w.new_channel());
    assert!(!crate::grant_gone(&fake, grant));
    fake.with(|w| w.close(netd_end));
    assert!(crate::grant_gone(&fake, grant));
    fake.with(|w| {
        assert!(w.waits.iter().all(|&(h, d)| h == grant && d == 0));
        // The grant is still the caller's.
        assert!(w.end(grant).is_ok());
    });
}

/// Once `netd` is gone, `accept` is `Reset`, whether `netd` went before the request or while
/// it waited, and leaves the client no handles.
#[test]
fn accept_after_netd_gone_is_reset() {
    // Gone before: the request cannot be sent.
    let fake = Fake::new(netd(None));
    let net = fake.net();
    let l = TcpListener::bind(&net, [127, 0, 0, 1], 8080, &mut None, FOREVER).unwrap();
    l.listen(4, FOREVER).unwrap();
    let ctl = fake.with(|w| *w.controls.last().unwrap());
    fake.with(|w| w.close(ctl));
    let before = fake.with(|w| w.handles.len());
    assert_eq!(l.accept(FOREVER).err(), Some(NetError::Reset));
    assert!(l.state().netd_gone());
    fake.with(|w| assert_eq!(w.handles.len(), before));

    // Gone while waiting: `netd` takes the request, then dies with everything it holds.
    let fake = Fake::new(|w: &mut World, req: &Written| match req.header().ordinal {
        net::ACCEPT => {
            let ctl = *w.controls.last().unwrap();
            for &h in &req.handles {
                w.close(h);
            }
            w.close(ctl);
        }
        _ => netd(None)(w, req),
    });
    let net = fake.net();
    let l = TcpListener::bind(&net, [127, 0, 0, 1], 8080, &mut None, FOREVER).unwrap();
    l.listen(4, FOREVER).unwrap();
    let before = fake.with(|w| w.handles.len());
    assert_eq!(l.accept(FOREVER).err(), Some(NetError::Reset));
    assert!(l.state().netd_gone());
    fake.with(|w| assert_eq!(w.handles.len(), before - 1, "netd's control end is gone"));
}

/// A configure grant: a channel `netd` serves, apart from the `/svc/net` connection.
fn grant_of(fake: &Fake) -> ConfigureGrant<Fake> {
    let (client, _server) = fake.with(|w| w.new_channel());
    ConfigureGrant::from_handle(fake.clone(), client)
}

#[test]
fn configure_grant_sends_on_its_handle() {
    let fake = Fake::new(netd(None));
    let net = fake.net();
    let grant = grant_of(&fake);
    let grant_handle = grant.grant;
    assert_ne!(grant_handle, net.conn);
    let setting = Setting::Static {
        addr: [10, 0, 2, 20],
        prefix: 24,
        gateway: Some([10, 0, 2, 2]),
        dns: vec![[10, 0, 2, 3]],
    };
    assert_eq!(grant.configure("net0", setting.clone(), FOREVER), Ok(()));
    assert_eq!(grant.save(FOREVER), Ok(()));
    assert_eq!(grant.renew("net0", FOREVER), Ok(()));
    fake.with(|w| {
        let ords: Vec<u32> = w.written.iter().map(|m| m.header().ordinal).collect();
        assert_eq!(ords, [net::CONFIGURE, net::SAVE, net::RENEW]);
        // Every one on the grant's handle, none on the /svc/net connection.
        assert!(w.written.iter().all(|m| m.on == grant_handle));
        assert_eq!(
            Configure::decode(&w.written[0].bytes).unwrap(),
            Configure {
                iface: "net0".into(),
                setting
            }
        );
        assert_eq!(Save::decode(&w.written[1].bytes), Ok(Save));
        assert_eq!(Renew::decode(&w.written[2].bytes).unwrap().iface, "net0");
    });
}

#[test]
fn configure_grant_status_and_access_denied() {
    let denied = from_error(Error::AccessDenied);
    let reply = StatusReply {
        interfaces: vec![],
        file: FileState::Missing,
        answer_ping: true,
    };
    let r2 = reply.clone();
    let fake = Fake::new(
        move |w: &mut World, req: &Written| match req.header().ordinal {
            net::STATUS => body_reply(w, req, event(|b| r2.encode(b))),
            _ => status_reply(w, req, denied),
        },
    );
    let grant = grant_of(&fake);
    assert_eq!(grant.status(FOREVER), Ok(reply));
    let setting = Setting::Up;
    assert_eq!(
        grant.configure("net0", setting, FOREVER),
        Err(NetError::AccessDenied)
    );
    assert_eq!(grant.save(FOREVER), Err(NetError::AccessDenied));
    assert_eq!(grant.renew("net0", FOREVER), Err(NetError::AccessDenied));
}

#[test]
fn refused_carries_the_reason() {
    let fake = Fake::new(
        move |w: &mut World, req: &Written| match req.header().ordinal {
            net::SAVE => {
                // A non-OK header, then the reason, as one message.
                let failed = Failed {
                    reason: "read-only".into(),
                };
                let m = event(|b| failed.encode(net::SAVE, UNAVAILABLE, b));
                body_reply(w, req, m);
            }
            // Configure: a non-OK status with no body stays the ordinary error.
            net::CONFIGURE => status_reply(w, req, UNAVAILABLE),
            _ => ok_reply(w, req),
        },
    );
    let grant = grant_of(&fake);
    assert_eq!(
        grant.save(FOREVER),
        Err(NetError::Declined("read-only".into()))
    );
    assert_eq!(
        grant.configure("net0", Setting::Down, FOREVER),
        Err(NetError::Unreachable)
    );
}

/// A `Configure` refused with a reason is `Declined` with it, whatever the status; with a
/// status alone it is that error, as a `Save` is.
#[test]
fn configure_refusal_carries_its_reason_too() {
    let why = "net0 is down in /etc/net.conf; net save, then net up again";
    for status in [UNAVAILABLE, from_error(Error::AccessDenied)] {
        let fake = Fake::new(move |w: &mut World, req: &Written| {
            let ordinal = req.header().ordinal;
            let failed = Failed { reason: why.into() };
            let m = event(|b| failed.encode(ordinal, status, b));
            body_reply(w, req, m);
        });
        let grant = grant_of(&fake);
        assert_eq!(
            grant.configure("net0", Setting::Up, FOREVER),
            Err(NetError::Declined(why.into()))
        );
        assert_eq!(grant.save(FOREVER), Err(NetError::Declined(why.into())));
    }
    let fake = Fake::new(|w: &mut World, req: &Written| status_reply(w, req, UNAVAILABLE));
    let grant = grant_of(&fake);
    assert_eq!(grant.save(FOREVER), Err(NetError::Unreachable));
}

/// `Net::sockets` asks `Sockets` on the plain connection and gives the list `netd` answered
/// (whose rows it holds is `netd`'s to decide).
#[test]
fn sockets_are_asked_and_decoded() {
    let rows = SocketList {
        sockets: vec![SocketRow {
            app: 7,
            kind: Kind::Udp,
            local: ([10, 0, 2, 15], 53),
            peer: None,
            state: 0,
        }],
    };
    let r2 = rows.clone();
    let fake = Fake::new(
        move |w: &mut World, req: &Written| match req.header().ordinal {
            net::SOCKETS => body_reply(w, req, event(|b| r2.encode(b))),
            _ => ok_reply(w, req),
        },
    );
    let net = fake.net();
    assert_eq!(net.sockets(FOREVER), Ok(rows));
    // Sent on the plain connection.
    fake.with(|w| {
        assert_eq!(w.written[0].header().ordinal, net::SOCKETS);
        assert_eq!(w.written[0].on, net.conn);
    });
}

/// `Net::grants` asks `Grants` on the plain connection and gives the list `netd` answered.
#[test]
fn grants_are_asked_and_decoded() {
    let list = GrantList {
        grants: vec![(Proto::Tcp, 22), (Proto::Udp, 53)],
    };
    let l2 = list.clone();
    let fake = Fake::new(
        move |w: &mut World, req: &Written| match req.header().ordinal {
            net::GRANTS => body_reply(w, req, event(|b| l2.encode(b))),
            _ => ok_reply(w, req),
        },
    );
    let net = fake.net();
    assert_eq!(net.grants(FOREVER), Ok(list));
    // Sent on the plain connection.
    fake.with(|w| {
        assert_eq!(w.written[0].header().ordinal, net::GRANTS);
        assert_eq!(w.written[0].on, net.conn);
    });
}

/// A refused question is its status' error, not an empty list, and an `OK` with no list in it
/// is a malformed answer; the connection answers the next question either way.
#[test]
fn refused_lists_are_errors() {
    for (status, want) in [
        (from_error(Error::AccessDenied), NetError::AccessDenied),
        (UNAVAILABLE, NetError::Unreachable),
        (BAD_MESSAGE, NetError::Invalid),
        // The bare `OK` header.
        (OK, NetError::Invalid),
    ] {
        let mut asked = 0;
        let fake = Fake::new(move |w: &mut World, req: &Written| {
            asked += 1;
            match req.header().ordinal {
                _ if asked <= 3 => status_reply(w, req, status),
                net::SOCKETS => {
                    let none = SocketList { sockets: vec![] };
                    body_reply(w, req, event(|b| none.encode(b)));
                }
                _ => {
                    let none = GrantList { grants: vec![] };
                    body_reply(w, req, event(|b| none.encode(b)));
                }
            }
        });
        let net = fake.net();
        assert_eq!(net.sockets(FOREVER), Err(want.clone()));
        assert_eq!(net.grants(FOREVER), Err(want.clone()));
        assert_eq!(net.status(FOREVER), Err(want));
        assert_eq!(net.sockets(FOREVER), Ok(SocketList { sockets: vec![] }));
        assert_eq!(net.grants(FOREVER), Ok(GrantList { grants: vec![] }));
    }
}
