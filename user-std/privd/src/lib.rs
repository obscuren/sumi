//! `privd`, the privilege service (consoles spec §16.5; plan 7d Task 5): the parts with no
//! system calls, tested on the host. The program (`main.rs`) runs them on Sumi.
//!
//! - [`Wanted`]: what a request asks for (an action of the policy file and its target).
//! - [`Privilege`]: the policy (`/boot/etc/policy.conf`, [`sumi_policy`]) and the grants it
//!   remembers per session. [`Privilege::decide`] takes the requester as the kernel's stamp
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

/// The policy and what it remembers.
#[derive(Debug, Default)]
pub struct Privilege {
    policy: Policy,
    remember: Remember,
}

impl Privilege {
    /// With `policy` (its names resolved), remembering nothing yet.
    pub fn new(policy: Policy) -> Privilege {
        Privilege {
            policy,
            remember: Remember::default(),
        }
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
        if let Some(s) = session
            && self.remember.covers(s.session, action, now_ns)
        {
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

    /// `wanted` was granted under `rule` at `now_ns`: remembered for the session, if any.
    pub fn granted(
        &mut self,
        session: Option<&SessionReply>,
        wanted: &Wanted,
        rule: &Rule,
        now_ns: u64,
    ) {
        if let Some(s) = session {
            self.remember
                .grant(s.session, wanted.action(), now_ns, rule);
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

/// The program `RUN_AS_ROOT` names, in `privd`'s view (which holds only `/boot`): a bare name
/// is `/boot/bin`'s.
pub fn program_path(path: &str) -> String {
    if path.contains('/') {
        path.to_string()
    } else {
        format!("/boot/bin/{path}")
    }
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
