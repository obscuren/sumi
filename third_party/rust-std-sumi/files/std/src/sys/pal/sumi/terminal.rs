//! The console terminal a program runs on (phase 7.5b spec §5.1, §5.5; invariants P2, P7):
//! its job connection, and the requests `std` makes on it. `std::os::sumi::terminal` is the
//! program's face of it.
//!
//! **One reader per connection** (pre-flight A9): a [`Terminal`] is the only reader of its
//! connection. Each request is sent and its reply read under the terminal's lock, matched by
//! `txid`; an event met meanwhile (`Resized`, `txid` 0) is kept for [`Terminal::next_event`]
//! (only the latest size: an older one says nothing more), anything else is let go with its
//! handles. A program that wants a second reader (an editor on a thread of its own beside a
//! shell's own reader) asks for a connection of its own ([`Terminal::connect_again`]).
//!
//! **The terminal `std` keeps** ([`kept`]): the job connection the process was started with
//! (`startup`'s kept `tty:job` or `tty`), with the stdin stream as its input when the starter
//! marked `fd:0` a terminal. [`current`] is that one until the program sets another
//! ([`set_current`]: Fude's own job, say). A terminal once current is never freed: a
//! `&'static` to it may be held anywhere.

use sumi_abi::{MSG_MAX_BYTES, MSG_MAX_HANDLES, SIG_PEER_CLOSED, SIG_READABLE};
use sumi_proto::header::{HEADER_LEN, Header, set_txid};
use sumi_proto::term::{
    ConnectAgain, CurrentModes, GetModes, GetSize, Modes, OpenSubsession, RESIZED, Resized,
    SetModes, Size,
};
use sumi_proto::{OK, Status};
use sumi_sys::{Error, Handle, MsgInfo, WAIT_FOREVER};

use crate::io;
use crate::sync::atomic::{AtomicPtr, Ordering};
use crate::sync::{Mutex, OnceLock, PoisonError};
use crate::sys::pal::handle::{self, OwnedHandle};
use crate::sys::pal::ns::status_error;
use crate::sys::pal::{error, startup, stream};
use crate::time::Duration;

/// What [`Terminal::wait`] saw first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ready {
    /// Key input can be read (or its stream ended).
    Input,
    /// An event is waiting ([`Terminal::next_event`]).
    Event,
    /// Neither, by the deadline.
    TimedOut,
}

/// A connection to a console job, with the job's key input if the program has it.
pub struct Terminal {
    conn: OwnedHandle,
    input: Option<OwnedHandle>,
    state: Mutex<State>,
}

/// What the lock guards: the next `txid`, the latest size an event gave, and whether the
/// console closed the connection.
struct State {
    next_txid: u32,
    resized: Option<Size>,
    closed: bool,
}

/// How long the console may take to answer a request. It answers at once, so only a console
/// that dropped its reply (it had no kernel memory to write it: final review M-3) or that
/// hangs is given up on, with `TimedOut`, where the program waited for ever before (review
/// of Task 6, m-8). As `sumi-posix`'s requests to the console; Fude's own allow 5 s.
const ANSWER_NS: u64 = 10_000_000_000;

/// A buffer every reply and event of the terminal protocol fits (the largest is `Size`'s).
const MESSAGE_MAX: usize = 64;
/// [`Terminal::wait`]'s port keys.
const KEY_INPUT: u64 = 1;
const KEY_CONN: u64 = 2;

impl Terminal {
    /// Over the job connection `conn` and the key input `input` (a stream's read end), both
    /// the terminal's from now on.
    pub fn from_handles(conn: OwnedHandle, input: Option<OwnedHandle>) -> Terminal {
        Terminal {
            conn,
            input,
            state: Mutex::new(State {
                next_txid: 1,
                resized: None,
                closed: false,
            }),
        }
    }

    fn lock(&self) -> crate::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sends `request` (a whole message; its `txid` set here) and reads until its reply, into
    /// `reply`; the reply's handles go to the start of `keep`. The reply's length and its
    /// handle count. A status that is not `OK` is that status's error (its handles closed).
    ///
    /// `TimedOut` if the console has not answered within [`ANSWER_NS`] (10 s): the console
    /// answers a request at once, so a missing reply is one it could not write (it had no
    /// kernel memory for the message, and says so in the log), and the asker must not wait
    /// for it for ever (final review M-3; review of Task 6, m-8).
    fn request(
        &self,
        request: &mut [u8],
        reply: &mut [u8; MESSAGE_MAX],
        keep: &mut [Handle; MSG_MAX_HANDLES],
    ) -> io::Result<(usize, usize)> {
        let mut state = self.lock();
        let txid = state.next_txid;
        // 0 is an event's: skipped.
        state.next_txid = state.next_txid.wrapping_add(1).max(1);
        set_txid(request, txid).map_err(status_error)?;
        sumi_sys::channel_write(self.conn.sys(), request, &[]).map_err(error)?;
        let deadline = sumi_sys::deadline_after(ANSWER_NS);
        loop {
            let Some((len, count)) = read_message(self.conn.sys(), reply, keep).map_err(error)?
            else {
                // `TimedOut` at the deadline: the request is given up (its reply, if it
                // still comes, is let go by a later request as another's).
                sumi_sys::wait_one(self.conn.sys(), SIG_READABLE | SIG_PEER_CLOSED, deadline)
                    .map_err(error)?;
                continue;
            };
            match Header::decode(&reply[..len]) {
                Ok(h) if h.txid == txid => {
                    if h.status != OK {
                        close(&keep[..count]);
                        return Err(status_error(h.status));
                    }
                    return Ok((len, count));
                }
                Ok(h) if h.txid == 0 => {
                    note_event(&mut state, &h, &reply[..len]);
                    close(&keep[..count]);
                }
                // Another request's (an earlier one that gave up), or no header: let go.
                _ => close(&keep[..count]),
            }
            // Events that never stop coming do not keep the request past its deadline.
            if sumi_sys::clock_get() >= deadline {
                return Err(error(Error::TimedOut));
            }
        }
    }

