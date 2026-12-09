//! The consoles boot's stand-in for `logind` and the shell (plan 7c Task 5; ruling H8). It
//! publishes `/admin/login`, answers every `AttachConsole` with `OK` and keeps the session
//! connections it is handed (closing one would be a hang-up, and its console would hand over
//! a new one at once). On console 2's first session, on a thread of its own:
//!
//! 1. The mark (invariant D8): `SetMark` on `/admin/display/marks` with the ticket console 2
//!    handed over is `OK` (`dispd` logs `screen 2 mark login`) and with a wrong ticket
//!    `NOT_FOUND`; it logs `marked screen 2` and `wrong ticket refused`.
//!    Then `/svc/log` (served by the log screen, plan 7c Task 6): `READ { 0, 60 KiB }` returns
//!    whole records in the kernel's wire form, and when one is tagged `devd` it logs
//!    `log has devd`; `PANIC_REPORT` answers (empty: this boot did not panic) and it logs
//!    `panic report readable`.
//! 2. Job 1: `OpenJob`, `SetForeground`, and `/boot/bin/rawcrash` started in a child job with
//!    `Stdio::null()` and the job's stream ends as `fd:0`–`fd:2`, its job connection as `tty`
//!    and a duplicate of `debug_log`; `termtest` keeps none of them, so the job ends when
//!    `rawcrash` does. When it has ended it logs `job 1 ended`. The `tty` it hands over is a
//!    second connection to the job (`ConnectJob`, plan 7e Task 3), and the first is closed
//!    before the spawn: the job lives on while any of its connections does (`rawcrash`'s raw
//!    mode, and the restore when it crashes, need it). `ConnectJob` for a job the session
//!    lacks is `NOT_FOUND`; it logs `second connection to job 1`.
//! 3. Job 2, which it runs itself: `OpenJob`, `SetForeground`, a prompt on its stdout, then it
//!    logs `job 2 reads a line` and reads one line from its stdin (cooked mode, the default)
//!    and logs `line "<text>"`. It keeps job 2 in front.
//! 4. The flood (task 5 fix round 1): job 2 prints [`FLOOD_LINES`] lines as wide as the
//!    screen (`GetSize`), more than any console's history holds, then [`MARKED_LINES`] lines
//!    with a combining mark on every cell and a few with an underline colour or a hyperlink on
//!    every character and pushed titles (the final fix wave: each costs a cell far more than
//!    plain text, and a console that counted only plain cells ran out of memory), then asks
//!    for the cursor's place (`ESC [ 6 n`); the answer on its stdin shows that `consoled` took
//!    every line before it, and it logs `flood of 20000 lines and 4000 marked lines shown`. A
//!    console that ran out of memory would have crashed instead (a fail-on line of the boot).
//!
//! On console 3's first session, on a thread of its own (plan 7c Task 7), borrowing the whole
//! screen:
//!
//! 5. It waits for an interrupt on the session (the boot's Ctrl+C on console 3 in front, with
//!    no job in front) and logs `borrowing on 3`.
//! 6. Then three jobs, each `OpenJob`, `SetForeground` and `/boot/bin/borrowtest` started in a
//!    child job as `rawcrash` is, with the argument `present`, `crash` and then `stuck`. It
//!    keeps a duplicate of the child job (`MANAGE`): an interrupt on the session while one
//!    runs (the screen was taken back) kills it. When each has ended it logs
//!    `job N on 3 ended (<status>)`, and waits [`BORROW_GAP_NS`] before the next, so that the
//!    boot sees console 3 shown again (`dispd`'s check of its buffer) before the next borrow
//!    covers it.
//!
//! Throughout it logs each `Event` on a session as `event interrupt|suspend|quit on N`, or
//! `FAILED: …` while `rawcrash` is in front (raw mode sends no events). Any other failure is
//! logged as `FAILED: …` too (a fail-on line of the consoles boot).
//!
//! Exit codes: 1 a bootstrap handle is missing; 2 no port or no server.

#![feature(sumi_ext)]

use std::io::Write as _;
use std::os::sumi::handle::{FromRawHandle, OwnedHandle};
use std::os::sumi::process::CommandExt;
use std::process::{Command, ExitCode, Stdio};

