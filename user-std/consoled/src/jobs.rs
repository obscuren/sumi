//! The console's jobs and sessions (spec §12.2, §12.5; phase 7.5b spec §5.4, §5.5): which job
//! is in front, each one's modes, and where key input goes.
//!
//! **Sessions.** The console's own session is session 0: its holder (the login shell) opens
//! jobs and puts one of them, or none, in front. A program may open a **sub-session** on its
//! job ([`Jobs::open_subsession`]: a shell inside a shell), which opens jobs and puts one in
//! front the same way, so the sessions form a tree, each sub-session hanging off one job. All
//! jobs are the console's: one numbering, at most [`MAX_JOBS`]. Invariant D13:
//! - a job has at most one sub-session, and a sub-session is at most
//!   [`SUBSESSION_DEPTH_MAX`] below session 0;
//! - a session reaches only the jobs it opened itself ([`Jobs::owns`], [`Jobs::set_front_in`]):
//!   not the job it hangs off, not another session's, not a nested one's;
//! - a sub-session opens a job only while [`SESSION_0_ROOM`] jobs stay free;
//! - it ends when its connection closes ([`Jobs::session_ended`]) or the job it hangs off
//!   ends ([`Jobs::ended`]): its jobs end as in a hang-up ([`Out::CloseJob`]), and so does
//!   every sub-session below them ([`Out::CloseSession`]).
//!
//! **The effective front** ([`Jobs::effective_front`]) is the one job the keys are for:
//! session 0's front job, then, while that job has a sub-session that holds the front, that
//! sub-session's front job, and so on down. A sub-session holds the front from the first time
//! it puts a job in front until it ends (ruling A8): while it has nothing in front, nothing is
//! effective (the keys wait, as they do with nothing in front in session 0), and when it ends
//! the job it hung off is effective again. Before that first time, that job stays effective.
//!
//! A key's bytes go through the line discipline (`sumi_term::discipline`) with the modes of
//! the effective front (cooked when there is none), and what comes out is routed here
//! (invariant D9):
//! - `Echo` to the terminal;
//! - `Deliver` **only to the effective front**: to its `OpenInput` stream if it has one open,
//!   else to its stdin; with none, into the type-ahead (at most [`TYPEAHEAD_MAX`] bytes, the
//!   rest dropped), which the next effective front gets first;
//! - `EndOfInput` (Ctrl+D on an empty line) closes the effective front's stdin and makes the
//!   job a new one ([`Out::NewStdin`]; phase 7.6 spec §5.5.1), which its next program takes
//!   (`TakeInput`, [`Jobs::taken`]): Ctrl+D ends one program's input, not the command line's.
//!   Each Ctrl+D ends the stream input is going into, so new streams not yet taken queue in
//!   order, at most [`PENDING_MAX`] a job (ruling 76-T5a-eof), and `TakeInput` hands them out
//!   oldest first; past that, or if none can be made, the stdin stays closed
//!   ([`Out::NoNewStdin`], [`Jobs::new_stdin_failed`]);
//! - `Event` (keys as events) to the holder of the session that owns the effective front
//!   ([`Jobs::event_session`]): the innermost session on the way down, so Ctrl+C in a shell
//!   inside a shell is the inner shell's. Ctrl+C, Ctrl+\ and Ctrl+Z also flush, as Unix's
//!   tty does without `NOFLSH` (ruling 76-T5a-flush): the type-ahead is dropped, and so are
//!   the effective front's records, so nothing typed before them comes back at its end.
//!
//! **Type-ahead survives a command's end** (phase 7.6 spec §5.5.2). The program records what
//! it wrote into each job's stdin ([`Jobs::delivered`]: its length, and whether it was typed
//! unseen or delivered raw), and when the job ends it reads what no program took out of the
//! stream and hands it back ([`Jobs::leftover`]): the unseen and raw parts are dropped (D9's
//! rule; ruling 76-C8 m4), and the cooked lines go in front of the type-ahead for the next job
//! in front. Only a job that holds the keys when it ends gives anything back: a job that ends
//! out of front gives back nothing (ruling 76-T5a-flush), so its leftover never reaches a
//! program it was not typed for.
//!
//! A background job's reads just wait: nothing is written to it. Mode changes and
//! `OpenInput` from a job that is not the effective front are refused (`UNAVAILABLE`, spec
//! §12.2). When the effective front ends, however it ends, the terminal is restored
//! ([`Out::Restore`]: invariant D10); the line being typed stays for the next job in front
//! unless any of it was typed with echo off ([`Jobs::ended`]). Such a line is dropped too when
//! the front moves ([`Jobs::set_front`]): a line typed unseen reaches no other job (ruling
//! T3c-I1), and when its job turns echo back on ([`Jobs::set_modes`]): nor another program of
//! that job.
//!
//! **Modes belong to the connection that set them** (phase 7.5b spec §5.4). A job's programs
//! each hold a connection to it ([`Jobs::connect`], at most [`CONNS_PER_JOB`]). The job keeps
//! a stack of the connections that changed its modes, each with the modes it found; when one
//! closes ([`Jobs::conn_closed`]) the modes go back to what it found, so a program killed
//! with echo off or raw leaves the next program of its line the modes from before it.
//!
//! Borrowing the whole screen (spec §9.2, §9.5, §12.5): only the effective front may ask
//! ([`Jobs::borrow`]); once `dispd` has given it ([`Jobs::borrowed`], only if still in front)
//! the job holds it until it ends ([`Out::EndBorrow`], before the terminal is restored), is no
//! longer the effective front ([`Out::EndBorrow`] from whatever moved the front), the session
//! hangs up, or the user takes it back with Ctrl+Alt+Backspace ([`Jobs::taken_back`]: its
//! session gets an interrupt). A job the screen was taken back from never borrows again
//! ([`Refused::TakenBack`]).
//!
//! No system calls: the program carries out the [`Out`]s.

