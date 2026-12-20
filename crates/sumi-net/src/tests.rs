//! Host tests of the client against a fake kernel. The fake keeps one handle table for every
//! "process"; a scripted `netd` sees each message the client writes, the moment it is written,
//! and answers by queuing replies and events. Nothing ever blocks: a wait on a signal that is
//! not asserted is `TimedOut` at once.

use std::boxed::Box;
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::vec;
use std::vec::Vec;

use sumi_abi::{
    Error, Handle, SIG_PEER_CLOSED, SIG_READABLE, SIG_WRITABLE, STREAM_CAPACITY,
    STREAM_READ_END_RIGHTS, STREAM_WRITE_END_RIGHTS, rights,
};
use sumi_proto::dir::{OnOpen, Open};
use sumi_proto::header::Header;
use sumi_proto::net::{
    self, Accepted, Bind, Connect, Connected, ErrKind, Kind, Listen, LocalAddrReply, Received,
    SendTo, Socket,
};
use sumi_proto::{BUSY, NOT_FOUND, OK, Status, from_error, kind};

use crate::{Kernel, Message, Net, NetError, TcpListener, TcpStream, UdpSocket};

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

/// What the client wrote: the channel end it wrote on, the bytes and the handles.
#[derive(Clone, Debug)]
struct Written {
    on: Handle,
    bytes: Vec<u8>,
    handles: Vec<Handle>,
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

    /// Queues `bytes` and `handles` for the reader of the channel end `h` itself (a reply on
    /// the end the client wrote on).
    fn deliver_to(&mut self, h: Handle, bytes: Vec<u8>, handles: Vec<Handle>) {
        let End { obj, side, .. } = self.end(h).unwrap();
        let Obj::Chan(i) = obj else {
            panic!("not a channel")
        };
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
                Obj::Chan(i) => self.chans[i].open[side] = false,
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
}

/// The fake kernel: a shared world and the scripted `netd`.
#[derive(Clone)]
struct Fake {
    world: Arc<Mutex<World>>,
    script: Arc<Mutex<Option<Script>>>,
}

impl Fake {
    fn new(script: impl FnMut(&mut World, &Written) + Send + 'static) -> Fake {
        Fake {
            world: Arc::new(Mutex::new(World::default())),
            script: Arc::new(Mutex::new(Some(Box::new(script)))),
        }
    }

    fn with<R>(&self, f: impl FnOnce(&mut World) -> R) -> R {
        f(&mut self.world.lock().unwrap())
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
        let written = self.with(|w| {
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
            let written = Written {
                on: h,
                bytes: bytes.to_vec(),
                handles: handles.to_vec(),
            };
            w.written.push(written.clone());
            Ok(written)
        })?;
        // The script runs outside the world's lock's borrow of itself.
        let mut script = self.script.lock().unwrap().take().unwrap();
        self.with(|w| script(w, &written));
        *self.script.lock().unwrap() = Some(script);
        Ok(())
    }

