//! One socket used by several threads: real threads over the fake kernel's blocking mode. No
//! test sleeps to get an order of events: it waits until the fake says that a thread is
//! blocked, and moves the clock itself.

use std::cell::Cell;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use super::*;
use crate::lock;
use crate::{Datagram, Echo};

/// The longest a test may run before it counts as hung.
const LIMIT: Duration = Duration::from_secs(60);

/// Runs `test`, and fails if it is not done within [`LIMIT`] (its threads are left behind).
fn limited(test: impl FnOnce() + Send + 'static) {
    let (done, end) = mpsc::channel();
    let runner = thread::spawn(move || {
        test();
        let _ = done.send(());
    });
    match end.recv_timeout(LIMIT) {
        Err(RecvTimeoutError::Timeout) => panic!("the test hangs"),
        _ => {
            if let Err(why) = runner.join() {
                std::panic::resume_unwind(why);
            }
        }
    }
}

fn start<T: Send + 'static>(run: impl FnOnce() -> T + Send + 'static) -> JoinHandle<T> {
    thread::spawn(run)
}

impl Fake {
    /// Waits until `ready` holds. (A condition that never comes is caught by [`limited`].)
    fn until(&self, mut ready: impl FnMut(&World) -> bool) {
        let mut w = self.lock();
        while !ready(&w) {
            w = self.wait_for_change(w);
        }
    }

    /// Waits until `waiters` threads are blocked in `wait_one` on `h` and `asleep` in
    /// `futex_wait`.
    fn until_blocked(&self, h: Handle, waiters: usize, asleep: usize) {
        self.until(|w| {
            w.blocked.iter().filter(|&&x| x == h).count() == waiters && w.asleep.len() == asleep
        });
    }

    fn advance(&self, now: u64) {
        self.with(|w| w.now = now);
    }

    /// The control channel's client end of the last socket opened.
    fn last_control(&self) -> (Handle, Handle) {
        self.with(|w| {
            let ctl = *w.controls.last().unwrap();
            (ctl, client_of(w, ctl))
        })
    }
}

fn received(port: u16, bytes: &[u8]) -> Vec<u8> {
    event(|b| {
        Received {
            addr: PEER,
            port,
            bytes: bytes.to_vec(),
        }
        .encode(b)
    })
}

fn datagram(port: u16, bytes: &[u8]) -> Datagram {
    Datagram {
        addr: PEER,
        port,
        bytes: bytes.to_vec(),
    }
}

fn local(port: u16) -> Vec<u8> {
    event(|b| {
        LocalAddrReply {
            addr: [127, 0, 0, 1],
            port,
        }
        .encode(b)
    })
}

fn accepted(port: u16) -> Vec<u8> {
    event(|b| Accepted { addr: PEER, port }.encode(b))
}

fn udp(fake: &Fake) -> Arc<UdpSocket<Fake>> {
    Arc::new(UdpSocket::bind(&fake.net(), [0; 4], 0, &mut None, FOREVER).unwrap())
}

fn listener(fake: &Fake) -> Arc<TcpListener<Fake>> {
    let l = TcpListener::bind(&fake.net(), [127, 0, 0, 1], 8080, &mut None, FOREVER).unwrap();
    l.listen(4, FOREVER).unwrap();
    Arc::new(l)
}

/// `netd` that keeps each `Accept` for the test to answer: the n-th with the port n (from 1).
fn holding_accepts() -> impl FnMut(&mut World, &Written) + Send {
    let mut port = 0;
    move |w, req| match req.header().ordinal {
        net::ACCEPT => {
            assert!(
                w.held.len() < usize::from(net::MAX_BACKLOG),
                "netd holds no more Accepts for one listener"
            );
            port += 1;
            w.held.push((req.clone(), accepted(port)));
        }
        _ => netd(None)(w, req),
    }
}

/// A connected stream over a blocking fake, and `netd`'s ends: its control end, the receive
/// stream's write end and the send stream's read end.
fn connection(
    script: impl FnMut(&mut World, &Written) + Send + 'static,
) -> (Fake, Arc<TcpStream<Fake>>, Handle, (Handle, Handle)) {
    let fake = Fake::threaded(script);
    let stream = TcpStream::connect(&fake.net(), PEER, 80, FOREVER).unwrap();
    let (ctl, ends) = fake.with(|w| (w.controls[0], w.ends[0]));
    (fake, Arc::new(stream), ctl, ends)
}

/// Fills `stream`'s send ring, so that the next write waits for room.
fn fill(stream: &TcpStream<Fake>) {
    let ring = vec![7u8; STREAM_CAPACITY];
    assert_eq!(stream.write(&ring, FOREVER), Ok(STREAM_CAPACITY));
}

#[test]
fn sockets_are_shareable() {
    fn shared<T: Send + Sync>() {}
    shared::<TcpStream<Fake>>();
    shared::<TcpListener<Fake>>();
    shared::<UdpSocket<Fake>>();
    shared::<Echo<Fake>>();
}

