//! The session and job connections (spec §12.2; phase 7.5b spec §5): the sessions' requests
//! (the handover to `/admin/login` is in `handover.rs`), each job's connection and streams,
//! and the hang-up. What a request means is decided by [`crate::jobs::Jobs`]; this file
//! makes the system calls.
//!
//! The console's own session (session 0) has its connection, handed to `/admin/login`; each
//! sub-session (`OPEN_SUBSESSION` on a job connection: a shell inside a shell) has one of its
//! own, which speaks the same protocol for the jobs it opened itself. A request is served for
//! the session whose connection it came on. A sub-session's connection closing ends it: its
//! jobs' streams and connections close, as in a hang-up.
//!
//! Every job has its connections (the one `OPEN_JOB` gave and those `CONNECT_JOB` and
//! `CONNECT_AGAIN` add, one for each program that holds the terminal, since a channel end
//! cannot be duplicated: plan 7e Task 3, phase 7.5b spec §5.1; the last of them closing ends
//! it, and each one's closing puts back the modes it set), its stdin (a stream:
//! `consoled` keeps the write end and a read end of its own, the job gets a read end with
//! `READ` only; Ctrl+D closes the write end and makes a new stream, queued after any not yet
//! taken, whose read ends `TAKE_INPUT` hands out oldest first, and when the job ends, if it
//! holds the keys, what no program read is taken back into the type-ahead: phase 7.6 spec
//! §5.5.1, §5.5.2, rulings 76-T5a-eof and 76-T5a-flush), its stdout and
//! stderr (`consoled` keeps the read ends, the job gets write ends with `WRITE` only), and,
//! while one is open, its `OpenInput` stream. Output from every job, in front or not, is shown;
//! input goes where [`Jobs`](crate::jobs::Jobs) says. Untrusted bytes from the session's
//! holder and the jobs are decoded by `sumi-proto` and answered with a status, never a panic;
//! handles they send are closed.
//!
//! `BORROW` (spec §9.2) is the one request that carries a handle (the job's quota, which pays
//! for the buffers): from the job in front only, it goes on to `dispd` on the screen
//! connection with a `txid` of `consoled`'s own, and the job's answer waits until `dispd`'s
//! comes ([`Tty::borrow_reply`]), which `consoled` hands on with its handles. The
//! console's own buffer is never given to anyone, so the console comes back as it was.

use std::collections::{BTreeMap, VecDeque};

use crate::jobs::{CONN_SLOTS, Refused, Target, map_newlines};
use sumi_proto::header::{Header, set_txid};
use sumi_proto::screen;
use sumi_proto::term::{
    self, ConnectAgain, ConnectJob, CurrentModes, Event, GetModes, GetSize, JobOpened, Modes,
    OpenInput, OpenJob, OpenSubsession, Resized, SetForeground, SetModes, Size, TakeInput,
};
use sumi_proto::{BAD_MESSAGE, BUSY, NOT_FOUND, OK, Status, UNAVAILABLE, UNSUPPORTED, from_error};
use sumi_rt::{
    Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, STREAM_CAPACITY, channel_create,
    channel_read, channel_write, handle_duplicate, rights, stream_create, stream_read,
    stream_write, wait_async,
};
use sumi_term::modes;

use crate::{
    history::Bounded,
    jobs::{Jobs, Out},
};
use sumi_proto::screen::TakeBack;
use sumi_rt::{debug_format, handle_close};
use sumi_term::discipline::SessionEvent;
pub const KEY_SESSION: u64 = 2;
pub const READS_PER_WAKE: usize = 64;

pub fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

/// The status of a bare reply header (or the decoder's, if it is not one).
pub fn status_of(reply: &[u8]) -> sumi_proto::Status {
    Header::decode(reply).map_or_else(|s| s, |h| h.status)
}

/// A tty and its job channels. The host owns the port and optional
/// borrowing service. A window host has no screen ticket or login path.
pub struct Tty {
    pub port: Handle,
    log: Option<Handle>,
    pub log_frames: bool,
    pub term: Bounded,
    pub cell: (u32, u32),
    pub jobs: Jobs,
    pub display: Option<Handle>,
    session: Session,
}

impl Tty {
    pub fn new(
        port: Handle,
        term: Bounded,
        cell: (u32, u32),
        log: Option<Handle>,
        log_frames: bool,
    ) -> Self {
        Self {
            port,
            term,
            cell,
            log,
            log_frames,
            jobs: Jobs::new(),
            display: None,
            session: Session::default(),
        }
    }
    pub fn connected(&self) -> bool {
        self.session.conn.is_some()
    }
    /// Takes the server end on success. A stale packet cannot replace a live session.
    pub fn attach(&mut self, conn: Handle) -> Result<(), Error> {
        if self.connected() {
            return Err(Error::Invalid);
        }
        self.watch(conn, KEY_SESSION)?;
        self.session.conn = Some(conn);
        Ok(())
    }
    /// A window owns both the terminal and shell launch. Hand out the same
    /// four endpoints as OPEN_JOB and put the shell in front before spawn.
    pub fn shell(&mut self) -> Result<(u32, [Handle; 5]), Status> {
        if self.connected() {
            return Err(BUSY);
        }
        let (ours, theirs) = channel_create().map_err(from_error)?;
        if let Err(e) = self.attach(ours) {
            close(&[ours, theirs]);
            return Err(from_error(e));
        }
        let (job, ends) = match self.create_job(0) {
            Ok(v) => v,
            Err(e) => {
                close(&[theirs]);
                self.hang_up();
                return Err(e);
            }
        };
        let outs = match self.jobs.set_front(job) {
            Ok(v) => v,
            Err(e) => {
                close(&ends);
                close(&[theirs]);
                self.hang_up();
                return Err(refused(e));
            }
        };
        self.apply(outs);
        let [input, output, error, command] = ends;
        Ok((job, [theirs, input, output, error, command]))
    }
    pub fn say(&self, args: std::fmt::Arguments<'_>) {
        if let Some(log) = self.log {
            let _ = debug_format(log, args);
        }
    }