use sumi_abi::{JobLimits, LogRecord, MSG_MAX_HANDLES};
use sumi_proto::header::{Header, set_txid};
use sumi_proto::log::{self, PanicReport, PanicReportReply, Read, ReadReply};
use sumi_proto::screen::{MARK_LOGIN, SetMark, Ticket};
use sumi_proto::term::{
    self, ATTACH_CONSOLE, AttachConsole, ConnectJob, EVENT, Event, GetSize, JobOpened, OpenJob,
    SetForeground,
    Size,
};
use sumi_proto::{NOT_FOUND, OK, Status, UNSUPPORTED, kind};
use sumi_rt::serve::{Handler, OpenRequest, Reply, Server};
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, SIG_WRITABLE, WAIT_FOREVER, bootstrap,
    call, channel_read, channel_write, deadline_after, debug_format, handle_close,
    handle_duplicate, job_create, job_kill, ns, port_create, rights, stream_read, stream_write,
    wait_one,
};

const MS: u64 = 1_000_000;
const SECOND: u64 = 1_000 * MS;
/// How long an answer may take.
const ANSWER_NS: u64 = 10 * SECOND;
/// How often the session's events are read while waiting for something else.
const POLL_NS: u64 = 20 * MS;
const MARKS: &str = "/admin/display/marks";
const LOG: &str = "/svc/log";
const RAWCRASH: &str = "/boot/bin/rawcrash";
const BORROWTEST: &str = "/boot/bin/borrowtest";
/// The wait between one borrower's end and the next one's start (the console's redraw and
/// `dispd`'s check of it take tens of milliseconds).
const BORROW_GAP_NS: u64 = SECOND;
/// The longest line read from job 2's stdin.
const LINE_MAX: usize = 4097;
/// The lines of the flood: twice the most history a console keeps (10 000 lines).
const FLOOD_LINES: usize = 20_000;
/// The lines with a mark on every cell after it: more than a console's history and spare rows
/// at 1920×1200 (1264 and 64 at the default 8 MiB), so the history fills with them.
const MARKED_LINES: usize = 4_000;
/// The lines of each other costly kind (underline colours, hyperlinks, titles).
const COSTLY_LINES: usize = 100;
/// How long the flood may take to be shown.
const FLOOD_NS: u64 = 120 * SECOND;

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

fn status_of(reply: &[u8]) -> Status {
    Header::decode(reply).map_or_else(|s| s, |h| h.status)
}

/// `h`, owned (for `CommandExt::handle`).
fn owned(h: Handle) -> OwnedHandle {
    // SAFETY: `h` is a handle of this process that nothing else here uses or closes after
    // this: the command takes it.
    unsafe { OwnedHandle::from_raw_handle(h.0) }
}

/// The `/admin/login` service.
struct Login {
    log: Handle,
    /// Console 2's scenario needs these; taken by its thread.
    view: Handle,
    job: Option<Handle>,
    /// Console 3's job (a duplicate of `job`); taken by its thread.
    job3: Option<Handle>,
    /// The session connections kept (every console's but console 2's and 3's first).
    held: Vec<Handle>,
}

