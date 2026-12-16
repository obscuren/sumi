//! `consoled log`: the F12 log screen and `/svc/log` (consoles spec §7.3–§7.5, plan 7c Task 6).
//!
//! The log screen is screen 12 of `dispd`. It holds the **one** log reader of the system log
//! a user-facing program needs (the kernel allows 16 in the whole system), reads from the
//! oldest record, keeps what it reads ([`LogView`]) and draws it as the boot log's table.
//! It serves `/svc/log` from what it keeps, so any number of clients never costs the kernel a
//! reader. The service is read-only: [`Svc`] has no request that changes anything.
//!
//! What this file adds to [`Console`]: a wake of the reader reads what is there (at most
//! [`ROUNDS`] reads of [`READ_BYTES`] each), draws once (the loop's `settle`), and tells
//! `dispd` when the count of unseen warnings changed; keys are the log screen's, not a
//! terminal's; a rebuild redraws the kept records under the filter (a new filter, a new
//! size).

use consoled::logview::{self, Key, LogView};
use sumi_abi::PANIC_REPORT_MAX;
use sumi_proto::header::{Header, set_txid};
use sumi_proto::log::{self, PanicReport, PanicReportReply, Read, ReadReply};
use sumi_proto::screen::Unseen;
use sumi_proto::{BAD_MESSAGE, NOT_FOUND, Status, UNSUPPORTED, dir, from_error, kind};
use sumi_rt::serve::{Handler, OpenRequest, Reply, Server};
use sumi_rt::{
    Error, Handle, MsgInfo, Packet, SIG_READABLE, channel_write, log_panic_report, log_read,
    log_reader_create, wait_async,
};
use sumi_term::keys::Mods;

use super::{Console, KEY_LOG, close};

/// The most reads of [`READ_BYTES`] one wake makes: the ring holds 512 records of at most
/// 512 bytes, so this reads all of it; a reader that is still behind wakes
/// again at once.
const ROUNDS: usize = 4;
/// The buffer of one read.
const READ_BYTES: usize = 64 * 1024;

/// Everything log mode adds to a console.
pub struct LogMode {
    view: LogView,
    reader: Handle,
    source: Handle,
    /// `/svc/log`, on the console's port.
    server: Server,
    buf: Vec<u8>,
    /// The count `dispd` was last told.
    sent: u32,
    /// The reader failed (logged once): it is not watched again.
    broken: bool,
}

impl LogMode {
    /// Makes the one log reader from `source` and serves `outgoing` on `port`. `Err` says why
    /// not (every reader of the system taken, or no memory).
    pub fn new(
        port: Handle,
        source: Handle,
        outgoing: Handle,
        log: Handle,
    ) -> Result<Self, String> {
        let reader = log_reader_create(source).map_err(|e| format!("no log reader: {e:?}"))?;
        let mut server = Server::new(port, outgoing).map_err(|e| format!("cannot serve: {e:?}"))?;
        server.set_log(log);
        Ok(LogMode {
            view: LogView::new(logview::KEEP),
            reader,
            source,
            server,
            buf: vec![0u8; READ_BYTES],
            sent: 0,
            broken: false,
        })
    }
}

/// The `/svc/log` service, over the kept records.
struct Svc<'a> {
    view: &'a LogView,
    source: Handle,
}

/// A reply with a body: `encode` writes the message; its `txid` is the request's.
fn body_reply(header: &Header, encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>) -> Reply {
    let mut bytes = vec![0u8; sumi_abi::MSG_MAX_BYTES];
    match encode(&mut bytes).and_then(|len| set_txid(&mut bytes, header.txid).map(|()| len)) {
        Ok(len) => {
            bytes.truncate(len);
            Reply {
                bytes,
                handles: Vec::new(),
            }
        }
        Err(status) => Reply::status(header, status),
    }
}

impl Handler for Svc<'_> {
    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
        // The service itself only: no node open, nothing below it, nothing on a connection.
        match (open.from, open.path, open.flags & dir::NODE != 0) {
            (None, "", false) => Ok(kind::SERVICE),
            (None, _, _) => Err(NOT_FOUND),
            (Some(_), _, _) => Err(UNSUPPORTED),
        }
    }

    fn request(
        &mut self,
        _conn: u64,
        msg: &[u8],
        _info: &MsgInfo,
        handles: &[Handle],
    ) -> Option<Reply> {
        close(handles);
        let header = Header::decode(msg).ok()?;
        Some(match header.ordinal {
            log::READ => match Read::decode(msg) {
                Ok(read) => {
                    let (next_seq, records) = self.view.read(read.from_seq, read.max_bytes);
                    body_reply(&header, |b| {
                        ReadReply {
                            next_seq,
                            records: &records,
                        }
                        .encode(b)
                    })
                }
                Err(_) => Reply::status(&header, BAD_MESSAGE),
            },
            log::PANIC_REPORT => match PanicReport::decode(msg) {
                Ok(PanicReport) => {
                    let mut text = [0u8; PANIC_REPORT_MAX];
                    // The kernel's report is UTF-8; cut at a character boundary, should it
                    // ever not be (it is cut at 4064 bytes: follow-ups, open).
                    let got = match log_panic_report(self.source, &mut text) {
                        Ok(n) => n.min(text.len()),
                        Err(e) => return Some(Reply::status(&header, from_error(e))),
                    };
                    let text = match std::str::from_utf8(&text[..got]) {
                        Ok(t) => t,
                        Err(e) => std::str::from_utf8(&text[..e.valid_up_to()]).unwrap_or(""),
                    };
                    body_reply(&header, |b| PanicReportReply { text }.encode(b))
                }
                Err(_) => Reply::status(&header, BAD_MESSAGE),
            },
            _ => Reply::status(&header, UNSUPPORTED),
        })
    }
}