/// While one thread waits for a datagram for as long as it takes, another's request is sent
/// and answered.
#[test]
fn a_blocked_receiver_does_not_hold_up_a_sender() {
    limited(|| {
        let fake = Fake::threaded(netd(None));
        let s = udp(&fake);
        let (ctl, client) = fake.last_control();
        let receiver = start({
            let s = s.clone();
            move || s.recv_from(FOREVER)
        });
        fake.until_blocked(client, 1, 0);
        let sender = start({
            let s = s.clone();
            move || s.send_to(PEER, 53, b"q", FOREVER)
        });
        assert_eq!(sender.join().unwrap(), Ok(()));
        fake.with(|w| w.send_from(ctl, received(53, b"a")));
        assert_eq!(receiver.join().unwrap(), Ok(datagram(53, b"a")));
    });
}

/// Some threads ask at once, again and again, and `netd` answers each round in another order:
/// every thread gets the answer to its own question. 8 threads make many orders. With 2, half of
/// the answers are the last of their round, which no later one makes up for, so a lost wakeup
/// soon hangs the test.
#[test]
fn each_thread_gets_its_own_reply() {
    limited(|| {
        ask_at_once(8, 25);
        ask_at_once(2, 200);
    });
}

fn ask_at_once(count: usize, rounds: usize) {
    std::thread_local! {
        /// The number the thread asks with: the fake answers in it, so that the thread can
        /// tell its own answer. (The script runs on the thread that writes.)
        static MINE: Cell<u16> = const { Cell::new(0) };
    }
    let fake = Fake::threaded(|w: &mut World, req: &Written| match req.header().ordinal {
        net::LOCAL_ADDR => w.held.push((req.clone(), local(MINE.get()))),
        _ => netd(None)(w, req),
    });
    let s = udp(&fake);
    let threads: Vec<_> = (0..count)
        .map(|t| {
            let s = s.clone();
            start(move || {
                for i in 0..rounds {
                    let mine = (t * rounds + i) as u16;
                    MINE.set(mine);
                    assert_eq!(s.local_addr(FOREVER), Ok(([127, 0, 0, 1], mine)));
                }
            })
        })
        .collect();
    for round in 0..rounds {
        fake.until(|w| w.held.len() == count);
        for left in (1..=count).rev() {
            fake.with(|w| w.answer_held((round + left * 5) % left));
        }
    }
    threads.into_iter().for_each(|t| t.join().unwrap());
}

/// The thread that waits on the channel runs out of time; the one asleep behind it takes over
/// and still gets what comes.
#[test]
fn the_next_thread_takes_over_the_wait() {
    limited(|| {
        let fake = Fake::threaded(netd(None));
        let s = udp(&fake);
        let (ctl, client) = fake.last_control();
        let first = start({
            let s = s.clone();
            move || s.recv_from(100)
        });
        fake.until_blocked(client, 1, 0);
        let second = start({
            let s = s.clone();
            move || s.recv_from(FOREVER)
        });
        fake.until_blocked(client, 1, 1);
        fake.advance(100);
        assert_eq!(first.join().unwrap(), Err(NetError::Deadline));
        fake.until_blocked(client, 1, 0);
        fake.with(|w| w.send_from(ctl, received(53, b"late")));
        assert_eq!(second.join().unwrap(), Ok(datagram(53, b"late")));
    });
}

/// The thread asleep behind the waiter keeps its own deadline, and the waiter goes on.
#[test]
fn a_thread_behind_the_waiter_keeps_its_deadline() {
    limited(|| {
        let fake = Fake::threaded(netd(None));
        let s = udp(&fake);
        let (ctl, client) = fake.last_control();
        let waiter = start({
            let s = s.clone();
            move || s.recv_from(FOREVER)
        });
        fake.until_blocked(client, 1, 0);
        let second = start({
            let s = s.clone();
            move || s.recv_from(100)
        });
        fake.until_blocked(client, 1, 1);
        // A poll does not wait at all.
        assert_eq!(s.recv_from(0), Err(NetError::Deadline));
        fake.advance(100);
        assert_eq!(second.join().unwrap(), Err(NetError::Deadline));
        fake.with(|w| w.send_from(ctl, received(53, b"a")));
        assert_eq!(waiter.join().unwrap(), Ok(datagram(53, b"a")));
    });
}

/// A reset ends a blocked read and a blocked write, both with the reason: whether nobody
/// waits on the control channel, where the event is, or a third thread does.
#[test]
fn an_error_reaches_reader_and_writer() {
    limited(|| {
        for asking in [false, true] {
            // `LocalAddr` is never answered.
            let (fake, s, ctl, (rx_w, tx_r)) =
                connection(|w: &mut World, req: &Written| match req.header().ordinal {
                    net::LOCAL_ADDR => {}
                    _ => netd(None)(w, req),
                });
            let (_, client) = fake.last_control();
            fill(&s);
            let reader = start({
                let s = s.clone();
                move || s.read(&mut [0u8; 4], FOREVER)
            });
            let writer = start({
                let s = s.clone();
                move || s.write(b"more", FOREVER)
            });
            let asker = asking.then(|| {
                let s = s.clone();
                let asker = start(move || s.local_addr(FOREVER));
                fake.until_blocked(client, 1, 0);
                asker
            });
            let (rx, tx) = (s.rx.h, s.tx.h);
            fake.until(|w| w.blocked.contains(&rx) && w.blocked.contains(&tx));
            fake.with(|w| {
                w.send_from(ctl, error_event(ErrKind::Reset));
                w.close(rx_w);
                w.close(tx_r);
            });
            assert_eq!(reader.join().unwrap(), Err(NetError::Reset));
            assert_eq!(writer.join().unwrap(), Err(NetError::Reset));
            // And at every later call.
            assert_eq!(s.read(&mut [0u8; 4], FOREVER), Err(NetError::Reset));
            assert_eq!(s.write(b"x", FOREVER), Err(NetError::Reset));
            if let Some(asker) = asker {
                fake.with(|w| w.close(ctl));
                assert_eq!(asker.join().unwrap(), Err(NetError::Reset));
            }
        }
    });
}

