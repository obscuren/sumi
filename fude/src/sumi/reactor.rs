//! Fude's reactor on Sumi (plan 7e Task 2): one thread waits on one port for every handle the
//! shell watches and wakes the tokio tasks waiting for them through `tokio::sync` channels
//! (tokio's own I/O driver and timers are Unix's and Windows': decided).
//!
//! - [`Reactor::watch`]: one `wait_async` on the port with a fresh key; the packet wakes the
//!   [`Watch`] future (the signals the object asserted). A dropped `Watch` forgets its key, and
//!   a packet that comes for it later is let go.
//! - [`sleep_until`] and [`within`]: a kernel timer, watched the same way (ruling L7: the
//!   prompt function's time limit).
//! - The session connection ([`Reactor::watch_session`]): from then on only the reactor reads
//!   it (one reader a channel, F31). A request on it ([`Reactor::session_call`]: `OPEN_JOB`,
//!   `SET_FOREGROUND`, `CONNECT_JOB`) gets its reply through the reactor, by its `txid`. The
//!   console's key events on it (Ctrl+C, Ctrl+Z, Ctrl+\ with keys as events) go to the
//!   launcher's keys thread ([`Reactor::on_events`]: their work asks the console, whose replies
//!   this thread reads); a resize is let go. Its closing is the hang-up (spec §12.6): the
//!   launcher kills every pipeline's job, and the shell exits with 129 (128 + Unix's
//!   `SIGHUP`).
//!
//! The waiters' table is a `std` mutex (a futex), never `parking_lot` (which spins on Sumi:
//! H25), and it is held only to insert, take or remove one entry.

use std::collections::BTreeMap;
use std::io;
use std::os::sumi::handle::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::pin::Pin;
use std::sync::mpsc::{Sender, SyncSender, sync_channel};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use sumi_abi::{MSG_MAX_BYTES, MSG_MAX_HANDLES};
use sumi_proto::header::{Header, set_txid};
use sumi_proto::term::Event;
use sumi_rt::{
    Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, SIG_SIGNALED, WAIT_FOREVER,
    channel_read, channel_write, deadline_after, handle_close, port_create, port_wait,
    timer_create, timer_set, wait_async,
};
use tokio::sync::oneshot;

/// The key of the session connection's watch; the others count up from 1.
const SESSION_KEY: u64 = 0;

/// The exit status of a shell whose terminal hung up (128 + `SIGHUP`'s 1, as on Unix).
pub const HANGUP_STATUS: i32 = 129;

/// The reactor: its port, the tasks waiting, and the session connection it reads.
pub struct Reactor {
    port: Handle,
    waiters: Mutex<Waiters>,
    session: Mutex<Option<OwnedHandle>>,
    calls: Mutex<Calls>,
    /// Where the console's key events go (their kinds).
    keys: Mutex<Option<Sender<u8>>>,
    /// What the hang-up does before the shell exits.
    hang_up: OnceLock<Box<dyn Fn() + Send + Sync>>,
}

/// A reply on the session connection: its bytes and the handles it carried.
pub type Reply = (Vec<u8>, Vec<OwnedHandle>);

/// The requests on the session connection waiting for their replies, by `txid`.
#[derive(Default)]
struct Calls {
    last: u32,
    by_txid: BTreeMap<u32, SyncSender<Reply>>,
}

#[derive(Default)]
struct Waiters {
    last: u64,
    by_key: BTreeMap<u64, oneshot::Sender<u32>>,
}

static REACTOR: OnceLock<Reactor> = OnceLock::new();

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    // A panic elsewhere aborts the process (`panic = "abort"`); a poisoned lock cannot be seen.
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn io_error(e: Error) -> io::Error {
    io::Error::other(format!("{e:?}"))
}

/// Starts the reactor's thread (once; a second call gives the first reactor).
///
/// # Errors
///
/// If the port or the thread cannot be made.
pub fn start() -> io::Result<&'static Reactor> {
    if let Some(r) = REACTOR.get() {
        return Ok(r);
    }
    let port = port_create().map_err(io_error)?;
    let reactor = Reactor {
        port,
        waiters: Mutex::default(),
        session: Mutex::new(None),
        calls: Mutex::default(),
        keys: Mutex::new(None),
        hang_up: OnceLock::new(),
    };
    if REACTOR.set(reactor).is_err() {
        // Only `Session::start` calls this, once, before other threads run.
        let _ = handle_close(port);
    }
    let reactor = REACTOR
        .get()
        .ok_or_else(|| io::Error::other("no reactor"))?;
    std::thread::Builder::new()
        .name("reactor".into())
        .spawn(|| reactor_loop(reactor))?;
    Ok(reactor)
}

