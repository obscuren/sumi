//! The session and job connections (spec §12.2): the session's requests (the handover to
//! `/admin/login` is in `handover.rs`), each job's connection and streams, and the hang-up.
//! What a request means is decided by [`consoled::jobs::Jobs`]; this file makes the system
//! calls.
//!
//! Every job has its connections (the one `OPEN_JOB` gave and those `CONNECT_JOB` adds, one
//! for each program of a pipeline, since a channel end cannot be duplicated: plan 7e Task 3;
//! the last of them closing ends it), its stdin (a stream:
//! `consoled` keeps the write end, the job gets the read end with `READ` only), its stdout and
//! stderr (`consoled` keeps the read ends, the job gets write ends with `WRITE` only), and,
//! while one is open, its `OpenInput` stream. Output from every job, in front or not, is shown;
//! input goes where [`Jobs`](consoled::jobs::Jobs) says. Untrusted bytes from the session's
//! holder and the jobs are decoded by `sumi-proto` and answered with a status, never a panic;
//! handles they send are closed.
//!
//! `BORROW` (spec §9.2) is the one request that carries a handle (the job's quota, which pays
//! for the buffers): from the job in front only, it goes on to `dispd` on the screen
//! connection with a `txid` of `consoled`'s own, and the job's answer waits until `dispd`'s
//! comes ([`Console::borrow_reply`]), which `consoled` hands on with its handles. The
//! console's own buffer is never given to anyone, so the console comes back as it was.

use std::collections::BTreeMap;

use consoled::jobs::{Refused, Target, map_newlines};
use sumi_proto::header::{Header, set_txid};
use sumi_proto::screen;
use sumi_proto::term::{
    self, ConnectJob, CurrentModes, Event, GetModes, GetSize, JobOpened, Modes, OpenInput, OpenJob,
    Resized, SetForeground, SetModes, Size,
};
use sumi_proto::{BAD_MESSAGE, BUSY, NOT_FOUND, OK, Status, UNAVAILABLE, UNSUPPORTED, from_error};
use sumi_rt::{
    Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, STREAM_CAPACITY, channel_create,
    channel_read, channel_write, handle_duplicate, rights, stream_create, stream_read,
    stream_write, wait_async,
};
use sumi_term::modes;

use crate::program::{Console, KEY_SESSION, READS_PER_WAKE, close, status_of};

/// The first port key of the jobs: job `j`'s keys are `JOB_KEYS + 256j + kind`, the kind its
/// stdout, its stderr, or one of its connections (`KIND_CONN + slot`).
pub const JOB_KEYS: u64 = 1 << 32;
const KIND_STDOUT: u64 = 0;
const KIND_STDERR: u64 = 1;
const KIND_CONN: u64 = 2;
/// The connection slots of a job's keys: a closed connection's slot is used again only after
/// all the others, so a packet still on its way for it finds nothing.
const CONN_SLOTS: u64 = 256 - KIND_CONN;
/// The most connections a job has open at once (`CONNECT_JOB` past it: `BUSY`).
pub const CONNS_PER_JOB: usize = 16;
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
    /// The slot the next connection gets (or the next free one after it).
    next_slot: u64,
    stdin: Option<Handle>,
    stdout: Option<Handle>,
    stderr: Option<Handle>,
    input: Option<Handle>,
}

