//! A console handed over to `logind`: its session connection, the dialogue's job and the
//! dialogue ([`logind::dialogue`]) run on it, until a session starts ([`crate::session`]).
//! While `accountd` is in its setup mode (or `logind` does not know yet that it is not), the
//! first administrator's dialogue ([`logind::setup`], KuraFS 6M-3b-2) runs first on the same
//! job and hands the console to the login dialogue when it is over.
//!
//! Everything is a packet on `logind`'s port, under the console's keys (its id times
//! [`KEYS_PER_CONSOLE`] plus a kind): the session connection (the answers to `OPEN_JOB` and
//! `SET_FOREGROUND`, and the console's events), the job's stdin (read one byte at a time, and
//! only while the dialogue asks for a line, so that what is typed after the password stays for
//! the shell), the job connection (`SET_MODES`' answers: a prompt after an echo change is held
//! until the change is answered), the dialogue's timer, and later the shell's end and the
//! session's probe. A packet for a console that is gone is dropped.

use std::borrow::Cow;
use std::collections::{BTreeMap, VecDeque};

use logind::dialogue::{
    Account, Action, Dialogue, Input, Level, Mark, Verdict, ends_if_timer_fails,
};
use logind::setup::{self, Outcome, Setup};
use sumi_abi::{LOG_INFO, LOG_WARN};
use sumi_accounts::Zeroizing;
use sumi_proto::accounts::{CreateFirstAdmin, Setup as SetupMode};
use sumi_proto::accounts::{Verify, VerifyReply};
use sumi_proto::header::{Header, set_txid};
use sumi_proto::screen::{MARK_LOGIN, MARK_NONE, SetMark, SetUser, Ticket};
use sumi_proto::term::{
    EVENT, EVENT_INTERRUPT, Event, JobOpened, Modes, OpenJob, SetForeground, SetModes,
};
use sumi_proto::{OK, Status, from_error};
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Error, Handle, SIG_PEER_CLOSED, SIG_READABLE, SIG_SIGNALED, channel_write, deadline_after,
    stream_read, stream_write, timer_create, timer_set, wait_async,
};

use crate::program::{
    Check, KEYS_PER_CONSOLE, Known, Logind, Read, close, encode, read, status_of,
};
use crate::session::Session;

/// The kinds of a console's port keys.
pub const K_CONN: u64 = 0;
pub const K_STDIN: u64 = 1;
pub const K_JOB: u64 = 2;
pub const K_TIMER: u64 = 3;
pub const K_SHELL: u64 = 4;
pub const K_PROBE: u64 = 5;

/// The longest line kept (a name or a password; the console's own lines are at most 4 KiB):
/// what is typed past it is dropped.
const LINE_MAX: usize = 4096;

/// A request on the session connection not answered yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Call {
    OpenJob,
    Foreground,
}

/// The dialogue's job (from `OPEN_JOB`): the shell's job later.
pub struct Term {
    pub stdin: Handle,
    pub stdout: Handle,
    pub stderr: Handle,
    /// The job connection.
    pub tty: Handle,
    /// The job's number (`JobOpened`), which the shell is told (plan 7e ruling L12).
    pub job: u32,
}

/// A console handed over (one handover: a new one is a new `Console`).
pub struct Console {
    pub id: u64,
    pub n: u8,
    /// Its screen's ticket, as last handed over (`RETICKET` changes it).
    pub ticket: Ticket,
    /// The session connection, until the shell takes it.
    pub conn: Option<Handle>,
    txid: u32,
    calls: BTreeMap<u32, Call>,
    pub term: Option<Term>,
    /// The `txid` of the last request on the job connection.
    job_txid: u32,
    pub dialogue: Dialogue,
    /// The first administrator's dialogue, while it holds the console (KuraFS 6M-3b-2).
    pub setup: Option<Setup>,
    timer: Option<Handle>,
    /// The number of the wait the timer was last set for (its packet carries none).
    wait_id: u64,
    /// The clock time the timer was last set for: a timer packet that comes earlier is one of
    /// an older wait (the timer was set again after it fired), not this wait's.
    wait_deadline: u64,
    /// The line being read.
    line: Zeroizing<Vec<u8>>,
    stdin_watched: bool,
    /// A `SET_MODES` not answered yet (its `txid`), and the writes held until it is.
    modes: Option<u32>,
    held: Vec<Cow<'static, str>>,
    /// The account whose session starts once nothing is pending on the connections.
    pub start: Option<Account>,
    pub session: Option<Session>,
}

