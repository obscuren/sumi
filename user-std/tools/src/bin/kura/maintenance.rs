//! Pool maintenance (design Q6–Q8, plan 6I-6): `kura status`, `check`,
//! `scrub`, `set copies` and `protect`. Everything but the public state
//! takes one privd approval for the exact request. Only the public state,
//! the revision a change binds to, and the polls of a running check use
//! the caller's own /home connection.
//!
//! A check makes progress only while this command keeps polling: each poll
//! runs a few bounded scan turns on the server, and a check nobody polls
//! expires there and frees the pool for its scheduled scrub.
use sumi_proto::kura::{Control, Op, Request};

fn action(name: &str) -> Option<Control> {
    Some(match name {
        "start" => Control::Start,
        "pause" => Control::Pause,
        "resume" => Control::Resume,
        "cancel" => Control::Cancel,
        _ => return None,
    })
}

/// `check`, `scrub`, `set` and `protect`. `status` is parsed by the caller.
pub(super) fn parse(cmd: &str, args: &[String]) -> Option<Request> {
    let (op, volume, value): (Op, &str, u64) = match (cmd, args) {
        ("check", []) => (Op::Check, "", 0),
        ("scrub", []) => (Op::Scrub, "", Control::Start as u64),
        ("scrub", [a]) => (Op::Scrub, "", action(a)? as u64),
        ("set", [policy, v]) => {
            let copies = match policy.as_str() {
                "copies=1" => 1,
                "copies=2" => 2,
                _ => return None,
            };
            (Op::Copies, v, copies)
        }
        ("protect", [v]) => (Op::Protection, v, 0),
        ("protect", [v, a]) if a == "preview" => (Op::Protection, v, 0),
        ("protect", [v, a]) => (Op::Protect, v, action(a)? as u64),
        _ => return None,
    };
    let mut q = Request::new(op);
    q.volume = if volume.is_empty() {
        String::new()
    } else {
        super::volume_name(volume)
    };
    q.value = value;
    // Check the wire grammar now. The real revision and nonce are bound
    // only when the command runs.
    let placeholder = u64::from(op.changes());
    Request {
        revision: placeholder,
        nonce: placeholder,
        ..q.clone()
    }
    .validate()
    .ok()?;
    Some(q)
}

#[cfg(any(test, target_os = "sumi"))]
use sumi_proto::{
    BAD_MESSAGE, BUSY, DAMAGED, EXISTS, NOT_FOUND, Status, UNSUPPORTED, from_error,
    kura::{Page, PoolState, Row},
};

/// The public state word and one plain line about it. Any user sees this;
/// it never names a file or counts anything.
#[cfg(any(test, target_os = "sumi"))]
pub(super) fn health(state: PoolState, read_only: bool) -> Vec<String> {
    let why = match state {
        PoolState::Healthy => "No known problems.",
        PoolState::Degraded => {
            "Some data needs repair. The pool keeps working. An administrator can run kura status --details."
        }
        PoolState::ReadOnly => "Files can be read, but changes are refused.",
        PoolState::Stopped => "The pool is not safe to use until it is opened again.",
        PoolState::Unavailable => "The storage device cannot be reached.",
    };
    let mut out = vec![format!("Pool {}. {why}", state.word())];
    if read_only && state != PoolState::ReadOnly {
        out.push("Changes are refused right now.".into());
    }
    out
}

/// The public state's answer: only a single `Health` row is one.
#[cfg(any(test, target_os = "sumi"))]
pub(super) fn public_state(p: Page) -> Result<Vec<String>, Status> {
    match p.row {
        Row::Health { state, read_only } if p.next == 0 => Ok(health(state, read_only)),
        _ => Err(BAD_MESSAGE),
    }
}

/// The line for a completed change.
#[cfg(any(test, target_os = "sumi"))]
pub(super) fn done(q: &Request, commit: u64) -> String {
    let what = match q.op {
        Op::Scrub | Op::Protect => q.description(),
        Op::Copies => format!(
            "new data in {} gets {} {}; existing data stays as it is until kura protect {} start",
            q.volume,
            q.value,
            copies(q.value),
            q.volume
        ),
        _ => q.description(),
    };
    format!("Done: {what}. Saved as commit {commit}.")
}