/// The reactor, once started.
pub fn get() -> Option<&'static Reactor> {
    REACTOR.get()
}

fn reactor_loop(reactor: &'static Reactor) {
    loop {
        match port_wait(reactor.port, WAIT_FOREVER) {
            // `data[1]`: the signals the object asserted when the packet was posted.
            Ok(packet) if packet.key == SESSION_KEY => reactor.session_ready(packet.data[1] as u32),
            Ok(packet) => reactor.wake(packet.key, packet.data[1] as u32),
            // The port is this process's own and never closed: nothing more can come.
            Err(_) => return,
        }
    }
}

impl Reactor {
    /// Watches `h` until it asserts any of `signals`: the future gives the signals asserted.
    /// `h` must stay open until then (closing it cancels the watch, and the future never ends).
    ///
    /// # Errors
    ///
    /// If the kernel refuses the watch (`h` not a handle of this process, a port that is full).
    pub fn watch(&self, h: Handle, signals: u32) -> io::Result<Watch> {
        let (tx, rx) = oneshot::channel();
        let key = {
            let mut w = lock(&self.waiters);
            w.last += 1;
            let key = w.last;
            w.by_key.insert(key, tx);
            key
        };
        if let Err(e) = wait_async(h, signals, self.port, key) {
            lock(&self.waiters).by_key.remove(&key);
            return Err(io_error(e));
        }
        Ok(Watch { key, rx })
    }

    /// Wakes the task waiting on `key`, if any is still waiting.
    fn wake(&self, key: u64, signals: u32) {
        let waiter = lock(&self.waiters).by_key.remove(&key);
        if let Some(tx) = waiter {
            let _ = tx.send(signals);
        }
    }

    /// Forgets `key` (its `Watch` was dropped).
    fn forget(&self, key: u64) {
        lock(&self.waiters).by_key.remove(&key);
    }

    /// Sends the console's key events (their kinds) to `keys` from now on, and has the hang-up
    /// call `hang_up` before the shell exits (once; a second call changes only `keys`).
    pub fn on_events(&self, keys: Sender<u8>, hang_up: Box<dyn Fn() + Send + Sync>) {
        *lock(&self.keys) = Some(keys);
        let _ = self.hang_up.set(hang_up);
    }

    /// Reads the session connection `conn` from now on (it is the reactor's: nothing else may
    /// read it).
    ///
    /// # Errors
    ///
    /// If the kernel refuses the watch; `conn` is closed then.
    pub fn watch_session(&self, conn: OwnedHandle) -> io::Result<()> {
        let h = Handle(AsRawHandle::as_raw_handle(&conn));
        // Kept before the watch: its packet may come at once, and the reactor reads it here.
        *lock(&self.session) = Some(conn);
        if let Err(e) = wait_async(h, SIG_READABLE | SIG_PEER_CLOSED, self.port, SESSION_KEY) {
            *lock(&self.session) = None;
            return Err(io_error(e));
        }
        Ok(())
    }