#[test]
fn shutdown_from_another_thread() {
    limited(|| {
        // `netd` closes its end of the receive stream when reading is shut down.
        let (fake, s, _, (_, tx_r)) =
            connection(|w: &mut World, req: &Written| match req.header().ordinal {
                net::SHUTDOWN => {
                    let how = net::Shutdown::decode(&req.bytes).unwrap().how;
                    if how & net::SHUT_READ != 0 {
                        let rx_w = w.ends[0].0;
                        w.close(rx_w);
                    }
                    ok_reply(w, req);
                }
                _ => netd(None)(w, req),
            });
        let reader = start({
            let s = s.clone();
            move || s.read(&mut [0u8; 4], FOREVER)
        });
        fake.until_blocked(s.rx.h, 1, 0);
        assert_eq!(s.shutdown(net::SHUT_READ, FOREVER), Ok(()));
        assert_eq!(reader.join().unwrap(), Ok(0));

        // Nobody reads the far end: the writer waits for room that never comes.
        fill(&s);
        let writer = start({
            let s = s.clone();
            move || s.write(b"more", FOREVER)
        });
        fake.until_blocked(s.tx.h, 1, 0);
        assert_eq!(s.shutdown(net::SHUT_WRITE, FOREVER), Ok(()));
        assert_eq!(writer.join().unwrap(), Err(NetError::Closed));
        assert_eq!(s.write(b"x", FOREVER), Err(NetError::Closed));
        // `netd` still gets every byte written, then end of input.
        let mut got = vec![0u8; STREAM_CAPACITY + 1];
        assert_eq!(fake.stream_read(tx_r, &mut got), Ok(STREAM_CAPACITY));
        assert_eq!(fake.stream_read(tx_r, &mut got), Err(Error::PeerClosed));
        // Again, and with the last holder gone: the end is not closed twice (the fake checks).
        assert_eq!(s.shutdown(net::SHUT_WRITE, FOREVER), Ok(()));
    });
}

/// Shutting down writing ends that direction alone: what arrives is still read, by whichever
/// holder.
#[test]
fn shutting_down_writing_leaves_reading() {
    let (fake, s, ctl, (rx_w, tx_r)) = connected();
    let sender = Arc::new(s);
    let receiver = sender.clone();
    assert_eq!(sender.shutdown(net::SHUT_WRITE, FOREVER), Ok(()));
    fake.with(|w| {
        assert!(!w.peer_open(w.end(tx_r).unwrap()));
        w.stream_write(rx_w, b"late").unwrap();
    });
    assert_eq!(sender.write(b"x", FOREVER), Err(NetError::Closed));
    let mut buf = [0u8; 8];
    assert_eq!(receiver.read(&mut buf, FOREVER), Ok(4));
    assert_eq!(&buf[..4], b"late");
    drop(sender);
    assert_eq!(receiver.read(&mut buf, 0), Err(NetError::Deadline));
    fake.with(|w| assert!(w.peer_open(w.end(ctl).unwrap())));
}

/// A writer that meets the end before any reader does learns why itself, and leaves the
/// reason for the reader.
#[test]
fn the_first_to_meet_the_end_leaves_the_reason() {
    for event in [true, false] {
        let (fake, s, ctl, (rx_w, tx_r)) = connected();
        fake.with(|w| {
            if event {
                w.send_from(ctl, error_event(ErrKind::Reset));
            } else {
                // `netd` gone.
                w.close(ctl);
            }
            w.close(rx_w);
            w.close(tx_r);
        });
        assert_eq!(s.write(b"x", FOREVER), Err(NetError::Reset));
        assert_eq!(s.read(&mut [0u8; 4], FOREVER), Err(NetError::Reset));
    }
}

/// A `Shutdown` that `netd` never answers has closed the send stream all the same.
#[test]
fn a_shutdown_without_an_answer_leaves_no_writer_blocked() {
    limited(|| {
        let (fake, s, ..) = connection(|w: &mut World, req: &Written| match req.header().ordinal {
            net::SHUTDOWN => {}
            _ => netd(None)(w, req),
        });
        fill(&s);
        let writer = start({
            let s = s.clone();
            move || s.write(b"more", FOREVER)
        });
        fake.until_blocked(s.tx.h, 1, 0);
        assert_eq!(s.shutdown(net::SHUT_WRITE, 0), Err(NetError::Deadline));
        assert_eq!(writer.join().unwrap(), Err(NetError::Closed));
    });
}