/// The modes of the dialogue's job: cooked, with keys as events, echo as asked.
fn modes(echo: bool) -> Modes {
    Modes {
        echo,
        ..Modes::COOKED
    }
}

/// Writes all of `bytes` on the stream `out` that it takes now (a full stream drops the rest:
/// the dialogue's prompts are a few bytes).
pub(crate) fn write_out(out: Handle, mut bytes: &[u8]) {
    while !bytes.is_empty() {
        match stream_write(out, bytes) {
            Ok(n) if n > 0 => bytes = &bytes[n.min(bytes.len())..],
            _ => return,
        }
    }
}

impl Console {
    /// Takes the session connection `conn` of console `n`: watches it and opens the dialogue's
    /// job.
    pub fn new(
        l: &Logind,
        id: u64,
        n: u8,
        ticket: Ticket,
        conn: Handle,
    ) -> Result<Console, String> {
        let mut c = Console {
            id,
            n,
            ticket,
            conn: Some(conn),
            txid: 0,
            calls: BTreeMap::new(),
            term: None,
            job_txid: 0,
            dialogue: Dialogue::new(n)
                .with_password_idle(l.password_idle_ns)
                .with_trial_boot(l.trial_boot),
            // Known to be set up: straight to the login dialogue.
            setup: (l.known != Known::Established)
                .then(|| Setup::new(n).with_password_idle(l.password_idle_ns)),
            timer: None,
            wait_id: 0,
            wait_deadline: 0,
            line: Zeroizing::new(Vec::with_capacity(LINE_MAX)),
            stdin_watched: false,
            modes: None,
            held: Vec::new(),
            start: None,
            session: None,
        };
        let opened = wait_async(conn, SIG_READABLE | SIG_PEER_CLOSED, l.port, c.key(K_CONN))
            .map_err(|e| format!("watch: {e:?}"))
            .and_then(|()| c.call(Call::OpenJob, encode(|b| OpenJob.encode(b))));
        if let Err(why) = opened {
            c.close_all();
            return Err(why);
        }
        Ok(c)
    }

    pub fn key(&self, kind: u64) -> u64 {
        self.id * KEYS_PER_CONSOLE + kind
    }

    /// Sends a request on the session connection.
    fn call(&mut self, call: Call, bytes: Result<Vec<u8>, Status>) -> Result<(), String> {
        let conn = self.conn.ok_or("no session connection")?;
        let mut bytes = bytes.map_err(|s| format!("{call:?}: {}", StatusName(s)))?;
        self.txid += 1;
        set_txid(&mut bytes, self.txid).map_err(|s| format!("txid: {}", StatusName(s)))?;
        channel_write(conn, &bytes, &[]).map_err(|e| format!("{call:?}: {e:?}"))?;
        self.calls.insert(self.txid, call);
        Ok(())
    }

    /// Closes every handle it holds (the session connection too: a hang-up).
    pub fn close_all(&mut self) {
        if let Some(conn) = self.conn.take() {
            close(&[conn]);
        }
        if let Some(t) = self.term.take() {
            close(&[t.stdin, t.stdout, t.stderr, t.tty]);
        }
        if let Some(timer) = self.timer.take() {
            close(&[timer]);
        }
    }

    /// Whether nothing is pending on its connections (the session may take them).
    pub fn quiet(&self) -> bool {
        self.modes.is_none() && self.calls.is_empty()
    }
}

/// What the dialogue is fed (owned, for the queue).
enum Fed {
    Start,
    Line(Zeroizing<Vec<u8>>),
    Interrupt,
    Verified {
        check: u64,
        verdict: Verdict,
    },
    Waited(u64),
    /// The setup state (KuraFS 6M-3b-2), or `None` if it could not be asked.
    State(Option<SetupMode>),
    /// The answer to the setup dialogue's request `check`.
    Answered {
        check: u64,
        outcome: Outcome,
    },
}