use std::collections::{BTreeMap, VecDeque};

use sumi_term::discipline::{Discipline, DisciplineOut, KeyInput, LINE_MAX, SessionEvent, wipe};
use sumi_term::modes::Modes;

/// The most jobs a console has open at once, in all its sessions together. The console pays
/// for each in kernel memory ([`JOB_KERNEL_BYTES`]), and its `kernel_bytes` cap in the
/// services' configuration holds this many (`tests/fits.rs`): the count is what refuses a
/// job, never the memory (invariant D13).
pub const MAX_JOBS: usize = 16;

/// The kernel memory a job costs its console, which makes the job's handles and so is the
/// one charged for them: four streams (stdin, the new one Ctrl+D makes, stdout, stderr:
/// phase 7.6 spec §5.5.1), each two rings of [`sumi_abi::STREAM_CAPACITY`] bytes, and 14
/// pages for the small objects of the streams and of its [`CONNS_PER_JOB`] connections with
/// their watches, which the kernel charges by the page. Measured on a boot (phase 7.6 Task
/// 5a, 16 jobs each with a pending stdin, a kept read end and 64 connections): 9 293 824
/// bytes for the 16, 569 344 to 643 072 a job, 580 864 on average; this is that average
/// rounded up to a page, and 16 of it hold the 16 measured.
pub const JOB_KERNEL_BYTES: u64 = 4 * 2 * sumi_abi::STREAM_CAPACITY as u64 + 14 * 4096;

/// The kernel memory a console holds with no job open: its connections to the display and
/// to the log, its port and timers, its threads. Measured on a boot (phase 7.6 Task 5a):
/// 102 592 bytes, the same on each of the five consoles (94 400 at phase 7.5's close).
pub const BASE_KERNEL_BYTES: u64 = 102_592;

/// The most new stdins a job has waiting for a `TakeInput`, one for each Ctrl+D typed ahead
/// of the programs that read them (ruling 76-T5a-eof). Past it a Ctrl+D closes the stdin and
/// makes none, as before 7.6. The consoles' caps hold one waiting a job ([`JOB_KERNEL_BYTES`]);
/// the others are made from the cap's room, or not at all (`NoMemory`, the same).
pub const PENDING_MAX: usize = 4;

/// The kernel memory a console with [`MAX_JOBS`] jobs holds: what its `kernel_bytes` cap
/// must be at least.
pub const FULL_KERNEL_BYTES: u64 = BASE_KERNEL_BYTES + MAX_JOBS as u64 * JOB_KERNEL_BYTES;

/// How far below the console's own session a sub-session may be.
pub const SUBSESSION_DEPTH_MAX: usize = 4;

/// The jobs a sub-session must leave free when it opens one (ruling A7): room for session 0,
/// so no program can stop the login shell from starting anything.
pub const SESSION_0_ROOM: usize = 8;

/// The most connections a job has open at once (`ConnectJob` and `ConnectAgain` past it:
/// `BUSY`): one for each program of a pipeline on the terminal (phase 7.6 spec §5.5.5, ruling
/// 76-D32), so a pipeline of more than 15 stages has a terminal for each.
pub const CONNS_PER_JOB: usize = 64;

/// The connection slots a job's connections are numbered in: a closed connection's slot is
/// given again only after all the others, so a packet still on its way for it finds nothing.
pub const CONN_SLOTS: u64 = 254;

/// The most bytes of type-ahead kept while no job is in front: one whole line at the
/// discipline's cap, its newline included (`LINE_MAX` + 1), so a full line is never cut.
pub const TYPEAHEAD_MAX: usize = LINE_MAX + 1;

/// The most records of deliveries a job keeps ([`Jobs::delivered`]; deliveries alike are one
/// record): what is left in its stdin when it ends is matched against them from the newest
/// back, and anything older than the oldest kept is dropped.
pub const RECORDS_MAX: usize = 128;

/// The bell, rung once when what comes back does not all fit the type-ahead.
const BELL: u8 = 0x07;

/// Where a job's key input goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// The job's stdin stream.
    Stdin,
    /// The stream its `OpenInput` gave.
    OpenInput,
}

/// What the program does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Out {
    /// Show these bytes on the terminal.
    Echo(Vec<u8>),
    /// Write these bytes to `job`'s input; for its stdin, record what was written
    /// ([`Jobs::delivered`]) with these marks: typed with echo off (`unseen`), delivered while
    /// line input was off or not typed at all (`raw`: the terminal's replies).
    Input {
        job: u32,
        target: Target,
        bytes: Vec<u8>,
        unseen: bool,
        raw: bool,
    },
    /// Close `job`'s stdin write end (it reads end of input).
    CloseStdin { job: u32 },
    /// Make `job` a new stdin stream (after its [`Out::CloseStdin`], Ctrl+D): key input goes
    /// there, and it joins the end of the job's queue of streams not yet taken, which
    /// `TakeInput` hands out oldest first (ruling 76-T5a-eof). If none can be made:
    /// [`Jobs::new_stdin_failed`].
    NewStdin { job: u32 },
    /// Ctrl+D with [`PENDING_MAX`] new stdins of `job`'s waiting: none is made, the stdin
    /// stays closed (after its [`Out::CloseStdin`]) as before 7.6; the program says so once.
    NoNewStdin { job: u32 },
    /// Send this event on `session`'s connection (0: the console's own session).
    Event { session: u32, event: SessionEvent },
    /// The effective front ended: restore the terminal (`Terminal::reset`; the modes in force
    /// are those of what is in front now, cooked if nothing is).
    Restore { job: u32 },
    /// The borrow is over, its job ended or left the front: tell `dispd` (`TAKE_BACK`).
    EndBorrow,
    /// `job` ended with its session (a sub-session's hang-up): show what it printed last (LF
    /// as CR LF if `map_newline`, as its modes had it) and close its streams and connections.
    CloseJob { job: u32, map_newline: bool },
    /// Sub-session `session` ended: close its connection.
    CloseSession { session: u32 },
}

