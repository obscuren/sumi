//! The session's jobs (spec §12.2, §12.5): which one is in front, each one's modes, and where
//! key input goes.
//!
//! A key's bytes go through the line discipline (`sumi_term::discipline`) with the modes of
//! the job in front (cooked when none is), and what comes out is routed here (invariant D9):
//! - `Echo` to the terminal;
//! - `Deliver` **only to the job in front**: to its `OpenInput` stream if it has one open,
//!   else to its stdin; with no job in front, into the type-ahead (at most
//!   [`TYPEAHEAD_MAX`] bytes, the rest dropped), which the next job put in front gets first;
//! - `EndOfInput` (Ctrl+D on an empty line) closes the front job's stdin;
//! - `Event` (keys as events) to the session's holder.
//!
//! A background job's reads just wait: nothing is written to it. Mode changes and
//! `OpenInput` from a job not in front are refused (`UNAVAILABLE`, spec §12.2). When the job
//! in front ends, however it ends, the terminal is restored ([`Out::Restore`]: invariant
//! D10) and nothing is in front; the line being typed stays for the next job in front unless
//! any of it was typed with echo off ([`Jobs::ended`]). Such a line is dropped too when the
//! front moves ([`Jobs::set_front`]): a line typed unseen reaches no other job (ruling T3c-I1),
//! and when its job turns echo back on ([`Jobs::set_modes`]): nor another program of that job.
//!
//! Borrowing the whole screen (spec §9.2, §9.5, §12.5): only the job in front may ask
//! ([`Jobs::borrow`]); once `dispd` has given it ([`Jobs::borrowed`], only if still in front)
//! the job holds it until it ends ([`Out::EndBorrow`], before the terminal is restored), leaves
//! the front ([`Out::EndBorrow`] from [`Jobs::set_front`]), the session hangs up, or the
//! user takes it back with Ctrl+Alt+Backspace ([`Jobs::taken_back`]: the session gets an
//! interrupt). A job the screen was taken back from never borrows again ([`Refused::TakenBack`]).
//!
//! No system calls: the program carries out the [`Out`]s.

use std::collections::BTreeMap;

use sumi_term::discipline::{Discipline, DisciplineOut, KeyInput, LINE_MAX, SessionEvent};
use sumi_term::modes::Modes;

/// The most jobs a session has open at once.
pub const MAX_JOBS: usize = 32;

/// The most bytes of type-ahead kept while no job is in front: one whole line at the
/// discipline's cap, its newline included (`LINE_MAX` + 1), so a full line is never cut.
pub const TYPEAHEAD_MAX: usize = LINE_MAX + 1;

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
    /// Write these bytes to `job`'s input.
    Input {
        job: u32,
        target: Target,
        bytes: Vec<u8>,
    },
    /// Close `job`'s stdin write end (it reads end of input).
    CloseStdin { job: u32 },
    /// Send this event on the session connection.
    Event(SessionEvent),
    /// The job in front ended: restore the terminal (`Terminal::reset`; the modes in force
    /// are cooked again).
    Restore { job: u32 },
    /// The borrow is over, its job ended or left the front: tell `dispd` (`TAKE_BACK`).
    EndBorrow,
}

/// Why a request is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The job is not in front.
    NotInFront,
    /// No such job.
    NoSuchJob,
    /// The session has [`MAX_JOBS`] jobs.
    Full,
    /// The user took the screen back from this job (Ctrl+Alt+Backspace): it never borrows
    /// again (spec §9.5: the take-back is for good).
    TakenBack,
}

/// One job.
#[derive(Clone, Copy, Debug)]
struct Job {
    modes: Modes,
    stdin_open: bool,
    input_open: bool,
    /// The user took the screen back from it: no more borrows (spec §9.5).
    taken_back: bool,
}

/// The session's jobs and the discipline's state.
#[derive(Debug, Default)]
pub struct Jobs {
    jobs: BTreeMap<u32, Job>,
    last: u32,
    front: Option<u32>,
    discipline: Discipline,
    typeahead: Vec<u8>,
    /// The job that borrowed the screen.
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

impl Jobs {
    pub fn new() -> Jobs {
        Jobs::default()
    }

    /// Opens a job (cooked, stdin open, no `OpenInput`): its number, never 0.
    pub fn open(&mut self) -> Result<u32, Refused> {
        if self.jobs.len() >= MAX_JOBS {
            return Err(Refused::Full);
        }
        // The next number that is not 0 and not in use (at most `MAX_JOBS` + 1 steps).
        let mut id = self.last;
        loop {
            id = id.wrapping_add(1);
            if id != 0 && !self.jobs.contains_key(&id) {
                break;
            }
        }
        self.last = id;
        self.jobs.insert(
            id,
            Job {
                modes: Modes::COOKED,
                stdin_open: true,
                input_open: false,
                taken_back: false,
            },
        );
        Ok(id)
    }