    fn channel_read(&self, h: Handle) -> Result<Message, Error> {
        self.with(|w| {
            let e = w.end(h)?;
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
        self.with(|w| {
            let e = w.end(h)?;
            let Obj::Stream(i) = e.obj else {
                return Err(Error::WrongType);
            };
            if e.rights & rights::READ == 0 {
                return Err(Error::AccessDenied);
            }
            let open = w.peer_open(e);
            let s = &mut w.streams[i];
            if s.buf.is_empty() {
                return Err(if open {
                    Error::ShouldWait
                } else {
                    Error::PeerClosed
                });
            }
            let n = buf.len().min(s.buf.len());
            for (d, b) in buf.iter_mut().zip(s.buf.drain(..n)) {
                *d = b;
            }
            Ok(n)
        })
    }

    fn stream_write(&self, h: Handle, bytes: &[u8]) -> Result<usize, Error> {
        self.with(|w| w.stream_write(h, bytes))
    }

    fn wait_one(&self, h: Handle, signals: u32, _deadline_ns: u64) -> Result<u32, Error> {
        self.with(|w| {
            let e = w.end(h)?;
            let peer = w.peer_open(e);
            let mut asserted = if peer { 0 } else { SIG_PEER_CLOSED };
            match e.obj {
                Obj::Chan(i) if !w.chans[i].queue[e.side].is_empty() => asserted |= SIG_READABLE,
                Obj::Stream(i) if e.side == 1 && !w.streams[i].buf.is_empty() => {
                    asserted |= SIG_READABLE
                }
                Obj::Stream(i)
                    if e.side == 0 && peer && w.streams[i].buf.len() < STREAM_CAPACITY =>
                {
                    asserted |= SIG_WRITABLE
                }
                _ => {}
            }
            // Single-threaded: nothing changes while waiting.
            if asserted & signals != 0 {
                Ok(asserted)
            } else {
                Err(Error::TimedOut)
            }
        })
    }

    fn close(&self, h: Handle) {
        self.with(|w| w.close(h));
    }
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

/// The usual `netd`: answers `Socket` and `Connect` with `OK`, keeps the handles, and sends
/// `Connected` after a TCP connect (or `connect_error`'s event instead).
fn netd(connect_error: Option<ErrKind>) -> impl FnMut(&mut World, &Written) + Send {
    move |w, req| match req.header().ordinal {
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
        let rx = w.end(stream.rx).unwrap();
        let tx = w.end(stream.tx.unwrap()).unwrap();
        assert_eq!((rx.obj, rx.side), (rx_far.obj, 1));
        assert_eq!((tx.obj, tx.side), (tx_far.obj, 0));
        // The control channel's client end is the peer of what netd got.
        let c = w.end(stream.control.ch).unwrap();
        let s = w.end(ctl).unwrap();
        assert_eq!((c.obj, c.side ^ 1), (s.obj, s.side));
    });
    assert!(stream.state().is_connected());
}

#[test]
fn bytes_flow_both_ways() {
    let (fake, mut stream, _, (rx_w, tx_r)) = connected();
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

#[test]
fn error_event_becomes_reset_at_eof() {
    let (fake, mut stream, ctl, (rx_w, tx_r)) = connected();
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
        let (fake, mut stream, ctl, (rx_w, _)) = connected();
        fake.with(|w| {
            w.send_from(ctl, error_event(kind));
            w.close(rx_w);
        });
        assert_eq!(stream.read(&mut [0u8; 4], FOREVER), Err(err));
    }
}

#[test]
fn clean_eof_without_event() {
    let (fake, mut stream, _, (rx_w, _)) = connected();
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
    let mut stream = TcpStream::connect(&net, PEER, 80, FOREVER).unwrap();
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
    let mut udp = UdpSocket::bind(&net, [0; 4], 0, None, FOREVER).unwrap();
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
    let (fake, mut stream, ctl, (rx_w, tx_r)) = connected();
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
    let (fake, mut stream, _, (_, tx_r)) = connected();
    fake.with(|w| w.close(tx_r));
    assert_eq!(stream.write(b"x", FOREVER), Err(NetError::Closed));
}

#[test]
fn shutdown_write_closes_the_send_stream() {
    let (fake, mut stream, _, (_, tx_r)) = connected();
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
        (NOT_FOUND, NetError::Other(NOT_FOUND)),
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
        let mut l = TcpListener::bind(&net, [127, 0, 0, 1], 8080, None, FOREVER).unwrap();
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

/// Task 8: a listen grant is a connection `netd` serves. The `Socket` goes on the grant, not
/// on the plain connection; the `Bind` carries no handle; the grant stays the caller's, open,
/// for the next listener (the same for UDP).
#[test]
fn bind_hands_over_the_grant() {
    let fake = Fake::new(netd(None));
    let net = fake.net();
    let (grant, _keep) = fake.with(|w| w.new_channel());
    let _l = TcpListener::bind(&net, [0; 4], 8080, Some(&grant), FOREVER).unwrap();
    fake.with(|w| {
        let m = w
            .written
            .iter()
            .find(|m| m.header().ordinal == net::BIND)
            .unwrap();
        assert_eq!(
            Bind::decode(&m.bytes).unwrap(),
            Bind {
                addr: [0; 4],
                port: 8080
            }
        );
        assert!(m.handles.is_empty());
        assert_eq!(w.written[0].on, grant, "the Socket goes on the grant");
        assert_eq!(
            Socket::decode(&w.written[0].bytes).unwrap().kind,
            Kind::TcpListener
        );
        assert!(w.end(grant).is_ok(), "the grant stays open");
    });
    let _u = UdpSocket::bind(&net, [0; 4], 53, Some(&grant), FOREVER).unwrap();
    fake.with(|w| {
        let sockets: Vec<&Written> = w
            .written
            .iter()
            .filter(|m| m.header().ordinal == net::SOCKET)
            .collect();
        assert_eq!(sockets.len(), 2);
        assert_eq!(sockets[1].on, grant);
        assert_eq!(Socket::decode(&sockets[1].bytes).unwrap().kind, Kind::Udp);
        assert!(w.end(grant).is_ok());
    });
    // Without a grant the `Socket` goes on the plain connection.
    let _p = TcpListener::bind(&net, [127, 0, 0, 1], 8081, None, FOREVER).unwrap();
    fake.with(|w| {
        let last = w
            .written
            .iter()
            .rfind(|m| m.header().ordinal == net::SOCKET)
            .unwrap();
        assert_ne!(last.on, grant);
    });
}

#[test]
fn refused_bind_leaves_the_grant_open() {
    // The control channel's peer is gone before Bind: the write fails, and the grant (borrowed,
    // never sent) is still the caller's, open, to try again.
    let fake = Fake::new(|w: &mut World, req: &Written| {
        if req.header().ordinal == net::SOCKET {
            let ctl = req.handles[0];
            ok_reply(w, req);
            w.close(ctl);
        }
    });
    let net = fake.net();
    let (grant, _keep) = fake.with(|w| w.new_channel());
    assert_eq!(
        TcpListener::bind(&net, [0; 4], 8080, Some(&grant), FOREVER).err(),
        Some(NetError::Reset)
    );
    fake.with(|w| assert!(w.end(grant).is_ok()));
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
    let mut l = TcpListener::bind(&net, [127, 0, 0, 1], 8080, None, FOREVER).unwrap();
    l.listen(4, FOREVER).unwrap();
    let (mut s, peer) = l.accept(FOREVER).unwrap();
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
    let mut echo = crate::Echo::open(&net, FOREVER).unwrap();
    echo.send(PEER, 7, 1, b"abc", FOREVER).unwrap();
    let r = echo.recv(FOREVER).unwrap();
    assert_eq!(
        (r.addr, r.id, r.seq, &r.payload[..], r.rtt_us),
        (PEER, 7, 1, &b"abc"[..], 250)
    );
    assert_eq!(echo.recv(0).err(), Some(NetError::Deadline));
}

/// Phase 11 milestone 2 (Task 9): a service reads its listen grants from its `net_listen`
/// start handle: one message, the count and that many grant channels, in config order; the
/// start handle is closed after.
#[test]
fn listen_grants_reads_the_grants_in_order() {
    let k = Fake::new(|_, _| {});
    let (start, init) = k.with(|w| w.new_channel());
    let grants: Vec<Handle> = (0..3).map(|_| k.with(|w| w.new_channel()).0).collect();
    k.with(|w| w.deliver_to(start, vec![3], grants.clone()));
    k.close(init);
    assert_eq!(crate::listen_grants(&k, start, FOREVER), Ok(grants.clone()));
    k.with(|w| {
        assert!(w.end(start).is_err(), "the start handle is closed");
        assert!(
            grants.iter().all(|g| w.end(*g).is_ok()),
            "the grants are ours"
        );
    });
    // The most a `net_listen` lists.
    let (start, _init) = k.with(|w| w.new_channel());
    let grants: Vec<Handle> = (0..crate::LISTEN_GRANTS_MAX)
        .map(|_| k.with(|w| w.new_channel()).0)
        .collect();
    let n = u8::try_from(grants.len()).unwrap();
    k.with(|w| w.deliver_to(start, vec![n], grants.clone()));
    assert_eq!(crate::listen_grants(&k, start, FOREVER), Ok(grants));
}

/// No message before `init` closed its end (no grants) is an error; so is a message whose
/// count and handles disagree (its handles closed), and nothing yet by the deadline.
#[test]
fn listen_grants_without_a_message_is_an_error() {
    let k = Fake::new(|_, _| {});
    let (start, init) = k.with(|w| w.new_channel());
    k.close(init);
    assert_eq!(
        crate::listen_grants(&k, start, FOREVER),
        Err(NetError::AccessDenied)
    );
    k.with(|w| assert!(w.end(start).is_err()));
    // A bad message: two handles, a count of one.
    let (start, _init) = k.with(|w| w.new_channel());
    let grants: Vec<Handle> = (0..2).map(|_| k.with(|w| w.new_channel()).0).collect();
    k.with(|w| w.deliver_to(start, vec![1], grants.clone()));
    assert_eq!(
        crate::listen_grants(&k, start, FOREVER),
        Err(NetError::Invalid)
    );
    k.with(|w| assert!(grants.iter().all(|g| w.end(*g).is_err()), "closed"));
    // Nothing yet, `init` still holding its end: the deadline.
    let (start, _init) = k.with(|w| w.new_channel());
    assert_eq!(crate::listen_grants(&k, start, 0), Err(NetError::Deadline));
    // The pure check.
    assert_eq!(crate::decode_listen_grants(&[2], 2), Ok(2));
    for (bytes, handles) in [
        (&[0u8][..], 0),
        (&[9], 9),
        (&[], 0),
        (&[1, 1], 1),
        (&[2], 1),
    ] {
        assert_eq!(
            crate::decode_listen_grants(bytes, handles),
            Err(NetError::Invalid),
            "{bytes:?} {handles}"
        );
    }
}