    /// The text area's size: cells and pixels.
    pub fn size(&self) -> sumi_proto::term::Size {
        let (cols, rows) = (self.term.cols(), self.term.rows());
        sumi_proto::term::Size {
            cols: cols as u16,
            rows: rows as u16,
            width: cols as u32 * self.cell.0,
            height: rows as u32 * self.cell.1,
        }
    }

    /// Carries out what the jobs ask, in order.
    pub fn apply(&mut self, outs: Vec<Out>) {
        for out in outs {
            match out {
                Out::Echo(bytes) => self.term.feed(&bytes),
                Out::Input {
                    job,
                    target,
                    mut bytes,
                    unseen,
                    raw,
                } => {
                    self.session_input(job, target, &bytes, unseen, raw);
                    // What was typed may be a password: no copy stays in the heap once it is
                    // written (phase 7.6 Task 7; what the job's stream took is the job's).
                    sumi_term::discipline::wipe(&mut bytes);
                }
                Out::CloseStdin { job } => self.close_stdin(job),
                Out::NewStdin { job } => self.new_stdin(job),
                Out::NoNewStdin { job } => {
                    self.no_new_stdin(job, format_args!("{} waiting", crate::jobs::PENDING_MAX))
                }
                Out::Event { session, event } => self.session_event(session, event),
                Out::EndBorrow => self.end_borrow(),
                Out::CloseJob { job, map_newline } => self.close_job(job, map_newline),
                Out::CloseSession { session } => self.close_subsession(session),
                Out::Restore { job } => {
                    self.term.reset();
                    if self.log_frames {
                        self.say(format_args!("terminal restored (job {job} ended)"));
                    }
                }
            }
        }
    }

    /// The screen connection, if attached.
    pub fn display_conn(&self) -> Option<Handle> {
        self.display
    }

    /// The borrow is over: its job ended, left the front (another job, or none, was set in
    /// front), or the session hung up. `TAKE_BACK` tells `dispd`. The write does not fail in
    /// practice (`consoled` has at most one `Damage` in flight, so the channel is never full).
    /// Were it to, a borrower that ended still ends the borrow as its channels close (D11);
    /// one that only left the front would keep the screen until it ends, or until
    /// Ctrl+Alt+Backspace.
    pub fn end_borrow(&mut self) {
        let Some(conn) = self.display else { return };
        let mut buf = [0u8; 32];
        if let Ok(len) = TakeBack.encode(&mut buf) {
            let _ = channel_write(conn, &buf[..len], &[]);
        }
    }

    /// Sends `event` on session `session`'s connection.
    fn session_event(&mut self, session: u32, event: SessionEvent) {
        let kind = match event {
            SessionEvent::Interrupt => sumi_proto::term::EVENT_INTERRUPT,
            SessionEvent::Suspend => sumi_proto::term::EVENT_SUSPEND,
            SessionEvent::Quit => sumi_proto::term::EVENT_QUIT,
        };
        self.send_session_event(session, kind);
    }
}
impl Drop for Tty {
    fn drop(&mut self) {
        self.hang_up()
    }
}

/// The first port key of the jobs: job `j`'s keys are `JOB_KEYS + 256j + kind`, the kind its
/// stdout, its stderr, or one of its connections (`KIND_CONN + slot`, the slot one
/// [`Jobs::connect`](crate::jobs::Jobs::connect) gave).
pub const JOB_KEYS: u64 = 1 << 32;
const KIND_STDOUT: u64 = 0;
const KIND_STDERR: u64 = 1;
const KIND_CONN: u64 = 2;
/// The first port key of the sub-sessions' connections: sub-session `s`'s is
/// `SUBSESSION_KEYS + s`. No job's key reaches it.
pub const SUBSESSION_KEYS: u64 = 1 << 48;
// Every slot has a key of its job's 256, and the last job's last key is below the
// sub-sessions' first.
const _: () = assert!(KIND_CONN + CONN_SLOTS <= 256);
const _: () = assert!(JOB_KEYS + ((u32::MAX as u64) << 8) + 255 < SUBSESSION_KEYS);
// And the last sub-session's key is below `/svc/log`'s server's first (log mode).
const _: () = assert!(SUBSESSION_KEYS + (u32::MAX as u64) < sumi_rt::serve::KEY_BASE);
/// The bytes read from one output stream per packet, and per read.
const OUTPUT_PER_WAKE: usize = 4;
const OUTPUT_CHUNK: usize = 16 * 1024;
/// The rights a job gets on its ends: a read end only reads, a write end only writes.
const READ_END: u32 = rights::READ | rights::WAIT | rights::DUPLICATE | rights::TRANSFER;
const WRITE_END: u32 = rights::WRITE | rights::WAIT | rights::DUPLICATE | rights::TRANSFER;

/// One job's handles.
struct JobIo {
    /// Its connections, by slot.
    conns: BTreeMap<u64, Handle>,
    /// Its stdin's write end (none once closed and no new one could be made).
    stdin: Option<Handle>,
    /// A read end of its stdin, `consoled`'s own: what `TAKE_INPUT` hands a duplicate of when
    /// no new stream waits, and what is read back into the type-ahead when the job ends
    /// (phase 7.6 spec §5.5). After Ctrl+D it is the new stream's; if none could be made, the
    /// closed one's.
    kept: Option<Handle>,
    /// The read ends (`READ` only) of the new stdins Ctrl+D made and no `TAKE_INPUT` took yet,
    /// oldest first, at most `PENDING_MAX` (ruling 76-T5a-eof): each but the newest holds
    /// what was typed into it and then its end.
    pending: VecDeque<Handle>,
    stdout: Option<Handle>,
    stderr: Option<Handle>,
    input: Option<Handle>,
}

impl JobIo {
    fn close_all(&mut self) {
        for (_, conn) in std::mem::take(&mut self.conns) {
            close(&[conn]);
        }
        for h in std::mem::take(&mut self.pending) {
            close(&[h]);
        }
        for h in [
            self.stdin.take(),
            self.kept.take(),
            self.stdout.take(),
            self.stderr.take(),
            self.input.take(),
        ]
        .into_iter()
        .flatten()
        {
            close(&[h]);
        }
    }
}