impl JobIo {
    fn close_all(&mut self) {
        for (_, conn) in std::mem::take(&mut self.conns) {
            close(&[conn]);
        }
        for h in [
            self.stdin.take(),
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

/// The session: its connection, a handover in flight, and the jobs' handles.
#[derive(Default)]
pub struct Session {
    pub(crate) conn: Option<Handle>,
    /// A handover waiting for its answer: the `/admin/login` connection and the session
    /// connection's server end.
    pub(crate) pending: Option<(Handle, Handle)>,
    /// Whether the wait for the login service was shown (once per wait).
    pub(crate) waiting_said: bool,
    jobs: BTreeMap<u32, JobIo>,
    /// A `BORROW` sent on to `dispd`, waiting for its answer.
    borrow: Option<PendingBorrow>,
    /// The `txid` of the last `BORROW` sent on.
    borrow_txid: u32,
    /// A `Reticket` waiting for its answer: its `/admin/login` connection (ruling K20).
    pub(crate) reticket: Option<Handle>,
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

/// A job's handles: ours, and the four it gets (stdin, stdout, stderr, connection).
fn job_handles() -> Result<(JobIo, [Handle; 4]), Error> {
    let (stdin, stdin_theirs) = pipe(READ_END)?;
    let (stdout, stdout_theirs) = pipe(WRITE_END).inspect_err(|_| {
        close(&[stdin, stdin_theirs]);
    })?;
    let (stderr, stderr_theirs) = pipe(WRITE_END).inspect_err(|_| {
        close(&[stdin, stdin_theirs, stdout, stdout_theirs]);
    })?;
    let (conn, conn_theirs) = channel_create().inspect_err(|_| {
        close(&[
            stdin,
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
            next_slot: 1,
            stdin: Some(stdin),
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

/// Writes `reply` on `conn`; its handles are closed if the write fails.
fn send(conn: Handle, reply: Reply) {
    let (bytes, handles) = reply;
    if channel_write(conn, &bytes, &handles).is_err() {
        close(&handles);
    }
}

impl Console {
    pub(crate) fn watch(&self, h: Handle, key: u64) -> Result<(), Error> {
        wait_async(h, SIG_READABLE | SIG_PEER_CLOSED, self.port, key)
    }

    /// Reads the session's requests.
    pub fn session_requests(&mut self) {
        let Some(conn) = self.session.conn else {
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
                    if let Some(reply) = self.session_request(msg) {
                        send(conn, reply);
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
                Err(_) => return self.hang_up(),
            }
        }
        if self.watch(conn, KEY_SESSION).is_err() {
            self.hang_up();
        }
    }

    fn session_request(&mut self, msg: &[u8]) -> Option<Reply> {
        let header = Header::decode(msg).ok()?;
        // The holder sends no events.
        if header.txid == 0 {
            return None;
        }
        Some(match header.ordinal {
            term::OPEN_JOB => match OpenJob::decode(msg) {
                Ok(_) => self.open_job(&header),
                Err(s) => status_reply(&header, s),
            },
            term::SET_FOREGROUND => match SetForeground::decode(msg) {
                Ok(f) => match self.jobs.set_front(f.job) {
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
            term::CONNECT_JOB => match ConnectJob::decode(msg) {
                Ok(c) => self.connect_job(&header, c.job),
                Err(s) => status_reply(&header, s),
            },
            _ => status_reply(&header, UNSUPPORTED),
        })
    }

    /// `ConnectJob`: another connection to job `job` (plan 7e Task 3): `NOT_FOUND` for a job
    /// the session lacks, `BUSY` past [`CONNS_PER_JOB`].
    fn connect_job(&mut self, header: &Header, job: u32) -> Reply {
        let Some(io) = self.session.jobs.get_mut(&job) else {
            return status_reply(header, NOT_FOUND);
        };
        if io.conns.len() >= CONNS_PER_JOB {
            return status_reply(header, BUSY);
        }
        // The next slot not in use, from the one after the last given (at most
        // `CONNS_PER_JOB` + 1 steps).
        let mut slot = io.next_slot % CONN_SLOTS;
        while io.conns.contains_key(&slot) {
            slot = (slot + 1) % CONN_SLOTS;
        }
        let (ours, theirs) = match channel_create() {
            Ok(ends) => ends,
            Err(e) => return status_reply(header, from_error(e)),
        };
        if let Err(e) = self.watch(ours, job_key(job, KIND_CONN + slot)) {
            close(&[ours, theirs]);
            return status_reply(header, from_error(e));
        }
        if let Some(io) = self.session.jobs.get_mut(&job) {
            io.conns.insert(slot, ours);
            io.next_slot = (slot + 1) % CONN_SLOTS;
        }
        let mut bytes = vec![0u8; sumi_proto::HEADER_LEN];
        let _ = header.reply(OK).encode(&mut bytes);
        (bytes, vec![theirs])
    }

    /// `OpenJob`: a job, its streams and its connection.
    fn open_job(&mut self, header: &Header) -> Reply {
        let job = match self.jobs.open() {
            Ok(j) => j,
            Err(r) => return status_reply(header, refused(r)),
        };
        let (io, theirs) = match job_handles() {
            Ok(h) => h,
            Err(e) => {
                self.jobs.ended(job);
                return status_reply(header, from_error(e));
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
            return status_reply(header, from_error(e));
        }
        self.session.jobs.insert(job, io);
        // If this reply cannot be written its handles close, and the job ends when its
        // connection's `PEER_CLOSED` is read.
        body_reply(header, |b| JobOpened { job }.encode(b), theirs.to_vec())
    }

    /// A packet of one of the jobs' keys.
    pub fn job_packet(&mut self, key: u64) {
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
                        self.job_request(job, msg)
                    };
                    if let Some(reply) = reply {
                        send(conn, reply);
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

    /// Job `job`'s connection `slot` closed: the job ends with its last one.
    fn conn_ended(&mut self, job: u32, slot: u64) {
        let Some(io) = self.session.jobs.get_mut(&job) else {
            return;
        };
        if let Some(conn) = io.conns.remove(&slot) {
            close(&[conn]);
        }
        if io.conns.is_empty() {
            self.job_ended(job);
        }
    }

    fn job_request(&mut self, job: u32, msg: &[u8]) -> Option<Reply> {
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
                    let modes = to_term(m.modes);
                    let before = self.jobs.job_modes(job);
                    let status = match self.jobs.set_modes(job, modes) {
                        Ok(outs) => {
                            // The line typed so far, handed on (ruling L13).
                            self.apply(outs);
                            // A test image's line: a cooked job's echo turned off or on (a
                            // password prompt, `read -s`; not an editor's raw mode), so a boot
                            // can see it.
                            if self.log_frames
                                && before.is_some_and(|b| {
                                    b.canonical && modes.canonical && b.echo != modes.echo
                                })
                            {
                                let echo = if modes.echo { "on" } else { "off" };
                                self.say(format_args!("job {job} echo {echo}"));
                            }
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
        send(conn, reply);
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
            send(conn, status_reply(&header, UNAVAILABLE));
        }
        let _ = self.jobs.taken_back();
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

    /// Shows `bytes` a job printed, LF as CR LF if its modes say so.
    fn show(&mut self, job: u32, bytes: &[u8]) {
        let map = self
            .jobs
            .job_modes(job)
            .unwrap_or(modes::Modes::COOKED)
            .map_newline;
        if map {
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
                Ok(n) => self.show(job, &buf[..n]),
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

    /// Job `job` ended (its connection's last handle closed): what it printed last is shown,
    /// its handles close, and if it was in front the terminal is restored (invariant D10).
    fn job_ended(&mut self, job: u32) {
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
                        self.show(job, &buf[..n]);
                    }
                    Err(_) => break,
                }
            }
        }
        if let Some(mut io) = self.session.jobs.remove(&job) {
            io.close_all();
        }
        let outs = self.jobs.ended(job);
        self.apply(outs);
    }

    /// Key input (or the terminal's replies) for job `job`.
    pub fn session_input(&mut self, job: u32, target: Target, bytes: &[u8]) {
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
            Ok(_) | Err(Error::ShouldWait) => {}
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
                        self.session_input(job, Target::Stdin, bytes);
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

    /// An `Event` of `kind` on the session connection (dropped if its holder's queue is full).
    pub fn send_session_event(&mut self, kind: u8) {
        let Some(conn) = self.session.conn else {
            return;
        };
        let mut buf = [0u8; 32];
        if let Ok(len) = (Event { kind }).encode(&mut buf) {
            let _ = channel_write(conn, &buf[..len], &[]);
        }
    }

    /// `Resized` to the session and every job.
    pub fn send_resized(&mut self, size: Size) {
        let mut buf = [0u8; 64];
        let Ok(len) = Resized(size).encode(&mut buf) else {
            return;
        };
        let conns = self.session.conn.into_iter().chain(
            self.session
                .jobs
                .values()
                .flat_map(|io| io.conns.values().copied()),
        );
        for conn in conns {
            let _ = channel_write(conn, &buf[..len], &[]);
        }
    }

    /// The session connection closed: the hang-up (spec §12.6). Every job's connection and
    /// streams close, the screen is cleared, and a new session is handed over.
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
        self.jobs.hang_up();
        self.say(format_args!("the session ended; handing over a new one"));
        self.clear_screen();
        self.login();
    }
}
