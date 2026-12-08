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
//!   it (one reader a channel, F31). The console's events on it (Ctrl+C, Ctrl+Z, Ctrl+\ with
//!   keys as events, a resize) are read and let go for now (Task 3's launcher takes them); its
//!   closing is the hang-up (spec §12.6): the shell exits with 129 (128 + Unix's `SIGHUP`).
//!
//! The waiters' table is a `std` mutex (a futex), never `parking_lot` (which spins on Sumi:
//! H25), and it is held only to insert, take or remove one entry.

use std::collections::BTreeMap;
use std::io;
use std::os::sumi::handle::{AsRawHandle, OwnedHandle};
use std::pin::Pin;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use sumi_abi::{MSG_MAX_BYTES, MSG_MAX_HANDLES};
use sumi_rt::{
    Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, SIG_SIGNALED, WAIT_FOREVER,
    channel_read, deadline_after, handle_close, port_create, port_wait, timer_create, timer_set,
    wait_async,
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

    /// The session connection has messages, or its peer is gone: reads what is there (the
    /// console's events: let go until Task 3's launcher takes them), then watches again; a
    /// closed connection with nothing left is the hang-up.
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
                    // No message on the session connection carries a handle to the shell
                    // unasked; any that does is closed.
                    for &got in &handles[..(info.handles as usize).min(MSG_MAX_HANDLES)] {
                        let _ = handle_close(got);
                    }
                }
                Err(Error::ShouldWait) => break,
                Err(Error::PeerClosed) => hang_up(),
                Err(_) if signals & SIG_PEER_CLOSED != 0 => hang_up(),
                // Anything else (a malformed size): the next read tells.
                Err(_) => break,
            }
        }
        if wait_async(h, SIG_READABLE | SIG_PEER_CLOSED, self.port, SESSION_KEY).is_err() {
            hang_up();
        }
    }
}

/// The terminal hung up (spec §12.6): the shell exits; the session's job, and what runs in it,
/// is `logind`'s to end.
fn hang_up() -> ! {
    std::process::exit(HANGUP_STATUS)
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