/// Why a request is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The job is not the effective front.
    NotInFront,
    /// No such job, or none the asking session opened; no such session; no such connection.
    NoSuchJob,
    /// The console has [`MAX_JOBS`] jobs.
    Full,
    /// A limit of the console's: the job has [`CONNS_PER_JOB`] connections, or a sub-session
    /// already; the sub-session would be past [`SUBSESSION_DEPTH_MAX`], or its job would
    /// leave fewer than [`SESSION_0_ROOM`] free.
    Busy,
    /// The user took the screen back from this job (Ctrl+Alt+Backspace): it never borrows
    /// again (spec §9.5: the take-back is for good).
    TakenBack,
}

/// One job.
#[derive(Clone, Debug)]
struct Job {
    /// The session that opened it (0: the console's own).
    session: u32,
    modes: Modes,
    stdin_open: bool,
    input_open: bool,
    /// The user took the screen back from it: no more borrows (spec §9.5).
    taken_back: bool,
    /// The slots of its open connections (at most [`CONNS_PER_JOB`]).
    conns: Vec<u64>,
    /// The slot the next connection gets (or the next free one after it).
    next_slot: u64,
    /// The connections that changed its modes, oldest first, each with the modes before its
    /// first change (at most one entry a connection).
    setters: Vec<(u64, Modes)>,
    /// New stdins made at Ctrl+D and waiting for a `TakeInput`, at most [`PENDING_MAX`]
    /// (ruling 76-T5a-eof).
    pending: usize,
    /// What was written into its current stdin, oldest first (at most [`RECORDS_MAX`], and
    /// [`sumi_abi::STREAM_CAPACITY`] bytes in all: no more can be unread).
    delivered: VecDeque<Delivery>,
}

/// What the program wrote into a job's stdin at once, or several such writes alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Delivery {
    len: usize,
    /// Typed with echo off (a password): never handed back.
    unseen: bool,
    /// Delivered with line input off, or not typed (the terminal's replies): never handed back.
    raw: bool,
}

/// One sub-session.
#[derive(Clone, Copy, Debug)]
struct Sub {
    /// The job it hangs off.
    parent: u32,
    /// Its front job.
    front: Option<u32>,
    /// It has put a job in front: from then on it holds the front for the job it hangs off,
    /// with or without a front job of its own (ruling A8).
    holds_front: bool,
}

/// The console's jobs and sessions, and the discipline's state.
#[derive(Debug, Default)]
pub struct Jobs {
    jobs: BTreeMap<u32, Job>,
    last: u32,
    /// Session 0's front job.
    front: Option<u32>,
    /// The sub-sessions, by number (never 0).
    subs: BTreeMap<u32, Sub>,
    last_sub: u32,
    discipline: Discipline,
    typeahead: Vec<u8>,
    /// The job that borrowed the screen: always the effective front.
    borrower: Option<u32>,
}

/// `bytes` with each LF shown as CR LF (a job's output with `map_newline`).
pub fn map_newlines(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + bytes.len() / 8);
    for &b in bytes {
        if b == b'\n' {
            out.push(b'\r');
        }
        out.push(b);
    }
    out
}

/// The number after `last` that is not 0 and not `taken` (as many steps as there are numbers
/// taken, plus two).
fn next_number(last: u32, taken: impl Fn(u32) -> bool) -> u32 {
    let mut id = last;
    loop {
        id = id.wrapping_add(1);
        if id != 0 && !taken(id) {
            return id;
        }
    }
}

impl Jobs {
    pub fn new() -> Jobs {
        Jobs::default()
    }

    /// Opens a job of session 0: [`Jobs::open_in`].
    pub fn open(&mut self) -> Result<u32, Refused> {
        self.open_in(0)
    }

    /// Opens a job of `session` (cooked, stdin open, no `OpenInput`, one connection in slot
    /// 0): its number, never 0, and no other job's on this console. A sub-session's job is
    /// `Busy` unless [`SESSION_0_ROOM`] jobs stay free after it (ruling A7).
    pub fn open_in(&mut self, session: u32) -> Result<u32, Refused> {
        if session != 0 {
            if !self.subs.contains_key(&session) {
                return Err(Refused::NoSuchJob);
            }
            if self.jobs.len() + SESSION_0_ROOM >= MAX_JOBS {
                return Err(Refused::Busy);
            }
        }
        if self.jobs.len() >= MAX_JOBS {
            return Err(Refused::Full);
        }
        let id = next_number(self.last, |id| self.jobs.contains_key(&id));
        self.last = id;
        self.jobs.insert(
            id,
            Job {
                session,
                modes: Modes::COOKED,
                stdin_open: true,
                input_open: false,
                taken_back: false,
                conns: vec![0],
                next_slot: 1,
                setters: Vec::new(),
                pending: 0,
                delivered: VecDeque::new(),
            },
        );
        Ok(id)
    }

