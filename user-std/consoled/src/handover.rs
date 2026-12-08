//! The handover (spec §12.2): a console hands a new session connection to `/admin/login`
//! (`AttachConsole` with its screen's ticket), waits for the answer, and tries again every 2 s
//! while nobody is there. The session itself is served in `session.rs`.

use sumi_proto::header::{Header, set_txid};
use sumi_proto::term::{self, AttachConsole};
use sumi_proto::{BAD_MESSAGE, OK, from_error};
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, SIG_SIGNALED, channel_create,
    channel_read, channel_write, deadline_after, ns, timer_set, wait_async,
};

use crate::program::{
    Console, KEY_LOGIN, KEY_LOGIN_REPLY, KEY_SESSION, OPEN_NS, SECOND, close, status_of,
};

/// Where a console hands its session over.
const LOGIN: &str = "/admin/login";
/// How often `/admin/login` is tried while nobody is there, and how long its answer may take.
const LOGIN_RETRY_NS: u64 = 2 * SECOND;
/// The `txid` of the handover (the one request on that connection).
const HANDOVER_TXID: u32 = 1;

impl Console {
    /// Arms the login timer: the next try, or the end of the wait for an answer. Each call
    /// sets a fresh deadline, even when the timer is already watched, so a timer left from an
    /// earlier handover cannot cut a new one short; a wake before the deadline is ignored
    /// ([`Console::login_timer_fired`]).
    fn arm_login(&mut self) {
        self.login_deadline = deadline_after(LOGIN_RETRY_NS);
        if let Err(e) = timer_set(self.login_timer, self.login_deadline) {
            return self.say(format_args!("login timer: {e:?}"));
        }
        self.watch_login_timer();
    }

    /// Watches the login timer, unless it is watched already.
    fn watch_login_timer(&mut self) {
        if self.login_armed {
            return;
        }
        match wait_async(self.login_timer, SIG_SIGNALED, self.port, KEY_LOGIN) {
            Ok(()) => self.login_armed = true,
            Err(e) => self.say(format_args!("login timer: {e:?}")),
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
        if !self.session.waiting_said {
            self.session.waiting_said = true;
            self.note("waiting for the login service");
            self.say(format_args!("waiting for {LOGIN}: {why}"));
        }
        self.arm_login();
    }

    /// Hands a new session connection to `/admin/login` (the login timer fired, or the
    /// console has no session). A handover whose answer did not come in time is given up.
    pub fn login(&mut self) {
        if let Some((conn, ours)) = self.session.pending.take() {
            close(&[conn, ours]);
            self.login_waits("no answer");
            return;
        }
        if self.session.conn.is_some() {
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
            self.port,
            KEY_LOGIN_REPLY,
        ) {
            close(&[conn, ours]);
            return self.login_waits(&format!("{e:?}"));
        }
        self.session.pending = Some((conn, ours));
        self.arm_login();
    }

    /// The answer to the handover.
    pub fn login_reply(&mut self) {
        let Some((conn, ours)) = self.session.pending else {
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
                if self.watch(conn, KEY_LOGIN_REPLY).is_err() {
                    self.session.pending = None;
                    close(&[conn, ours]);
                    self.login_waits("cannot watch the answer");
                }
                return;
            }
            Err(e) => from_error(e),
        };
        self.session.pending = None;
        close(&[conn]);
        if status != OK {
            close(&[ours]);
            return self.login_waits(&format!("AttachConsole: {}", StatusName(status)));
        }
        if let Err(e) = self.watch(ours, KEY_SESSION) {
            close(&[ours]);
            return self.login_waits(&format!("{e:?}"));
        }
        self.session.conn = Some(ours);
        self.session.waiting_said = false;
        self.say(format_args!("session handed to {LOGIN}"));
    }
}
