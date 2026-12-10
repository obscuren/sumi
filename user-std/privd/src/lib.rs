//! `privd`, the privilege service (consoles spec §16.5; plan 7d Task 5): the parts with no
//! system calls, tested on the host. The program (`main.rs`) runs them on Sumi.
//!
//! - [`Wanted`]: what a request asks for (an action of the policy file and its target).
//! - [`Privilege`]: the policy (`/boot/etc/policy.conf`, [`sumi_policy`]), the grants it
//!   remembers per session and user, and the policy's names not found yet
//!   ([`Privilege::names_due`]: looked up again, at most once every [`NAMES_RETRY_NS`], until
//!   found, final review I2). [`Privilege::decide`] takes the requester as the kernel's stamp
//!   says ([`Who`]) and the session `logind` names for the stamp's app, never anything the
//!   request carries (Review Focus 4): the box goes on that session's screen, or on the screen
//!   in front for a requester in no session. Root is asked like anyone (N10).
//! - [`device_grant`]: the `GRANT` asked of `devd`, which counts for the requester's app
//!   (ruling K4).
//! - [`Pending`]: at most one request waiting per session, that is per requester's app
//!   (ruling T5-I1): one program cannot hold every other user's box away; a request whose
//!   connection closes is cancelled.
//! - [`PasswordGrant`]: the grant for `accounts.change <user>`, which `privd` serves itself:
//!   one `SET_PASSWORD` of that user, nothing else (ruling T5-I2).
//! - [`outcome_line`]: the line logged for each decision (`LOG_INFO`).

use std::collections::BTreeMap;

use sumi_abi::Error;
use sumi_policy::{Policy, Remember, Rule};
use sumi_proto::accounts::{SET_PASSWORD, SetPassword};
use sumi_proto::devices::{ACTION_RESTART, Grant};
use sumi_proto::header::Header;
use sumi_proto::privilege::{ACCOUNTS_CHANGE, DEVICES_RESTART, RUN_AS_ROOT_ACTION};
use sumi_proto::screen::Ticket;
use sumi_proto::sessions::SessionReply;
use sumi_proto::{BAD_MESSAGE, BUSY, OK, Status, UNSUPPORTED, from_error};

#[cfg(test)]
mod tests;

/// The requester, from the kernel's stamp on its message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Who {
    pub uid: u32,
    pub gid: u32,
    /// The supplementary groups.
    pub groups: Vec<u32>,
    pub app: u64,
}

impl Who {
    /// The primary group and the others: what the policy's `group=` looks at.
    fn all_groups(&self) -> Vec<u32> {
        let mut all = Vec::with_capacity(self.groups.len() + 1);
        all.push(self.gid);
        all.extend_from_slice(&self.groups);
        all
    }
}

/// What a request asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wanted {
    /// `devices.restart <driver>`.
    Restart(String),
    /// `accounts.change <user>`: in 7d, setting that user's password and nothing else (ruling
    /// T5-I2; adding and removing users and their groups are not reachable through `privd`).
    SetPassword(String),
    /// `run-as-root <program>` (only through `RUN_AS_ROOT`).
    RunAsRoot(String),
}

impl Wanted {
    /// A `REQUEST`'s action and target: `UNSUPPORTED` for an action it cannot ask for,
    /// `BAD_MESSAGE` for a target that action cannot have.
    pub fn from_request(action: &str, target: &str) -> Result<Wanted, Status> {
        match action {
            DEVICES_RESTART => {
                let ok = !target.is_empty()
                    && target.len() <= sumi_proto::NAME_MAX
                    && !target.contains('/');
                ok.then(|| Wanted::Restart(target.to_string()))
                    .ok_or(BAD_MESSAGE)
            }
            ACCOUNTS_CHANGE => sumi_accounts::files::valid_name(target)
                .then(|| Wanted::SetPassword(target.to_string()))
                .ok_or(BAD_MESSAGE),
            _ => Err(UNSUPPORTED),
        }
    }

    /// The policy file's action.
    pub fn action(&self) -> &'static str {
        match self {
            Wanted::Restart(_) => DEVICES_RESTART,
            Wanted::SetPassword(_) => ACCOUNTS_CHANGE,
            Wanted::RunAsRoot(_) => RUN_AS_ROOT_ACTION,
        }
    }

    /// The target: a driver, a user, a program.
    pub fn target(&self) -> &str {
        match self {
            Wanted::Restart(t) | Wanted::SetPassword(t) | Wanted::RunAsRoot(t) => t,
        }
    }

    /// What the box says it wants to do.
    pub fn words(&self) -> String {
        match self {
            Wanted::Restart(d) => format!("restart the driver {d}"),
            Wanted::SetPassword(u) => format!("set the password of {u}"),
            Wanted::RunAsRoot(p) => format!("run {p} as root"),
        }
    }
}