    /// Opens a sub-session of `job` (phase 7.5b spec §5.5): its number, never 0. `Busy` if the
    /// job has one already, or it would be more than [`SUBSESSION_DEPTH_MAX`] below session 0
    /// (invariant D13). It changes nothing in front until it puts a job of its own there.
    pub fn open_subsession(&mut self, job: u32) -> Result<u32, Refused> {
        let session = self.session_of(job).ok_or(Refused::NoSuchJob)?;
        if self.sub_of(job).is_some() || self.depth(session) >= SUBSESSION_DEPTH_MAX {
            return Err(Refused::Busy);
        }
        let id = next_number(self.last_sub, |id| self.subs.contains_key(&id));
        self.last_sub = id;
        self.subs.insert(
            id,
            Sub {
                parent: job,
                front: None,
                holds_front: false,
            },
        );
        Ok(id)
    }

    /// The sub-session hanging off `job`.
    fn sub_of(&self, job: u32) -> Option<u32> {
        // At most `MAX_JOBS` sub-sessions (one a job): a short walk.
        self.subs
            .iter()
            .find(|(_, sub)| sub.parent == job)
            .map(|(&id, _)| id)
    }

    /// How far below session 0 `session` is (0 for session 0, and for one that is gone).
    fn depth(&self, mut session: u32) -> usize {
        let mut depth = 0;
        // A sub-session is opened only below the cap: at most that many steps up.
        while depth < SUBSESSION_DEPTH_MAX
            && let Some(sub) = self.subs.get(&session)
            && let Some(parent) = self.jobs.get(&sub.parent)
        {
            depth += 1;
            session = parent.session;
        }
        depth
    }

    /// From session 0's front job down through the sub-sessions that hold the front: the
    /// innermost session, and its front job.
    fn innermost(&self) -> (u32, Option<u32>) {
        let (mut session, mut front) = (0, self.front);
        // At most `SUBSESSION_DEPTH_MAX` levels down.
        for _ in 0..SUBSESSION_DEPTH_MAX {
            let Some((id, sub)) = front
                .and_then(|job| self.sub_of(job))
                .and_then(|id| Some((id, self.subs.get(&id)?)))
                .filter(|(_, sub)| sub.holds_front)
            else {
                break;
            };
            (session, front) = (id, sub.front);
        }
        (session, front)
    }

    /// The effective front: the one job the keys are for (see the module's text). None while
    /// session 0, or a sub-session holding the front, has nothing in front.
    pub fn effective_front(&self) -> Option<u32> {
        self.innermost().1
    }

    /// The session whose holder gets Ctrl+C, Ctrl+Z and Ctrl+\ as events: the one that owns
    /// the effective front, or that holds the front with nothing in it (0: the console's own).
    pub fn event_session(&self) -> u32 {
        self.innermost().0
    }

    /// Session 0's front job.
    pub fn front(&self) -> Option<u32> {
        self.front
    }

    /// `session`'s front job.
    pub fn front_of(&self, session: u32) -> Option<u32> {
        match session {
            0 => self.front,
            s => self.subs.get(&s).and_then(|sub| sub.front),
        }
    }

    /// The jobs there are, of every session.
    pub fn ids(&self) -> Vec<u32> {
        self.jobs.keys().copied().collect()
    }

    /// The sub-sessions there are.
    pub fn sessions(&self) -> Vec<u32> {
        self.subs.keys().copied().collect()
    }

    /// The session that opened `job`.
    pub fn session_of(&self, job: u32) -> Option<u32> {
        self.jobs.get(&job).map(|j| j.session)
    }

    /// Whether `job` is one `session` opened itself: the only jobs a session's requests reach
    /// (`ConnectJob`, `SetForeground`; ruling A7, invariant D13). Not the job a sub-session
    /// hangs off, not another session's, not a nested sub-session's.
    pub fn owns(&self, session: u32, job: u32) -> bool {
        self.session_of(job) == Some(session)
    }

    /// The modes in force: the effective front's, cooked when there is none.
    pub fn modes(&self) -> Modes {
        self.effective_front()
            .and_then(|f| self.job_modes(f))
            .unwrap_or(Modes::COOKED)
    }

    /// `job`'s modes.
    pub fn job_modes(&self, job: u32) -> Option<Modes> {
        self.jobs.get(&job).map(|j| j.modes)
    }

    /// The type-ahead waiting for the next effective front.
    pub fn typeahead(&self) -> &[u8] {
        &self.typeahead
    }

    /// Puts `job` of session 0 in front (0: none): [`Jobs::set_front_in`].
    pub fn set_front(&mut self, job: u32) -> Result<Vec<Out>, Refused> {
        self.set_front_in(0, job)
    }