impl Handler for Login {
    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
        match (open.from, open.path) {
            (None, "") => Ok(kind::SERVICE),
            _ => Err(NOT_FOUND),
        }
    }

    fn request(
        &mut self,
        _conn: u64,
        msg: &[u8],
        _info: &MsgInfo,
        handles: &[Handle],
    ) -> Option<Reply> {
        let header = Header::decode(msg).ok()?;
        if header.ordinal != ATTACH_CONSOLE {
            close(handles);
            return Some(Reply::status(&header, UNSUPPORTED));
        }
        let attach = match AttachConsole::decode(msg) {
            Ok(a) if handles.len() == 1 => a,
            Ok(_) => {
                close(handles);
                return Some(Reply::status(&header, sumi_proto::BAD_MESSAGE));
            }
            Err(s) => {
                close(handles);
                return Some(Reply::status(&header, s));
            }
        };
        let session = handles[0];
        let _ = debug_format(
            self.log,
            format_args!("console {} handed over its session", attach.console),
        );
        match (attach.console, self.job.take()) {
            (2, Some(job)) => {
                let (log, view, ticket) = (self.log, self.view, attach.ticket);
                let started = std::thread::Builder::new()
                    .name("console2".into())
                    .stack_size(256 * 1024)
                    .spawn(move || console2(log, view, job, session, ticket));
                if let Err(e) = started {
                    let _ = debug_format(self.log, format_args!("FAILED: thread: {e}"));
                }
            }
            (3, job) if self.job3.is_some() => {
                self.job = job;
                let (log, job3) = (self.log, self.job3.take().unwrap_or(Handle(0)));
                let started = std::thread::Builder::new()
                    .name("console3".into())
                    .stack_size(256 * 1024)
                    .spawn(move || console3(log, job3, session));
                if let Err(e) = started {
                    let _ = debug_format(self.log, format_args!("FAILED: thread: {e}"));
                }
            }
            (_, job) => {
                self.job = job;
                self.held.push(session);
            }
        }
        Some(Reply::status(&header, OK))
    }
}

/// `SetMark` with `ticket` on the marks connection: its status.
fn set_mark(marks: Handle, ticket: Ticket) -> Result<Status, String> {
    let mut request = [0u8; 64];
    let len = SetMark {
        ticket,
        mark: MARK_LOGIN,
    }
    .encode(&mut request)
    .map_err(|s| format!("SetMark: {}", StatusName(s)))?;
    let mut reply = [0u8; 64];
    let info = call(
        marks,
        &mut request[..len],
        &[],
        &mut reply,
        &mut [],
        deadline_after(ANSWER_NS),
    )
    .map_err(|e| format!("SetMark: {e:?}"))?;
    Ok(status_of(&reply[..(info.bytes as usize).min(reply.len())]))
}

/// Step 1 (invariant D8): the right ticket marks the screen, a wrong one does not.
fn marks(log: Handle, view: Handle, ticket: Ticket) -> Result<(), String> {
    let (marks, _) = ns::open_wait(view, MARKS, 0, deadline_after(ANSWER_NS))
        .map_err(|s| format!("{MARKS}: {}", StatusName(s)))?;
    let checked = (|| {
        let status = set_mark(marks, ticket)?;
        if status != OK {
            return Err(format!("SetMark answered {}", StatusName(status)));
        }
        let _ = debug_format(log, format_args!("marked screen 2"));
        let mut wrong = ticket;
        wrong[0] ^= 0xFF;
        let status = set_mark(marks, wrong)?;
        if status != NOT_FOUND {
            return Err(format!(
                "SetMark with a wrong ticket answered {}",
                StatusName(status)
            ));
        }
        let _ = debug_format(log, format_args!("wrong ticket refused"));
        Ok(())
    })();
    close(&[marks]);
    checked
}

/// One request on `/svc/log`: the reply's bytes (a failed call is an error).
fn log_call(conn: Handle, mut request: Vec<u8>) -> Result<Vec<u8>, String> {
    let mut reply = vec![0u8; sumi_abi::MSG_MAX_BYTES];
    let info = call(
        conn,
        &mut request,
        &[],
        &mut reply,
        &mut [],
        deadline_after(ANSWER_NS),
    )
    .map_err(|e| format!("{LOG}: {e:?}"))?;
    reply.truncate((info.bytes as usize).min(reply.len()));
    Ok(reply)
}