/// What the admin box is to ask.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ask {
    pub rule: Rule,
    /// The screen: the session's, or zeros (the screen in front).
    pub ticket: Ticket,
    /// `<program> wants to <action>`: `session N` or `a system service`.
    pub program: String,
    pub action: String,
}

/// What [`Privilege::decide`] says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// No line of the policy allows it.
    Refused,
    /// Granted in this session a moment ago and still remembered: no box.
    Remembered(Rule),
    /// Ask the user.
    Ask(Ask),
}

/// How long after a lookup of the policy's names that did not find them all they are looked
/// up again (final review I2): at most one round of lookups every 5 s, made by the request
/// that finds it due.
pub const NAMES_RETRY_NS: u64 = 5_000_000_000;

/// What a round of the policy's name lookups is to log ([`Privilege::names_found`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Names {
    /// These names (`group admin`, `user jeff`) were not found: their lines match nobody until
    /// they are. Logged once for a stretch of rounds that miss the same names.
    Missing(Vec<String>),
    /// Every name is found now, after a stretch that missed some.
    AllFound,
}

/// The policy and what it remembers.
#[derive(Debug, Default)]
pub struct Privilege {
    policy: Policy,
    /// Keyed by the requester's app (its session's: app ids are never reused) and uid.
    remember: Remember<(u64, u32)>,
    /// When the policy's names were last looked up.
    names_tried_ns: Option<u64>,
    /// The names the last logged round missed (empty: none logged missing).
    names_missing: Vec<String>,
}

impl Privilege {
    /// With `policy` (its names resolved or not: [`Privilege::names_due`]), remembering
    /// nothing yet.
    pub fn new(policy: Policy) -> Privilege {
        Privilege {
            policy,
            remember: Remember::default(),
            names_tried_ns: None,
            names_missing: Vec::new(),
        }
    }

    /// The user and group names to look up now, if any of the policy's is not found yet and
    /// none was looked up in the last [`NAMES_RETRY_NS`] (taken as tried at `now_ns`, so only
    /// one caller makes the round).
    pub fn names_due(&mut self, now_ns: u64) -> Option<(Vec<String>, Vec<String>)> {
        let (users, groups) = self.policy.unresolved();
        if users.is_empty() && groups.is_empty() {
            return None;
        }
        if self
            .names_tried_ns
            .is_some_and(|t| now_ns.saturating_sub(t) < NAMES_RETRY_NS)
        {
            return None;
        }
        self.names_tried_ns = Some(now_ns);
        Some((users, groups))
    }

    /// The round's answers (`uids`, `gids`: the names found): the policy takes them; what to
    /// log, if anything (at most once a stretch of rounds that miss the same names).
    pub fn names_found(
        &mut self,
        uids: &BTreeMap<String, u32>,
        gids: &BTreeMap<String, u32>,
    ) -> Option<Names> {
        let missing = self
            .policy
            .resolve(|n| uids.get(n).copied(), |n| gids.get(n).copied());
        if missing.is_empty() {
            let was = !self.names_missing.is_empty();
            self.names_missing.clear();
            return was.then_some(Names::AllFound);
        }
        if missing == self.names_missing {
            return None;
        }
        self.names_missing = missing.clone();
        Some(Names::Missing(missing))
    }

    /// What to do for `who` (the stamp), in `session` (`logind`'s answer for the stamp's app;
    /// `None`: in no session), wanting `wanted`, at `now_ns` on the monotonic clock.
    pub fn decide(
        &self,
        who: &Who,
        session: Option<&SessionReply>,
        wanted: &Wanted,
        now_ns: u64,
    ) -> Decision {
        let action = wanted.action();
        let Some(rule) = self.policy.decide(action, who.uid, &who.all_groups()) else {
            return Decision::Refused;
        };
        if session.is_some() && self.remember.covers((who.app, who.uid), action, now_ns) {
            return Decision::Remembered(rule);
        }
        Decision::Ask(Ask {
            rule,
            ticket: session.map_or([0; 16], |s| s.ticket),
            program: session.map_or_else(
                || "a system service".to_string(),
                |s| format!("session {}", s.session),
            ),
            action: wanted.words(),
        })
    }

    /// `wanted` was granted to `who` under `rule` at `now_ns`: remembered for that user in
    /// that session (its app), if it is in one.
    pub fn granted(
        &mut self,
        who: &Who,
        session: Option<&SessionReply>,
        wanted: &Wanted,
        rule: &Rule,
        now_ns: u64,
    ) {
        if session.is_some() {
            self.remember
                .grant((who.app, who.uid), wanted.action(), now_ns, rule);
        }
    }
}