    /// A request whose reply is a bare status or a body with no handles: the body's bytes.
    fn ask(
        &self,
        encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>,
    ) -> io::Result<([u8; MESSAGE_MAX], usize)> {
        let mut request = [0u8; MESSAGE_MAX];
        let n = encode(&mut request).map_err(status_error)?;
        let mut reply = [0u8; MESSAGE_MAX];
        let mut keep = [Handle(0); MSG_MAX_HANDLES];
        let (len, count) = self.request(&mut request[..n], &mut reply, &mut keep)?;
        close(&keep[..count]);
        Ok((reply, len))
    }

    /// A request answered by a bare `OK` and one handle: that handle.
    fn ask_handle(
        &self,
        encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>,
    ) -> io::Result<OwnedHandle> {
        let mut request = [0u8; MESSAGE_MAX];
        let n = encode(&mut request).map_err(status_error)?;
        let mut reply = [0u8; MESSAGE_MAX];
        let mut keep = [Handle(0); MSG_MAX_HANDLES];
        let (_, count) = self.request(&mut request[..n], &mut reply, &mut keep)?;
        if count != 1 {
            close(&keep[..count]);
            return Err(status_error(sumi_proto::BAD_MESSAGE));
        }
        Ok(OwnedHandle::from_raw(keep[0].0))
    }

    /// The console's size (`GetSize`).
    pub fn size(&self) -> io::Result<Size> {
        let (reply, len) = self.ask(|b| GetSize.encode(b))?;
        Size::decode(&reply[..len]).map_err(status_error)
    }

    /// The job's modes (`GetModes`).
    pub fn modes(&self) -> io::Result<Modes> {
        let (reply, len) = self.ask(|b| GetModes.encode(b))?;
        CurrentModes::decode(&reply[..len])
            .map(|c| c.modes)
            .map_err(status_error)
    }

    /// Sets the job's modes (`SetModes`): refused (`UNAVAILABLE`) unless the job is in front.
    /// The console puts them back as they were when this connection closes.
    pub fn set_modes(&self, modes: Modes) -> io::Result<()> {
        self.ask(|b| SetModes { modes }.encode(b)).map(drop)
    }

    /// Another connection to the same job (`ConnectAgain`): `BUSY` past the console's limit.
    pub fn connect_again(&self) -> io::Result<OwnedHandle> {
        self.ask_handle(|b| ConnectAgain.encode(b))
    }

    /// The session connection of a new sub-session of the job (`OpenSubsession`).
    pub fn open_subsession(&self) -> io::Result<OwnedHandle> {
        self.ask_handle(|b| OpenSubsession.encode(b))
    }

    /// Reads key input into `buf`, waiting for some; 0 at its end. `NotConnected` if the
    /// terminal has no input.
    pub fn read_input(&self, buf: &mut [u8]) -> io::Result<usize> {
        let input = self.input.as_ref().ok_or(io::const_error!(
            io::ErrorKind::NotConnected,
            "the terminal has no key input here",
        ))?;
        stream::read(input.sys(), buf)
    }

    /// The latest size an event gave since the last call, reading what the console has sent
    /// meanwhile (without waiting).
    pub fn next_resized(&self) -> Option<Size> {
        let mut state = self.lock();
        self.drain(&mut state);
        state.resized.take()
    }

    /// Reads every message waiting on the connection (no request of this thread is open: the
    /// lock is held), keeping the events.
    fn drain(&self, state: &mut State) {
        let mut buf = [0u8; MESSAGE_MAX];
        let mut keep = [Handle(0); MSG_MAX_HANDLES];
        while !state.closed {
            match read_message(self.conn.sys(), &mut buf, &mut keep) {
                Ok(Some((len, count))) => {
                    close(&keep[..count]);
                    if let Ok(h) = Header::decode(&buf[..len])
                        && h.txid == 0
                    {
                        note_event(state, &h, &buf[..len]);
                    }
                }
                Ok(None) => return,
                // The console closed it (or it is not a channel): nothing more will come.
                Err(_) => state.closed = true,
            }
        }
    }