/// `/svc/log`: a read from sequence 0 returns whole records, one of them `devd`'s (the log
/// screen reads the log from its oldest record, so it holds the boot's); `PANIC_REPORT`
/// answers. The log screen may still be reading when asked: it is asked again for a while.
fn log_service(log: Handle, view: Handle) -> Result<(), String> {
    let (conn, _) = ns::open_wait(view, LOG, 0, deadline_after(ANSWER_NS))
        .map_err(|s| format!("{LOG}: {}", StatusName(s)))?;
    let checked = (|| {
        let until = deadline_after(ANSWER_NS);
        loop {
            let mut request = vec![0u8; 64];
            let len = Read {
                from_seq: 0,
                max_bytes: 60 * 1024,
            }
            .encode(&mut request)
            .map_err(|s| format!("Read: {}", StatusName(s)))?;
            request.truncate(len);
            let reply = log_call(conn, request)?;
            let read = ReadReply::decode(&reply)
                .map_err(|_| format!("Read answered {}", StatusName(status_of(&reply))))?;
            let mut rest = read.records;
            let mut devd = false;
            while let Some((record, size)) = LogRecord::parse(rest) {
                devd |= record.tag == "devd";
                rest = &rest[size..];
            }
            if devd {
                let _ = debug_format(log, format_args!("log has devd"));
                break;
            }
            if deadline_after(0) >= until {
                return Err("/svc/log has no record tagged devd".into());
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let mut request = vec![0u8; 64];
        let len = PanicReport
            .encode(&mut request)
            .map_err(|s| format!("PanicReport: {}", StatusName(s)))?;
        request.truncate(len);
        let reply = log_call(conn, request)?;
        PanicReportReply::decode(&reply)
            .map_err(|_| format!("PanicReport answered {}", StatusName(status_of(&reply))))?;
        let _ = debug_format(log, format_args!("panic report readable"));
        // An ordinal it does not know is refused, not ignored.
        let mut other = vec![0u8; 16];
        Header::new(log::READ + 0x10)
            .encode(&mut other)
            .map_err(|s| format!("header: {}", StatusName(s)))?;
        let reply = log_call(conn, other)?;
        if status_of(&reply) != UNSUPPORTED {
            return Err(format!(
                "an unknown request answered {}",
                StatusName(status_of(&reply))
            ));
        }
        Ok(())
    })();
    close(&[conn]);
    checked
}

/// A console's session, as its holder.
struct Session {
    log: Handle,
    /// The console.
    n: u8,
    conn: Handle,
    txid: u32,
    /// Whether `rawcrash` is in front (an event now is a failure).
    raw_front: bool,
    /// Whether the next interrupt is the boot's go for the borrows (console 3).
    trigger: bool,
    /// The child job of the program in front, killed by an interrupt (console 3).
    kill: Option<Handle>,
    buf: Vec<u8>,
}

impl Session {
    fn say(&self, args: std::fmt::Arguments<'_>) {
        let _ = debug_format(self.log, args);
    }

    /// An event from the console.
    fn event(&mut self, msg: &[u8]) {
        let Ok(header) = Header::decode(msg) else {
            return;
        };
        if header.ordinal != EVENT {
            // `Resized` changes nothing here.
            return;
        }
        let kind = Event::decode(msg).map(|e| e.kind);
        let name = match kind {
            Ok(term::EVENT_INTERRUPT) => "interrupt",
            Ok(term::EVENT_SUSPEND) => "suspend",
            Ok(term::EVENT_QUIT) => "quit",
            _ => "of an unknown kind",
        };
        let n = self.n;
        let interrupt = kind == Ok(term::EVENT_INTERRUPT);
        if self.trigger && interrupt {
            self.trigger = false;
            self.say(format_args!("borrowing on {n}"));
            return;
        }
        if self.raw_front {
            self.say(format_args!(
                "FAILED: event {name} on {n} while rawcrash is in front"
            ));
        } else {
            self.say(format_args!("event {name} on {n}"));
        }
        // The program may have ended by itself already (its borrow ended): a kill that finds
        // nothing to do is not a failure; one that is needed and fails shows as a job that
        // never ends.
        if interrupt
            && let Some(job) = self.kill
            && let Err(e) = job_kill(job)
        {
            self.say(format_args!("kill of the job in front: {e:?}"));
        }
    }

    /// Reads one message, waiting until `deadline`: `Ok(None)` if none came.
    fn read(&mut self, handles: &mut [Handle], deadline: u64) -> Result<Option<MsgInfo>, String> {
        loop {
            let mut info = MsgInfo::default();
            match channel_read(self.conn, &mut self.buf, handles, &mut info) {
                Ok(()) => return Ok(Some(info)),
                Err(Error::ShouldWait) => {
                    match wait_one(self.conn, SIG_READABLE | SIG_PEER_CLOSED, deadline) {
                        Ok(_) => {}
                        Err(Error::TimedOut) => return Ok(None),
                        Err(e) => return Err(format!("the session: {e:?}")),
                    }
                }
                Err(e) => return Err(format!("the session: {e:?}")),
            }
        }
    }

    /// Reads the session's events until `deadline`.
    fn pump(&mut self, deadline: u64) -> Result<(), String> {
        let mut handles = [Handle(0); MSG_MAX_HANDLES];
        while let Some(info) = self.read(&mut handles, deadline)? {
            close(&handles[..(info.handles as usize).min(handles.len())]);
            let msg = self.buf[..(info.bytes as usize).min(self.buf.len())].to_vec();
            if Header::decode(&msg).is_ok_and(|h| h.txid == 0) {
                self.event(&msg);
            }
        }
        Ok(())
    }

    /// Sends `request` (encoded in `bytes`) and waits for its reply, handling events meanwhile:
    /// the reply's bytes and handles.
    fn call(&mut self, mut bytes: Vec<u8>) -> Result<(Vec<u8>, Vec<Handle>), String> {
        self.txid += 1;
        let txid = self.txid;
        set_txid(&mut bytes, txid).map_err(|s| format!("txid: {}", StatusName(s)))?;
        channel_write(self.conn, &bytes, &[]).map_err(|e| format!("the session: {e:?}"))?;
        let deadline = deadline_after(ANSWER_NS);
        let mut handles = [Handle(0); MSG_MAX_HANDLES];
        loop {
            let Some(info) = self.read(&mut handles, deadline)? else {
                return Err("no answer".into());
            };
            let got = handles[..(info.handles as usize).min(handles.len())].to_vec();
            let msg = self.buf[..(info.bytes as usize).min(self.buf.len())].to_vec();
            match Header::decode(&msg) {
                Ok(h) if h.txid == txid => return Ok((msg, got)),
                Ok(h) if h.txid == 0 => {
                    close(&got);
                    self.event(&msg);
                }
                _ => close(&got),
            }
        }
    }

    /// `OpenJob`: its number and handles (stdin, stdout, stderr, job connection).
    fn open_job(&mut self) -> Result<(u32, [Handle; 4]), String> {
        let mut bytes = vec![0u8; 64];
        let len = OpenJob
            .encode(&mut bytes)
            .map_err(|s| format!("OpenJob: {}", StatusName(s)))?;
        bytes.truncate(len);
        let (reply, handles) = self.call(bytes)?;
        match JobOpened::decode(&reply) {
            Ok(j) if handles.len() == 4 => {
                Ok((j.job, [handles[0], handles[1], handles[2], handles[3]]))
            }
            Ok(_) => {
                close(&handles);
                Err("OpenJob: not four handles".into())
            }
            Err(_) => {
                close(&handles);
                Err(format!("OpenJob: {}", StatusName(status_of(&reply))))
            }
        }
    }

    fn set_foreground(&mut self, job: u32) -> Result<(), String> {
        let mut bytes = vec![0u8; 64];
        let len = SetForeground { job }
            .encode(&mut bytes)
            .map_err(|s| format!("SetForeground: {}", StatusName(s)))?;
        bytes.truncate(len);
        let (reply, handles) = self.call(bytes)?;
        close(&handles);
        match status_of(&reply) {
            OK => Ok(()),
            s => Err(format!("SetForeground: {}", StatusName(s))),
        }
    }

    /// `ConnectJob`: another connection to job `job`, or the status refusing it.
    fn connect_job(&mut self, job: u32) -> Result<Result<Handle, Status>, String> {
        let mut bytes = vec![0u8; 64];
        let len = ConnectJob { job }
            .encode(&mut bytes)
            .map_err(|s| format!("ConnectJob: {}", StatusName(s)))?;
        bytes.truncate(len);
        let (reply, handles) = self.call(bytes)?;
        match (status_of(&reply), handles.as_slice()) {
            (OK, [conn]) => Ok(Ok(*conn)),
            (OK, _) => {
                close(&handles);
                Err("ConnectJob: not one handle".into())
            }
            (s, _) => {
                close(&handles);
                Ok(Err(s))
            }
        }
    }

    /// Step 2: `rawcrash` as job 1, in front, until it ends.
    fn rawcrash(&mut self, job: Handle) -> Result<(), String> {
        let (n, [stdin, stdout, stderr, first]) = self.open_job()?;
        if let Err(why) = self.set_foreground(n) {
            close(&[stdin, stdout, stderr, first]);
            return Err(why);
        }
        // `rawcrash` gets a second connection; the first closes, and the job lives on.
        let tty = match (self.connect_job(n), self.connect_job(n.wrapping_add(1000))) {
            (Ok(Ok(tty)), Ok(Err(NOT_FOUND))) => tty,
            (second, other) => {
                if let Ok(Ok(tty)) = second {
                    close(&[tty]);
                }
                if let Ok(Ok(h)) = other {
                    close(&[h]);
                }
                close(&[stdin, stdout, stderr, first]);
                return Err(format!("ConnectJob: {second:?}, {other:?}"));
            }
        };
        close(&[first]);
        self.say(format_args!("second connection to job {n}"));
        let made = job_create(job, &JobLimits::UNLIMITED, 0).and_then(|child_job| {
            handle_duplicate(
                self.log,
                rights::WRITE | rights::DUPLICATE | rights::TRANSFER,
            )
            .inspect_err(|_| close(&[child_job]))
            .map(|log| (child_job, log))
        });
        let (child_job, log) = match made {
            Ok(m) => m,
            Err(e) => {
                close(&[stdin, stdout, stderr, tty]);
                return Err(format!("child job: {e:?}"));
            }
        };
        // A failed spawn consumes the handles (`std` 7b follow-up); it is not tried again.
        let mut child = Command::new(RAWCRASH)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .handle("fd:0", owned(stdin))
            .handle("fd:1", owned(stdout))
            .handle("fd:2", owned(stderr))
            .handle("tty", owned(tty))
            .handle("debug_log", owned(log))
            .job(owned(child_job))
            .spawn()
            .map_err(|e| format!("spawn {RAWCRASH}: {e}"))?;
        self.raw_front = true;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => self.pump(deadline_after(POLL_NS))?,
                Err(e) => return Err(format!("{RAWCRASH}: {e}")),
            }
        };
        self.raw_front = false;
        self.say(format_args!("job {n} ended ({status})"));
        Ok(())
    }

    /// Step 6: `borrowtest <mode>` as a job in front, until it ends.
    fn borrowtest(&mut self, job: Handle, mode: &str) -> Result<(), String> {
        let (n, [stdin, stdout, stderr, tty]) = self.open_job()?;
        if let Err(why) = self.set_foreground(n) {
            close(&[stdin, stdout, stderr, tty]);
            return Err(why);
        }
        let made = job_create(job, &JobLimits::UNLIMITED, 0).and_then(|child_job| {
            let dups = handle_duplicate(
                self.log,
                rights::WRITE | rights::DUPLICATE | rights::TRANSFER,
            )
            .and_then(|log| {
                handle_duplicate(child_job, rights::MANAGE)
                    .inspect_err(|_| close(&[log]))
                    .map(|kill| (log, kill))
            });
            dups.inspect_err(|_| close(&[child_job]))
                .map(|(log, kill)| (child_job, log, kill))
        });
        let (child_job, log, kill) = match made {
            Ok(m) => m,
            Err(e) => {
                close(&[stdin, stdout, stderr, tty]);
                return Err(format!("child job: {e:?}"));
            }
        };
        // A failed spawn consumes the handles (`std` 7b follow-up); it is not tried again.
        let spawned = Command::new(BORROWTEST)
            .arg(mode)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .handle("fd:0", owned(stdin))
            .handle("fd:1", owned(stdout))
            .handle("fd:2", owned(stderr))
            .handle("tty", owned(tty))
            .handle("debug_log", owned(log))
            .job(owned(child_job))
            .spawn();
        let mut child = match spawned {
            Ok(c) => c,
            Err(e) => {
                close(&[kill]);
                return Err(format!("spawn {BORROWTEST} {mode}: {e}"));
            }
        };
        self.kill = Some(kill);
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) => {
                    if let Err(why) = self.pump(deadline_after(POLL_NS)) {
                        break Err(why);
                    }
                }
                Err(e) => break Err(format!("{BORROWTEST}: {e}")),
            }
        };
        self.kill = None;
        close(&[kill]);
        let status = status?;
        let c = self.n;
        self.say(format_args!("job {n} on {c} ended ({status})"));
        Ok(())
    }

    /// `GetSize` on the session.
    fn size(&mut self) -> Result<Size, String> {
        let mut bytes = vec![0u8; 64];
        let len = GetSize
            .encode(&mut bytes)
            .map_err(|s| format!("GetSize: {}", StatusName(s)))?;
        bytes.truncate(len);
        let (reply, handles) = self.call(bytes)?;
        close(&handles);
        Size::decode(&reply).map_err(|_| format!("GetSize: {}", StatusName(status_of(&reply))))
    }

    /// Step 4: job 2 (`handles`, in front) prints the flood and reads the cursor report that
    /// follows it.
    fn flood(&mut self, handles: &[Handle; 4]) -> Result<(), String> {
        let [stdin, stdout, _, _] = *handles;
        let size = self.size()?;
        let mut line: Vec<u8> = (0..usize::from(size.cols).max(1))
            .map(|i| b'a' + (i % 26) as u8)
            .collect();
        line.push(b'\n');
        let mut flood = line.repeat(FLOOD_LINES);
        let cols = usize::from(size.cols).max(1);
        let marked: Vec<u8> = "e\u{0301}".repeat(cols).bytes().chain(*b"\n").collect();
        flood.extend(marked.repeat(MARKED_LINES));
        for i in 0..COSTLY_LINES {
            for col in 0..cols {
                let _ = write!(
                    flood,
                    "\x1b[58;5;{}m\x1b]8;id={i}-{col};https://example.org/{col}\x1b\\x",
                    1 + col % 2
                );
            }
            flood.extend_from_slice(b"\x1b]8;;\x1b\\\x1b[59m\x1b]0;");
            flood.extend(std::iter::repeat_n(b't', 1000));
            flood.extend_from_slice(b"\x07\x1b[22t\n");
        }
        flood.extend_from_slice(b"\x1b[6n");
        let deadline = deadline_after(FLOOD_NS);
        let mut at = 0;
        while at < flood.len() {
            match stream_write(stdout, &flood[at..]) {
                Ok(n) => at += n,
                Err(Error::ShouldWait) => {
                    let _ = wait_one(
                        stdout,
                        SIG_WRITABLE | SIG_PEER_CLOSED,
                        deadline_after(POLL_NS),
                    );
                    self.pump(deadline_after(0))?;
                }
                Err(e) => return Err(format!("the flood: {e:?}")),
            }
            if sumi_rt::clock_get() > deadline {
                return Err(format!("the flood: {at} of {} bytes taken", flood.len()));
            }
        }
        // The answer, `ESC [ row ; col R`, past the line discipline (ruling H17).
        let mut answer = Vec::new();
        let mut buf = [0u8; 64];
        while !answer.ends_with(b"R") {
            match stream_read(stdin, &mut buf) {
                Ok(got) => answer.extend_from_slice(&buf[..got]),
                Err(Error::ShouldWait) => {
                    let _ = wait_one(
                        stdin,
                        SIG_READABLE | SIG_PEER_CLOSED,
                        deadline_after(POLL_NS),
                    );
                    self.pump(deadline_after(0))?;
                }
                Err(e) => return Err(format!("the cursor report: {e:?}")),
            }
            if answer.len() > LINE_MAX || sumi_rt::clock_get() > deadline {
                return Err(format!(
                    "no cursor report: {:?}",
                    String::from_utf8_lossy(&answer)
                ));
            }
        }
        self.say(format_args!(
            "flood of {FLOOD_LINES} lines and {MARKED_LINES} marked lines shown"
        ));
        Ok(())
    }

    /// Step 3: job 2 reads one line from its stdin.
    fn read_line(&mut self) -> Result<[Handle; 4], String> {
        let (n, handles) = self.open_job()?;
        let [stdin, stdout, _, _] = handles;
        if let Err(why) = self.set_foreground(n) {
            close(&handles);
            return Err(why);
        }
        let _ = stream_write(stdout, b"type a line: ");
        self.say(format_args!("job {n} reads a line"));
        let mut line = Vec::new();
        let mut buf = [0u8; 256];
        while !line.ends_with(b"\n") {
            match stream_read(stdin, &mut buf) {
                Ok(got) => line.extend_from_slice(&buf[..got]),
                Err(Error::ShouldWait) => {
                    let _ = wait_one(
                        stdin,
                        SIG_READABLE | SIG_PEER_CLOSED,
                        deadline_after(POLL_NS),
                    );
                    self.pump(deadline_after(0))?;
                }
                Err(e) => {
                    close(&handles);
                    return Err(format!("job {n}'s stdin: {e:?}"));
                }
            }
            if line.len() > LINE_MAX {
                close(&handles);
                return Err(format!("job {n}'s line is longer than {LINE_MAX} bytes"));
            }
        }
        line.pop();
        self.say(format_args!("line {:?}", String::from_utf8_lossy(&line)));
        Ok(handles)
    }
}