/// `accept` without waiting, twice, asks `netd` once; the connection that comes afterwards is
/// the third call's.
#[test]
fn accept_keeps_its_request() {
    let fake = Fake::new(holding_accepts());
    let l = listener(&fake);
    assert_eq!(l.accept(0).err(), Some(NetError::Deadline));
    assert_eq!(l.accept(0).err(), Some(NetError::Deadline));
    fake.with(|w| {
        assert_eq!(w.count(net::ACCEPT), 1);
        w.answer_held(0);
    });
    let (stream, peer) = l.accept(0).unwrap();
    assert_eq!(peer, (PEER, 1));
    assert!(stream.state().is_connected());
    // It is the connection whose ends went with that request.
    fake.with(|w| {
        let accept = w.written.last().unwrap();
        assert_eq!(accept.header().ordinal, net::ACCEPT);
        let ours = [stream.control.socket.h, stream.rx.h, stream.tx.h];
        for (far, near) in accept.handles.iter().zip(ours) {
            let (far, near) = (ident(w, *far), ident(w, near));
            assert_eq!((far.0, far.1 ^ 1), near);
        }
    });
    // The next call asks again.
    assert_eq!(l.accept(0).err(), Some(NetError::Deadline));
    fake.with(|w| assert_eq!(w.count(net::ACCEPT), 2));
}

/// A refused `Accept` is not kept: its error is told once, its handles are closed, and the
/// next call asks again.
#[test]
fn a_refused_accept_is_told_once() {
    let mut refuse = true;
    let fake = Fake::new(
        move |w: &mut World, req: &Written| match req.header().ordinal {
            net::ACCEPT if std::mem::take(&mut refuse) => {
                req.handles.iter().for_each(|&h| w.close(h));
                status_reply(w, req, from_error(Error::NoMemory));
            }
            net::ACCEPT => body_reply(w, req, accepted(9)),
            _ => netd(None)(w, req),
        },
    );
    let l = listener(&fake);
    let before = fake.with(|w| w.handles.len());
    assert_eq!(l.accept(0).err(), Some(NetError::NoMemory));
    fake.with(|w| assert_eq!(w.handles.len(), before));
    assert_eq!(l.accept(0).unwrap().1, (PEER, 9));
}

#[test]
fn two_threads_accept_two_connections() {
    limited(|| {
        let fake = Fake::threaded(holding_accepts());
        let l = listener(&fake);
        let accepting = |l: &Arc<TcpListener<Fake>>| {
            let l = l.clone();
            start(move || l.accept(FOREVER).map(|(_, peer)| peer.1))
        };
        let threads = [accepting(&l), accepting(&l)];
        // One request each.
        fake.until(|w| w.held.len() == 2);
        fake.with(|w| w.answer_held(1));
        fake.with(|w| w.answer_held(0));
        let mut ports = threads.map(|t| t.join().unwrap().unwrap());
        ports.sort_unstable();
        assert_eq!(ports, [1, 2]);
        fake.with(|w| assert_eq!(w.count(net::ACCEPT), 2));
    });
}

/// `netd` answers its oldest request, which is the one of a thread that gave up: the
/// connection goes to the thread that still waits.
#[test]
fn an_accept_left_behind_serves_another_thread() {
    limited(|| {
        let fake = Fake::threaded(holding_accepts());
        let l = listener(&fake);
        let (_, client) = fake.last_control();
        let first = start({
            let l = l.clone();
            move || l.accept(100).map(|(_, peer)| peer)
        });
        fake.until_blocked(client, 1, 0);
        let second = start({
            let l = l.clone();
            move || l.accept(FOREVER).map(|(_, peer)| peer)
        });
        fake.until_blocked(client, 1, 1);
        fake.advance(100);
        assert_eq!(first.join().unwrap(), Err(NetError::Deadline));
        fake.with(|w| {
            assert_eq!(w.held.len(), 2);
            w.answer_held(0);
        });
        assert_eq!(second.join().unwrap(), Ok((PEER, 1)));
        // The other request is still there for the next call.
        fake.with(|w| w.answer_held(0));
        assert_eq!(l.accept(0).unwrap().1, (PEER, 2));
        fake.with(|w| assert_eq!(w.count(net::ACCEPT), 2));
    });
}

/// 33 threads wait for a connection with the 32 requests `netd` holds at most (the script
/// refuses to hold more); as each is answered another is asked, and 33 connections reach all.
#[test]
fn more_threads_than_netd_holds_accepts() {
    const THREADS: usize = net::MAX_BACKLOG as usize + 1;
    limited(|| {
        let fake = Fake::threaded(holding_accepts());
        let l = listener(&fake);
        let (_, client) = fake.last_control();
        let threads: Vec<_> = (0..THREADS)
            .map(|_| {
                let l = l.clone();
                start(move || l.accept(FOREVER).map(|(_, peer)| peer.1))
            })
            .collect();
        fake.until_blocked(client, 1, THREADS - 1);
        fake.with(|w| assert_eq!(w.held.len(), THREADS - 1));
        for _ in 0..THREADS {
            fake.until(|w| !w.held.is_empty());
            fake.with(|w| w.answer_held(0));
        }
        let mut ports: Vec<u16> = threads
            .into_iter()
            .map(|t| t.join().unwrap().unwrap())
            .collect();
        ports.sort_unstable();
        assert_eq!(ports, (1..=THREADS as u16).collect::<Vec<_>>());
    });
}