    /// Puts `job` in front in `session` (0: none). Only a job `session` opened itself
    /// ([`Jobs::owns`]); any other is `NoSuchJob`. A sub-session's first job in front takes
    /// the front over from the job it hangs off, and it holds it from then on (ruling A8).
    ///
    /// If that moves the effective front: the type-ahead goes to the new one, and a borrow of
    /// the job that left ends. The line being typed stays (one terminal, one line being typed,
    /// as Unix's one input queue; plan 7e Task 3): a cooked front job goes on editing it, a
    /// raw one gets it as input after the type-ahead (as on a switch to raw, ruling L13), and
    /// with nothing in front it waits; a line any of which was typed with echo off is dropped
    /// instead (ruling T3c-I1).
    pub fn set_front_in(&mut self, session: u32, job: u32) -> Result<Vec<Out>, Refused> {
        let front = match job {
            0 => None,
            j if self.owns(session, j) => Some(j),
            _ => return Err(Refused::NoSuchJob),
        };
        let before = self.effective_front();
        if session == 0 {
            self.front = front;
        } else {
            let sub = self.subs.get_mut(&session).ok_or(Refused::NoSuchJob)?;
            sub.front = front;
            sub.holds_front |= front.is_some();
        }
        let mut outs = Vec::new();
        self.front_moved(before, &mut outs);
        Ok(outs)
    }

    /// The effective front was `before`. If it is another now (or none, or was none): a line
    /// typed unseen is dropped, a borrow of a job no longer in front ends, the terminal is
    /// restored if `before` ended (D10), the type-ahead goes to the new front, and a raw one
    /// gets the line typed so far.
    fn front_moved(&mut self, before: Option<u32>, outs: &mut Vec<Out>) {
        let front = self.effective_front();
        if front == before {
            return;
        }
        // A line typed unseen (a password) is the job's it was typed for alone (ruling
        // T3c-I1): it is dropped, never handed on.
        if self.discipline.unseen() {
            self.discipline.clear();
        }
        // A borrow is the front job's only (spec §12.2, D9): it ends when its job leaves.
        if self.borrower.is_some_and(|b| front != Some(b)) {
            self.borrower = None;
            outs.push(Out::EndBorrow);
        }
        if let Some(job) = before.filter(|b| !self.jobs.contains_key(b)) {
            outs.push(Out::Restore { job });
        }
        let raw = !self.modes().canonical;
        if front.is_some() && !self.typeahead.is_empty() {
            let bytes = std::mem::take(&mut self.typeahead);
            outs.extend(self.deliver(bytes, false, raw));
        }
        if raw {
            let typed = self.discipline.line().to_vec();
            self.discipline.clear();
            outs.extend(self.deliver(typed, false, true));
        }
    }

    /// The job `job` if it is the effective front.
    fn in_front(&mut self, job: u32) -> Result<&mut Job, Refused> {
        if !self.jobs.contains_key(&job) {
            return Err(Refused::NoSuchJob);
        }
        if self.effective_front() != Some(job) {
            return Err(Refused::NotInFront);
        }
        self.jobs.get_mut(&job).ok_or(Refused::NoSuchJob)
    }

    /// Another connection to `job` for session `session` (`ConnectJob`): as
    /// [`Jobs::connect`], but only to a job that session opened itself ([`Jobs::owns`]; ruling
    /// A7, invariant D13: a job in front may be reading a password). Any other job is
    /// `NoSuchJob`, as one there is not.
    pub fn connect_in(&mut self, session: u32, job: u32) -> Result<u64, Refused> {
        if !self.owns(session, job) {
            return Err(Refused::NoSuchJob);
        }
        self.connect(job)
    }

    /// Another connection to `job`, asked on one of its own (`ConnectAgain`; a session asks
    /// through [`Jobs::connect_in`]): its slot, one no open connection of the job has. `Busy`
    /// past [`CONNS_PER_JOB`]. The first connection (slot 0) is the one the job was opened
    /// with.
    pub fn connect(&mut self, job: u32) -> Result<u64, Refused> {
        let j = self.jobs.get_mut(&job).ok_or(Refused::NoSuchJob)?;
        if j.conns.len() >= CONNS_PER_JOB {
            return Err(Refused::Busy);
        }
        // The next slot not in use, from the one after the last given (at most
        // `CONNS_PER_JOB` + 1 steps).
        let mut slot = j.next_slot % CONN_SLOTS;
        while j.conns.contains(&slot) {
            slot = (slot + 1) % CONN_SLOTS;
        }
        j.conns.push(slot);
        j.next_slot = (slot + 1) % CONN_SLOTS;
        Ok(slot)
    }

    /// `job`'s connection `slot` closed (its program ended, however). If it changed the job's
    /// modes, they are restored (phase 7.5b spec §5.4): the connection that changed them
    /// last puts back the modes it found; one below it in the stack hands the modes it found
    /// to the one above it, which restores those when it closes. Restoring the effective
    /// front's modes drops a line typed unseen (the program it was typed for is gone), and a
    /// change between canonical and raw hands the line typed so far on, as in
    /// [`Jobs::set_modes`]. The job's last connection closing ends the job: the program calls
    /// [`Jobs::ended`] for that.
    pub fn conn_closed(&mut self, job: u32, slot: u64) -> Vec<Out> {
        let Some(j) = self.jobs.get_mut(&job) else {
            return Vec::new();
        };
        j.conns.retain(|&s| s != slot);
        let Some(at) = j.setters.iter().position(|&(s, _)| s == slot) else {
            return Vec::new();
        };
        let (_, found) = j.setters.remove(at);
        match j.setters.get_mut(at) {
            Some(above) => {
                above.1 = found;
                Vec::new()
            }
            None => self.change_modes(job, found, true),
        }
    }