/// Console 2's scenario (see the module docs).
fn console2(log: Handle, view: Handle, job: Handle, conn: Handle, ticket: Ticket) {
    if let Err(why) = marks(log, view, ticket) {
        let _ = debug_format(log, format_args!("FAILED: {why}"));
    }
    if let Err(why) = log_service(log, view) {
        let _ = debug_format(log, format_args!("FAILED: {why}"));
    }
    let mut s = Session {
        log,
        n: 2,
        conn,
        txid: 0,
        raw_front: false,
        trigger: false,
        kill: None,
        buf: vec![0u8; 512],
    };
    // Job 2's handles stay open: it stays in front, and the keys after its line are events.
    let kept = s
        .rawcrash(job)
        .and_then(|()| s.read_line())
        .and_then(|kept| s.flood(&kept).map(|()| kept))
        .and_then(|kept| s.pump(WAIT_FOREVER).map(|()| kept));
    match kept {
        Ok(kept) => close(&kept),
        Err(why) => s.say(format_args!("FAILED: {why}")),
    }
}

/// Console 3's scenario (see the module docs): after the boot's Ctrl+C, the borrows.
fn console3(log: Handle, job: Handle, conn: Handle) {
    let mut s = Session {
        log,
        n: 3,
        conn,
        txid: 0,
        raw_front: false,
        trigger: true,
        kill: None,
        buf: vec![0u8; 512],
    };
    let done = (|| {
        while s.trigger {
            s.pump(deadline_after(POLL_NS))?;
        }
        for mode in ["present", "crash", "stuck"] {
            s.borrowtest(job, mode)?;
            s.pump(deadline_after(BORROW_GAP_NS))?;
        }
        s.pump(WAIT_FOREVER)
    })();
    if let Err(why) = done {
        s.say(format_args!("FAILED: {why}"));
    }
}

fn main() -> ExitCode {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return ExitCode::from(1);
    };
    let (Some(view), Some(outgoing), Some(job)) =
        (boot.take("ns"), boot.take("outgoing"), boot.take("job"))
    else {
        let _ = debug_format(log, format_args!("missing ns, outgoing or job"));
        return ExitCode::from(1);
    };
    let Ok(port) = port_create() else {
        let _ = debug_format(log, format_args!("no port"));
        return ExitCode::from(2);
    };
    let Ok(server) = Server::new(port, outgoing) else {
        let _ = debug_format(log, format_args!("cannot serve /admin/login"));
        return ExitCode::from(2);
    };
    // Console 3's jobs go below this job too.
    let job3 = match handle_duplicate(job, rights::SPAWN | rights::MANAGE | rights::DUPLICATE) {
        Ok(j) => Some(j),
        Err(e) => {
            let _ = debug_format(log, format_args!("FAILED: duplicate the job: {e:?}"));
            None
        }
    };
    let mut login = Login {
        log,
        view,
        job: Some(job),
        job3,
        held: Vec::new(),
    };
    let e = server.run(&mut login);
    let _ = debug_format(log, format_args!("port failed: {e:?}"));
    ExitCode::from(2)
}
