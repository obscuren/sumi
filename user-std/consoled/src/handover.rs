//! The handover (spec §12.2): a console hands a new session connection to `/admin/login`
//! (`AttachConsole` with its screen's ticket), waits for the answer, and tries again every 2 s
//! while nobody is there. The session itself is served in `session.rs`.
//!
//! After its screen is attached again with a new ticket (`dispd` restarted), a console with a
//! session (or a handover in flight) sends `Reticket { console, old, new }` on a fresh
//! `/admin/login` connection (ruling K20), so the login service sets the screen's mark and user
//! again under the new ticket. Like the handover, it never waits for the answer: the open may
//! take [`OPEN_NS`] at most (a hung login service cannot freeze the console, carried item
//! 2.4), and the answer comes as a packet.

use sumi_proto::header::{Header, set_txid};
use sumi_proto::screen::Ticket;
use sumi_proto::term::{self, AttachConsole, Reticket};
use sumi_proto::{BAD_MESSAGE, OK, from_error};
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, SIG_SIGNALED, channel_create,
    channel_read, channel_write, deadline_after, ns, timer_set, wait_async,
};

use crate::program::{
    Console, KEY_LOGIN, KEY_LOGIN_REPLY, KEY_RETICKET, OPEN_NS, SECOND, close, status_of,
};

/// Where a console hands its session over.
const LOGIN: &str = "/admin/login";
/// How often `/admin/login` is tried while nobody is there, and how long its answer may take.
const LOGIN_RETRY_NS: u64 = 2 * SECOND;
/// The `txid` of the handover (the one request on that connection).
const HANDOVER_TXID: u32 = 1;
/// The `txid` of a `Reticket` (the one request on its connection).
const RETICKET_TXID: u32 = 1;

#[derive(Default)]
pub struct Handover {
    pending: Option<(Handle, Handle)>,
    waiting_said: bool,
    reticket: Option<Handle>,
}
impl Console {
    /// Arms the login timer: the next try, or the end of the wait for an answer. Each call
    /// sets a fresh deadline, even when the timer is already watched, so a timer left from an
    /// earlier handover cannot cut a new one short; a wake before the deadline is ignored
    /// ([`Console::login_timer_fired`]).
    fn arm_login(&mut self) {
        self.login_deadline = deadline_after(LOGIN_RETRY_NS);
        if let Err(e) = timer_set(self.login_timer, self.login_deadline) {
            return self.tty.say(format_args!("login timer: {e:?}"));
        }
        self.watch_login_timer();
    }

    /// Watches the login timer, unless it is watched already.
    fn watch_login_timer(&mut self) {
        if self.login_armed {
            return;
        }
        match wait_async(self.login_timer, SIG_SIGNALED, self.tty.port, KEY_LOGIN) {
            Ok(()) => self.login_armed = true,
            Err(e) => self.tty.say(format_args!("login timer: {e:?}")),
        }
    }

    /// The login timer woke the console. A wake before the current deadline came from a
    /// deadline since replaced (the signal was queued before the timer was set again): it
    /// only watches the timer again.
    pub fn login_timer_fired(&mut self) {
        self.login_armed = false;
        if sumi_rt::clock_get() < self.login_deadline {
            return self.watch_login_timer();
        }
        self.login();
    }

    /// Nobody to hand the session to yet: say so once, try again later.
    fn login_waits(&mut self, why: &str) {
        if !self.handover.waiting_said {
            self.handover.waiting_said = true;
            self.note("waiting for the login service");
            self.tty.say(format_args!("waiting for {LOGIN}: {why}"));
        }
        self.arm_login();
    }

    /// Hands a new session connection to `/admin/login` (the login timer fired, or the
    /// console has no session). A handover whose answer did not come in time is given up.
    pub fn login(&mut self) {
        if let Some((conn, ours)) = self.handover.pending.take() {
            close(&[conn, ours]);
            self.login_waits("no answer");
            return;
        }
        if self.tty.connected() {
            return;
        }
        let conn = match ns::open(self.view, LOGIN, 0, deadline_after(OPEN_NS)) {
            Ok((conn, _)) => conn,
            Err(s) => return self.login_waits(&format!("{}", StatusName(s))),
        };
        let (ours, theirs) = match channel_create() {
            Ok(pair) => pair,
            Err(e) => {
                close(&[conn]);
                return self.login_waits(&format!("{e:?}"));
            }
        };
        let mut request = [0u8; 64];
        let handover = AttachConsole {
            console: self.n,
            ticket: self.ticket,
        };
        let sent = handover
            .encode(&mut request)
            .map_err(|_| Error::Invalid)
            .and_then(|len| {
                set_txid(&mut request, HANDOVER_TXID).map_err(|_| Error::Invalid)?;
                channel_write(conn, &request[..len], &[theirs])
            });
        if let Err(e) = sent {
            close(&[conn, ours, theirs]);
            return self.login_waits(&format!("AttachConsole: {e:?}"));
        }
        if let Err(e) = wait_async(
            conn,
            SIG_READABLE | SIG_PEER_CLOSED,
            self.tty.port,
            KEY_LOGIN_REPLY,
        ) {
            close(&[conn, ours]);
            return self.login_waits(&format!("{e:?}"));
        }
        self.handover.pending = Some((conn, ours));
        self.arm_login();
    }