    /// Sets `job`'s modes, asked on its connection `slot`: only while it is the effective
    /// front. The modes from before a connection's first change are kept, to be restored when
    /// it closes ([`Jobs::conn_closed`]). A switch from canonical to raw hands the line typed
    /// so far to the job's input (as Linux does when `ICANON` is cleared; plan 7e ruling
    /// L13), so keys typed before a shell's editor turns raw reach it; the other way the line
    /// is empty. A job turning echo back on ends what was typed unseen: a line any of which
    /// was typed with echo off is dropped then (final review, Task 3c re-review O1), so in
    /// `passwd; cat`, one console job, what was half typed at the prompt never reaches `cat`.
    pub fn set_modes(&mut self, job: u32, slot: u64, modes: Modes) -> Result<Vec<Out>, Refused> {
        let j = self.in_front(job)?;
        if !j.conns.contains(&slot) {
            return Err(Refused::NoSuchJob);
        }
        if !j.setters.iter().any(|&(s, _)| s == slot) {
            j.setters.push((slot, j.modes));
        }
        Ok(self.change_modes(job, modes, false))
    }

    /// `job`'s modes become `modes`. If it is the effective front, the line being typed
    /// follows: one typed unseen is dropped when echo comes back on or the modes are
    /// `restored` from a connection that closed, and a change between canonical and raw
    /// hands it to the job's input.
    fn change_modes(&mut self, job: u32, modes: Modes, restored: bool) -> Vec<Out> {
        let in_front = self.effective_front() == Some(job);
        let Some(j) = self.jobs.get_mut(&job) else {
            return Vec::new();
        };
        let line_ends = j.modes.canonical != modes.canonical;
        let echo_back = !j.modes.echo && modes.echo;
        j.modes = modes;
        // The line being typed is the effective front's: a job behind has none.
        if !in_front {
            return Vec::new();
        }
        if (echo_back || restored) && self.discipline.unseen() {
            self.discipline.clear();
        }
        if !line_ends {
            return Vec::new();
        }
        let typed = self.discipline.line().to_vec();
        self.discipline.clear();
        self.deliver(typed, false, !modes.canonical)
            .into_iter()
            .collect()
    }

    /// `job` opens a key-input stream: only while it is the effective front. Key input goes
    /// there from now on, until [`Jobs::input_closed`].
    pub fn open_input(&mut self, job: u32) -> Result<(), Refused> {
        self.in_front(job)?.input_open = true;
        Ok(())
    }

    /// `job`'s `OpenInput` stream is gone (its reader closed it): key input goes to its stdin
    /// again.
    pub fn input_closed(&mut self, job: u32) {
        if let Some(j) = self.jobs.get_mut(&job) {
            j.input_open = false;
        }
    }

    /// `job`'s stdin readers are all gone (a write found its peer closed).
    pub fn stdin_closed(&mut self, job: u32) {
        if let Some(j) = self.jobs.get_mut(&job) {
            j.stdin_open = false;
        }
    }

    /// Input for the effective front (D9): its `OpenInput` stream, else its stdin, else
    /// nothing (both closed); with none, the type-ahead, up to its cap. `unseen` and `raw` mark
    /// it for [`Jobs::delivered`].
    fn deliver(&mut self, mut bytes: Vec<u8>, unseen: bool, raw: bool) -> Option<Out> {
        // What is not handed on as an `Out::Input` is zeroed before it drops (phase 7.6 Task 7,
        // review m3): it may be a password typed ahead.
        let Some(job) = self.effective_front() else {
            let room = TYPEAHEAD_MAX.saturating_sub(self.typeahead.len());
            self.typeahead
                .extend_from_slice(&bytes[..bytes.len().min(room)]);
            wipe(&mut bytes);
            return None;
        };
        let target = match self.jobs.get(&job) {
            Some(j) if j.input_open => Target::OpenInput,
            Some(j) if j.stdin_open => Target::Stdin,
            _ => {
                wipe(&mut bytes);
                return None;
            }
        };
        if bytes.is_empty() {
            return None;
        }
        Some(Out::Input {
            job,
            target,
            bytes,
            unseen,
            raw,
        })
    }

    /// `len` bytes went into `job`'s stdin (all or the start of an [`Out::Input`]'s, as the
    /// write took them), with its marks: kept, newest last, to match against what is left
    /// when the job ends ([`Jobs::leftover`]). Bounded: past [`sumi_abi::STREAM_CAPACITY`]
    /// bytes the oldest were read (no more fit the stream), and past [`RECORDS_MAX`] records
    /// the oldest go (what is left before them is dropped then).
    pub fn delivered(&mut self, job: u32, len: usize, unseen: bool, raw: bool) {
        let Some(j) = self.jobs.get_mut(&job) else {
            return;
        };
        if len == 0 {
            return;
        }
        let records = &mut j.delivered;
        if let Some(last) = records.back_mut()
            && (last.unseen, last.raw) == (unseen, raw)
        {
            last.len += len;
        } else {
            records.push_back(Delivery { len, unseen, raw });
        }
        while records.len() > RECORDS_MAX {
            records.pop_front();
        }
        // The oldest bytes past the stream's ring were read: at most `RECORDS_MAX` steps.
        let mut over = records
            .iter()
            .map(|d| d.len)
            .sum::<usize>()
            .saturating_sub(sumi_abi::STREAM_CAPACITY);
        while over > 0
            && let Some(oldest) = records.front_mut()
        {
            if oldest.len > over {
                oldest.len -= over;
                break;
            }
            over -= oldest.len;
            records.pop_front();
        }
    }