    /// The job in front.
    pub fn front(&self) -> Option<u32> {
        self.front
    }

    /// The jobs there are.
    pub fn ids(&self) -> Vec<u32> {
        self.jobs.keys().copied().collect()
    }

    /// The modes in force: the front job's, cooked when none is in front.
    pub fn modes(&self) -> Modes {
        self.front
            .and_then(|f| self.job_modes(f))
            .unwrap_or(Modes::COOKED)
    }

    /// `job`'s modes.
    pub fn job_modes(&self, job: u32) -> Option<Modes> {
        self.jobs.get(&job).map(|j| j.modes)
    }

    /// The type-ahead waiting for the next job in front.
    pub fn typeahead(&self) -> &[u8] {
        &self.typeahead
    }

    /// Puts `job` in front (0: none). The type-ahead goes to the new front job; a borrow of
    /// the job that leaves the front ends. The line being typed stays (one terminal, one line
    /// being typed, as Unix's one input queue; plan 7e Task 3): a cooked front job goes on
    /// editing it, a raw one gets it as input after the type-ahead (as on a switch to raw,
    /// ruling L13), and with nothing in front it waits; a line any of which was typed with echo
    /// off is dropped instead (ruling T3c-I1).
    pub fn set_front(&mut self, job: u32) -> Result<Vec<Out>, Refused> {
        let front = match job {
            0 => None,
            j if self.jobs.contains_key(&j) => Some(j),
            _ => return Err(Refused::NoSuchJob),
        };
        if front == self.front {
            return Ok(Vec::new());
        }
        self.front = front;
        // A line typed unseen (a password) is the job's it was typed for alone (ruling
        // T3c-I1): it is dropped, never handed on.
        if self.discipline.unseen() {
            self.discipline.clear();
        }
        let mut outs = Vec::new();
        // A borrow is the front job's only (spec §12.2, D9): it ends when its job leaves.
        if self.borrower.is_some_and(|b| front != Some(b)) {
            self.borrower = None;
            outs.push(Out::EndBorrow);
        }
        if front.is_some() && !self.typeahead.is_empty() {
            let bytes = std::mem::take(&mut self.typeahead);
            outs.extend(self.deliver(bytes));
        }
        if !self.modes().canonical {
            let typed = self.discipline.line().to_vec();
            self.discipline.clear();
            outs.extend(self.deliver(typed));
        }
        Ok(outs)
    }

    /// The job `job` if it is in front.
    fn in_front(&mut self, job: u32) -> Result<&mut Job, Refused> {
        if !self.jobs.contains_key(&job) {
            return Err(Refused::NoSuchJob);
        }
        if self.front != Some(job) {
            return Err(Refused::NotInFront);
        }
        self.jobs.get_mut(&job).ok_or(Refused::NoSuchJob)
    }

    /// Sets `job`'s modes: only while it is in front. A switch from canonical to raw hands the
    /// line typed so far to the job's input (as Linux does when `ICANON` is cleared; plan 7e
    /// ruling L13), so keys typed before a shell's editor turns raw reach it; the other way the
    /// line is empty. A job turning echo back on ends what was typed unseen: a line any of
    /// which was typed with echo off is dropped then (final review, Task 3c re-review O1), so in
    /// `passwd; cat`, one console job, what was half typed at the prompt never reaches `cat`.
    pub fn set_modes(&mut self, job: u32, modes: Modes) -> Result<Vec<Out>, Refused> {
        let j = self.in_front(job)?;
        let line_ends = j.modes.canonical != modes.canonical;
        let echo_back = !j.modes.echo && modes.echo;
        j.modes = modes;
        if echo_back && self.discipline.unseen() {
            self.discipline.clear();
        }
        if !line_ends {
            return Ok(Vec::new());
        }
        let typed = self.discipline.line().to_vec();
        self.discipline.clear();
        Ok(self.deliver(typed).into_iter().collect())
    }

    /// `job` opens a key-input stream: only while it is in front. Key input goes there from
    /// now on, until [`Jobs::input_closed`].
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