impl Console {
    /// Prints `s` on the dialogue's job, or holds it until a `SET_MODES` is answered.
    fn write(&mut self, s: Cow<'static, str>) {
        if self.modes.is_some() {
            self.held.push(s);
        } else if let Some(t) = &self.term {
            write_out(t.stdout, s.as_bytes());
        }
    }
}

impl Logind {
    /// A packet of console `id`'s.
    pub fn console_packet(&mut self, id: u64, kind: u64) {
        if !self.consoles.contains_key(&id) {
            return;
        }
        match kind {
            K_CONN => self.session_message(id),
            K_STDIN => {
                if let Some(c) = self.consoles.get_mut(&id) {
                    c.stdin_watched = false;
                }
                self.run(id, None);
            }
            K_JOB => self.job_message(id),
            K_TIMER => {
                // A packet of an older wait (its timer fired, then was set again) reaches here
                // before the new deadline: it is not this wait's (review m1).
                let due = self
                    .consoles
                    .get(&id)
                    .and_then(|c| (sumi_rt::clock_get() >= c.wait_deadline).then_some(c.wait_id));
                if let Some(wait) = due {
                    self.run(id, Some(Fed::Waited(wait)))
                }
            }
            K_SHELL => self.end(id),
            K_PROBE => self.probe_answered(id),
            _ => {}
        }
    }

    /// What came on console `id`'s session connection.
    fn session_message(&mut self, id: u64) {
        let mut fed = Vec::new();
        loop {
            let Some(c) = self.consoles.get_mut(&id) else {
                return;
            };
            let Some(conn) = c.conn else {
                return;
            };
            let (bytes, handles) = match read(conn, &mut self.buf) {
                Read::Message(bytes, handles) => (bytes, handles),
                Read::Empty => {
                    let key = c.key(K_CONN);
                    if wait_async(conn, SIG_READABLE | SIG_PEER_CLOSED, self.port, key).is_err() {
                        return self.end(id);
                    }
                    break;
                }
                // The console is gone (it restarted, or hung up on a session it will hand over
                // again).
                Read::Closed => return self.end(id),
            };
            let Ok(header) = Header::decode(&bytes) else {
                close(&handles);
                continue;
            };
            if header.txid == 0 {
                close(&handles);
                if header.ordinal == EVENT
                    && Event::decode(&bytes).is_ok_and(|e| e.kind == EVENT_INTERRUPT)
                {
                    fed.push(Fed::Interrupt);
                }
                continue;
            }
            match c.calls.remove(&header.txid) {
                Some(Call::OpenJob) => match JobOpened::decode(&bytes) {
                    Ok(j) if handles.len() == JobOpened::HANDLES => {
                        c.term = Some(Term {
                            stdin: handles[0],
                            stdout: handles[1],
                            stderr: handles[2],
                            tty: handles[3],
                            job: j.job,
                        });
                        let key = c.key(K_JOB);
                        let watched =
                            wait_async(handles[3], SIG_READABLE | SIG_PEER_CLOSED, self.port, key)
                                .map_err(|e| format!("watch: {e:?}"))
                                .and_then(|()| {
                                    c.call(
                                        Call::Foreground,
                                        encode(|b| SetForeground { job: j.job }.encode(b)),
                                    )
                                });
                        if let Err(why) = watched {
                            let n = c.n;
                            self.say(format_args!("console {n}: {why}"));
                            return self.end(id);
                        }
                    }
                    _ => {
                        close(&handles);
                        let n = c.n;
                        let status = StatusName(status_of(&bytes));
                        self.say(format_args!("console {n}: OpenJob answered {status}"));
                        return self.end(id);
                    }
                },
                Some(Call::Foreground) => {
                    close(&handles);
                    let status = status_of(&bytes);
                    if status != OK {
                        let n = c.n;
                        self.say(format_args!(
                            "console {n}: SetForeground answered {}",
                            StatusName(status)
                        ));
                        return self.end(id);
                    }
                    fed.push(Fed::Start);
                }
                None => close(&handles),
            }
        }
        for f in fed {
            self.run(id, Some(f));
        }
        self.try_start(id);
    }