#[cfg(any(test, target_os = "sumi"))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Route {
    /// The caller's own /home connection: the revision a change binds to.
    Revision,
    /// One privd approval for exactly this request.
    Approval,
    /// The caller's own /home connection: one turn of a running check.
    Poll,
}

/// How a call failed.
#[cfg(any(test, target_os = "sumi"))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Failure {
    /// privd answered before it showed any box: the server would not
    /// prepare the request (a commit moved the revision, the pool has
    /// uncommitted changes, or another request is in flight). Nothing was
    /// asked of the user, so asking again costs no second password.
    Unprepared(Status),
    /// Any other failure. After an approval's box, a `BUSY` means the pool
    /// changed before the server applied anything.
    Failed(Status),
    /// A check that never began: its approval, or every first turn, was
    /// turned away (another check, a scrub's pin, uncommitted changes).
    NotStarted(Status),
}

#[cfg(any(test, target_os = "sumi"))]
impl From<Status> for Failure {
    fn from(s: Status) -> Self {
        Failure::Failed(s)
    }
}

#[cfg(any(test, target_os = "sumi"))]
impl Failure {
    pub(super) fn status(self) -> Status {
        match self {
            Failure::Unprepared(s) | Failure::Failed(s) | Failure::NotStarted(s) => s,
        }
    }

    /// The plain line for a change outside maintenance (`clean`, `purge`,
    /// `quota`, `volume`, `snap`) that the server refused `BUSY` after the
    /// approval's box (KuraFS 6G-R): nothing was applied, and `kura` does not
    /// ask again after a `BUSY` there, which would need a second password.
    /// Mostly the pool moved, so running the command again helps; but a
    /// volume removal is also `BUSY` for as long as the volume has saved
    /// versions or a membership change in progress (`Pool::busy_volume`), so
    /// its line does not promise that. An approved read gets none: it changed
    /// nothing, and its bare `BUSY` already says to ask again. None for
    /// anything else, which the status names alone.
    pub(super) fn after_approval(self, q: &Request) -> Option<String> {
        if self != Failure::Failed(BUSY) || !q.op.changes() || q.op.maintenance() {
            return None;
        }
        if q.op == Op::Remove {
            return Some(format!(
                "Nothing was changed: the pool changed after the approval, or {} still has saved versions or a change in progress.",
                q.volume
            ));
        }
        self.explain(q)
    }

    /// The plain line for a request outside maintenance that `kura` gave up
    /// on (KuraFS 6G-R): after an approval's box, [`Failure::after_approval`];
    /// before any box, once the retries of [`ask_ordinary`] ran out on `BUSY`,
    /// the line maintenance gives (the pool kept changing, or other work held
    /// it the whole time: a purge waits for background work and pinned
    /// history, a clean for a membership change, privd for its own limits).
    /// None for anything else, which the status names alone.
    pub(super) fn ordinary_line(self, q: &Request) -> Option<String> {
        if self == Failure::Unprepared(BUSY) && !q.op.maintenance() {
            return self.explain(q);
        }
        self.after_approval(q)
    }

    /// A plain line for how request `q` ended, if the status alone would
    /// not say it.
    pub(super) fn explain(self, q: &Request) -> Option<String> {
        if q.op.system()
            && let Some(line) =
                super::system::explain(q, self.status(), !matches!(self, Failure::Unprepared(_)))
        {
            return Some(line);
        }
        let volume = &q.volume;
        let control = Control::try_from(q.value).ok();
        Some(match (self, self.status()) {
            (Failure::Unprepared(_), BUSY) => {
                "The pool kept changing or another request was waiting, so nothing was asked or changed. Try again.".into()
            }
            (Failure::NotStarted(_), BUSY) => {
                "The check could not start: another check or a scrub holds the pool, or it has unsaved changes. Try again later.".into()
            }
            (_, BUSY) if q.op == Op::Check => {
                "The check was interrupted: the pool moved on or another check took over. Run kura check again.".into()
            }
            (_, BUSY) if q.op.changes() => {
                "The pool changed after the approval, so nothing was changed. Run the command again.".into()
            }
            (_, BUSY) => "The pool is busy. Try again.".into(),
            (_, EXISTS) => match (q.op, control) {
                (Op::Copies, _) => format!("New data in {volume} already gets {} {}.", q.value, copies(q.value)),
                (Op::Scrub, Some(Control::Start)) => "A scrub is already running or paused.".into(),
                (Op::Scrub, Some(Control::Pause)) => "The scrub is already paused.".into(),
                (Op::Scrub, _) => "The scrub is already running.".into(),
                (Op::Protect, Some(Control::Start)) => format!(
                    "Nothing to start in {volume}: all data already has the copies its policy asks for, or a conversion is already running."
                ),
                (Op::Protect, Some(Control::Pause)) => format!("The conversion of {volume} is already paused."),
                (Op::Protect, _) => format!("The conversion of {volume} is already running."),
                _ => return None,
            },
            (_, NOT_FOUND) => match q.op {
                Op::Scrub => "No scrub is running.".into(),
                Op::Protect if control != Some(Control::Start) => {
                    format!("No conversion is running for {volume}, or there is no such volume.")
                }
                _ if !volume.is_empty() => format!("There is no volume {volume}."),
                _ => return None,
            },
            (_, DAMAGED) => format!(
                "Some data in {volume} has a damaged copy. Repair the damaged copies first (kura scrub finds them), then try again."
            ),
            (_, UNSUPPORTED) => "The storage service does not support this request.".into(),
            (_, s) if s == from_error(sumi_abi::Error::AccessDenied) => {
                "Not allowed: this needs an administrator's approval, and it was not given.".into()
            }
            _ => return None,
        })
    }
}