    /// Input for the job in front (D9): its `OpenInput` stream, else its stdin, else nothing
    /// (both closed); with no job in front, the type-ahead, up to its cap.
    fn deliver(&mut self, bytes: Vec<u8>) -> Option<Out> {
        let Some(job) = self.front else {
            let room = TYPEAHEAD_MAX.saturating_sub(self.typeahead.len());
            self.typeahead
                .extend_from_slice(&bytes[..bytes.len().min(room)]);
            return None;
        };
        let j = self.jobs.get(&job)?;
        let target = if j.input_open {
            Target::OpenInput
        } else if j.stdin_open {
            Target::Stdin
        } else {
            return None;
        };
        (!bytes.is_empty()).then_some(Out::Input { job, target, bytes })
    }

    /// A key press, as the bytes `keys::encode` made for it.
    pub fn key(&mut self, bytes: &[u8]) -> Vec<Out> {
        let modes = self.modes();
        let mut outs = Vec::new();
        for out in self.discipline.key(&modes, KeyInput::from_bytes(bytes)) {
            match out {
                DisciplineOut::Echo(e) => outs.push(Out::Echo(e)),
                DisciplineOut::Deliver(d) => outs.extend(self.deliver(d)),
                DisciplineOut::Event(e) => outs.push(Out::Event(e)),
                DisciplineOut::EndOfInput => {
                    if let Some(job) = self.front
                        && let Some(j) = self.jobs.get_mut(&job)
                        && j.stdin_open
                    {
                        j.stdin_open = false;
                        outs.push(Out::CloseStdin { job });
                    }
                }
            }
        }
        outs
    }

    /// The terminal's replies to a program's queries (ruling H17): to the front job, as key
    /// input but past the discipline; dropped with no job in front.
    pub fn replies(&mut self, bytes: &[u8]) -> Vec<Out> {
        if self.front.is_none() {
            return Vec::new();
        }
        self.deliver(bytes.to_vec()).into_iter().collect()
    }

    /// Whether `job` may borrow the screen: only while it is in front (spec §9.2), and never
    /// once the screen was taken back from it (spec §9.5, §16.5: a program that ignores the
    /// interrupt must not paint the screen again, a fake admin box say).
    pub fn borrow(&mut self, job: u32) -> Result<(), Refused> {
        self.in_front(job)?;
        if self.jobs.get(&job).is_some_and(|j| j.taken_back) {
            return Err(Refused::TakenBack);
        }
        Ok(())
    }

    /// `dispd` gave `job` the screen: it is the borrower if it is still in front and the
    /// screen was never taken back from it (true); an answer that comes after it left the
    /// front is not its own (review I2).
    pub fn borrowed(&mut self, job: u32) -> bool {
        if self.front == Some(job) && self.jobs.get(&job).is_some_and(|j| !j.taken_back) {
            self.borrower = Some(job);
            return true;
        }
        false
    }

    /// The job holding the borrowed screen.
    pub fn borrower(&self) -> Option<u32> {
        self.borrower
    }

    /// The user took the borrowed screen back (Ctrl+Alt+Backspace): the session gets an
    /// interrupt (spec §9.5), if anything was borrowed.
    pub fn taken_back(&mut self) -> Vec<Out> {
        match self.borrower.take() {
            Some(job) => {
                if let Some(j) = self.jobs.get_mut(&job) {
                    j.taken_back = true;
                }
                vec![Out::Event(SessionEvent::Interrupt)]
            }
            None => Vec::new(),
        }
    }

    /// `job` ended (its job connection's last handle closed). Its borrow ends; if it was in
    /// front, the terminal is restored and nothing is in front. The line being typed stays
    /// for the next job in front (as Unix's tty keeps its input when a program exits: a shell
    /// closes a command line's job a moment after its last output, and the next line may
    /// already be being typed; plan 7e Task 3c), unless any of it was typed with echo off: a
    /// line typed unseen (a password) goes with the job it was typed for, whatever the job's
    /// modes when it ends (ruling T3c-I1).
    pub fn ended(&mut self, job: u32) -> Vec<Out> {
        let mut outs = Vec::new();
        if self.borrower == Some(job) {
            self.borrower = None;
            outs.push(Out::EndBorrow);
        }
        if self.jobs.remove(&job).is_none() {
            return outs;
        }
        if self.front != Some(job) {
            return outs;
        }
        self.front = None;
        if self.discipline.unseen() {
            self.discipline.clear();
        }
        outs.push(Out::Restore { job });
        outs
    }

    /// The session ended (spec §12.6): every job goes; returns them.
    pub fn hang_up(&mut self) -> Vec<u32> {
        let ids = self.ids();
        self.jobs.clear();
        self.front = None;
        self.borrower = None;
        self.discipline.clear();
        self.typeahead.clear();
        ids
    }
}

#[cfg(test)]
mod tests;