/// The `GRANT` for one restart of `driver`, counted for the requester's app (ruling K4).
pub fn device_grant<'a>(who: &Who, driver: &'a str) -> Grant<'a> {
    Grant {
        name: driver,
        action: ACTION_RESTART,
        app: who.app,
    }
}

/// How a grant was given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    /// The user's password, checked.
    Password,
    /// The user pressed Enter (`password=no`).
    Confirmed,
    /// Remembered for the session.
    Remembered,
}

/// How a request ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Granted(How),
    RefusedPolicy,
    RefusedPassword,
    Cancelled,
    /// The requester's connection closed (its program ended, or its job was killed) before
    /// it was decided: the box was taken down and nothing was done (ruling T5-I1).
    Withdrawn,
    /// Something it needed failed (never a password or what the box was told).
    Failed(String),
}

/// The line logged: `devices.restart i8042 for test: granted (password)`.
pub fn outcome_line(wanted: &Wanted, user: &str, outcome: &Outcome) -> String {
    let what = match outcome {
        Outcome::Granted(How::Password) => "granted (password)".to_string(),
        Outcome::Granted(How::Confirmed) => "granted (confirmed)".to_string(),
        Outcome::Granted(How::Remembered) => "granted (remembered)".to_string(),
        Outcome::RefusedPolicy => "refused (policy)".to_string(),
        Outcome::RefusedPassword => "refused (password)".to_string(),
        Outcome::Cancelled => "cancelled".to_string(),
        Outcome::Withdrawn => "withdrawn (the requester left)".to_string(),
        Outcome::Failed(why) => format!("failed ({why})"),
    };
    format!("{} {} for {user}: {what}", wanted.action(), wanted.target())
}

/// Where a program `RUN_AS_ROOT` names may lie, in `privd`'s view: the system image's programs
/// (`/bin`, which is `/sys/bin`), the image (`/sys`) and the boot ramdisk's (`/boot`).
const PROGRAM_ROOTS: [&str; 3] = ["/bin/", "/sys/", "/boot/"];

/// The program `RUN_AS_ROOT` names, in `privd`'s view: a bare name is `/bin`'s (the system
/// image's programs; phase 7.7 Task 4); a path must be below `/bin/`, `/sys/` or `/boot/` with
/// no `..`, `.` or empty part, else `None` (task 5 review M4: `privd`'s view also holds its
/// admin paths, which it must never open as a program for someone).
pub fn program_path(path: &str) -> Option<String> {
    if path.is_empty() || path == ".." || path == "." {
        return None;
    }
    if !path.contains('/') {
        return Some(format!("/bin/{path}"));
    }
    let rest = PROGRAM_ROOTS
        .iter()
        .find_map(|root| path.strip_prefix(root))?;
    rest.split('/')
        .all(|part| !part.is_empty() && part != "." && part != "..")
        .then(|| path.to_string())
}

/// The shells `privd` starts as root (by path, as [`program_path`] makes it): only they are
/// given a `job` to start their own programs in (phase 7.5b Task 6, invariant A5).
pub const SHELLS: [&str; 1] = ["/bin/fude"];

/// Whether a root `path` (from [`program_path`]) is a shell, given a `job` of its own: a
/// duplicate of the requester's job, which has no `APP` (`sudo fude`'s programs then run in
/// the job the request came from, under its caps).
pub fn gives_job(path: &str) -> bool {
    SHELLS.contains(&path)
}

/// What the name of a variable the C library's run-time linker acts on starts with
/// (`LD_PRELOAD`, `LD_LIBRARY_PATH`, and whatever a later linker adds).
pub const LD_PREFIX: &str = "LD_";

/// `env` without every variable whose name starts with `LD_` ([`LD_PREFIX`], in exactly that
/// case; `LD_` itself too), the rest in its order: the first of the broker's three locks
/// (phase 7.7 Task 8, invariant A8). Only the name decides: a value is never read, and a
/// name given twice goes twice. The whole family goes, known to the linker or not, so a
/// variable a later linker learns cannot slip through a list.
pub fn strip_ld(mut env: Vec<(String, String)>) -> Vec<(String, String)> {
    env.retain(|(name, _)| !name.starts_with(LD_PREFIX));
    env
}

/// A `RUN_AS_ROOT`'s start-up message as the child gets it: its arguments after the program's
/// own name, its environment without the `LD_*` variables ([`strip_ld`]), its working
/// directory, all text, and the requester's terminal marks (phase 7.5b: which of the streams
/// it passes are the console's). It has no flags: the requester's are not passed on, and
/// `privd` marks the start itself (phase 7.7 Task 8, invariant A8).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartupParts {
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: String,
    pub terminal: u8,
}