/// The sessions: the console's own session's connection, a handover in flight, the
/// sub-sessions' connections, and the jobs' handles.
#[derive(Default)]
struct Session {
    pub(crate) conn: Option<Handle>,
    /// The sub-sessions' connections, by number.
    subs: BTreeMap<u32, Handle>,
    /// Whether the log already says that a write failed for want of kernel memory
    /// ([`Tty::wrote`]).
    pub(crate) no_memory_said: bool,
    /// Whether the log already says that Ctrl+D could not make a new stdin (until one is
    /// made again: [`Tty::new_stdin`]).
    new_stdin_said: bool,
    jobs: BTreeMap<u32, JobIo>,
    /// A `BORROW` sent on to `dispd`, waiting for its answer.
    borrow: Option<PendingBorrow>,
    /// The `txid` of the last `BORROW` sent on.
    borrow_txid: u32,
}

/// A job's `BORROW`, sent on to `dispd`.
#[derive(Clone, Copy, Debug)]
struct PendingBorrow {
    job: u32,
    /// The connection it came on.
    slot: u64,
    /// The job's `txid`, and the one `consoled` sent `dispd`.
    job_txid: u32,
    ours: u32,
}

fn job_key(job: u32, kind: u64) -> u64 {
    JOB_KEYS + (u64::from(job) << 8) + kind
}

/// The port key of session `session`'s connection.
fn session_key(session: u32) -> u64 {
    match session {
        0 => KEY_SESSION,
        s => SUBSESSION_KEYS + u64::from(s),
    }
}

/// A stream whose far end has only `theirs` rights: (ours, theirs).
fn pipe(theirs: u32) -> Result<(Handle, Handle), Error> {
    let (ours, full) = stream_create()?;
    match handle_duplicate(full, theirs) {
        Ok(t) => {
            close(&[full]);
            Ok((ours, t))
        }
        Err(e) => {
            close(&[ours, full]);
            Err(e)
        }
    }
}

/// A job's stdin: the write end, a read end `consoled` keeps, and one with [`READ_END`]'s
/// rights for the job.
fn stdin_pipe() -> Result<(Handle, Handle, Handle), Error> {
    let (ours, kept) = stream_create()?;
    match handle_duplicate(kept, READ_END) {
        Ok(theirs) => Ok((ours, kept, theirs)),
        Err(e) => {
            close(&[ours, kept]);
            Err(e)
        }
    }
}

/// A job's handles: ours, and the four it gets (stdin, stdout, stderr, connection).
fn job_handles() -> Result<(JobIo, [Handle; 4]), Error> {
    let (stdin, kept, stdin_theirs) = stdin_pipe()?;
    let (stdout, stdout_theirs) = pipe(WRITE_END).inspect_err(|_| {
        close(&[stdin, kept, stdin_theirs]);
    })?;
    let (stderr, stderr_theirs) = pipe(WRITE_END).inspect_err(|_| {
        close(&[stdin, kept, stdin_theirs, stdout, stdout_theirs]);
    })?;
    let (conn, conn_theirs) = channel_create().inspect_err(|_| {
        close(&[
            stdin,
            kept,
            stdin_theirs,
            stdout,
            stdout_theirs,
            stderr,
            stderr_theirs,
        ]);
    })?;
    Ok((
        JobIo {
            conns: BTreeMap::from([(0, conn)]),
            stdin: Some(stdin),
            kept: Some(kept),
            pending: VecDeque::new(),
            stdout: Some(stdout),
            stderr: Some(stderr),
            input: None,
        },
        [stdin_theirs, stdout_theirs, stderr_theirs, conn_theirs],
    ))
}

fn to_term(m: Modes) -> modes::Modes {
    modes::Modes {
        canonical: m.canonical,
        echo: m.echo,
        keys_as_events: m.keys_as_events,
        map_newline: m.map_newline,
    }
}

fn to_wire(m: modes::Modes) -> Modes {
    Modes {
        canonical: m.canonical,
        echo: m.echo,
        keys_as_events: m.keys_as_events,
        map_newline: m.map_newline,
    }
}

fn refused(r: Refused) -> Status {
    match r {
        Refused::NotInFront | Refused::TakenBack => UNAVAILABLE,
        Refused::NoSuchJob => NOT_FOUND,
        Refused::Full => from_error(Error::NoMemory),
        Refused::Busy => BUSY,
    }
}

/// A reply: its bytes and the handles it carries.
type Reply = (Vec<u8>, Vec<Handle>);

/// A bare status reply to `header`.
fn status_reply(header: &Header, status: Status) -> Reply {
    let mut bytes = vec![0u8; sumi_proto::HEADER_LEN];
    // A header always fits its own length.
    let _ = header.reply(status).encode(&mut bytes);
    (bytes, Vec::new())
}

/// `msg` (encoded by `encode`) as the reply to `header`, or `BAD_MESSAGE`'s.
fn body_reply(
    header: &Header,
    encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>,
    handles: Vec<Handle>,
) -> Reply {
    let mut bytes = vec![0u8; 128];
    match encode(&mut bytes).and_then(|len| set_txid(&mut bytes, header.txid).map(|()| len)) {
        Ok(len) => {
            bytes.truncate(len);
            (bytes, handles)
        }
        Err(status) => {
            close(&handles);
            status_reply(header, status)
        }
    }
}

impl Tty {
    /// Writes `reply` on `conn`; its handles are closed if the write fails.
    fn send(&mut self, conn: Handle, reply: Reply) {
        let (bytes, handles) = reply;
        let wrote = channel_write(conn, &bytes, &handles);
        if wrote.is_err() {
            close(&handles);
        }
        self.wrote("a reply", wrote);
    }

    /// Notes how a write to a client went. A reply or an event the console cannot write is
    /// dropped: its asker hears nothing (its deadline ends its wait). When the write failed
    /// for want of kernel memory the log says so (final review M-3), once until a write
    /// works again, so that a console at its cap writes one line and not one a request.
    pub(crate) fn wrote(&mut self, what: &str, wrote: Result<(), Error>) {
        match wrote {
            Ok(()) => self.session.no_memory_said = false,
            Err(Error::NoMemory) if !self.session.no_memory_said => {
                self.session.no_memory_said = true;
                self.say(format_args!(
                    "{what} was dropped: no kernel memory to write it (the console is at its cap)"
                ));
            }
            Err(_) => {}
        }
    }