    /// What came on console `id`'s job connection: `SET_MODES`' answers.
    fn job_message(&mut self, id: u64) {
        loop {
            let Some(c) = self.consoles.get_mut(&id) else {
                return;
            };
            let Some(tty) = c.term.as_ref().map(|t| t.tty) else {
                return;
            };
            match read(tty, &mut self.buf) {
                Read::Message(bytes, handles) => {
                    close(&handles);
                    let Ok(header) = Header::decode(&bytes) else {
                        continue;
                    };
                    if header.txid != 0 && c.modes == Some(header.txid) {
                        c.modes = None;
                        if header.status != OK {
                            let n = c.n;
                            let s = StatusName(header.status);
                            self.say(format_args!("console {n}: SetModes answered {s}"));
                        }
                        let c = self.consoles.get_mut(&id).expect("looked up above");
                        if let Some(t) = &c.term {
                            for s in std::mem::take(&mut c.held) {
                                write_out(t.stdout, s.as_bytes());
                            }
                        }
                    }
                }
                Read::Empty => {
                    let key = c.key(K_JOB);
                    if wait_async(tty, SIG_READABLE | SIG_PEER_CLOSED, self.port, key).is_err() {
                        return self.end(id);
                    }
                    break;
                }
                Read::Closed => return self.end(id),
            }
        }
        self.try_start(id);
    }

    /// Feeds console `id`'s dialogue `first` (if any), then the lines it asks for, as long as
    /// there are some, and carries out what it answers.
    fn run(&mut self, id: u64, first: Option<Fed>) {
        let mut queue: VecDeque<Fed> = first.into_iter().collect();
        loop {
            let Some(c) = self.consoles.get_mut(&id) else {
                return;
            };
            let wants_line = match &c.setup {
                Some(s) => s.wants_line(),
                None => c.dialogue.wants_line(),
            };
            let fed = match queue.pop_front() {
                Some(f) => f,
                None if wants_line => match self.read_line(id) {
                    Ok(Some(line)) => Fed::Line(line),
                    Ok(None) => break,
                    // The job's input ended (Ctrl+D on an empty line): hang up.
                    Err(()) => return self.end(id),
                },
                None => break,
            };
            let c = self.consoles.get_mut(&id).expect("looked up above");
            if let Some(setup) = c.setup.as_mut() {
                let actions = match fed {
                    Fed::Start => setup.step(setup::Input::Start),
                    Fed::Line(line) => setup.step(setup::Input::Line(&line)),
                    Fed::Interrupt => {
                        c.line = Zeroizing::new(Vec::with_capacity(LINE_MAX));
                        setup.step(setup::Input::Interrupt)
                    }
                    Fed::Waited(wait) => setup.step(setup::Input::Waited(wait)),
                    Fed::State(state) => setup.step(setup::Input::State(state)),
                    Fed::Answered { check, outcome } => {
                        setup.step(setup::Input::Answered { check, outcome })
                    }
                    // The login dialogue's: none while the setup dialogue runs.
                    Fed::Verified { .. } => Vec::new(),
                };
                for action in actions {
                    if let Some(more) = self.act_setup(id, action) {
                        queue.push_back(more);
                    }
                }
                continue;
            }
            let actions = match fed {
                Fed::Start => c.dialogue.step(Input::Start),
                Fed::Line(line) => c.dialogue.step(Input::Line(&line)),
                Fed::Interrupt => {
                    // A partial line (perhaps part of a password, ended by Ctrl+D) is not the
                    // start of the next name (task 4 review M3).
                    c.line = Zeroizing::new(Vec::with_capacity(LINE_MAX));
                    c.dialogue.step(Input::Interrupt)
                }
                Fed::Verified { check, verdict } => {
                    c.dialogue.step(Input::Verified { check, verdict })
                }
                Fed::Waited(id) => c.dialogue.step(Input::Waited(id)),
                // The setup dialogue's answers after it handed the console on: nothing.
                Fed::State(_) | Fed::Answered { .. } => Vec::new(),
            };
            for action in actions {
                if let Some(more) = self.act(id, action) {
                    queue.push_back(more);
                }
            }
        }
        self.try_start(id);
    }