    /// `job` is ending (its last connection closed) and `bytes` were left unread in its stdin
    /// (phase 7.6 spec §5.5.2): call it just before [`Jobs::ended`]. They are the end of what
    /// was delivered; matched against the records from the newest back, what was typed unseen
    /// or delivered raw is dropped (D9; ruling 76-C8 m4), and so is anything before the oldest
    /// record (Ctrl+C, Ctrl+\ and Ctrl+Z drop the records: nothing typed before them comes
    /// back). The rest goes in front of the type-ahead, for the next job in front, up to
    /// [`TYPEAHEAD_MAX`], if `job` holds the keys ([`Jobs::holds_the_keys`]); a job that ends
    /// out of front gives back nothing (ruling 76-T5a-flush). If any did not fit, the bell
    /// rings once.
    pub fn leftover(&mut self, job: u32, bytes: &[u8]) -> Vec<Out> {
        let in_front = self.holds_the_keys(job);
        let Some(j) = self.jobs.get_mut(&job) else {
            return Vec::new();
        };
        let records = std::mem::take(&mut j.delivered);
        if !in_front {
            return Vec::new();
        }
        let mut end = bytes.len();
        let mut parts = Vec::new();
        for r in records.iter().rev() {
            if end == 0 {
                break;
            }
            let start = end.saturating_sub(r.len);
            if !r.unseen && !r.raw {
                parts.push(&bytes[start..end]);
            }
            end = start;
        }
        let mut back: Vec<u8> = parts.into_iter().rev().flatten().copied().collect();
        if back.is_empty() {
            return Vec::new();
        }
        let mut outs = Vec::new();
        back.append(&mut self.typeahead);
        if back.len() > TYPEAHEAD_MAX {
            back.truncate(TYPEAHEAD_MAX);
            outs.push(Out::Echo(vec![BELL]));
        }
        self.typeahead = back;
        outs
    }

    /// Whether `job` is `ancestor`, or a job of a sub-session below it.
    fn at_or_below(&self, mut job: u32, ancestor: u32) -> bool {
        // At most `SUBSESSION_DEPTH_MAX` steps up.
        for _ in 0..=SUBSESSION_DEPTH_MAX {
            if job == ancestor {
                return true;
            }
            let Some(parent) = self
                .session_of(job)
                .and_then(|s| self.subs.get(&s))
                .map(|sub| sub.parent)
            else {
                return false;
            };
            job = parent;
        }
        false
    }

    /// Whether `job` holds the keys: the effective front is `job` or a job of a sub-session
    /// below it, or a sub-session below it holds the front with nothing in front (the keys
    /// wait as type-ahead for it).
    pub fn holds_the_keys(&self, job: u32) -> bool {
        let (session, front) = self.innermost();
        let holder = match front {
            Some(front) => front,
            None if session != 0 => match self.subs.get(&session) {
                Some(sub) => sub.parent,
                None => return false,
            },
            None => return false,
        };
        self.at_or_below(holder, job)
    }

    /// A new stdin for `job` could not be made at Ctrl+D (ruling 76-C8): its stdin stays
    /// closed, as before 7.6, and keys for it go nowhere.
    pub fn new_stdin_failed(&mut self, job: u32) {
        if let Some(j) = self.jobs.get_mut(&job) {
            j.stdin_open = false;
            j.pending = j.pending.saturating_sub(1);
        }
    }

    /// `TakeInput` on one of `job`'s connections handed out the oldest new stdin waiting.
    pub fn taken(&mut self, job: u32) {
        if let Some(j) = self.jobs.get_mut(&job) {
            j.pending = j.pending.saturating_sub(1);
        }
    }

    /// How many new stdins of `job`'s wait for a `TakeInput`.
    pub fn pending(&self, job: u32) -> usize {
        self.jobs.get(&job).map_or(0, |j| j.pending)
    }

    /// A key press, as the bytes `keys::encode` made for it.
    pub fn key(&mut self, bytes: &[u8]) -> Vec<Out> {
        let modes = self.modes();
        // A cooked line is unseen if any of it was typed with echo off: before this key, or by
        // it (the discipline forgets once the line is delivered).
        let unseen = modes.canonical && (self.discipline.unseen() || !modes.echo);
        let mut outs = Vec::new();
        for out in self.discipline.key(&modes, KeyInput::from_bytes(bytes)) {
            match out {
                DisciplineOut::Echo(e) => outs.push(Out::Echo(e)),
                DisciplineOut::Deliver(d) => {
                    outs.extend(self.deliver(d, unseen, !modes.canonical));
                }
                // Ctrl+C, Ctrl+\, Ctrl+Z flush what was typed ahead (ruling 76-T5a-flush, as
                // Unix's tty without `NOFLSH`): the type-ahead, and the front's records, so
                // what it left unread does not come back at its end.
                DisciplineOut::Event(event) => {
                    self.typeahead.clear();
                    if let Some(front) = self.effective_front()
                        && let Some(j) = self.jobs.get_mut(&front)
                    {
                        j.delivered.clear();
                    }
                    outs.push(Out::Event {
                        session: self.event_session(),
                        event,
                    });
                }
                // Ctrl+D: the stream it was typed into ends, and the job gets a new one (spec
                // §5.5.1), queued after any still waiting to be taken, at most `PENDING_MAX`
                // (ruling 76-T5a-eof); past it the stdin stays closed.
                DisciplineOut::EndOfInput => {
                    if let Some(job) = self.effective_front()
                        && let Some(j) = self.jobs.get_mut(&job)
                        && j.stdin_open
                    {
                        j.delivered.clear();
                        outs.push(Out::CloseStdin { job });
                        if j.pending < PENDING_MAX {
                            j.pending += 1;
                            outs.push(Out::NewStdin { job });
                        } else {
                            j.stdin_open = false;
                            outs.push(Out::NoNewStdin { job });
                        }
                    }
                }
            }
        }
        outs
    }