    pub fn watch(&self, h: Handle, key: u64) -> Result<(), Error> {
        wait_async(h, SIG_READABLE | SIG_PEER_CLOSED, self.port, key)
    }

    /// Session `session`'s connection (0: the console's own session).
    fn session_conn(&self, session: u32) -> Option<Handle> {
        match session {
            0 => self.session.conn,
            s => self.session.subs.get(&s).copied(),
        }
    }

    /// Reads the requests on session `session`'s connection (0: the console's own session).
    pub fn session_requests(&mut self, session: u32) {
        let Some(conn) = self.session_conn(session) else {
            return;
        };
        let mut buf = vec![0u8; 256];
        let mut handles = [Handle(0); sumi_abi::MSG_MAX_HANDLES];
        for _ in 0..READS_PER_WAKE {
            let mut info = MsgInfo::default();
            match channel_read(conn, &mut buf, &mut handles, &mut info) {
                Ok(()) => {
                    // No request carries handles.
                    close(&handles[..(info.handles as usize).min(handles.len())]);
                    let msg = &buf[..(info.bytes as usize).min(buf.len())];
                    if let Some(reply) = self.session_request(session, msg) {
                        self.send(conn, reply);
                    }
                }
                Err(Error::ShouldWait) => break,
                // Too big for any request: it is read and dropped.
                Err(Error::Invalid) => {
                    let mut big = vec![0u8; info.bytes as usize];
                    let mut hs = vec![Handle(0); info.handles as usize];
                    let mut again = MsgInfo::default();
                    if channel_read(conn, &mut big, &mut hs, &mut again).is_ok() {
                        close(&hs[..(again.handles as usize).min(hs.len())]);
                    }
                }
                Err(_) => return self.session_closed(session),
            }
        }
        if self.watch(conn, session_key(session)).is_err() {
            self.session_closed(session);
        }
    }

    /// Session `session`'s connection closed: the hang-up for the console's own session; for
    /// a sub-session its end (invariant D13): its jobs' streams and connections close, and
    /// the job it hung off is in front again if it held the front.
    fn session_closed(&mut self, session: u32) {
        if session == 0 {
            return self.hang_up();
        }
        let outs = self.jobs.session_ended(session);
        self.apply(outs);
    }

    /// A sub-session ended: its connection closes.
    pub(crate) fn close_subsession(&mut self, session: u32) {
        if let Some(conn) = self.session.subs.remove(&session) {
            close(&[conn]);
        }
    }

    /// A request on `session`'s connection: served for that session, which reaches only the
    /// jobs it opened itself (ruling A7).
    fn session_request(&mut self, session: u32, msg: &[u8]) -> Option<Reply> {
        let header = Header::decode(msg).ok()?;
        // The holder sends no events.
        if header.txid == 0 {
            return None;
        }
        Some(match header.ordinal {
            term::OPEN_JOB => match OpenJob::decode(msg) {
                Ok(_) => self.open_job(session, &header),
                Err(s) => status_reply(&header, s),
            },
            term::SET_FOREGROUND => match SetForeground::decode(msg) {
                Ok(f) => match self.jobs.set_front_in(session, f.job) {
                    Ok(outs) => {
                        self.apply(outs);
                        // A test image's line: a boot may type only once a job is in front.
                        if self.log_frames && f.job != 0 {
                            self.say(format_args!("job {} in front", f.job));
                        }
                        status_reply(&header, OK)
                    }
                    Err(r) => status_reply(&header, refused(r)),
                },
                Err(s) => status_reply(&header, s),
            },
            term::GET_SIZE => match GetSize::decode(msg) {
                Ok(_) => {
                    let size = self.size();
                    body_reply(&header, |b| size.encode(b), Vec::new())
                }
                Err(s) => status_reply(&header, s),
            },
            // Only to a job this session opened itself: not the job a sub-session hangs off,
            // nor another session's (ruling A7; a job in front may be reading a password).
            term::CONNECT_JOB => match ConnectJob::decode(msg) {
                Ok(c) => self.connect(&header, Some(session), c.job),
                Err(s) => status_reply(&header, s),
            },
            _ => status_reply(&header, UNSUPPORTED),
        })
    }

    /// Another connection to job `job`: `ConnectJob` from session `from` (plan 7e Task 3),
    /// which reaches only a job that session opened itself (`Jobs::connect_in`), or
    /// `ConnectAgain` from one of the job's own connections (`from` is `None`; phase 7.5b
    /// spec §5.1). `NOT_FOUND` for a job there is not, or not the session's; `BUSY` past
    /// [`CONNS_PER_JOB`](crate::jobs::CONNS_PER_JOB).
    fn connect(&mut self, header: &Header, from: Option<u32>, job: u32) -> Reply {
        let connected = match from {
            Some(session) => self.jobs.connect_in(session, job),
            None => self.jobs.connect(job),
        };
        let slot = match connected {
            Ok(slot) => slot,
            Err(r) => return status_reply(header, refused(r)),
        };
        let made = channel_create().and_then(|(ours, theirs)| {
            self.watch(ours, job_key(job, KIND_CONN + slot))
                .map(|()| (ours, theirs))
                .inspect_err(|_| close(&[ours, theirs]))
        });
        let status = match (made, self.session.jobs.get_mut(&job)) {
            (Ok((ours, theirs)), Some(io)) => {
                io.conns.insert(slot, ours);
                let mut bytes = vec![0u8; sumi_proto::HEADER_LEN];
                let _ = header.reply(OK).encode(&mut bytes);
                return (bytes, vec![theirs]);
            }
            (Ok((ours, theirs)), None) => {
                close(&[ours, theirs]);
                NOT_FOUND
            }
            (Err(e), _) => from_error(e),
        };
        // No connection came of it: its slot is free again.
        let outs = self.jobs.conn_closed(job, slot);
        self.apply(outs);
        status_reply(header, status)
    }