    /// Reads console `id`'s next line from the job's stdin: `None` (and the stream watched) if
    /// it is not all there yet, `Err` if the input ended.
    fn read_line(&mut self, id: u64) -> Result<Option<Zeroizing<Vec<u8>>>, ()> {
        let port = self.port;
        let c = self.consoles.get_mut(&id).ok_or(())?;
        let stdin = c.term.as_ref().ok_or(())?.stdin;
        loop {
            let mut byte = [0u8; 1];
            match stream_read(stdin, &mut byte) {
                Ok(1) => {
                    if byte[0] == b'\n' {
                        let line = std::mem::replace(
                            &mut c.line,
                            Zeroizing::new(Vec::with_capacity(LINE_MAX)),
                        );
                        return Ok(Some(line));
                    }
                    if c.line.len() < LINE_MAX {
                        c.line.push(byte[0]);
                    }
                }
                Ok(_) | Err(Error::ShouldWait) => {
                    if !c.stdin_watched {
                        let key = c.key(K_STDIN);
                        wait_async(stdin, SIG_READABLE | SIG_PEER_CLOSED, port, key)
                            .map_err(|_| ())?;
                        c.stdin_watched = true;
                    }
                    return Ok(None);
                }
                Err(_) => return Err(()),
            }
        }
    }

    /// Carries out one of console `id`'s dialogue's actions: what to feed it next, if anything.
    fn act(&mut self, id: u64, action: Action) -> Option<Fed> {
        let port = self.port;
        let c = self.consoles.get_mut(&id)?;
        match action {
            Action::Mark(mark) => {
                let mark = match mark {
                    Mark::Login => MARK_LOGIN,
                    Mark::None => MARK_NONE,
                };
                let ticket = c.ticket;
                self.marks(encode(|b| SetMark { ticket, mark }.encode(b)));
            }
            Action::NoUser => {
                let ticket = c.ticket;
                self.marks(encode(|b| SetUser { ticket, name: "" }.encode(b)));
            }
            Action::Echo(on) => {
                let tty = c.term.as_ref()?.tty;
                c.job_txid = c.job_txid.wrapping_add(1).max(1);
                let txid = c.job_txid;
                let sent = encode(|b| SetModes { modes: modes(on) }.encode(b))
                    .map_err(|s| format!("{}", StatusName(s)))
                    .and_then(|mut bytes| {
                        set_txid(&mut bytes, txid).map_err(|s| format!("{}", StatusName(s)))?;
                        channel_write(tty, &bytes, &[]).map_err(|e| format!("{e:?}"))
                    });
                match sent {
                    Ok(()) => c.modes = Some(txid),
                    Err(why) => {
                        let n = c.n;
                        self.say(format_args!("console {n}: SetModes: {why}"));
                    }
                }
            }
            Action::Write(s) => c.write(Cow::Borrowed(s)),
            Action::Verify {
                check,
                name,
                password,
            } => {
                let mut buf = Zeroizing::new(vec![0u8; 4096]);
                let encoded = Verify {
                    name: &name,
                    password: &password.0,
                }
                .encode(&mut buf);
                let check = Check { id, check, name };
                // A name or password too long for the request is simply wrong.
                let refused = match encoded {
                    Err(_) => Verdict::Denied { known: false },
                    Ok(len) => match self.verify(&mut buf[..len]) {
                        Ok(txid) => {
                            self.checks.insert(txid, check);
                            return None;
                        }
                        Err(why) => Verdict::Failed { why, known: false },
                    },
                };
                // Given now (queued) if the name cannot be looked up.
                let (check, verdict) = self.look_up(check, refused)?;
                return Some(Fed::Verified {
                    check: check.check,
                    verdict,
                });
            }
            Action::Wait { id: wait, ns, kind } => {
                c.wait_id = wait;
                let timer = match c.timer {
                    Some(t) => t,
                    None => match timer_create() {
                        Ok(t) => {
                            c.timer = Some(t);
                            t
                        }
                        Err(e) => {
                            let n = c.n;
                            self.say(format_args!("console {n}: timer: {e:?}"));
                            return ends_if_timer_fails(&Action::Wait { id: wait, ns, kind })
                                .then_some(Fed::Waited(wait));
                        }
                    },
                };
                let key = c.key(K_TIMER);
                let deadline = deadline_after(ns);
                c.wait_deadline = deadline;
                let armed = timer_set(timer, deadline)
                    .and_then(|()| wait_async(timer, SIG_SIGNALED, port, key));
                if let Err(e) = armed {
                    let n = c.n;
                    self.say(format_args!("console {n}: timer: {e:?}"));
                    // No timer: the delay is skipped, the idle wait never fires (m2).
                    return ends_if_timer_fails(&Action::Wait { id: wait, ns, kind })
                        .then_some(Fed::Waited(wait));
                }
            }
            Action::Flush => {
                c.line = Zeroizing::new(Vec::with_capacity(LINE_MAX));
                if let Some(t) = &c.term {
                    let mut scratch = Zeroizing::new([0u8; 256]);
                    while matches!(stream_read(t.stdin, &mut scratch[..]), Ok(n) if n > 0) {}
                }
            }
            Action::Log(level, line) => {
                let level = match level {
                    Level::Info => LOG_INFO,
                    Level::Warn => LOG_WARN,
                };
                self.log_at(level, format_args!("{line}"));
            }
            Action::Start(account) => c.start = Some(account),
        }
        None
    }