impl Console {
    /// The log mode's state; log mode only.
    fn lm(&mut self) -> Option<&mut LogMode> {
        self.logmode.as_mut()
    }

    /// A packet of `/svc/log`'s server: served from the kept records.
    pub(super) fn log_serve(&mut self, packet: &Packet) {
        let Some(lm) = self.logmode.as_mut() else {
            return;
        };
        let mut svc = Svc {
            view: &lm.view,
            source: lm.source,
        };
        lm.server.dispatch(packet, &mut svc);
    }

    /// Whether `key` is the log mode's server's.
    pub(super) fn log_owns(&self, key: u64) -> bool {
        self.logmode.as_ref().is_some_and(|lm| lm.server.owns(key))
    }

    /// Watches the reader.
    pub(super) fn log_watch(&mut self) {
        let port = self.tty.port;
        let Some(lm) = self.logmode.as_mut() else {
            return;
        };
        if lm.broken {
            return;
        }
        if let Err(e) = wait_async(lm.reader, SIG_READABLE, port, KEY_LOG) {
            lm.broken = true;
            self.tty.say(format_args!("cannot watch the log: {e:?}"));
        }
    }

    /// The reader has records: reads what is there, shows it (the loop draws it once) and
    /// tells `dispd` if the count of unseen warnings changed.
    pub(super) fn log_ready(&mut self) {
        let mut shown = String::new();
        let mut failed = None;
        if let Some(lm) = self.logmode.as_mut() {
            for _ in 0..ROUNDS {
                match log_read(lm.reader, &mut lm.buf) {
                    Ok(0) => break,
                    Ok(n) => shown.push_str(&lm.view.feed(&lm.buf[..n])),
                    Err(e) => {
                        failed = Some(e);
                        break;
                    }
                }
            }
        }
        if !shown.is_empty() {
            self.tty.term.feed(shown.as_bytes());
        }
        match failed {
            None => self.log_watch(),
            Some(e) => {
                if let Some(lm) = self.lm() {
                    lm.broken = true;
                }
                self.tty.say(format_args!("cannot read the log: {e:?}"));
            }
        }
        self.log_tell();
    }

    /// Tells `dispd` the count of unseen warnings if it is not what it was last told.
    pub(super) fn log_tell(&mut self) {
        let Some(conn) = self.tty.display else { return };
        let Some(lm) = self.logmode.as_mut() else {
            return;
        };
        let count = lm.view.unseen();
        if count == lm.sent {
            return;
        }
        let mut buf = [0u8; 32];
        let sent = Unseen { count }
            .encode(&mut buf)
            .map_err(|_| Error::Invalid)
            .and_then(|len| channel_write(conn, &buf[..len], &[]));
        match sent {
            Ok(()) => lm.sent = count,
            // Not told: the next settle tells it (`settle` calls this after every
            // wake), or the next attach. A full channel is tried again then; a closed
            // connection is found when its `PEER_CLOSED` is read.
            Err(Error::PeerClosed | Error::ShouldWait) => {}
            Err(e) => self.tty.say(format_args!("Unseen: {e:?}")),
        }
    }

    /// The screen came to the front or went back.
    pub(super) fn log_front(&mut self, front: bool) {
        if let Some(lm) = self.lm() {
            lm.view.set_front(front);
        }
        self.log_tell();
    }

    /// Attached (again): `dispd`'s count is zero and it is not showing this screen until it
    /// says `Front` (a `dispd` that ended while F12 was in front must not leave the view
    /// believing it is still seen: spec §7.4); the screen is redrawn whole.
    pub(super) fn log_attached(&mut self) {
        if let Some(lm) = self.lm() {
            lm.sent = 0;
            lm.view.set_front(false);
        }
        self.log_rebuild();
        self.log_tell();
    }

    /// A key on the log screen.
    pub(super) fn log_key(&mut self, code: u16, mods: Mods) {
        match logview::key(code, mods) {
            Some(Key::Scroll(pages)) => {
                let page = self.tty.term.rows().saturating_sub(1).max(1) as i32;
                self.tty.term.scroll_display(pages * page);
            }
            Some(Key::Latest) => self.tty.term.reset_display_offset(),
            Some(Key::Filter) => {
                if let Some(lm) = self.lm() {
                    lm.view.cycle_filter();
                }
                self.log_rebuild();
            }
            None => {}
        }
    }

    /// Clears the terminal and draws what is kept under the filter, with the footer on the
    /// last row ([`LogView::screen_text`]).
    pub(super) fn log_rebuild(&mut self) {
        let rows = self.tty.term.rows();
        let Some(lm) = self.logmode.as_ref() else {
            return;
        };
        let text = lm.view.screen_text(rows);
        self.tty.term.reset();
        self.tty.term.feed(text.as_bytes());
    }
}

impl Drop for LogMode {
    fn drop(&mut self) {
        close(&[self.reader]);
    }
}