    /// The terminal's replies to a program's queries (ruling H17): to the effective front, as
    /// key input but past the discipline; dropped with none.
    pub fn replies(&mut self, bytes: &[u8]) -> Vec<Out> {
        if self.effective_front().is_none() {
            return Vec::new();
        }
        self.deliver(bytes.to_vec(), false, true)
            .into_iter()
            .collect()
    }

    /// Whether `job` may borrow the screen: only while it is the effective front (spec §9.2),
    /// and never once the screen was taken back from it (spec §9.5, §16.5: a program that
    /// ignores the interrupt must not paint the screen again, a fake admin box say).
    pub fn borrow(&mut self, job: u32) -> Result<(), Refused> {
        self.in_front(job)?;
        if self.jobs.get(&job).is_some_and(|j| j.taken_back) {
            return Err(Refused::TakenBack);
        }
        Ok(())
    }

    /// `dispd` gave `job` the screen: it is the borrower if it is still the effective front
    /// and the screen was never taken back from it (true); an answer that comes after it left
    /// the front is not its own (review I2).
    pub fn borrowed(&mut self, job: u32) -> bool {
        if self.effective_front() == Some(job) && self.jobs.get(&job).is_some_and(|j| !j.taken_back)
        {
            self.borrower = Some(job);
            return true;
        }
        false
    }

    /// The job holding the borrowed screen.
    pub fn borrower(&self) -> Option<u32> {
        self.borrower
    }

    /// Normal closure of the borrow channels leaves the job eligible to borrow again.
    pub fn returned(&mut self) {
        self.borrower = None;
    }

    /// The user took the borrowed screen back (Ctrl+Alt+Backspace): the session of the job
    /// that held it gets an interrupt (spec §9.5), if anything was borrowed.
    pub fn taken_back(&mut self) -> Vec<Out> {
        let Some(job) = self.borrower.take() else {
            return Vec::new();
        };
        let mut session = 0;
        if let Some(j) = self.jobs.get_mut(&job) {
            j.taken_back = true;
            session = j.session;
        }
        vec![Out::Event {
            session,
            event: SessionEvent::Interrupt,
        }]
    }

    /// `job` ended (its job connection's last handle closed). Its sub-session ends with it
    /// (invariant D13): that one's jobs, and everything below them, end as in a hang-up
    /// ([`Out::CloseJob`], [`Out::CloseSession`]). A borrow of a job that went ends; if the
    /// effective front was among them, the terminal is restored, and nothing is in front in
    /// the session `job` was in front in. The line being typed stays for the next job in
    /// front (as Unix's tty keeps its input when a program exits: a shell closes a command
    /// line's job a moment after its last output, and the next line may already be being
    /// typed; plan 7e Task 3c), unless any of it was typed with echo off: a line typed unseen
    /// (a password) goes with the job it was typed for, whatever the job's modes when it ends
    /// (ruling T3c-I1).
    pub fn ended(&mut self, job: u32) -> Vec<Out> {
        let before = self.effective_front();
        let mut outs = Vec::new();
        let Some(gone) = self.jobs.remove(&job) else {
            return outs;
        };
        let front = match gone.session {
            0 => Some(&mut self.front),
            s => self.subs.get_mut(&s).map(|sub| &mut sub.front),
        };
        if let Some(front) = front.filter(|f| **f == Some(job)) {
            *front = None;
        }
        if let Some(sub) = self.sub_of(job) {
            self.drop_session(sub, &mut outs);
        }
        self.front_moved(before, &mut outs);
        outs
    }

    /// Sub-session `session` ended (its connection closed; invariant D13): its jobs, and
    /// everything below them, end as in a hang-up ([`Out::CloseJob`], [`Out::CloseSession`],
    /// its own among them). If it held the front, the job it hung off is the effective front
    /// again and gets the type-ahead (ruling A8); the terminal is restored if one of its jobs
    /// was (D10). Session 0 does not end this way: its end is [`Jobs::hang_up`].
    pub fn session_ended(&mut self, session: u32) -> Vec<Out> {
        let before = self.effective_front();
        let mut outs = Vec::new();
        self.drop_session(session, &mut outs);
        self.front_moved(before, &mut outs);
        outs
    }

    /// Removes sub-session `session`, its jobs, their sub-sessions and so on down, saying
    /// what to close.
    fn drop_session(&mut self, session: u32, outs: &mut Vec<Out>) {
        // Every sub-session is dropped once: at most `MAX_JOBS` rounds.
        let mut ending = vec![session];
        while let Some(session) = ending.pop() {
            if self.subs.remove(&session).is_none() {
                continue;
            }
            let its: Vec<u32> = self
                .jobs
                .iter()
                .filter(|(_, j)| j.session == session)
                .map(|(&id, _)| id)
                .collect();
            for job in its {
                let map_newline = self
                    .jobs
                    .remove(&job)
                    .is_none_or(|gone| gone.modes.map_newline);
                outs.push(Out::CloseJob { job, map_newline });
                ending.extend(self.sub_of(job));
            }
            outs.push(Out::CloseSession { session });
        }
    }

    /// The console's own session ended (spec §12.6): every job of every session goes, and
    /// every sub-session; returns the jobs.
    pub fn hang_up(&mut self) -> Vec<u32> {
        let ids = self.ids();
        self.jobs.clear();
        self.subs.clear();
        self.front = None;
        self.borrower = None;
        self.discipline.clear();
        self.typeahead.clear();
        ids
    }
}

#[cfg(test)]
mod tests;