    /// Carries out one of console `id`'s setup dialogue's actions (KuraFS 6M-3b-2): what to
    /// feed it next, if anything. What it shares with the login dialogue is carried out as
    /// that dialogue's.
    fn act_setup(&mut self, id: u64, action: setup::Action) -> Option<Fed> {
        let shared = match action {
            setup::Action::Mark(m) => Action::Mark(m),
            setup::Action::NoUser => Action::NoUser,
            setup::Action::Echo(on) => Action::Echo(on),
            setup::Action::Wait { id: wait, ns, kind } => Action::Wait { id: wait, ns, kind },
            setup::Action::Flush => Action::Flush,
            setup::Action::Log(level, line) => Action::Log(level, line),
            setup::Action::Write(s) => {
                self.consoles.get_mut(&id)?.write(Cow::Owned(s));
                return None;
            }
            setup::Action::Ask => {
                return (!self.ask_setup(id)).then_some(Fed::State(None));
            }
            setup::Action::Create {
                check,
                name,
                full_name,
                password,
            } => {
                let request = CreateFirstAdmin {
                    name: &name,
                    full_name: &full_name,
                    password: &password.0,
                };
                return match self.create_admin(id, check, request) {
                    Ok(()) => None,
                    Err(why) => Some(Fed::Answered {
                        check,
                        outcome: Outcome::Failed(why),
                    }),
                };
            }
            setup::Action::Login => {
                self.consoles.get_mut(&id)?.setup = None;
                self.learned(SetupMode::Established);
                return Some(Fed::Start);
            }
        };
        self.act(id, shared)
    }

    /// The setup state asked for console `id` (0: `logind`'s own) came, or could not be had.
    pub fn setup_state(&mut self, id: u64, state: Option<SetupMode>) {
        if let Some(state) = state {
            self.learned(state);
        }
        if id != 0 {
            self.run(id, Some(Fed::State(state)));
        }
    }