/// A server that only polls gets every connection, each once, whenever it comes.
#[test]
fn polling_accepts_every_connection() {
    limited(|| {
        const CONNECTIONS: u16 = 100;
        let fake = Fake::threaded(holding_accepts());
        let l = listener(&fake);
        let server = start(move || {
            let mut ports = Vec::new();
            while ports.len() < usize::from(CONNECTIONS) {
                match l.accept(0) {
                    Ok((_, peer)) => ports.push(peer.1),
                    Err(e) => assert_eq!(e, NetError::Deadline),
                }
                thread::yield_now();
            }
            ports
        });
        for _ in 0..CONNECTIONS {
            fake.until(|w| !w.held.is_empty());
            fake.with(|w| w.answer_held(0));
        }
        let want: Vec<u16> = (1..=CONNECTIONS).collect();
        assert_eq!(server.join().unwrap(), want);
    });
}

/// The answer to a `send_to` that ran out of time comes before the next one's: it is not
/// taken for it.
#[test]
fn a_late_answer_to_a_send_is_passed_over() {
    const REFUSED: Status = UNAVAILABLE;
    for (late, own, want) in [
        (REFUSED, OK, Ok(())),
        (OK, REFUSED, Err(NetError::Unreachable)),
    ] {
        let mut first = None;
        let fake = Fake::new(
            move |w: &mut World, req: &Written| match req.header().ordinal {
                net::SEND_TO => match first.take() {
                    None => first = Some(req.clone()),
                    Some(before) => {
                        status_reply(w, &before, late);
                        status_reply(w, req, own);
                    }
                },
                _ => netd(None)(w, req),
            },
        );
        let s = udp(&fake);
        assert_eq!(s.send_to(PEER, 53, b"1", 0), Err(NetError::Deadline));
        assert_eq!(s.send_to(PEER, 53, b"2", 0), want);
        // Nor for an error of the socket.
        assert_eq!(s.recv_from(0), Err(NetError::Deadline));
        assert_eq!(s.take_error(), None);
    }
}

/// `netd` gone ends the calls that wait, and every later one, and the listener lets go of the
/// objects of the requests it kept.
#[test]
fn netd_gone_ends_accept_and_recv() {
    limited(|| {
        let fake = Fake::threaded(holding_accepts());
        let l = listener(&fake);
        let (ctl, client) = fake.last_control();
        let before = fake.with(|w| w.handles.len());
        let threads = [(); 2].map(|()| {
            let l = l.clone();
            start(move || l.accept(FOREVER).err())
        });
        fake.until_blocked(client, 1, 1);
        assert!(!l.netd_gone());
        fake.with(|w| {
            for (accept, _) in std::mem::take(&mut w.held) {
                accept.handles.iter().for_each(|&h| w.close(h));
            }
            w.close(ctl);
        });
        for t in threads {
            assert_eq!(t.join().unwrap(), Some(NetError::Reset));
        }
        assert!(l.netd_gone());
        // Only `netd`'s end of the listener's channel is missing.
        fake.with(|w| assert_eq!(w.handles.len(), before - 1));
        for deadline in [0, FOREVER, 0] {
            assert_eq!(l.accept(deadline).err(), Some(NetError::Reset));
        }

        let s = udp(&fake);
        let (ctl, client) = fake.last_control();
        let threads = [(); 2].map(|()| {
            let s = s.clone();
            start(move || s.recv_from(FOREVER))
        });
        fake.until_blocked(client, 1, 1);
        fake.with(|w| {
            // What `netd` sent before it ended still arrives.
            w.send_from(ctl, received(53, b"last"));
            w.close(ctl);
        });
        let got = threads.map(|t| t.join().unwrap());
        assert!(got.contains(&Ok(datagram(53, b"last"))), "{got:?}");
        assert!(got.contains(&Err(NetError::Reset)), "{got:?}");
        for deadline in [0, FOREVER, 0] {
            assert_eq!(s.recv_from(deadline), Err(NetError::Reset));
            assert_eq!(s.peek_from(deadline), Err(NetError::Reset));
        }
        assert!(s.state().netd_gone());
    });
}

/// A request that finds `netd` gone does not hide the datagrams it sent before.
#[test]
fn a_failed_request_leaves_what_netd_said() {
    let fake = Fake::new(netd(None));
    let s = udp(&fake);
    let (ctl, _) = fake.last_control();
    fake.with(|w| {
        w.send_from(ctl, received(53, b"last"));
        w.close(ctl);
    });
    assert_eq!(s.send_to(PEER, 53, b"q", 0), Err(NetError::Reset));
    assert!(s.state().netd_gone());
    assert_eq!(s.recv_from(0), Ok(datagram(53, b"last")));
    assert_eq!(s.recv_from(0), Err(NetError::Reset));
}