#[cfg(any(test, target_os = "sumi"))]
fn copies(n: u64) -> &'static str {
    if n == 1 { "copy" } else { "copies" }
}

/// Whether a protection preview (the server's report text) shows data a
/// conversion would replace.
#[cfg(any(test, target_os = "sumi"))]
pub(super) fn convertible(text: &str) -> bool {
    text.split_once("Extents remaining ")
        .and_then(|(_, rest)| rest.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|n| n.parse::<u64>().ok())
        .is_some_and(|n| n != 0)
}

/// Polls one check may take. The guest paces them 5 ms apart, so this
/// allows about six hours of a check that is still running.
#[cfg(any(test, target_os = "sumi"))]
pub(super) const MAX_POLLS: usize = 6 * 60 * 60 * 200;

/// First polls a check may have turned away (`BUSY`, the check kept)
/// before the command gives up: at 5 ms apart, about twenty seconds, four
/// commit intervals, enough for uncommitted changes but not to wait out a
/// running scrub.
#[cfg(any(test, target_os = "sumi"))]
pub(super) const MAX_WAITS: usize = 4000;

/// Times a request the server would not prepare is asked again. The guest
/// pauses 250 ms between them: about ten seconds, two commit intervals, so
/// a pool with uncommitted changes commits them in time.
#[cfg(any(test, target_os = "sumi"))]
pub(super) const MAX_PREPARES: usize = 40;

/// One ask of a request outside maintenance (KuraFS 6G-R): the caller's own
/// connection first (`own`), and privd's approval (`approve`) only when that
/// denies access (`denied`). A `BUSY` from the own connection is
/// `Unprepared`: no box was shown (an owner's own `kura snap save` or `drop`
/// goes only this way, and the server answers `BUSY` at once on a moved
/// revision or a dirty pool), so [`ask_ordinary`] asks it again and no
/// after-box line is printed. Any other status from it is `Failed`.
#[cfg(any(test, target_os = "sumi"))]
pub(super) fn ask_own_then_approved(
    own: impl FnOnce() -> Result<Page, Status>,
    denied: Status,
    approve: impl FnOnce() -> Result<Page, Failure>,
) -> Result<Page, Failure> {
    match own() {
        Err(s) if s == denied => approve(),
        Err(BUSY) => Err(Failure::Unprepared(BUSY)),
        reply => Ok(reply?),
    }
}