    /// The installation has its administrator: every console still in the setup dialogue is
    /// told (one asking the state, asking a question or waiting goes to the login dialogue;
    /// one creating, or not begun, is not changed by it). Called once, when `logind` first
    /// learns it (`learned`). The console whose own answer taught it is among them: an
    /// `Established` answer reaches `learned` before [`Logind::setup_state`] routes it, so the
    /// console is handed on here and the routed answer then finds it in the login dialogue
    /// (which ignores it); a `Created` or `EXISTS` answer finds its console creating, which
    /// this leaves alone, and its own answer hands it on. A console handed on by its own
    /// `Login` action has left the dialogue before `learned` runs. So this never comes back
    /// here: the second `learned` finds the state already `Established`.
    pub fn setup_established_everywhere(&mut self) {
        let ids: Vec<u64> = self
            .consoles
            .iter()
            .filter(|(_, c)| c.setup.is_some())
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            self.run(id, Some(Fed::State(Some(SetupMode::Established))));
        }
    }

    /// Console `id`'s request `check` came to `outcome`.
    pub fn created(&mut self, id: u64, check: u64, outcome: Outcome) {
        if matches!(outcome, Outcome::Created | Outcome::Exists) {
            self.learned(SetupMode::Established);
        }
        self.run(id, Some(Fed::Answered { check, outcome }));
    }

    /// `accountd` answered the check `check` (or could not): a refusal waits for the lookup of
    /// its name (ruling T4-I1).
    pub fn check_answered(&mut self, check: Check, reply: Result<Vec<u8>, String>) {
        let verdict = match reply {
            // Accepted only with the status `OK` and a reply that decodes (task 4 review M4:
            // the body alone does not say the header's status).
            Ok(reply) => match VerifyReply::decode(&reply)
                .ok()
                .filter(|_| status_of(&reply) == OK)
            {
                Some(v) => {
                    let sessions = self.per_user.get(&v.user.uid).copied().unwrap_or(0);
                    Verdict::Accepted {
                        account: Account {
                            name: v.user.name.to_string(),
                            uid: v.user.uid,
                            gid: v.user.gid,
                            groups: v.groups,
                            home: v.user.home.to_string(),
                            shell: v.user.shell.to_string(),
                        },
                        sessions,
                    }
                }
                None => match status_of(&reply) {
                    s if s == from_error(Error::AccessDenied) => Verdict::Denied { known: false },
                    s => Verdict::Failed {
                        why: format!("{}", StatusName(s)),
                        known: false,
                    },
                },
            },
            Err(why) => Verdict::Failed { why, known: false },
        };
        if check.id == 0 {
            return self.desktop_verified(check, verdict);
        }
        match verdict {
            Verdict::Accepted { .. } => self.verdict(check, verdict),
            refused => {
                if let Some((check, verdict)) = self.look_up(check, refused) {
                    self.verdict(check, verdict);
                }
            }
        }
    }

    /// Gives check `check`'s dialogue its verdict.
    pub fn verdict(&mut self, check: Check, verdict: Verdict) {
        self.run(
            check.id,
            Some(Fed::Verified {
                check: check.check,
                verdict,
            }),
        );
    }

    /// Starts console `id`'s session once its dialogue accepted someone and nothing is pending
    /// on the connections the shell takes.
    fn try_start(&mut self, id: u64) {
        let ready = self
            .consoles
            .get(&id)
            .is_some_and(|c| c.start.is_some() && c.quiet());
        if ready {
            self.start_session(id);
        }
    }

    /// Ends console `id`: its session if it has one (the session's job killed), and every
    /// handle of it closed (a hang-up: the console asks for a new session).
    pub fn end(&mut self, id: u64) {
        let Some(mut c) = self.consoles.remove(&id) else {
            return;
        };
        c.close_all();
        if let Some(s) = c.session.take() {
            self.session_ended(&c, s);
        }
    }

    /// Console `id`'s screen has the ticket `new` (ruling K20): its mark, and its session's
    /// user, are set again.
    pub fn marks_again(&mut self, id: u64, new: Ticket) {
        let Some(c) = self.consoles.get_mut(&id) else {
            return;
        };
        c.ticket = new;
        let holds = c.dialogue.holds_input() || c.setup.as_ref().is_some_and(Setup::holds_input);
        let user = c.session.as_ref().map(|s| s.name.clone());
        if holds {
            self.marks(encode(|b| {
                SetMark {
                    ticket: new,
                    mark: MARK_LOGIN,
                }
                .encode(b)
            }));
        }
        if let Some(name) = user {
            self.marks(encode(|b| {
                SetMark {
                    ticket: new,
                    mark: MARK_NONE,
                }
                .encode(b)
            }));
            self.marks(encode(|b| {
                SetUser {
                    ticket: new,
                    name: &name,
                }
                .encode(b)
            }));
        }
    }
}