/// `bytes` (a start-up message) read, or `None` if it does not decode or is not all text:
/// read before any box is shown (task 5 review M3). The environment comes back without its
/// `LD_*` variables: this is the one road from the requester's message to the child's.
pub fn startup_parts(bytes: &[u8]) -> Option<StartupParts> {
    let startup = sumi_proto::startup::Startup::decode(bytes).ok()?;
    let text = |b: &[u8]| std::str::from_utf8(b).ok().map(str::to_string);
    let args = startup
        .args
        .iter()
        .skip(1)
        .map(|a| text(a))
        .collect::<Option<Vec<_>>>()?;
    let env = startup
        .env
        .iter()
        .map(|(k, v)| Some((text(k)?, text(v)?)))
        .collect::<Option<Vec<_>>>()?;
    Some(StartupParts {
        args,
        env: strip_ld(env),
        cwd: text(startup.cwd)?,
        terminal: startup.terminal,
    })
}

/// The requests waiting for a decision: at most one per requester's app, a session's (ruling
/// T5-I1). Each holds the caller's token `T` (on Sumi: what cancels its worker) until its
/// connection closes or it is done.
#[derive(Debug)]
pub struct Pending<T> {
    by_app: BTreeMap<u64, (u64, Option<T>)>,
}

impl<T> Default for Pending<T> {
    fn default() -> Self {
        Pending {
            by_app: BTreeMap::new(),
        }
    }
}

impl<T> Pending<T> {
    /// Admits a request of `app` on connection `conn`: `BUSY` (and the token back) if one of
    /// that app's is still waiting.
    pub fn admit(&mut self, app: u64, conn: u64, token: T) -> Result<(), (T, Status)> {
        if self.by_app.contains_key(&app) {
            return Err((token, BUSY));
        }
        self.by_app.insert(app, (conn, Some(token)));
        Ok(())
    }

    /// Connection `conn` closed: the tokens of its requests, to cancel them. Each keeps its
    /// app's place until [`Pending::done`], so a program that asks and leaves at once still
    /// waits for its worker before asking again.
    pub fn closed(&mut self, conn: u64) -> Vec<T> {
        self.by_app
            .values_mut()
            .filter(|(c, _)| *c == conn)
            .filter_map(|(_, token)| token.take())
            .collect()
    }

    /// `app`'s request is decided: its place is free, and its token, unless its connection
    /// closed first, comes back.
    pub fn done(&mut self, app: u64) -> Option<T> {
        self.by_app.remove(&app).and_then(|(_, token)| token)
    }

    /// How many are waiting.
    pub fn len(&self) -> usize {
        self.by_app.len()
    }

    /// Whether none is.
    pub fn is_empty(&self) -> bool {
        self.by_app.is_empty()
    }
}

/// The grant for `accounts.change <user>` (ruling T5-I2): a connection `privd` serves that
/// passes on one `SET_PASSWORD` of `user` to `accountd`'s admin node. Any other request, or
/// another user's password, is `AccessDenied` and does not spend it; while one is on its way a
/// second is `BUSY`; one `accountd` refused leaves it usable; one it accepted spends it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PasswordGrant {
    user: String,
    state: GrantState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GrantState {
    Ready,
    Sent,
    Spent,
}

impl PasswordGrant {
    /// The grant for `user`'s password.
    pub fn new(user: &str) -> PasswordGrant {
        PasswordGrant {
            user: user.to_string(),
            state: GrantState::Ready,
        }
    }

    /// The user whose password it sets.
    pub fn user(&self) -> &str {
        &self.user
    }

    /// A request on the grant: `Ok` to pass it on to `accountd` as it is (and wait for
    /// [`PasswordGrant::answered`]), else the status to answer.
    pub fn request(&mut self, msg: &[u8]) -> Result<(), Status> {
        let header = Header::decode(msg)?;
        let denied = from_error(Error::AccessDenied);
        if header.ordinal != SET_PASSWORD {
            return Err(denied);
        }
        let set = SetPassword::decode(msg)?;
        match self.state {
            GrantState::Spent => Err(denied),
            _ if set.name != self.user => Err(denied),
            GrantState::Sent => Err(BUSY),
            GrantState::Ready => {
                self.state = GrantState::Sent;
                Ok(())
            }
        }
    }

    /// `accountd` answered the request passed on with `status`.
    pub fn answered(&mut self, status: Status) {
        self.state = if status == OK {
            GrantState::Spent
        } else {
            GrantState::Ready
        };
    }

    /// Whether it was used.
    pub fn spent(&self) -> bool {
        self.state == GrantState::Spent
    }
}