    /// The answer to the handover.
    pub fn login_reply(&mut self) {
        let Some((conn, ours)) = self.handover.pending else {
            return;
        };
        let mut buf = [0u8; 64];
        let mut handles = [Handle(0); 4];
        let mut info = MsgInfo::default();
        let status = match channel_read(conn, &mut buf, &mut handles, &mut info) {
            Ok(()) => {
                close(&handles[..(info.handles as usize).min(handles.len())]);
                let msg = &buf[..(info.bytes as usize).min(buf.len())];
                match Header::decode(msg) {
                    Ok(h) if h.txid == HANDOVER_TXID && h.ordinal == term::ATTACH_CONSOLE => {
                        status_of(msg)
                    }
                    _ => BAD_MESSAGE,
                }
            }
            Err(Error::ShouldWait) => {
                if self.tty.watch(conn, KEY_LOGIN_REPLY).is_err() {
                    self.handover.pending = None;
                    close(&[conn, ours]);
                    self.login_waits("cannot watch the answer");
                }
                return;
            }
            Err(e) => from_error(e),
        };
        self.handover.pending = None;
        close(&[conn]);
        if status != OK {
            close(&[ours]);
            return self.login_waits(&format!("AttachConsole: {}", StatusName(status)));
        }
        if let Err(e) = self.tty.attach(ours) {
            close(&[ours]);
            return self.login_waits(&format!("{e:?}"));
        }
        self.handover.waiting_said = false;
        self.tty.say(format_args!("session handed to {LOGIN}"));
    }

    /// The screen was attached again: its ticket was `old` and is `self.ticket` now. If the
    /// login service holds this console's session (or is being handed one), it is told
    /// (`Reticket`); an earlier `Reticket` still waiting is given up.
    pub fn reticket(&mut self, old: Ticket) {
        if let Some(conn) = self.handover.reticket.take() {
            close(&[conn]);
        }
        if !self.tty.connected() && self.handover.pending.is_none() {
            return;
        }
        let conn = match ns::open(self.view, LOGIN, 0, deadline_after(OPEN_NS)) {
            Ok((conn, _)) => conn,
            Err(s) => {
                return self.tty.say(format_args!(
                    "cannot tell {LOGIN} the new ticket: {}",
                    StatusName(s)
                ));
            }
        };
        let mut request = [0u8; 64];
        let sent = Reticket {
            console: self.n,
            old,
            new: self.ticket,
        }
        .encode(&mut request)
        .map_err(|_| Error::Invalid)
        .and_then(|len| {
            set_txid(&mut request, RETICKET_TXID).map_err(|_| Error::Invalid)?;
            channel_write(conn, &request[..len], &[])
        })
        .and_then(|()| {
            wait_async(
                conn,
                SIG_READABLE | SIG_PEER_CLOSED,
                self.tty.port,
                KEY_RETICKET,
            )
        });
        match sent {
            Ok(()) => self.handover.reticket = Some(conn),
            Err(e) => {
                close(&[conn]);
                self.tty
                    .say(format_args!("cannot tell {LOGIN} the new ticket: {e:?}"));
            }
        }
    }

    /// The answer to a `Reticket`: logged if it is not `OK`.
    pub fn reticket_reply(&mut self) {
        let Some(conn) = self.handover.reticket.take() else {
            return;
        };
        let mut buf = [0u8; 64];
        let mut handles = [Handle(0); 4];
        let mut info = MsgInfo::default();
        let status = match channel_read(conn, &mut buf, &mut handles, &mut info) {
            Ok(()) => {
                close(&handles[..(info.handles as usize).min(handles.len())]);
                let msg = &buf[..(info.bytes as usize).min(buf.len())];
                match Header::decode(msg) {
                    Ok(h) if h.txid == RETICKET_TXID && h.ordinal == term::RETICKET => {
                        status_of(msg)
                    }
                    _ => BAD_MESSAGE,
                }
            }
            Err(Error::ShouldWait) => {
                if wait_async(
                    conn,
                    SIG_READABLE | SIG_PEER_CLOSED,
                    self.tty.port,
                    KEY_RETICKET,
                )
                .is_ok()
                {
                    self.handover.reticket = Some(conn);
                } else {
                    close(&[conn]);
                }
                return;
            }
            Err(e) => from_error(e),
        };
        close(&[conn]);
        if status == OK {
            self.tty.say(format_args!("new ticket handed to {LOGIN}"));
        } else {
            self.tty.say(format_args!(
                "{LOGIN} refused the new ticket: {}",
                StatusName(status)
            ));
        }
    }
}