/// At the end of a stream the control channel cannot be read for want of memory: that is the
/// call's error, not the connection's, and the next call finds out what ended it.
#[test]
fn a_passing_error_is_not_a_reset() {
    for (event, read, write) in [
        (None, Ok(0), Err(NetError::Closed)),
        (
            Some(ErrKind::TimedOut),
            Err(NetError::TimedOut),
            Err(NetError::TimedOut),
        ),
    ] {
        let (fake, s, ctl, (rx_w, tx_r)) = connected();
        let (_, client) = fake.last_control();
        fake.with(|w| {
            if let Some(kind) = event {
                w.send_from(ctl, error_event(kind));
            }
            w.close(rx_w);
            w.close(tx_r);
            w.read_error.insert(client.0, Error::NoMemory);
        });
        assert_eq!(s.read(&mut [0u8; 4], FOREVER), Err(NetError::NoMemory));
        assert_eq!(s.write(b"x", FOREVER), Err(NetError::NoMemory));
        assert_eq!(s.take_error(), None);
        fake.with(|w| w.read_error.clear());
        assert_eq!(s.read(&mut [0u8; 4], FOREVER), read);
        assert_eq!(s.write(b"x", FOREVER), write);
    }
}

#[test]
fn peek_then_read() {
    let (fake, s, _, (rx_w, _)) = connected();
    let mut buf = [0u8; 8];
    assert_eq!(s.peek(&mut buf, 0), Err(NetError::Deadline));
    fake.with(|w| w.stream_write(rx_w, b"hello").unwrap());
    assert_eq!(s.peek(&mut buf[..2], FOREVER), Ok(2));
    assert_eq!(&buf[..2], b"he");
    assert_eq!(s.peek(&mut buf, FOREVER), Ok(5));
    buf.fill(0);
    assert_eq!(s.read(&mut buf, FOREVER), Ok(5));
    assert_eq!(&buf[..5], b"hello");
    assert_eq!(s.peek(&mut buf, 0), Err(NetError::Deadline));
    fake.with(|w| w.close(rx_w));
    assert_eq!(s.peek(&mut buf, FOREVER), Ok(0));
    assert_eq!(s.read(&mut buf, FOREVER), Ok(0));
}

#[test]
fn udp_peek_then_recv() {
    let fake = Fake::new(netd(None));
    let s = udp(&fake);
    let (ctl, _) = fake.last_control();
    assert_eq!(s.peek_from(0), Err(NetError::Deadline));
    fake.with(|w| {
        w.send_from(ctl, received(1, b"one"));
        w.send_from(ctl, received(2, b"two"));
    });
    assert_eq!(s.peek_from(0), Ok(datagram(1, b"one")));
    assert_eq!(s.peek_from(FOREVER), Ok(datagram(1, b"one")));
    assert_eq!(s.recv_from(0), Ok(datagram(1, b"one")));
    assert_eq!(s.peek_from(0), Ok(datagram(2, b"two")));
    assert_eq!(s.recv_from(0), Ok(datagram(2, b"two")));
    assert_eq!(s.recv_from(0), Err(NetError::Deadline));
}

/// `take_error` never waits and tells each error once: a connection's goes on ending its reads
/// and writes, a UDP socket's is over.
#[test]
fn take_error_once() {
    let (fake, s, ctl, (rx_w, tx_r)) = connected();
    fake.with(|w| w.waits.clear());
    assert_eq!(s.take_error(), None);
    fake.with(|w| {
        w.send_from(ctl, error_event(ErrKind::TimedOut));
        w.close(rx_w);
        w.close(tx_r);
    });
    assert_eq!(s.take_error(), Some(NetError::TimedOut));
    assert_eq!(s.take_error(), None);
    assert_eq!(s.read(&mut [0u8; 4], FOREVER), Err(NetError::TimedOut));
    assert_eq!(s.write(b"x", FOREVER), Err(NetError::TimedOut));
    fake.with(|w| w.close(ctl));
    assert_eq!(s.take_error(), None);
    fake.with(|w| assert_eq!(w.waits, []));

    // `netd` gone is a connection's reset too.
    let (fake, s, ctl, _) = connected();
    fake.with(|w| w.close(ctl));
    assert_eq!(s.take_error(), Some(NetError::Reset));
    assert_eq!(s.take_error(), None);

    let fake = Fake::new(netd(None));
    let s = udp(&fake);
    let (ctl, _) = fake.last_control();
    fake.with(|w| {
        w.send_from(ctl, received(1, b"one"));
        w.send_from(ctl, error_event(ErrKind::Unreachable));
    });
    assert_eq!(s.take_error(), Some(NetError::Unreachable));
    assert_eq!(s.take_error(), None);
    assert_eq!(s.recv_from(0), Ok(datagram(1, b"one")));
    assert_eq!(s.recv_from(0), Err(NetError::Deadline));
    // One a call has returned is told too; the socket goes on, and the next one counts again.
    for _ in 0..2 {
        fake.with(|w| w.send_from(ctl, error_event(ErrKind::Refused)));
        assert_eq!(s.recv_from(0), Err(NetError::Refused));
        assert_eq!(s.take_error(), None);
        assert_eq!(s.recv_from(0), Err(NetError::Deadline));
    }
    fake.with(|w| w.close(ctl));
    assert_eq!(s.take_error(), Some(NetError::Reset));
    assert_eq!(s.take_error(), None);
    assert_eq!(s.recv_from(0), Err(NetError::Reset));
}