    /// `OpenSubsession`: a sub-session of job `job` and its session connection (phase 7.5b
    /// spec §5.5): `BUSY` if the job has one, or it would be too deep (invariant D13).
    fn open_subsession(&mut self, job: u32, header: &Header) -> Reply {
        let session = match self.jobs.open_subsession(job) {
            Ok(session) => session,
            Err(r) => return status_reply(header, refused(r)),
        };
        let made = channel_create().and_then(|(ours, theirs)| {
            self.watch(ours, session_key(session))
                .map(|()| (ours, theirs))
                .inspect_err(|_| close(&[ours, theirs]))
        });
        match made {
            // If this reply cannot be written its handle closes, and the sub-session ends
            // when its connection's `PEER_CLOSED` is read.
            Ok((ours, theirs)) => {
                self.session.subs.insert(session, ours);
                let mut bytes = vec![0u8; sumi_proto::HEADER_LEN];
                let _ = header.reply(OK).encode(&mut bytes);
                (bytes, vec![theirs])
            }
            Err(e) => {
                let outs = self.jobs.session_ended(session);
                self.apply(outs);
                status_reply(header, from_error(e))
            }
        }
    }

    /// `OpenJob` on `session`'s connection: a job of that session, its streams and its
    /// connection.
    fn open_job(&mut self, session: u32, header: &Header) -> Reply {
        let (job, theirs) = match self.create_job(session) {
            Ok(v) => v,
            Err(status) => return status_reply(header, status),
        };
        body_reply(header, |b| JobOpened { job }.encode(b), theirs.to_vec())
    }

    fn create_job(&mut self, session: u32) -> Result<(u32, [Handle; 4]), Status> {
        let job = match self.jobs.open_in(session) {
            Ok(j) => j,
            Err(r) => return Err(refused(r)),
        };
        let (io, theirs) = match job_handles() {
            Ok(h) => h,
            Err(e) => {
                self.jobs.ended(job);
                return Err(from_error(e));
            }
        };
        let watched = self
            .watch(io.conns[&0], job_key(job, KIND_CONN))
            .and_then(|()| self.watch(io.stdout.unwrap_or(Handle(0)), job_key(job, KIND_STDOUT)))
            .and_then(|()| self.watch(io.stderr.unwrap_or(Handle(0)), job_key(job, KIND_STDERR)));
        if let Err(e) = watched {
            let mut io = io;
            io.close_all();
            close(&theirs);
            self.jobs.ended(job);
            return Err(from_error(e));
        }
        self.session.jobs.insert(job, io);
        Ok((job, theirs))
    }

    /// A packet of one of the jobs' keys, or of a sub-session's connection.
    pub fn job_packet(&mut self, key: u64) {
        if key >= SUBSESSION_KEYS {
            // A sub-session's number is never 0 and fits 32 bits: any other key is nobody's.
            if let Ok(session) = u32::try_from(key - SUBSESSION_KEYS)
                && session != 0
            {
                self.session_requests(session);
            }
            return;
        }
        if key < JOB_KEYS {
            return;
        }
        let job = ((key - JOB_KEYS) >> 8) as u32;
        match (key - JOB_KEYS) & 0xff {
            kind @ (KIND_STDOUT | KIND_STDERR) => self.output(job, kind),
            kind => self.job_requests(job, kind - KIND_CONN),
        }
    }

    /// Reads the requests on job `job`'s connection `slot`; the last of its connections
    /// closing ends it.
    fn job_requests(&mut self, job: u32, slot: u64) {
        let Some(conn) = self
            .session
            .jobs
            .get(&job)
            .and_then(|io| io.conns.get(&slot).copied())
        else {
            return;
        };
        let mut buf = vec![0u8; 256];
        let mut handles = [Handle(0); sumi_abi::MSG_MAX_HANDLES];
        for _ in 0..READS_PER_WAKE {
            let mut info = MsgInfo::default();
            match channel_read(conn, &mut buf, &mut handles, &mut info) {
                Ok(()) => {
                    let got = &handles[..(info.handles as usize).min(handles.len())];
                    let msg = &buf[..(info.bytes as usize).min(buf.len())];
                    let reply = if Header::decode(msg).is_ok_and(|h| h.ordinal == term::BORROW) {
                        self.borrow(job, slot, msg, got)
                    } else {
                        // No other request carries handles.
                        close(got);
                        self.job_request(job, slot, msg)
                    };
                    if let Some(reply) = reply {
                        self.send(conn, reply);
                    }
                }
                Err(Error::ShouldWait) => break,
                Err(Error::Invalid) => {
                    let mut big = vec![0u8; info.bytes as usize];
                    let mut hs = vec![Handle(0); info.handles as usize];
                    let mut again = MsgInfo::default();
                    if channel_read(conn, &mut big, &mut hs, &mut again).is_ok() {
                        close(&hs[..(again.handles as usize).min(hs.len())]);
                    }
                }
                Err(_) => return self.conn_ended(job, slot),
            }
        }
        if self.watch(conn, job_key(job, KIND_CONN + slot)).is_err() {
            self.conn_ended(job, slot);
        }
    }

    /// Job `job`'s connection `slot` closed: the job ends with its last one; else the modes
    /// that connection set go back to what it found (phase 7.5b spec §5.4), so a program
    /// killed with echo off or raw leaves them as they were for the next of its job.
    fn conn_ended(&mut self, job: u32, slot: u64) {
        let Some(io) = self.session.jobs.get_mut(&job) else {
            return;
        };
        if let Some(conn) = io.conns.remove(&slot) {
            close(&[conn]);
        }
        if io.conns.is_empty() {
            return self.job_ended(job);
        }
        let before = self.jobs.job_modes(job);
        let outs = self.jobs.conn_closed(job, slot);
        self.apply(outs);
        self.say_echo(job, before);
    }

    /// A test image's line: a cooked job's echo turned off or on since its modes were
    /// `before` (a password prompt, `read -s`, or the restore after a program that left it
    /// off ended; not an editor's raw mode), so a boot can see it.
    fn say_echo(&self, job: u32, before: Option<modes::Modes>) {
        if !self.log_frames {
            return;
        }
        if let (Some(b), Some(now)) = (before, self.jobs.job_modes(job))
            && b.canonical
            && now.canonical
            && b.echo != now.echo
        {
            let echo = if now.echo { "on" } else { "off" };
            self.say(format_args!("job {job} echo {echo}"));
        }
    }