    /// Waits until key input can be read or an event comes, at most `timeout` (`None`: for
    /// ever). An event already waiting is seen at once.
    pub fn wait(&self, timeout: Option<Duration>) -> io::Result<Ready> {
        let deadline = match timeout {
            None => WAIT_FOREVER,
            Some(d) => sumi_sys::deadline_after(u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)),
        };
        let wanted = SIG_READABLE | SIG_PEER_CLOSED;
        loop {
            let watch_conn = {
                let mut state = self.lock();
                self.drain(&mut state);
                if state.resized.is_some() {
                    return Ok(Ready::Event);
                }
                !state.closed
            };
            if let Some(input) = &self.input
                && sumi_sys::wait_one(input.sys(), wanted, 0).is_ok()
            {
                return Ok(Ready::Input);
            }
            if self.input.is_none() && !watch_conn {
                return Err(io::const_error!(
                    io::ErrorKind::NotConnected,
                    "the terminal has no input and the console closed its connection",
                ));
            }
            // A port of its own each time: an observation is one-shot, and the port's end
            // frees any left unfired.
            let port = OwnedHandle::from_raw(sumi_sys::port_create().map_err(error)?.0);
            if let Some(input) = &self.input {
                sumi_sys::wait_async(input.sys(), wanted, port.sys(), KEY_INPUT).map_err(error)?;
            }
            if watch_conn {
                sumi_sys::wait_async(self.conn.sys(), wanted, port.sys(), KEY_CONN)
                    .map_err(error)?;
            }
            match sumi_sys::port_wait(port.sys(), deadline) {
                Ok(packet) if packet.key == KEY_INPUT => return Ok(Ready::Input),
                // A message on the connection: read it at the top.
                Ok(_) => {}
                Err(Error::TimedOut) => return Ok(Ready::TimedOut),
                Err(e) => return Err(error(e)),
            }
        }
    }
}

/// Reads the next message on `conn` into `buf` (a message too large for it is read into one
/// of its size and let go, with its handles): its length and handle count, `None` if there is
/// none yet.
fn read_message(
    conn: Handle,
    buf: &mut [u8; MESSAGE_MAX],
    keep: &mut [Handle; MSG_MAX_HANDLES],
) -> Result<Option<(usize, usize)>, Error> {
    loop {
        let mut info = MsgInfo::default();
        match sumi_sys::channel_read(conn, buf, keep, &mut info) {
            Ok(()) => {
                return Ok(Some((
                    (info.bytes as usize).min(MESSAGE_MAX),
                    (info.handles as usize).min(MSG_MAX_HANDLES),
                )));
            }
            Err(Error::ShouldWait) => return Ok(None),
            Err(Error::Invalid) if info.bytes as usize > MESSAGE_MAX => {
                let mut big = vec![0u8; (info.bytes as usize).min(MSG_MAX_BYTES)];
                let mut again = MsgInfo::default();
                sumi_sys::channel_read(conn, &mut big, keep, &mut again)?;
                close(&keep[..(again.handles as usize).min(MSG_MAX_HANDLES)]);
            }
            Err(e) => return Err(e),
        }
    }
}

/// Keeps the event in `msg` (header `h`, `txid` 0) if it is one the terminal reports.
fn note_event(state: &mut State, h: &Header, msg: &[u8]) {
    if h.ordinal == RESIZED
        && let Ok(Resized(size)) = Resized::decode(msg)
    {
        state.resized = Some(size);
    }
}

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = sumi_sys::handle_close(h);
    }
}

/// The terminal `std` keeps (see the module docs), made at its first use: `None` if the
/// process was started without a job connection.
pub(crate) fn kept() -> Option<&'static Terminal> {
    static KEPT: OnceLock<Option<Terminal>> = OnceLock::new();
    KEPT.get_or_init(|| {
        let conn = startup::kept_tty()?;
        let input = if startup::is_terminal(startup::STDIN) {
            startup::std_handle(startup::STDIN).and_then(|h| handle::duplicate(h).ok())
        } else {
            None
        };
        Some(Terminal::from_handles(OwnedHandle::from_raw(conn.0), input))
    })
    .as_ref()
}

/// What [`set_current`] made current; null: [`kept`].
static CURRENT: AtomicPtr<Terminal> = AtomicPtr::new(crate::ptr::null_mut());

/// The program's terminal: the one it set last ([`set_current`]), else the one `std` keeps.
pub fn current() -> Option<&'static Terminal> {
    // Acquire: pairs with `set_current`'s release, so the terminal's fields are seen whole.
    let p = CURRENT.load(Ordering::Acquire);
    if p.is_null() {
        kept()
    } else {
        // SAFETY: a non-null value is a `Box` leaked by `set_current`, never freed.
        Some(unsafe { &*p })
    }
}

/// Makes `terminal` the program's [`current`] one. The one it replaces is not freed (a
/// `&'static` to it may still be held): call it once or twice, not in a loop.
pub fn set_current(terminal: Terminal) {
    let p = crate::boxed::Box::into_raw(crate::boxed::Box::new(terminal));
    // Release: see `current`.
    CURRENT.store(p, Ordering::Release);
}