    /// One request on the session connection (`request` encoded, its `txid` set here; no
    /// handles sent): the reply, which the reactor's thread reads. Blocks the calling thread
    /// until it comes, for at most `timeout_ns`.
    ///
    /// # Errors
    ///
    /// If there is no session connection, the request cannot be sent, or no reply comes in
    /// time (a late one is let go, its handles closed).
    pub fn session_call(&self, request: &mut [u8], timeout_ns: u64) -> io::Result<Reply> {
        let Some(h) = lock(&self.session)
            .as_ref()
            .map(|c| Handle(AsRawHandle::as_raw_handle(c)))
        else {
            return Err(io::Error::other("no session connection"));
        };
        let (tx, rx) = sync_channel(1);
        let txid = {
            let mut calls = lock(&self.calls);
            // Nonzero (0 is an event's), and not one still waiting.
            loop {
                calls.last = calls.last.wrapping_add(1);
                if calls.last != 0 && !calls.by_txid.contains_key(&calls.last) {
                    break;
                }
            }
            let txid = calls.last;
            calls.by_txid.insert(txid, tx);
            txid
        };
        let sent = set_txid(request, txid)
            .map_err(|_| Error::Invalid)
            .and_then(|()| channel_write(h, request, &[]));
        if let Err(e) = sent {
            lock(&self.calls).by_txid.remove(&txid);
            return Err(io_error(e));
        }
        let reply = rx.recv_timeout(Duration::from_nanos(timeout_ns));
        lock(&self.calls).by_txid.remove(&txid);
        reply.map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "the console did not answer"))
    }

    /// The session connection has messages, or its peer is gone: reads what is there (a
    /// reply goes to its [`Reactor::session_call`], a key event to the keys thread; anything
    /// else is let go), then watches again; a closed connection with nothing left is the
    /// hang-up.
    fn session_ready(&self, signals: u32) {
        let Some(h) = lock(&self.session)
            .as_ref()
            .map(|c| Handle(AsRawHandle::as_raw_handle(c)))
        else {
            return;
        };
        let mut bytes = vec![0u8; MSG_MAX_BYTES];
        let mut handles = [Handle(0); MSG_MAX_HANDLES];
        loop {
            let mut info = MsgInfo::default();
            match channel_read(h, &mut bytes, &mut handles, &mut info) {
                Ok(()) => {
                    let got = &handles[..(info.handles as usize).min(MSG_MAX_HANDLES)];
                    let message = &bytes[..(info.bytes as usize).min(bytes.len())];
                    let waiting = Header::decode(message)
                        .ok()
                        .filter(|header| header.txid != 0)
                        .and_then(|header| lock(&self.calls).by_txid.remove(&header.txid));
                    match waiting {
                        Some(caller) => {
                            // SAFETY: each handle the message carried is this process's now,
                            // and is given to the caller alone.
                            let owned = got
                                .iter()
                                .map(|&g| unsafe { OwnedHandle::from_raw_handle(g.0) })
                                .collect();
                            // A caller that stopped waiting drops the reply, closing them.
                            let _ = caller.try_send((message.to_vec(), owned));
                        }
                        // No other message on the session connection carries a handle to the
                        // shell unasked; any that does is closed.
                        None => {
                            for &g in got {
                                let _ = handle_close(g);
                            }
                            if let Ok(event) = Event::decode(message)
                                && let Some(keys) = lock(&self.keys).as_ref()
                            {
                                let _ = keys.send(event.kind);
                            }
                        }
                    }
                }
                Err(Error::ShouldWait) => break,
                Err(Error::PeerClosed) => self.hung_up(),
                Err(_) if signals & SIG_PEER_CLOSED != 0 => self.hung_up(),
                // Anything else (a malformed size): the next read tells.
                Err(_) => break,
            }
        }
        if wait_async(h, SIG_READABLE | SIG_PEER_CLOSED, self.port, SESSION_KEY).is_err() {
            self.hung_up();
        }
    }

    /// The terminal hung up (spec §12.6): the requests waiting for the console end at once
    /// (their senders go), the launcher kills every pipeline's job, and the shell exits; the
    /// session's job, and what else runs in it, is `logind`'s to end.
    fn hung_up(&self) -> ! {
        lock(&self.calls).by_txid.clear();
        if let Some(hang_up) = self.hang_up.get() {
            hang_up();
        }
        std::process::exit(HANGUP_STATUS)
    }
}

/// A pending [`Reactor::watch`]: the signals the object asserted.
pub struct Watch {
    key: u64,
    rx: oneshot::Receiver<u32>,
}

impl Future for Watch {
    type Output = u32;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<u32> {
        // The sender goes only with a packet (or with the reactor, which never ends): a closed
        // channel reads as no signal.
        Pin::new(&mut self.rx).poll(cx).map(|r| r.unwrap_or(0))
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(r) = get() {
            r.forget(self.key);
        }
    }
}

/// A kernel timer, closed when dropped (which cancels its watch).
struct Timer(Handle);

impl Drop for Timer {
    fn drop(&mut self) {
        let _ = handle_close(self.0);
    }
}

/// Waits until the clock reaches `deadline_ns`. Without the reactor (or a timer) it never
/// ends: [`within`] then waits for its future alone.
pub async fn sleep_until(deadline_ns: u64) {
    let watched = get().and_then(|r| {
        let timer = Timer(timer_create().ok()?);
        timer_set(timer.0, deadline_ns).ok()?;
        let watch = r.watch(timer.0, SIG_SIGNALED).ok()?;
        Some((timer, watch))
    });
    match watched {
        Some((_timer, watch)) => {
            watch.await;
        }
        None => std::future::pending::<()>().await,
    }
}

/// Waits for `future` for at most `limit`: its output, or `None` if the time ran out first.
pub async fn within<F: Future>(limit: Duration, future: F) -> Option<F::Output> {
    let ns = u64::try_from(limit.as_nanos()).unwrap_or(u64::MAX);
    let deadline = deadline_after(ns);
    tokio::select! {
        out = future => Some(out),
        () = sleep_until(deadline) => None,
    }
}