    /// A request on job `job`'s connection `slot`.
    fn job_request(&mut self, job: u32, slot: u64, msg: &[u8]) -> Option<Reply> {
        let header = Header::decode(msg).ok()?;
        if header.txid == 0 {
            return None;
        }
        Some(match header.ordinal {
            term::GET_SIZE => match GetSize::decode(msg) {
                Ok(_) => {
                    let size = self.size();
                    body_reply(&header, |b| size.encode(b), Vec::new())
                }
                Err(s) => status_reply(&header, s),
            },
            term::SET_MODES => match SetModes::decode(msg) {
                Ok(m) => {
                    let before = self.jobs.job_modes(job);
                    let status = match self.jobs.set_modes(job, slot, to_term(m.modes)) {
                        Ok(outs) => {
                            // The line typed so far, handed on (ruling L13).
                            self.apply(outs);
                            self.say_echo(job, before);
                            OK
                        }
                        Err(r) => refused(r),
                    };
                    status_reply(&header, status)
                }
                Err(s) => status_reply(&header, s),
            },
            term::GET_MODES => match (GetModes::decode(msg), self.jobs.job_modes(job)) {
                (Ok(_), Some(m)) => body_reply(
                    &header,
                    |b| CurrentModes { modes: to_wire(m) }.encode(b),
                    Vec::new(),
                ),
                (Ok(_), None) => status_reply(&header, NOT_FOUND),
                (Err(s), _) => status_reply(&header, s),
            },
            term::OPEN_INPUT => match OpenInput::decode(msg) {
                Ok(_) => self.open_input(job, &header),
                Err(s) => status_reply(&header, s),
            },
            term::CONNECT_AGAIN => match ConnectAgain::decode(msg) {
                Ok(_) => self.connect(&header, None, job),
                Err(s) => status_reply(&header, s),
            },
            term::OPEN_SUBSESSION => match OpenSubsession::decode(msg) {
                Ok(_) => self.open_subsession(job, &header),
                Err(s) => status_reply(&header, s),
            },
            term::TAKE_INPUT => match TakeInput::decode(msg) {
                Ok(_) => self.take_input(job, &header),
                Err(s) => status_reply(&header, s),
            },
            _ => status_reply(&header, UNSUPPORTED),
        })
    }

    /// `BORROW` from job `job` with `handles` (its quota): refused unless the job is in front
    /// (`UNAVAILABLE`, spec §9.2) and no other `BORROW` waits for `dispd` (`BUSY`); else sent
    /// on to `dispd`, and answered when `dispd` answers.
    fn borrow(&mut self, job: u32, slot: u64, msg: &[u8], handles: &[Handle]) -> Option<Reply> {
        let Ok(header) = Header::decode(msg) else {
            close(handles);
            return None;
        };
        if header.txid == 0 {
            close(handles);
            return None;
        }
        let status = match (term::Borrow::decode(msg), handles) {
            (Ok(b), [quota]) => match self.send_borrow(job, slot, header.txid, &b.0, *quota) {
                Ok(()) => return None,
                Err(status) => status,
            },
            (Ok(_), _) => {
                close(handles);
                BAD_MESSAGE
            }
            (Err(s), _) => {
                close(handles);
                s
            }
        };
        Some(status_reply(&header, status))
    }

    /// Sends `BORROW` on to `dispd` with `quota` (which goes with it, or is closed).
    fn send_borrow(
        &mut self,
        job: u32,
        slot: u64,
        job_txid: u32,
        req: &screen::Borrow,
        quota: Handle,
    ) -> Result<(), Status> {
        let checked = self.jobs.borrow(job).map_err(refused).and_then(|()| {
            // One `BORROW` at a time; a screen still borrowed is `dispd`'s to refuse (a
            // borrower that closed its channels gave the screen back, and may borrow again).
            if self.session.borrow.is_some() {
                Err(BUSY)
            } else {
                self.display_conn().ok_or(UNAVAILABLE)
            }
        });
        let display = match checked {
            Ok(d) => d,
            Err(status) => {
                close(&[quota]);
                return Err(status);
            }
        };
        let ours = match self.session.borrow_txid.wrapping_add(1) {
            0 => 1,
            t => t,
        };
        let mut bytes = [0u8; 64];
        let sent = req
            .encode(&mut bytes)
            .and_then(|len| set_txid(&mut bytes, ours).map(|()| len))
            .and_then(|len| channel_write(display, &bytes[..len], &[quota]).map_err(from_error));
        if let Err(status) = sent {
            close(&[quota]);
            return Err(status);
        }
        self.session.borrow_txid = ours;
        self.session.borrow = Some(PendingBorrow {
            job,
            slot,
            job_txid,
            ours,
        });
        Ok(())
    }

    /// `dispd`'s answer `msg` (with `handles`) to a `BORROW` with `txid`: handed on to the job
    /// that asked, if it is still in front. If that job is gone or behind, the handles close,
    /// and with them the borrow (invariant D11).
    pub fn borrow_reply(&mut self, txid: u32, msg: &[u8], handles: &[Handle]) {
        let Some(p) = self.session.borrow.filter(|p| p.ours == txid) else {
            close(handles);
            return;
        };
        self.session.borrow = None;
        let Some(conn) = self
            .session
            .jobs
            .get(&p.job)
            .and_then(|io| io.conns.get(&p.slot).copied())
        else {
            close(handles);
            return;
        };
        let header = Header {
            txid: p.job_txid,
            ..Header::new(term::BORROW)
        };
        let reply = match (screen::Borrowed::decode(msg), handles) {
            // Only while the job is still in front (review I2); else the handles close, which
            // ends the borrow (D11), and the job is refused as if it had asked from behind.
            (Ok(b), [_, _, _, _]) if self.jobs.borrowed(p.job) => body_reply(
                &header,
                |out| term::Borrowed(b).encode(out),
                handles.to_vec(),
            ),
            (Ok(_), [_, _, _, _]) => {
                close(handles);
                status_reply(&header, UNAVAILABLE)
            }
            (Ok(_), _) => {
                close(handles);
                status_reply(&header, BAD_MESSAGE)
            }
            (Err(_), _) => {
                close(handles);
                let status = match status_of(msg) {
                    OK => BAD_MESSAGE,
                    s => s,
                };
                status_reply(&header, status)
            }
        };
        self.send(conn, reply);
    }