/// One page of a request outside maintenance, as `kura` asks it (KuraFS
/// 6G-R): `send` is [`ask_own_then_approved`] (`Unprepared` when nothing
/// showed a box). A change is first bound to the current revision
/// (`revision`, an unprivileged volume list), and again before each new ask;
/// a failed read of it is `Unprepared` too, as no box was shown. A request
/// the server would not prepare (`Unprepared(BUSY)`: a commit moved the
/// revision, the pool has uncommitted changes, or another request was in
/// flight) is asked again after `pause`, at most [`MAX_PREPARES`] times, as
/// maintenance is: no box was shown, so it costs no password. A reply lost
/// after it was sent (`Failed(UNAVAILABLE)`) is asked once more, for a change
/// only, as it was (the server answers a replay from its record; privd may
/// show its box again). Any other end, a `BUSY` after a box included, is the
/// caller's.
#[cfg(any(test, target_os = "sumi"))]
pub(super) fn ask_ordinary(
    q: &mut Request,
    bind: bool,
    mut pause: impl FnMut(),
    mut revision: impl FnMut() -> Result<u64, Status>,
    mut send: impl FnMut(&Request) -> Result<Page, Failure>,
) -> Result<Page, Failure> {
    let mut tries = 0;
    loop {
        let reply = if bind {
            match revision() {
                Ok(r) => {
                    q.revision = r;
                    send(q)
                }
                Err(s) => Err(Failure::Unprepared(s)),
            }
        } else {
            send(q)
        };
        match reply {
            Err(Failure::Unprepared(BUSY)) if tries < MAX_PREPARES => {
                tries += 1;
                pause();
            }
            Err(Failure::Failed(sumi_proto::UNAVAILABLE)) if q.op.changes() => return send(q),
            reply => return reply,
        }
    }
}

#[cfg(any(test, target_os = "sumi"))]
pub(super) fn run(
    mut q: Request,
    nonce: impl FnOnce() -> Result<u64, Status>,
    mut pause: impl FnMut(),
    mut send: impl FnMut(Route, &Request) -> Result<Page, Failure>,
) -> Result<Row, Failure> {
    if q.op.changes() {
        q.nonce = nonce()?;
    }
    // Any commit breaks an approval, and the server refuses to prepare one
    // on a pool with uncommitted changes: bind the current revision and ask
    // again, but only while no box was shown.
    let mut tries = 0;
    let mut page = loop {
        if q.op.changes() {
            let p = send(Route::Revision, &Request::new(Op::PoolStatus))?;
            if p.row != Row::End || p.next != 0 || p.revision == 0 {
                return Err(BAD_MESSAGE.into());
            }
            q.revision = p.revision;
        }
        q.validate()?;
        match send(Route::Approval, &q) {
            Err(Failure::Unprepared(BUSY)) if tries < MAX_PREPARES => {
                tries += 1;
                pause();
            }
            Err(Failure::Failed(BUSY)) if q.op == Op::Check => {
                return Err(Failure::NotStarted(BUSY));
            }
            reply => break reply?,
        }
    };
    // A check spans many turns. A denied or expired poll ends it: never ask
    // for a second approval. The token grants nothing by itself. Until a
    // poll is answered, the server keeps the check across a BUSY (the scrub
    // pin or an uncommitted pool turned its first turn away).
    let (mut polls, mut waits) = (0, 0);
    let mut started = false;
    loop {
        // A `kura system` change writes only the installation record, which
        // is no commit: it answers at exactly the revision it bound.
        let record = q.op.system() && q.op.changes();
        if page.next != 0
            || record && page.revision != q.revision
            || q.op.changes() && !record && page.revision <= q.revision
        {
            return Err(BAD_MESSAGE.into());
        }
        match page.row {
            Row::Systems { .. } if q.op.system() => return Ok(page.row),
            _ if q.op.system() => return Err(BAD_MESSAGE.into()),
            Row::Applied { commit, .. } if q.op.changes() && commit == page.revision => {
                return Ok(page.row);
            }
            Row::Report { poll: 0, .. } if !q.op.changes() => return Ok(page.row),
            Row::Report { poll, .. } if q.op == Op::Check && (q.value == 0 || q.value == poll) => {
                q.value = poll;
                page = loop {
                    if polls == MAX_POLLS {
                        return Err(BUSY.into());
                    }
                    polls += 1;
                    match send(Route::Poll, &q) {
                        Err(f) if f.status() == BUSY && !started && waits < MAX_WAITS => {
                            waits += 1;
                        }
                        Err(f) if f.status() == BUSY && !started => {
                            return Err(Failure::NotStarted(BUSY));
                        }
                        reply => break reply?,
                    }
                };
                started = true;
            }
            _ => return Err(BAD_MESSAGE.into()),
        }
    }
}

#[cfg(test)]
#[path = "maintenance/end_tests.rs"]
mod end_tests;
#[cfg(test)]
#[path = "maintenance/tests.rs"]
mod tests;