/// A request that finds the channel full (many threads asked at once) waits for room, and
/// sends nothing if its deadline passes first.
#[test]
fn a_request_waits_for_room() {
    let fake = Fake::new(netd(None));
    let s = udp(&fake);
    let (_, client) = fake.last_control();
    fake.with(|w| {
        w.full_writes = 1;
        w.waits.clear();
    });
    assert_eq!(s.send_to(PEER, 53, b"q", 7), Ok(()));
    fake.with(|w| assert_eq!(w.waits, [(client, 7)]));

    let fake = Fake::new(holding_accepts());
    let l = listener(&fake);
    let before = fake.with(|w| {
        w.full_writes = 1;
        w.handles.len()
    });
    assert_eq!(l.accept(0).err(), Some(NetError::Deadline));
    fake.with(|w| {
        assert_eq!(w.count(net::ACCEPT), 1);
        // `netd`'s three and the listener's three: those of the write that failed are gone.
        assert_eq!(w.handles.len(), before + 6);
    });
}

/// A request finds the channel full while another thread waits on it, or that thread comes when
/// the request waits already: it is sent once there is room, and both threads get their own.
#[test]
fn a_request_waits_for_room_beside_a_waiter() {
    limited(|| {
        let full = || {
            let fake = Fake::threaded(netd(None));
            let s = udp(&fake);
            let (ctl, client) = fake.last_control();
            fake.with(|w| w.full.push(client));
            (fake, s, ctl, client)
        };
        let receiver = |s: &Arc<UdpSocket<Fake>>| {
            let s = s.clone();
            start(move || s.recv_from(FOREVER))
        };
        let sender = |s: &Arc<UdpSocket<Fake>>| {
            let s = s.clone();
            start(move || s.send_to(PEER, 53, b"q", FOREVER))
        };

        // The sender sleeps behind the receiver, and looks for room again once that has read a
        // message: its own datagram, or one for nobody, after which it waits on.
        for own in [true, false] {
            let (fake, s, ctl, client) = full();
            let receiving = receiver(&s);
            fake.until_blocked(client, 1, 0);
            let sending = sender(&s);
            fake.until_blocked(client, 1, 1);
            fake.with(|w| {
                assert_eq!(w.count(net::SEND_TO), 0);
                w.full.clear();
                w.send_from(
                    ctl,
                    if own {
                        received(53, b"a")
                    } else {
                        late_reply()
                    },
                );
            });
            assert_eq!(sending.join().unwrap(), Ok(()));
            if !own {
                fake.with(|w| w.send_from(ctl, received(53, b"a")));
            }
            assert_eq!(receiving.join().unwrap(), Ok(datagram(53, b"a")));
        }

        // The sender waits for room itself, and the receiver takes the wait over.
        let (fake, s, ctl, client) = full();
        let sending = sender(&s);
        fake.until_blocked(client, 1, 0);
        let receiving = receiver(&s);
        fake.until_blocked(client, 1, 1);
        fake.with(|w| w.full.clear());
        assert_eq!(sending.join().unwrap(), Ok(()));
        fake.with(|w| w.send_from(ctl, received(53, b"a")));
        assert_eq!(receiving.join().unwrap(), Ok(datagram(53, b"a")));
    });
}

/// Everything at once on one UDP socket: 6 threads send and take one datagram each time (any
/// thread's), 2 ask with a deadline already past, whose answers come late or not at all. Every
/// datagram is taken once.
#[test]
fn a_busy_socket_loses_nothing() {
    const SENDERS: u16 = 6;
    const SENDS: u16 = 100;
    limited(|| {
        let fake = Fake::threaded(|w: &mut World, req: &Written| match req.header().ordinal {
            net::SEND_TO => {
                let sent = SendTo::decode(&req.bytes).unwrap();
                let ctl = *w.controls.last().unwrap();
                w.send_from(ctl, received(sent.port, &sent.bytes));
                ok_reply(w, req);
            }
            net::LOCAL_ADDR => body_reply(w, req, local(7)),
            _ => netd(None)(w, req),
        });
        let s = udp(&fake);
        let senders: Vec<_> = (0..SENDERS)
            .map(|t| {
                let s = s.clone();
                start(move || {
                    let mut got = Vec::new();
                    for i in 0..SENDS {
                        let port = t * SENDS + i;
                        assert_eq!(s.send_to(PEER, port, b"x", FOREVER), Ok(()));
                        got.push(s.recv_from(FOREVER).unwrap().port);
                    }
                    got
                })
            })
            .collect();
        let done = Arc::new(AtomicBool::new(false));
        let askers = [(); 2].map(|()| {
            let (s, done) = (s.clone(), done.clone());
            start(move || {
                while !done.load(Ordering::Relaxed) {
                    let got = s.local_addr(0);
                    let own = Ok(([127, 0, 0, 1], 7));
                    assert!(got == own || got == Err(NetError::Deadline), "{got:?}");
                }
            })
        });
        let mut got: Vec<u16> = senders
            .into_iter()
            .flat_map(|t| t.join().unwrap())
            .collect();
        done.store(true, Ordering::Relaxed);
        askers.into_iter().for_each(|t| t.join().unwrap());
        got.sort_unstable();
        assert_eq!(got, (0..SENDERS * SENDS).collect::<Vec<_>>());
        assert_eq!(s.recv_from(0), Err(NetError::Deadline));
    });
}