    /// The screen connection is gone: a `BORROW` waiting for `dispd` is answered
    /// `UNAVAILABLE`, and nothing is borrowed any more (`dispd`'s ends closed with it).
    pub fn borrow_lost(&mut self) {
        if let Some(p) = self.session.borrow.take()
            && let Some(conn) = self
                .session
                .jobs
                .get(&p.job)
                .and_then(|io| io.conns.get(&p.slot).copied())
        {
            let header = Header {
                txid: p.job_txid,
                ..Header::new(term::BORROW)
            };
            self.send(conn, status_reply(&header, UNAVAILABLE));
        }
        let _ = self.jobs.taken_back();
    }

    /// `TakeInput` (phase 7.6 spec §5.5.1, ruling 76-T5a-eof): a read end (`READ`) of job
    /// `job`'s stdin: the oldest new stream Ctrl+D made that none took yet, else the one input
    /// goes into now (from any of its connections, in front or not: it is the job's own
    /// input).
    fn take_input(&mut self, job: u32, header: &Header) -> Reply {
        let Some(io) = self.session.jobs.get_mut(&job) else {
            return status_reply(header, NOT_FOUND);
        };
        let theirs = if let Some(oldest) = io.pending.pop_front() {
            self.jobs.taken(job);
            oldest
        } else {
            let Some(kept) = io.kept else {
                return status_reply(header, NOT_FOUND);
            };
            match handle_duplicate(kept, READ_END) {
                Ok(theirs) => theirs,
                Err(e) => return status_reply(header, from_error(e)),
            }
        };
        let mut bytes = vec![0u8; sumi_proto::HEADER_LEN];
        let _ = header.reply(OK).encode(&mut bytes);
        (bytes, vec![theirs])
    }

    /// `OpenInput`: a new key-input stream for job `job` (only in front), replacing any.
    fn open_input(&mut self, job: u32, header: &Header) -> Reply {
        if let Err(r) = self.jobs.open_input(job) {
            return status_reply(header, refused(r));
        }
        let made = pipe(READ_END);
        let Some(io) = self.session.jobs.get_mut(&job) else {
            if let Ok((ours, theirs)) = made {
                close(&[ours, theirs]);
            }
            return status_reply(header, NOT_FOUND);
        };
        if let Some(old) = io.input.take() {
            close(&[old]);
        }
        match made {
            Ok((ours, theirs)) => {
                io.input = Some(ours);
                let mut bytes = vec![0u8; sumi_proto::HEADER_LEN];
                let _ = header.reply(OK).encode(&mut bytes);
                (bytes, vec![theirs])
            }
            Err(e) => {
                self.jobs.input_closed(job);
                status_reply(header, from_error(e))
            }
        }
    }

    /// Whether job `job`'s output is shown with LF as CR LF (its modes say).
    fn maps_newline(&self, job: u32) -> bool {
        self.jobs
            .job_modes(job)
            .unwrap_or(modes::Modes::COOKED)
            .map_newline
    }

    /// Shows `bytes` a job printed, LF as CR LF if `map_newline`.
    fn show(&mut self, map_newline: bool, bytes: &[u8]) {
        if map_newline {
            self.term.feed(&map_newlines(bytes));
        } else {
            self.term.feed(bytes);
        }
    }

    /// Reads one of job `job`'s output streams (`kind`): at most [`OUTPUT_PER_WAKE`] reads;
    /// a stream whose writers are all gone is closed.
    fn output(&mut self, job: u32, kind: u64) {
        let Some(h) = self.stream_of(job, kind) else {
            return;
        };
        let mut buf = vec![0u8; OUTPUT_CHUNK];
        for _ in 0..OUTPUT_PER_WAKE {
            match stream_read(h, &mut buf) {
                Ok(n) => {
                    let map_newline = self.maps_newline(job);
                    self.show(map_newline, &buf[..n]);
                }
                Err(Error::ShouldWait) => break,
                Err(_) => {
                    self.drop_stream(job, kind);
                    return;
                }
            }
        }
        if self.watch(h, job_key(job, kind)).is_err() {
            self.drop_stream(job, kind);
        }
    }

    fn stream_of(&self, job: u32, kind: u64) -> Option<Handle> {
        let io = self.session.jobs.get(&job)?;
        if kind == KIND_STDOUT {
            io.stdout
        } else {
            io.stderr
        }
    }

    fn drop_stream(&mut self, job: u32, kind: u64) {
        if let Some(io) = self.session.jobs.get_mut(&job) {
            let h = if kind == KIND_STDOUT {
                io.stdout.take()
            } else {
                io.stderr.take()
            };
            if let Some(h) = h {
                close(&[h]);
            }
        }
    }

    /// Job `job` ended (its connection's last handle closed): what no program read of its
    /// stdin is taken back into the type-ahead (phase 7.6 spec §5.5.2: [`Jobs::leftover`]
    /// drops what was unseen or raw), what it printed last is shown, its handles close, its
    /// sub-session ends with it (D13), and if it was in front the terminal is restored
    /// (invariant D10).
    ///
    /// [`Jobs::leftover`]: crate::jobs::Jobs::leftover
    fn job_ended(&mut self, job: u32) {
        let left = self.unread(job);
        let mut outs = self.jobs.leftover(job, &left);
        let map_newline = self.maps_newline(job);
        self.close_job(job, map_newline);
        outs.extend(self.jobs.ended(job));
        self.apply(outs);
    }

    /// What is in job `job`'s stdin now, read through `consoled`'s own read end without
    /// waiting: at most the stream's ring.
    fn unread(&self, job: u32) -> Vec<u8> {
        let Some(kept) = self.session.jobs.get(&job).and_then(|io| io.kept) else {
            return Vec::new();
        };
        let mut left = vec![0u8; STREAM_CAPACITY];
        let mut n = 0;
        // Each read takes at least a byte, or ends the loop: at most a ring's worth.
        while n < left.len() {
            match stream_read(kept, &mut left[n..]) {
                Ok(0) | Err(_) => break,
                Ok(got) => n += got,
            }
        }
        left.truncate(n);
        left
    }

    /// Shows what job `job` printed last (LF as CR LF if `map_newline`) and closes its
    /// handles: the job ended, by its last connection closing or with its session.
    pub(crate) fn close_job(&mut self, job: u32, map_newline: bool) {
        // Output still in its streams comes first: a program's last words before the restore.
        for kind in [KIND_STDOUT, KIND_STDERR] {
            let Some(h) = self.stream_of(job, kind) else {
                continue;
            };
            let mut buf = vec![0u8; OUTPUT_CHUNK];
            let mut left = STREAM_CAPACITY;
            while left > 0 {
                match stream_read(h, &mut buf[..OUTPUT_CHUNK.min(left)]) {
                    Ok(n) => {
                        left = left.saturating_sub(n.max(1));
                        self.show(map_newline, &buf[..n]);
                    }
                    Err(_) => break,
                }
            }
        }
        if let Some(mut io) = self.session.jobs.remove(&job) {
            io.close_all();
        }
    }

    /// Key input (or the terminal's replies) for job `job`; what goes into its stdin is
    /// recorded with its marks, `unseen` and `raw` ([`Jobs::delivered`]).
    ///
    /// [`Jobs::delivered`]: crate::jobs::Jobs::delivered
    pub fn session_input(
        &mut self,
        job: u32,
        target: Target,
        bytes: &[u8],
        unseen: bool,
        raw: bool,
    ) {
        let Some(io) = self.session.jobs.get_mut(&job) else {
            return;
        };
        let h = match target {
            Target::Stdin => io.stdin,
            Target::OpenInput => io.input,
        };
        let Some(h) = h else { return };
        match stream_write(h, bytes) {
            // What does not fit is dropped: the reader has 64 KiB it is not reading.
            Ok(n) => {
                if target == Target::Stdin {
                    self.jobs.delivered(job, n, unseen, raw);
                }
            }
            Err(Error::ShouldWait) => {}
            Err(_) => {
                close(&[h]);
                match target {
                    Target::Stdin => {
                        io.stdin = None;
                        self.jobs.stdin_closed(job);
                    }
                    Target::OpenInput => {
                        // Its reader went away: the keys go to the job's stdin again.
                        io.input = None;
                        self.jobs.input_closed(job);
                        self.session_input(job, Target::Stdin, bytes, unseen, raw);
                    }
                }
            }
        }
    }

    /// Ctrl+D on an empty line: job `job` reads end of input.
    pub fn close_stdin(&mut self, job: u32) {
        if let Some(h) = self
            .session
            .jobs
            .get_mut(&job)
            .and_then(|io| io.stdin.take())
        {
            close(&[h]);
        }
    }

    /// After Ctrl+D (phase 7.6 spec §5.5.1, ruling 76-T5a-eof): job `job` gets a new stdin,
    /// which key input goes to, and its read end joins the end of the queue `TAKE_INPUT`
    /// hands out. `consoled`'s own read end of the one before closes (one that waits in the
    /// queue, or that a program took, lives on with its readers). If no stream can be made,
    /// the stdin stays closed as before 7.6 ([`Jobs::new_stdin_failed`]), and the log says so
    /// once (until one is made again).
    ///
    /// [`Jobs::new_stdin_failed`]: crate::jobs::Jobs::new_stdin_failed
    pub fn new_stdin(&mut self, job: u32) {
        if !self.session.jobs.contains_key(&job) {
            return;
        }
        let made =
            stream_create().and_then(|(stdin, kept)| match handle_duplicate(kept, READ_END) {
                Ok(theirs) => Ok((stdin, kept, theirs)),
                Err(e) => {
                    close(&[stdin, kept]);
                    Err(e)
                }
            });
        match made {
            Ok((stdin, kept, theirs)) => {
                if let Some(io) = self.session.jobs.get_mut(&job) {
                    io.pending.push_back(theirs);
                    for h in [io.stdin.replace(stdin), io.kept.replace(kept)]
                        .into_iter()
                        .flatten()
                    {
                        close(&[h]);
                    }
                }
                self.session.new_stdin_said = false;
            }
            Err(e) => {
                self.jobs.new_stdin_failed(job);
                self.no_new_stdin(job, format_args!("{e:?}"));
            }
        }
    }

    /// Ctrl+D made job `job` no new stdin (`why`: a kernel error, or `PENDING_MAX` waiting
    /// already): its input stays ended, as before 7.6. Said in the log once, until one is
    /// made again.
    pub fn no_new_stdin(&mut self, job: u32, why: std::fmt::Arguments) {
        if !self.session.new_stdin_said {
            self.session.new_stdin_said = true;
            self.say(format_args!(
                "Ctrl+D: no new input for job {job} ({why}); its input stays ended"
            ));
        }
    }

    /// An `Event` of `kind` on session `session`'s connection (dropped if its holder's queue
    /// is full, or the session is gone).
    pub fn send_session_event(&mut self, session: u32, kind: u8) {
        let Some(conn) = self.session_conn(session) else {
            return;
        };
        let mut buf = [0u8; 32];
        if let Ok(len) = (Event { kind }).encode(&mut buf) {
            let wrote = channel_write(conn, &buf[..len], &[]);
            self.wrote("a session's event", wrote);
        }
    }

    /// `Resized` to every session and every job.
    pub fn send_resized(&mut self, size: Size) {
        let mut buf = [0u8; 64];
        let Ok(len) = Resized(size).encode(&mut buf) else {
            return;
        };
        let conns = self
            .session
            .conn
            .into_iter()
            .chain(self.session.subs.values().copied())
            .chain(
                self.session
                    .jobs
                    .values()
                    .flat_map(|io| io.conns.values().copied()),
            );
        for conn in conns {
            let _ = channel_write(conn, &buf[..len], &[]);
        }
    }

    /// The console's own session connection closed: the hang-up (spec §12.6). Every job's
    /// connection and streams close, and every sub-session's connection; the screen is
    /// cleared, and a new session is handed over.
    fn hang_up(&mut self) {
        if let Some(conn) = self.session.conn.take() {
            close(&[conn]);
        }
        if self.jobs.borrower().is_some() {
            self.end_borrow();
        }
        for io in self.session.jobs.values_mut() {
            io.close_all();
        }
        self.session.jobs.clear();
        for (_, conn) in std::mem::take(&mut self.session.subs) {
            close(&[conn]);
        }
        self.jobs.hang_up();
    }
}