#[test]
fn the_lock_lets_one_thread_in() {
    limited(|| {
        let fake = Fake::threaded(netd(None));
        let lock = Arc::new(lock::Mutex::new(fake.clone(), 0u32));
        let threads = [(); 8].map(|()| {
            let lock = lock.clone();
            start(move || {
                for _ in 0..500 {
                    let mut n = lock.lock();
                    let seen = *n;
                    thread::yield_now();
                    *n = seen + 1;
                }
            })
        });
        threads.into_iter().for_each(|t| t.join().unwrap());
        assert_eq!(*lock.lock(), 4000);

        // Taken: another thread sleeps for it, and gets it once it is free.
        let held = lock.lock();
        let next = start({
            let lock = lock.clone();
            move || *lock.lock()
        });
        fake.until(|w| w.asleep.len() == 1);
        drop(held);
        assert_eq!(next.join().unwrap(), 4000);
    });
}

/// A view whose queue is full, and the namespace service's end of it.
fn full_view(fake: &Fake) -> (Handle, Handle) {
    fake.with(|w| {
        let (view, ns) = w.new_channel();
        w.full.push(view);
        (view, ns)
    })
}

/// `resolve` waits for room on the view as any open does (invariant P2), then asks `dnsd` with
/// the time that is left after the wait, so `dnsd` never works past the caller's deadline.
#[test]
fn an_open_waits_for_room_on_the_view() {
    limited(|| {
        let answer = dns::Resolved {
            ttl_s: 60,
            addrs: vec![PEER],
        };
        let reply = answer.clone();
        let fake = Fake::threaded(move |w, req| match req.header().ordinal {
            sumi_proto::dir::OPEN => dns_open_then(w, req, |_, _| {}),
            _ => body_reply(w, req, event(|b| reply.encode(b))),
        });
        let (view, _ns) = full_view(&fake);
        let before = fake.with(|w| w.handles.len());
        let call = start({
            let fake = fake.clone();
            move || crate::resolve(fake, view, "example.org", 5_000_000_000)
        });
        fake.until_blocked(view, 1, 0);
        fake.with(|w| {
            assert!(w.written.is_empty());
            w.now = 3_000_000_000;
            w.full.clear();
        });
        assert_eq!(call.join().unwrap(), Ok(answer));
        fake.with(|w| {
            assert_eq!(w.count(sumi_proto::dir::OPEN), 1);
            let ask = w.written.last().unwrap();
            assert_eq!(dns::Resolve::decode(&ask.bytes).unwrap().timeout_ms, 2_000);
            // `dnsd`'s end of the connection; the client's is closed.
            assert_eq!(w.handles.len(), before + 1);
        });
    });
}

/// The deadline passes between the open's answer and the request: nothing is asked, and the
/// connection is closed.
#[test]
fn a_deadline_passed_by_the_open_asks_nothing() {
    limited(|| {
        let fake = Fake::threaded(|w, req| {
            assert_eq!(req.header().ordinal, sumi_proto::dir::OPEN);
            dns_open_then(w, req, |w, _| w.now = 5_000_000_000);
        });
        let (view, _ns) = fake.with(|w| w.new_channel());
        let before = fake.with(|w| w.handles.len());
        assert_eq!(
            crate::resolve(fake.clone(), view, "a", 5_000_000_000),
            Err(NetError::Deadline)
        );
        fake.with(|w| assert_eq!(w.handles.len(), before + 1));
    });
}

/// The namespace service goes away while an open waits for room: the wait ends, with nothing
/// left open.
#[test]
fn a_view_closed_under_a_waiting_open_ends_it() {
    limited(|| {
        let fake = Fake::threaded(|_, _| panic!("nothing is sent"));
        for resolve in [false, true] {
            let (view, ns) = full_view(&fake);
            let before = fake.with(|w| w.handles.len());
            let call = start({
                let fake = fake.clone();
                move || {
                    if resolve {
                        let end = crate::resolve(fake, view, "a", FOREVER);
                        assert_eq!(end, Err(NetError::Unreachable));
                    } else {
                        let end = Net::open(fake, view, FOREVER).err();
                        assert_eq!(end, Some(from_error(Error::PeerClosed)));
                    }
                }
            });
            fake.until_blocked(view, 1, 0);
            fake.with(|w| w.close(ns));
            call.join().unwrap();
            fake.with(|w| {
                assert_eq!(w.handles.len(), before - 1);
                assert!(w.end(view).is_ok());
            });
        }
    });
}
