//! `privd`, the privilege service (consoles spec §16.5; plan 7d Task 5): the parts with no
//! system calls, tested on the host. The program (`main.rs`) runs them on Sumi.
//!
//! - [`Wanted`]: what a request asks for (an action of the policy file and its target).
//! - [`Privilege`]: the policy (`/boot/etc/policy.conf`, [`sumi_policy`]), the grants it
//!   remembers per session and user, and the policy's names not found yet
//!   ([`Privilege::names_due`]: looked up again, at most once every [`NAMES_RETRY_NS`], until
//!   found, final review I2). [`Privilege::decide`] takes the requester as the kernel's stamp
//!   says ([`Who`]), its groups as `accountd` has them now (phase 7.6 Task 1, I10), and the
//!   session `logind` names for the stamp's app, never anything the
//!   request carries (Review Focus 4): the box goes on that session's screen, or on the screen
//!   in front for a requester in no session. Root is asked like anyone (N10).
//! - [`device_grant`]: the `GRANT` asked of `devd`, which counts for the requester's app
//!   (ruling K4); [`net_grant`]: the `GRANT` asked of `netd` for `net.listen` and
//!   `net.configure` (phase 11 spec §5.4), counted for the requester's app the same way.
//! - [`Pending`]: at most one request waiting per session, that is per requester's app
//!   (ruling T5-I1): one program cannot hold every other user's box away; a request whose
//!   connection closes is cancelled.
//! - [`AccountGrant`]: the grant for an account action, which `privd` serves itself: one
//!   request of the kind and for the user the box named, nothing else (ruling T5-I2; phase
//!   7.6 spec §5.2, rulings 76-C8 K1 and I3: `accounts.change` passes one `SET_PASSWORD`,
//!   `accounts.add` one `ADD_USER` of the fixed shape [`AccountGrant`] says, from which `privd`
//!   builds its own ([`add_user_request`]), `accounts.remove` one `REMOVE_USER`,
//!   `accounts.groups` one `SET_GROUPS` with exactly the box's list).
//! - [`AccountChanges`]: one account change (add, remove, groups) at a time, from its
//!   request to its grant's end; a second is `BUSY` before any box (pre-flight A6).
//! - [`outcome_line`]: the line logged for each decision (`LOG_INFO`).
//! - `processes.list` (phase 7.6 spec §5.4, `ps -a`): at most [`PROCESS_LIST_MAX`] processes,
//!   in [`process_list_parts`], written on a fresh channel whose other end is the grant;
//!   `net.sockets` (phase 11 milestone 4, plan decision 5, `net sockets -a`): `netd`'s answer to
//!   `Sockets` on `/admin/net` as one message ([`socket_list_snapshot`]), the same way;
//!   [`Snapshots`]: at most [`SNAPSHOTS_PER_APP`] unread of either per requesting app.
//! - A root program (phase 7.6 Task 1; invariant A8): [`root_environment`] (a fresh
//!   environment, as Linux's `sudo` makes with `env_reset`), [`box_command`] (the command line
//!   the box shows), [`RootViews`] (at most [`ROOT_PROGRAMS_PER_APP`] live views per
//!   requesting app), [`program_path`] and [`gives_job`].

use std::borrow::Cow;
use std::collections::BTreeMap;

use sumi_abi::{Error, ProcessInfo};
use sumi_policy::{Policy, Remember, Rule};
use sumi_proto::accounts::{
    ADD_USER, AddUser, REMOVE_USER, RemoveUser, SET_GROUPS, SET_PASSWORD, SetGroups, SetPassword,
    User,
};
use sumi_proto::devices::{ACTION_RESTART, Grant};
use sumi_proto::header::Header;
use sumi_proto::net::{self, Action, IFACE_NAME_MAX, Proto};
use sumi_proto::privilege::{
    ACCOUNTS_ADD, ACCOUNTS_CHANGE, ACCOUNTS_GROUPS, ACCOUNTS_REMOVE, DEVICES_RESTART,
    NET_CONFIGURE, NET_LISTEN, NET_SOCKETS, PROCESSES_LIST, PROCESSES_PER_PART, ProcessesPart,
    RUN_AS_ROOT_ACTION,
};
use sumi_proto::screen::Ticket;
use sumi_proto::sessions::SessionReply;
use sumi_proto::{BAD_MESSAGE, BUSY, OK, Status, UNAVAILABLE, UNSUPPORTED, from_error};

#[cfg(test)]
mod tests;

/// The requester, from the kernel's stamp on its message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Who {
    /// From the kernel lookup of the stamped sender PID.
    pub image_tag: u64,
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
    Kura {
        request: sumi_proto::kura::Request,
        pid: u64,
    },
    /// `devices.restart <driver>`.
    Restart(String),
    /// `accounts.change <user>`: setting that user's password and nothing else (ruling
    /// T5-I2).
    SetPassword(String),
    /// `accounts.add <user>` (phase 7.6 spec §5.2): adding that user, as `privd` builds it
    /// (ruling 76-C8 K1).
    AddUser(String),
    /// `accounts.remove <user>`, or `<user> -r` (`files`: the home is removed whatever it
    /// holds; ruling 76-C2).
    RemoveUser {
        name: String,
        files: bool,
    },
    /// `accounts.groups <user> <list>`: the user's supplementary groups become exactly
    /// `groups` (`-` in the target: none; ruling 76-C8 I3).
    SetGroups {
        name: String,
        groups: Vec<String>,
    },
    /// `run-as-root <program>` (only through `RUN_AS_ROOT`): the program as the request names
    /// it (the log's target), and its command line as the box shows it ([`box_command`];
    /// phase 7.6 Task 1, ruling 76-C8 I2, pre-flight A7).
    RunAsRoot {
        program: String,
        command: String,
    },
    /// `processes.list` (phase 7.6 spec §5.4, `ps -a`; no target): one snapshot of every
    /// process on the system, through the `process_list` handle only `privd` holds; never the
    /// handle itself.
    ListProcesses,
    Power {
        restart: bool,
    },
    /// `net.listen <proto>:<port>` (phase 11 spec §5.4): `netd`'s listen grant for that
    /// protocol and port (1 to 65535), counted for the requester's app.
    NetListen {
        proto: Proto,
        port: u16,
    },
    /// `net.configure <iface>`: `netd`'s configure grant for that interface (`net` and one
    /// or more decimal digits, at most `IFACE_NAME_MAX` bytes).
    NetConfigure {
        iface: String,
    },
    /// `net.sockets` (phase 11 milestone 4, plan decision 5, `net sockets -a`; no target): one
    /// snapshot of every app's network sockets, as `netd` answers `Sockets` on `/admin/net`,
    /// which only `privd`'s view keeps; never a connection to that node.
    ListSockets,
}

impl Wanted {
    /// A `REQUEST`'s action and target: `UNSUPPORTED` for an action it cannot ask for,
    /// `BAD_MESSAGE` for a target that action cannot have.
    pub fn from_request(action: &str, target: &str) -> Result<Wanted, Status> {
        match action {
            // `kura.maintenance` (6I-5): pool status, check, scrub, copies and protection. A
            // check's poll and the public state are never targets (`from_target` refuses them
            // or `kurafsd` refuses to prepare them).
            "kura.snap" | "kura.volume" | "kura.quota" | "kura.usage" | "kura.clean"
            | "kura.purge" | "kura.maintenance" => {
                let request = sumi_proto::kura::Request::from_target(action, target)?;
                // A check is approved once, to start; its polls carry only the token.
                if request.op == sumi_proto::kura::Op::Check && request.value != 0 {
                    return Err(BAD_MESSAGE);
                }
                Ok(Self::Kura { request, pid: 0 })
            }
            sumi_proto::privilege::SYSTEM_POWER => match target {
                "shutdown" => Ok(Wanted::Power { restart: false }),
                "reboot" => Ok(Wanted::Power { restart: true }),
                _ => Err(BAD_MESSAGE),
            },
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
            ACCOUNTS_ADD => sumi_accounts::files::valid_name(target)
                .then(|| Wanted::AddUser(target.to_string()))
                .ok_or(BAD_MESSAGE),
            ACCOUNTS_REMOVE => {
                let words: Vec<&str> = target.split(' ').collect();
                match words.as_slice() {
                    [name] if valid_name(name) => Ok(Wanted::RemoveUser {
                        name: name.to_string(),
                        files: false,
                    }),
                    [name, "-r"] if valid_name(name) => Ok(Wanted::RemoveUser {
                        name: name.to_string(),
                        files: true,
                    }),
                    _ => Err(BAD_MESSAGE),
                }
            }
            ACCOUNTS_GROUPS => {
                let words: Vec<&str> = target.split(' ').collect();
                let [name, list] = words.as_slice() else {
                    return Err(BAD_MESSAGE);
                };
                if !valid_name(name) {
                    return Err(BAD_MESSAGE);
                }
                let groups: Vec<String> = if *list == NO_GROUPS {
                    Vec::new()
                } else {
                    list.split(',').map(str::to_string).collect()
                };
                let distinct = groups
                    .iter()
                    .enumerate()
                    .all(|(i, g)| valid_name(g) && !groups[..i].contains(g));
                distinct
                    .then(|| Wanted::SetGroups {
                        name: name.to_string(),
                        groups,
                    })
                    .ok_or(BAD_MESSAGE)
            }
            PROCESSES_LIST if target.is_empty() => Ok(Wanted::ListProcesses),
            PROCESSES_LIST => Err(BAD_MESSAGE),
            NET_LISTEN => {
                let (proto, port) = target.split_once(':').ok_or(BAD_MESSAGE)?;
                let proto = match proto {
                    "tcp" => Proto::Tcp,
                    "udp" => Proto::Udp,
                    _ => return Err(BAD_MESSAGE),
                };
                // Decimal digits only (no sign, no space, no leading zero, as `sumi-config`),
                // 1 to 65535.
                let port = (!port.is_empty()
                    && port.len() <= 5
                    && !port.starts_with('0')
                    && port.bytes().all(|b| b.is_ascii_digit()))
                .then(|| port.parse::<u16>().ok())
                .flatten()
                .filter(|&p| p != 0)
                .ok_or(BAD_MESSAGE)?;
                Ok(Wanted::NetListen { proto, port })
            }
            NET_CONFIGURE => iface_name(target)
                .then(|| Wanted::NetConfigure {
                    iface: target.to_string(),
                })
                .ok_or(BAD_MESSAGE),
            NET_SOCKETS if target.is_empty() => Ok(Wanted::ListSockets),
            NET_SOCKETS => Err(BAD_MESSAGE),
            _ => Err(UNSUPPORTED),
        }
    }

    /// Whether it changes an account's existence or groups: one such change at a time
    /// ([`AccountChanges`]). A password is not (`accounts.change` sets one hash).
    pub fn is_account_change(&self) -> bool {
        matches!(
            self,
            Wanted::AddUser(_) | Wanted::RemoveUser { .. } | Wanted::SetGroups { .. }
        )
    }

    /// Whether its grant is a snapshot on a fresh channel `privd` made (`processes.list`,
    /// `net.sockets`): those count against [`SNAPSHOTS_PER_APP`] unread per requesting app
    /// together ([`Snapshots`]).
    pub fn is_snapshot(&self) -> bool {
        matches!(self, Wanted::ListProcesses | Wanted::ListSockets)
    }

    /// `run-as-root <path>` with `args` (a `RUN_AS_ROOT`'s program and its arguments after
    /// its own name): the program as asked, which the log names, and the command line the box
    /// shows ([`box_command`]; pre-flight A7). `BAD_MESSAGE` if the program holds a character
    /// the box would mark ([`box_hides`]: a control or format character), as the log's word
    /// must not; in an argument such a character is shown marked (final fix wave, ruling
    /// 76-final-B).
    pub fn run_as_root(path: &str, args: &[String]) -> Result<Wanted, Status> {
        if path.chars().any(box_hides) {
            return Err(BAD_MESSAGE);
        }
        Ok(Wanted::RunAsRoot {
            program: path.to_string(),
            command: box_command(path, args),
        })
    }

    /// The policy file's action.
    pub fn action(&self) -> &'static str {
        match self {
            Wanted::Kura { request, .. } => request.op.action(),
            Wanted::Restart(_) => DEVICES_RESTART,
            Wanted::SetPassword(_) => ACCOUNTS_CHANGE,
            Wanted::AddUser(_) => ACCOUNTS_ADD,
            Wanted::RemoveUser { .. } => ACCOUNTS_REMOVE,
            Wanted::SetGroups { .. } => ACCOUNTS_GROUPS,
            Wanted::RunAsRoot { .. } | Wanted::Power { .. } => RUN_AS_ROOT_ACTION,
            Wanted::ListProcesses => PROCESSES_LIST,
            Wanted::NetListen { .. } => NET_LISTEN,
            Wanted::NetConfigure { .. } => NET_CONFIGURE,
            Wanted::ListSockets => NET_SOCKETS,
        }
    }

    /// The target, as the request gave it: a driver, a user (`bob`, `bob -r`, `bob
    /// admin,video`, `bob -`), a program (never a `RUN_AS_ROOT`'s arguments: the log, which
    /// sessions read, names the program only; pre-flight A7).
    pub fn target(&self) -> Cow<'_, str> {
        match self {
            Wanted::Restart(t) | Wanted::SetPassword(t) | Wanted::AddUser(t) => Cow::Borrowed(t),
            Wanted::RemoveUser { name, files: false } => Cow::Borrowed(name),
            Wanted::RemoveUser { name, files: true } => Cow::Owned(format!("{name} -r")),
            Wanted::SetGroups { name, groups } if groups.is_empty() => {
                Cow::Owned(format!("{name} {NO_GROUPS}"))
            }
            Wanted::SetGroups { name, groups } => {
                Cow::Owned(format!("{name} {}", groups.join(",")))
            }
            Wanted::RunAsRoot { program, .. } => Cow::Borrowed(program),
            Wanted::Power { restart } => {
                Cow::Borrowed(if *restart { "reboot" } else { "shutdown" })
            }
            Wanted::Kura { request, .. } => Cow::Owned(request.description()),
            Wanted::ListProcesses | Wanted::ListSockets => Cow::Borrowed(""),
            Wanted::NetListen { proto, port } => {
                Cow::Owned(format!("{}:{port}", proto_word(*proto)))
            }
            Wanted::NetConfigure { iface } => Cow::Borrowed(iface),
        }
    }

    /// What the box says it wants to do.
    pub fn words(&self) -> String {
        match self {
            Wanted::Kura { request, .. } => format!("Kura {}", request.description()),
            Wanted::Restart(d) => format!("restart the driver {d}"),
            Wanted::SetPassword(u) => format!("set the password of {u}"),
            Wanted::AddUser(u) => format!("add user {u}"),
            Wanted::RemoveUser { name, files: false } => format!("remove user {name}"),
            Wanted::RemoveUser { name, files: true } => {
                format!("remove user {name} and his files")
            }
            Wanted::SetGroups { name, groups } if groups.is_empty() => {
                format!("set the groups of {name} to none")
            }
            Wanted::SetGroups { name, groups } => {
                format!("set the groups of {name} to {}", groups.join(", "))
            }
            Wanted::RunAsRoot { command, .. } => format!("run {command} as root"),
            Wanted::Power { restart } => if *restart {
                "restart this computer now"
            } else {
                "shut down this computer now"
            }
            .into(),
            Wanted::ListProcesses => "list every process".to_string(),
            Wanted::NetListen { proto, port } => {
                format!("allow listening on {} port {port}", proto_word(*proto))
            }
            Wanted::NetConfigure { iface } => format!("change the network settings of {iface}"),
            Wanted::ListSockets => "list every program's network connections".to_string(),
        }
    }
}

/// `tcp` or `udp`, as `net.listen`'s target and box name them.
fn proto_word(proto: Proto) -> &'static str {
    match proto {
        Proto::Tcp => "tcp",
        Proto::Udp => "udp",
    }
}

/// Whether `name` is an interface's name as `net.configure` takes it: `netd`'s rule for a
/// configure grant (`netd::conf::iface_name`), `net` and one or more decimal digits, at most
/// `IFACE_NAME_MAX` bytes, so a name `netd` would refuse is refused before the box is shown
/// (`netd` still decides which interfaces there are).
fn iface_name(name: &str) -> bool {
    name.len() <= IFACE_NAME_MAX
        && name
            .strip_prefix("net")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// What `accounts.groups`' target says for no supplementary groups.
pub const NO_GROUPS: &str = "-";

/// A user's or a group's name, as the account files allow it.
fn valid_name(name: &str) -> bool {
    sumi_accounts::files::valid_name(name)
}

/// What the admin box is to ask.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ask {
    pub rule: Rule,
    /// The screen: the session's, or zeros (the screen in front).
    pub ticket: Ticket,
    /// `<program> wants to <action>`: immutable executable identity or an explicit fallback.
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
    /// An account change the box could not show whole (`<program> wants to <action>` would
    /// not fit `dispd`'s three rows, [`sumi_style::admin_box::fits`]): refused before any box
    /// (phase 7.6 Task 2b, review I1, ruling 76-T2b-wrap).
    TooLong,
}

/// Whether the admin box can be asked to show `<program> wants to <action>` in full: the
/// line fits `dispd`'s three rows ([`sumi_style::admin_box::fits`]), and the program and the
/// action fit the `PROMPT` that carries them (`PROGRAM_MAX`, `PROMPT_ACTION_MAX` bytes; ruling
/// 76-T2b-wire: a line with runs of spaces can wrap into three rows and still be too many
/// bytes).
pub fn box_shows(program: &str, action: &str) -> bool {
    use sumi_proto::screen::{PROGRAM_MAX, PROMPT_ACTION_MAX};
    program.len() <= PROGRAM_MAX
        && action.len() <= PROMPT_ACTION_MAX
        && sumi_style::admin_box::fits(&box_line(program, action))
}

/// The admin box's line naming the action, as `dispd` draws it (wrapped over at most three
/// rows, [`sumi_style::admin_box::wrap`]).
pub fn box_line(program: &str, action: &str) -> String {
    format!("{program} wants to {action}")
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

    /// What to do for `who` (the stamp), whose groups `accountd` says are `current` now
    /// (`GROUPS_OF` of the stamp's uid, the primary group included; `None`: no answer), in
    /// `session` (`logind`'s answer for the stamp's app; `None`: in no session), wanting
    /// `wanted`, at `now_ns` on the monotonic clock.
    ///
    /// The policy's group test sees only the groups both in the stamp and in `current`
    /// (phase 7.6 Task 1, ruling 76-C8 I10): a user taken out of a group since his login is
    /// out of it here at once, as Linux's `sudo` reads the group database at each run, and
    /// `None` passes no group test (it fails closed). The uid is the stamp's, never a field
    /// of the request (N10). A `user=` line still matches by the stamp's uid.
    pub fn decide(
        &self,
        who: &Who,
        current: Option<&[u32]>,
        session: Option<&SessionReply>,
        wanted: &Wanted,
        now_ns: u64,
    ) -> Decision {
        if matches!(wanted, Wanted::Power { .. })
            && session.is_none_or(|s| s.console != sumi_proto::sessions::GRAPHICAL)
        {
            return Decision::Refused;
        }
        let action = wanted.action();
        let groups: Vec<u32> = who
            .all_groups()
            .into_iter()
            .filter(|g| current.is_some_and(|c| c.contains(g)))
            .collect();
        let Some(rule) = self.policy.decide(action, who.uid, &groups) else {
            return Decision::Refused;
        };
        let kura = matches!(wanted, Wanted::Kura { .. });
        if kura && (!rule.password || rule.remember_ns != 0) {
            return Decision::Refused;
        }
        if !kura
            && session.is_some_and(|s| s.console != sumi_proto::sessions::GRAPHICAL)
            && self.remember.covers(
                (who.app, who.uid),
                action,
                remember_target(wanted).as_deref(),
                now_ns,
            )
        {
            return Decision::Remembered(rule);
        }
        let ask = Ask {
            rule,
            ticket: session.map_or([0; 16], |s| s.ticket),
            program: sumi_abi::system_image(who.image_tag)
                .unwrap_or(LONGEST_PROGRAM)
                .to_string(),
            action: wanted.words(),
        };
        // An account change is granted for exactly what the box names (ruling 76-C8 I3, K1):
        // one whose line `dispd` would cut, even over its three rows, is refused, never shown
        // in part (review I1, ruling 76-T2b-wrap).
        let account = matches!(wanted, Wanted::SetPassword(_)) || wanted.is_account_change();
        if (account || kura) && !box_shows(&ask.program, &ask.action) {
            return Decision::TooLong;
        }
        Decision::Ask(ask)
    }

    /// Whether the policy's line for `wanted`'s action matches the account `uid` with `groups`
    /// (as `accountd` gives them now): the policy test of a Shut down… before login (phase
    /// 9.11 K1c, decision 11), which has no requester's stamp to test, only the typed and
    /// verified administrator's account.
    pub fn admits(&self, wanted: &Wanted, uid: u32, groups: &[u32]) -> bool {
        self.policy.decide(wanted.action(), uid, groups).is_some()
    }

    /// `wanted` was granted to `who` under `rule` at `now_ns`: remembered for that user in
    /// that session (its app), if it is in one.
    ///
    /// What is remembered is the action and, for `devices.restart`, `net.listen` and
    /// `net.configure`, its target ([`remember_target`], ruling R4): `net.listen tcp:8080`
    /// does not cover `tcp:8081` or `udp:8080`, nor `devices.restart i8042` cover `rtc`. Every
    /// other action is remembered by the action alone.
    pub fn granted(
        &mut self,
        who: &Who,
        session: Option<&SessionReply>,
        wanted: &Wanted,
        rule: &Rule,
        now_ns: u64,
    ) {
        // Desktop administrative requests always require one trusted action.
        if session.is_some_and(|s| s.console != sumi_proto::sessions::GRAPHICAL) {
            self.remember.grant(
                (who.app, who.uid),
                wanted.action(),
                remember_target(wanted).as_deref(),
                now_ns,
                rule,
            );
        }
    }
}

/// The target a remembered approval of `wanted` names (ruling R4): the driver, the protocol
/// and port, the interface; `None` for every other action, which is remembered by the action
/// alone (`run-as-root`, `processes.list`, `net.sockets`).
fn remember_target(wanted: &Wanted) -> Option<String> {
    matches!(
        wanted,
        Wanted::Restart(_) | Wanted::NetListen { .. } | Wanted::NetConfigure { .. }
    )
    .then(|| wanted.target().into_owned())
}

/// How long a refused Shut down… before login waits before it is answered (phase 9.11 K1c,
/// owner decision 11): `logind`'s login failure delay (`dialogue::DELAY_NS`, 2 s), whatever
/// was refused.
pub const REFUSAL_DELAY_NS: u64 = 2_000_000_000;

/// Why a Shut down… before login was refused: for the log only. Every one of them is answered
/// the same (`ACCESS_DENIED` after [`REFUSAL_DELAY_NS`]), so the box shows one error for an
/// unknown name, a non-administrator and a wrong password (decision 11).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The typed name is no account name (`files::valid_name`): nothing was asked.
    BadName,
    /// `VERIFY` refused the name and the password: an unknown name (`accountd` verifies a
    /// dummy hash for it) or a wrong password, which nobody may tell apart.
    Password,
    /// The password is right, but the policy's power line does not match the account with the
    /// groups `accountd` gives it now.
    Policy,
    /// A check could not be made (`accountd` did not answer); refused like the others.
    Failed(String),
}

/// What a Shut down… asked on the power route wants: `Ask::action`, a fixed power action
/// (decision 2); `BAD_MESSAGE` for anything else.
pub fn power_wanted(action: u8) -> Result<Wanted, Status> {
    use sumi_proto::screen::power::{ACTION_POWER_OFF, ACTION_REBOOT};
    match action {
        ACTION_POWER_OFF => Ok(Wanted::Power { restart: false }),
        ACTION_REBOOT => Ok(Wanted::Power { restart: true }),
        _ => Err(BAD_MESSAGE),
    }
}

/// Decides a Shut down… or Restart asked by `dispd`'s own box on the greeter or the lock
/// screen (phase 9.11 K1c, owner decision 11; invariants O2, A6): `name` is the administrator's
/// name as typed, never a session's, a ticket's or a stamp's. `verify` checks the password of
/// a name with `accountd`'s `VERIFY` and gives the account's uid (`None`: refused);
/// `groups_of` gives that uid's groups as `accountd` has them now (`None`: no answer);
/// `admits` is the policy's word on that uid with those groups ([`Privilege::admits`] of the
/// [`Wanted::Power`] asked: the `sudo` rule, [`RUN_AS_ROOT_ACTION`]). Passes only if the
/// password is right and the policy admits the account. The locked user, if any, plays no
/// part. (No lock is held across `verify`, which may wait for `accountd`'s rate limit.)
pub fn power_before_login(
    name: &str,
    verify: impl FnOnce(&str) -> Result<Option<u32>, String>,
    groups_of: impl FnOnce(u32) -> Option<Vec<u32>>,
    admits: impl FnOnce(u32, &[u32]) -> bool,
) -> Result<u32, Refusal> {
    if !valid_name(name) {
        return Err(Refusal::BadName);
    }
    let uid = match verify(name) {
        Ok(Some(uid)) => uid,
        Ok(None) => return Err(Refusal::Password),
        Err(why) => return Err(Refusal::Failed(why)),
    };
    // Live membership (as O2 and A6 have it): only `accountd`'s answer now counts; no answer
    // passes no group test.
    let Some(groups) = groups_of(uid) else {
        return Err(Refusal::Failed("groups: no answer".into()));
    };
    if !admits(uid, &groups) {
        return Err(Refusal::Policy);
    }
    Ok(uid)
}

/// The line logged for a Shut down… before login: `system.power shutdown before login for
/// jeff: granted (password)`. A refused one names nobody: the name might be a password typed
/// into the User field (as `logind` never logs one, ruling T4-I1).
pub fn before_login_line(wanted: &Wanted, outcome: Result<&str, &Refusal>) -> String {
    let what = sumi_proto::privilege::SYSTEM_POWER;
    let target = wanted.target();
    match outcome {
        Ok(name) => format!("{what} {target} before login for {name}: granted (password)"),
        Err(Refusal::Failed(why)) => format!("{what} {target} before login: refused ({why})"),
        Err(_) => format!("{what} {target} before login: refused"),
    }
}

/// Reads a message from the power route: `ASK` from `owner` (the stamp of `dispd`'s answer to
/// the route, noted when the route was handed over) with no handles, else `BAD_MESSAGE` (a
/// message any other process wrote, which cannot happen while only `dispd` holds the other
/// end, is never decided). Gives its header (the `txid` to answer under) and the ask.
pub fn route_ask<'a>(
    owner: &sumi_abi::Stamp,
    stamp: &sumi_abi::Stamp,
    handles: u32,
    msg: &'a [u8],
) -> Result<(Header, sumi_proto::screen::power::Ask<'a>), Status> {
    if stamp != owner || handles != 0 {
        return Err(BAD_MESSAGE);
    }
    let header = Header::decode(msg)?;
    if header.txid == 0 {
        return Err(BAD_MESSAGE);
    }
    let ask = sumi_proto::screen::power::Ask::decode(msg)?;
    Ok((header, ask))
}

/// The `GRANT` for one restart of `driver`, counted for the requester's app (ruling K4).
pub fn device_grant<'a>(who: &Who, driver: &'a str) -> Grant<'a> {
    Grant {
        name: driver,
        action: ACTION_RESTART,
        app: who.app,
    }
}

/// The `GRANT` asked of `netd` on `/admin/net` for `wanted` (`net.listen` or
/// `net.configure`), counted for `who`'s app, the app that will hold it (as
/// [`device_grant`]); `None` for any other action.
pub fn net_grant(who: &Who, wanted: &Wanted) -> Option<net::Grant> {
    let action = match wanted {
        Wanted::NetListen { proto, port } => Action::Listen {
            proto: *proto,
            port: *port,
        },
        Wanted::NetConfigure { iface } => Action::Configure {
            iface: iface.clone(),
        },
        _ => return None,
    };
    Some(net::Grant {
        action,
        app: who.app,
    })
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
    /// A valid request resolved to no eligible target before approval.
    NoTarget,
    Granted(How),
    RefusedPolicy,
    RefusedPassword,
    Cancelled,
    /// The requester's connection closed (its program ended, or its job was killed) before
    /// it was decided: the box was taken down and nothing was done (ruling T5-I1).
    Withdrawn,
    /// An account change the box could not show whole ([`Decision::TooLong`]).
    TooLong,
    /// Refused before any box. The app already holds [`SNAPSHOTS_PER_APP`] unread process
    /// or socket lists, or Kura preparation returned `BUSY`.
    Busy(String),
    /// Something it needed failed (never a password or what the box was told).
    Failed(String),
}

/// Classify a Kura preparation error for the audit log before any prompt. `BUSY`
/// identifies a refusal at this step alone. It says nothing about the cause or
/// whether the caller will retry. The caller receives the original status.
pub fn kura_prepare_failure(status: Status) -> Outcome {
    match status {
        BUSY => Outcome::Busy("Kura preparation busy".into()),
        sumi_proto::NOT_FOUND => Outcome::NoTarget,
        _ => Outcome::Failed("Kura plan rejected".into()),
    }
}

/// The line logged: `devices.restart i8042 for test: granted (password)`.
pub fn outcome_line(wanted: &Wanted, user: &str, outcome: &Outcome) -> String {
    let what = match outcome {
        Outcome::NoTarget => "no eligible target".to_string(),
        Outcome::Granted(How::Password) => "granted (password)".to_string(),
        Outcome::Granted(How::Confirmed) => "granted (confirmed)".to_string(),
        Outcome::Granted(How::Remembered) => "granted (remembered)".to_string(),
        Outcome::RefusedPolicy => "refused (policy)".to_string(),
        Outcome::RefusedPassword => "refused (password)".to_string(),
        Outcome::Cancelled => "cancelled".to_string(),
        Outcome::Withdrawn => "withdrawn (the requester left)".to_string(),
        Outcome::TooLong => "refused (too long to show in the box)".to_string(),
        Outcome::Busy(why) => format!("refused ({why})"),
        Outcome::Failed(why) => format!("failed ({why})"),
    };
    format!("{} {} for {user}: {what}", wanted.action(), wanted.target())
}

/// Where a program `RUN_AS_ROOT` names may lie, in `privd`'s view: the system image's programs
/// (`/bin`, and `/sys/bin`, which is the same folder: N11) and the boot ramdisk's (`/boot`).
/// Not the rest of `/sys` (phase 7.6 Task 1, ruling 76-D4): a library or a data file of the
/// image is no program.
pub const PROGRAM_ROOTS: [&str; 3] = ["/bin/", "/sys/bin/", "/boot/"];

/// The program `RUN_AS_ROOT` names, in `privd`'s view: a bare name is `/bin`'s (the system
/// image's programs; phase 7.7 Task 4); a path must be below `/bin/`, `/sys/bin/` or `/boot/`
/// with no `..`, `.` or empty part, else `None` (task 5 review M4: `privd`'s view also holds
/// its admin paths, and since phase 7.6 Task 1 `/tmp` and `/home`, which it must never open
/// as a program for someone).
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
/// the job the request came from, under its caps). `/sys/bin/X` is `/bin/X` (N11), so it is
/// compared as that (phase 7.6 Task 1, ruling 76-D4).
pub fn gives_job(path: &str) -> bool {
    let bin = path
        .strip_prefix("/sys")
        .filter(|rest| rest.starts_with("/bin/"));
    SHELLS.contains(&bin.unwrap_or(path))
}

/// The most live views of root programs one requesting app may hold (phase 7.6 Task 1, ruling
/// 76-C8 I9; final fix wave, review I-A, ruling 76-final-A): each root program runs in a view
/// `privd` derived, which counts for `privd`'s own app at `nsd` (64 at most,
/// `CONNECTIONS_PER_APP` in `sumi-ns`) until its last connection closes, also after the
/// program itself ended (its background children hold it). So one session alone may not hold
/// them all: the cap counts the views ([`RootViews`]), not the processes.
pub const ROOT_PROGRAMS_PER_APP: usize = 8;

/// The most unread snapshots (`processes.list`'s process lists and, since phase 11 milestone
/// 4, `net.sockets`' socket lists, counted together) one requesting app may hold at once
/// (phase 7.6 Task 4c fix round 1, ruling 76-T4c-snap): each is a channel `privd` made,
/// charged to `privd`'s job with what it holds (a process list up to about 1.4 MiB, a socket
/// list one message) until the requester closes its end, so without a bound one session could
/// use up `privd`'s kernel bytes and every user's `sudo` and admin actions with them.
pub const SNAPSHOTS_PER_APP: usize = 2;

/// Why a `processes.list` or `net.sockets` past [`SNAPSHOTS_PER_APP`] is refused (its outcome
/// line's words).
pub fn snapshots_busy() -> String {
    format!("{SNAPSHOTS_PER_APP} unread process or socket lists of this session")
}

/// What `privd` holds for each requesting app, at most `MAX` at once: admitted before it is
/// made, given back ([`PerApp::ended`]) when it ends (the serving loop watches each on its
/// port) or was never made.
#[derive(Debug, Default)]
pub struct PerApp<const MAX: usize> {
    live: BTreeMap<u64, usize>,
}

/// The unread process and socket lists per requesting app ([`SNAPSHOTS_PER_APP`] at most
/// each, of both together).
/// `privd` admits one before it takes the snapshot, keeps its own end of the list's channel
/// and calls [`PerApp::ended`] when the requester's end closes (`PEER_CLOSED` on `privd`'s,
/// watched on its port: the reader closed it, or every process holding it ended) or when the
/// snapshot failed.
pub type Snapshots = PerApp<SNAPSHOTS_PER_APP>;

impl<const MAX: usize> PerApp<MAX> {
    /// One more for `app`: `BUSY` if it has `MAX`.
    pub fn admit(&mut self, app: u64) -> Result<(), Status> {
        let n = self.live.entry(app).or_insert(0);
        if *n >= MAX {
            return Err(BUSY);
        }
        *n += 1;
        Ok(())
    }

    /// One of `app`'s ended (or was never made).
    pub fn ended(&mut self, app: u64) {
        if let Some(n) = self.live.get_mut(&app) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                self.live.remove(&app);
            }
        }
    }

    /// Whether `app` has as many as it may (a request is refused before any box then).
    pub fn full(&self, app: u64) -> bool {
        self.live.get(&app).is_some_and(|&n| n >= MAX)
    }
}

/// The views of the root programs per requesting app, at most [`ROOT_PROGRAMS_PER_APP`] each
/// (final fix wave, review I-A, ruling 76-final-A). `privd` admits a start before it makes
/// anything ([`RootViews::admit`]), then holds the view's token once the view is derived
/// ([`RootViews::made`]: a `READ` duplicate of the quota the view's deposit is paid from), or
/// gives the place back if no view was made ([`RootViews::unmade`]). A place is held from then
/// until the view has ended, whatever became of the program: `nsd` frees a view's deposit when
/// its last connection closes, and [`RootViews::forget_ended`] (before each admission, with the
/// quota's `quota_used` at 0 as "ended") forgets every view that has, app by app.
#[derive(Debug)]
pub struct RootViews<T> {
    apps: BTreeMap<u64, AppViews<T>>,
}

/// One app's places: starts admitted whose view is not made yet, and the views made.
#[derive(Debug)]
struct AppViews<T> {
    starting: usize,
    views: Vec<T>,
}

impl<T> Default for RootViews<T> {
    fn default() -> RootViews<T> {
        RootViews {
            apps: BTreeMap::new(),
        }
    }
}

impl<T> RootViews<T> {
    /// A place for `app`'s next root program: `BUSY` if it holds [`ROOT_PROGRAMS_PER_APP`]
    /// (call [`RootViews::forget_ended`] first). [`RootViews::made`] or [`RootViews::unmade`]
    /// follows.
    pub fn admit(&mut self, app: u64) -> Result<(), Status> {
        if self.full(app) {
            return Err(BUSY);
        }
        self.apps
            .entry(app)
            .or_insert_with(|| AppViews {
                starting: 0,
                views: Vec::new(),
            })
            .starting += 1;
        Ok(())
    }

    /// The place [`RootViews::admit`] took for `app` now holds `view` until it has ended.
    pub fn made(&mut self, app: u64, view: T) {
        if let Some(a) = self.apps.get_mut(&app) {
            a.starting = a.starting.saturating_sub(1);
            a.views.push(view);
        }
    }

    /// The place [`RootViews::admit`] took for `app` is given back: no view was made.
    pub fn unmade(&mut self, app: u64) {
        if let Some(a) = self.apps.get_mut(&app) {
            a.starting = a.starting.saturating_sub(1);
            if a.starting == 0 && a.views.is_empty() {
                self.apps.remove(&app);
            }
        }
    }

    /// Forgets every view, of any app, for which `ended` says so; returns them (the caller
    /// closes them). An app left holding nothing is forgotten too.
    pub fn forget_ended(&mut self, mut ended: impl FnMut(&T) -> bool) -> Vec<T> {
        let mut gone = Vec::new();
        for a in self.apps.values_mut() {
            let (out, kept): (Vec<T>, Vec<T>) = a.views.drain(..).partition(|v| ended(v));
            a.views = kept;
            gone.extend(out);
        }
        self.apps
            .retain(|_, a| a.starting > 0 || !a.views.is_empty());
        gone
    }

    /// Whether `app` holds as many places as it may (a request is refused before any box
    /// then).
    pub fn full(&self, app: u64) -> bool {
        self.held(app) >= ROOT_PROGRAMS_PER_APP
    }

    /// The places `app` holds: starts admitted and views not known to have ended.
    pub fn held(&self, app: u64) -> usize {
        self.apps
            .get(&app)
            .map_or(0, |a| a.starting + a.views.len())
    }

    /// How many apps hold a place.
    pub fn apps(&self) -> usize {
        self.apps.len()
    }
}

/// The most characters of a command line the admin box shows (pre-flight A8; final fix wave,
/// review I-B, ruling 76-T2b-cmd): what `dispd`'s three rows of 56 hold
/// ([`sumi_style::admin_box`], ruling 76-T2b-wrap) besides `Unknown executable wants to run `
/// (32, the longest program the box names) and ` as root` (8). [`box_command`] cuts shorter
/// when the rows' breaks leave less room, so `as root` is never cut.
pub const BOX_COMMAND_MAX: usize =
    sumi_style::admin_box::ACTION_ROWS * sumi_style::admin_box::TEXT_MAX - 32 - 8;

/// Conservative bound, also used when the stamped sender has already exited.
const LONGEST_PROGRAM: &str = "Unknown executable";

/// What the box shows for a character it must not draw as it is ([`box_hides`]): U+FFFD, the
/// replacement character, which the console font always has (its fallback glyph).
pub const BOX_MARK: char = '\u{fffd}';

/// Whether the admin box shows `c` as [`BOX_MARK`] (final fix wave, review I-B and Task 1's
/// rm1/m3, ruling 76-final-B): a control character (C0, DEL, C1; `char::is_control`) or a
/// Unicode format character, every one of category Cf as of Unicode 16 (the soft hyphen, the
/// Arabic number signs, the zero-width space and joiners, the directional marks, embeddings,
/// overrides and isolates, the word joiner and the invisible operators, the byte-order mark,
/// the interlinear annotations, the Egyptian, shorthand and musical format controls, the
/// tags). Each draws nothing, or moves what is drawn after it, so an argument holding one
/// could make the box show another command than the one that runs.
pub fn box_hides(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{ad}'
                | '\u{600}'..='\u{605}'
                | '\u{61c}'
                | '\u{6dd}'
                | '\u{70f}'
                | '\u{890}'..='\u{891}'
                | '\u{8e2}'
                | '\u{180e}'
                | '\u{200b}'..='\u{200f}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{206f}'
                | '\u{feff}'
                | '\u{fff9}'..='\u{fffb}'
                | '\u{110bd}'
                | '\u{110cd}'
                | '\u{13430}'..='\u{1343f}'
                | '\u{1bca0}'..='\u{1bca3}'
                | '\u{1d173}'..='\u{1d17a}'
                | '\u{e0001}'
                | '\u{e0020}'..='\u{e007f}'
        )
}

/// The command line a `RUN_AS_ROOT` box shows (phase 7.6 Task 1; ruling 76-C8 I2; final fix
/// wave, rulings 76-T2b-cmd and 76-final-B): the program as asked and its arguments, each
/// character the box must not draw as it is shown as [`BOX_MARK`] ([`box_hides`]), every run
/// of whitespace in or between them one space (fix round 1, review I2: padding cannot push the
/// rest out of sight), cut to [`BOX_COMMAND_MAX`] characters with `…` last when cut, and
/// shorter still if `"<the longest program> wants to run <it> as root"` would not fit the
/// box's three rows whole ([`sumi_style::admin_box::fits`]): so `as root` is always shown.
pub fn box_command(path: &str, args: &[String]) -> String {
    let words = std::iter::once(path).chain(args.iter().map(String::as_str));
    let mut line = String::new();
    for word in words {
        let shown: String = word
            .chars()
            .map(|c| if box_hides(c) { BOX_MARK } else { c })
            .collect();
        for part in shown.split_whitespace() {
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(part);
        }
    }
    let fits = |command: &str| {
        sumi_style::admin_box::fits(&box_line(
            LONGEST_PROGRAM,
            &format!("run {command} as root"),
        ))
    };
    let total = line.chars().count();
    if total <= BOX_COMMAND_MAX && fits(&line) {
        return line;
    }
    // The longest cut that fits, `…` included (one character always does).
    let mut keep = total.min(BOX_COMMAND_MAX).saturating_sub(1);
    loop {
        let mut cut: String = line.chars().take(keep).collect();
        cut.push('…');
        if keep == 0 || fits(&cut) {
            return cut;
        }
        keep -= 1;
    }
}

/// Root's account as `accountd` has it (`LOOKUP_UID 0`): what a root program's `HOME` and
/// `SHELL` are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RootAccount {
    /// `/` if the account has none.
    pub home: String,
    /// The first of [`SHELLS`] if the account has none.
    pub shell: String,
    /// The system's time zone, a rule (`console.conf`'s `timezone`; `UTC0` if unread): the
    /// `TZ` of a root program whose asker's `TZ` is no rule (phase 7.6 Task 3, review m3).
    pub zone: String,
}

impl RootAccount {
    /// From the account's fields (either may be empty).
    pub fn new(home: &str, shell: &str) -> RootAccount {
        let or =
            |value: &str, default: &str| if value.is_empty() { default } else { value }.to_string();
        RootAccount {
            home: or(home, "/"),
            shell: or(shell, SHELLS[0]),
            zone: "UTC0".to_string(),
        }
    }

    /// With the system's time zone `zone` (a rule).
    #[must_use]
    pub fn with_zone(mut self, zone: &sumi_tz::Rule) -> RootAccount {
        self.zone = zone.to_string();
        self
    }
}

impl Default for RootAccount {
    /// No account found: `HOME=/`, the image's shell.
    fn default() -> RootAccount {
        RootAccount::new("", "")
    }
}

/// The names of the asker's variables a root program keeps (as Linux's `sudo` does with
/// `env_reset`), besides every `LC_*` and a `TZ` that is a rule ([`root_environment`],
/// [`tz_is_a_rule`]).
pub const KEPT_VARIABLES: [&str; 2] = ["TERM", "LANG"];

/// The environment of a program `privd` starts as root (phase 7.6 Task 1; spec §5.1 item 5,
/// rulings 76-C5 and 76-C8 I1): built afresh, as Linux's `sudo` does with `env_reset`, never
/// the asker's passed on. Kept from `asker`: `TERM`, `LANG`, every `LC_*`, and `TZ` only if
/// it is a POSIX rule ([`tz_is_a_rule`]: a `TZ` naming a file would reach the root program's
/// unmarked children, whose musl reads it); otherwise `TZ` is the system's rule
/// ([`RootAccount::zone`]). Set: `PATH=/bin:/usr/local/bin:/usr/bin`; `HOME` and `SHELL` from `root`;
/// `USER` and `LOGNAME` `root`; `SUDO_USER`, `SUDO_UID` and `SUDO_GID` from `asker_ids` (the asker's
/// uid, gid and name, from the stamp). Nothing else: no `PATH`, `HOME`, `FUDE_INIT` or
/// `XDG_CONFIG_HOME` of the asker's, which would choose code the box never named; the
/// `LD_*` strip ([`strip_ld`], A8's first lock) is a subset of this.
pub fn root_environment(
    asker: &[(String, String)],
    root: &RootAccount,
    asker_ids: (u32, u32, &str),
) -> Vec<(String, String)> {
    let kept = |name: &str, value: &str| {
        KEPT_VARIABLES.contains(&name)
            || name.starts_with("LC_")
            || (name == "TZ" && tz_is_a_rule(value))
    };
    let tz_kept = asker.iter().any(|(k, v)| k == "TZ" && tz_is_a_rule(v));
    let (uid, gid, user) = asker_ids;
    let mut env: Vec<(String, String)> =
        asker.iter().filter(|(k, v)| kept(k, v)).cloned().collect();
    for (name, value) in [
        ("PATH", sumi_config::session_view::COMMAND_PATH.to_string()),
        ("HOME", root.home.clone()),
        ("USER", "root".to_string()),
        ("LOGNAME", "root".to_string()),
        ("SHELL", root.shell.clone()),
        ("SUDO_USER", user.to_string()),
        ("SUDO_UID", uid.to_string()),
        ("SUDO_GID", gid.to_string()),
    ] {
        env.push((name.to_string(), value));
    }
    // No `TZ` of the asker's that is a rule: the system's, so a C child's `localtime` and the
    // tools agree (without one musl would look for `/etc/localtime`, which no view has, and
    // give UTC).
    if !tz_kept {
        env.push(("TZ".to_string(), root.zone.clone()));
    }
    env
}

/// Whether a `TZ` value is a POSIX rule `sumi_tz::Rule::parse` accepts (phase 7.6 Task 3,
/// ruling 76-T1-tz). Only then does a root program keep it: a rule can never name a file, and
/// musl's `do_tzset` (third_party/musl/src/time/__tz.c) reads a value that, after an optional
/// `:`, starts with `/` or `.` as a file, a relative one in the working directory, which is the
/// asker's; a rule starts with a name (letters, or `<`) so none can. Everything else (a path, a
/// zone name of a database Sumi has none of, junk) is dropped, and the root program gets the system's rule
/// ([`RootAccount::zone`]) as `TZ` in its place. (Task 1's first check, no `/` or `.`, dropped the dates of
/// `M3.5.0` too.)
pub fn tz_is_a_rule(value: &str) -> bool {
    sumi_tz::Rule::parse(value).is_ok()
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
    by_app: BTreeMap<u64, Held<T>>,
}

/// One waiting request: its connection, its header (for the reply) and its token (taken once
/// its connection closes).
#[derive(Debug)]
struct Held<T> {
    conn: u64,
    header: Header,
    token: Option<T>,
}

/// A request held when `privd` was told to stop (shutdown spec §6.5): the answer to write on
/// its connection, and its token, to cancel its worker (which takes any admin box down).
#[derive(Debug, PartialEq, Eq)]
pub struct Stopped<T> {
    pub conn: u64,
    /// The request's header: the reply carries its `txid`.
    pub header: Header,
    /// Always `UNAVAILABLE`.
    pub status: Status,
    pub token: T,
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
    pub fn admit(
        &mut self,
        app: u64,
        conn: u64,
        header: Header,
        token: T,
    ) -> Result<(), (T, Status)> {
        if self.by_app.contains_key(&app) {
            return Err((token, BUSY));
        }
        let held = Held {
            conn,
            header,
            token: Some(token),
        };
        self.by_app.insert(app, held);
        Ok(())
    }

    /// Connection `conn` closed: the tokens of its requests, to cancel them. Each keeps its
    /// app's place until [`Pending::done`], so a program that asks and leaves at once still
    /// waits for its worker before asking again.
    pub fn closed(&mut self, conn: u64) -> Vec<T> {
        self.by_app
            .values_mut()
            .filter(|h| h.conn == conn)
            .filter_map(|h| h.token.take())
            .collect()
    }

    /// `privd` was told to stop (shutdown spec §6.5): every request it holds is answered
    /// `UNAVAILABLE`, without waiting for what its worker waits for (the admin box's user,
    /// `dispd`); the tokens come back to cancel the workers. A request whose requester left
    /// has nobody to answer and is not listed. Nothing is held afterwards.
    pub fn stop(&mut self) -> Vec<Stopped<T>> {
        std::mem::take(&mut self.by_app)
            .into_values()
            .filter_map(|h| {
                Some(Stopped {
                    conn: h.conn,
                    header: h.header,
                    status: UNAVAILABLE,
                    token: h.token?,
                })
            })
            .collect()
    }

    /// `app`'s request is decided: its place is free, and its token, unless its connection
    /// closed first, comes back.
    pub fn done(&mut self, app: u64) -> Option<T> {
        self.by_app.remove(&app).and_then(|h| h.token)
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

/// The home every user `privd` adds gets: `/home/NAME` (ruling 76-C8 K1).
pub fn home_of(name: &str) -> String {
    format!("/home/{name}")
}

/// The shell every user `privd` adds gets (ruling 76-C8 K1): the image's shell.
pub const NEW_USER_SHELL: &str = "/bin/fude";

/// The grant for an account action (ruling T5-I2; phase 7.6 spec §5.2): a connection `privd`
/// serves that passes on one request of the kind the box named ([`AccountGrant::kind`]) to
/// `accountd`'s admin node, through `privd`'s own steps for adding and removing. It checks
/// the request's fields against what the box named, so a program of the admin's session
/// cannot ask for one thing and send another:
///
/// - `accounts.change NAME`: one `SET_PASSWORD` of `NAME`.
/// - `accounts.add NAME`: one `ADD_USER` of `NAME` with uid 0 and gid 0 (`accountd` picks),
///   home `/home/NAME` and shell `/bin/fude`; only its full name is the tool's. `privd` does
///   not pass it on: it builds its own from the name and the full name
///   ([`add_user_request`]; ruling 76-C8 K1).
/// - `accounts.remove NAME` (`-r` or not): one `REMOVE_USER` of `NAME`; whether the home's
///   files go is the grant's, never the request's.
/// - `accounts.groups NAME LIST`: one `SET_GROUPS` of `NAME` with exactly `LIST`, in its order
///   (ruling 76-C8 I3).
///
/// Any other request, or another user's, or another field, is `AccessDenied` and does not
/// spend it; while one is on its way a second is `BUSY`; one refused leaves it usable; one
/// done spends it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountGrant {
    kind: Wanted,
    state: GrantState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GrantState {
    Ready,
    Sent,
    Spent,
}

impl AccountGrant {
    /// The grant for `kind` (`Wanted::SetPassword`, `AddUser`, `RemoveUser` or `SetGroups`).
    pub fn new(kind: Wanted) -> AccountGrant {
        AccountGrant {
            kind,
            state: GrantState::Ready,
        }
    }

    /// What the box named.
    pub fn kind(&self) -> &Wanted {
        &self.kind
    }

    /// Whether `msg` is the one request the grant passes: of its kind, for its user, with
    /// exactly the fields the box named.
    fn passes(&self, msg: &[u8]) -> Result<bool, Status> {
        let header = Header::decode(msg)?;
        Ok(match (&self.kind, header.ordinal) {
            (Wanted::SetPassword(user), SET_PASSWORD) => SetPassword::decode(msg)?.name == user,
            (Wanted::AddUser(name), ADD_USER) => {
                let u = AddUser::decode(msg)?.user;
                // The full name is the one field the box did not name: it may hold no `:`
                // and no control character, which would write other fields or other users
                // into the record (review I2).
                u.name == name
                    && u.uid == sumi_accounts::PICK
                    && u.gid == sumi_accounts::PICK
                    && u.home == home_of(name)
                    && u.shell == NEW_USER_SHELL
                    && sumi_accounts::files::valid_full_name(u.full_name)
            }
            (Wanted::RemoveUser { name, .. }, REMOVE_USER) => RemoveUser::decode(msg)?.name == name,
            (Wanted::SetGroups { name, groups }, SET_GROUPS) => {
                let m = SetGroups::decode(msg)?;
                m.name == name && m.groups == *groups
            }
            _ => false,
        })
    }

    /// A request on the grant: `Ok` to act on it (and then [`AccountGrant::answered`]), else
    /// the status to answer.
    pub fn request(&mut self, msg: &[u8]) -> Result<(), Status> {
        let passes = self.passes(msg)?;
        let denied = from_error(Error::AccessDenied);
        match self.state {
            GrantState::Spent => Err(denied),
            _ if !passes => Err(denied),
            GrantState::Sent => Err(BUSY),
            GrantState::Ready => {
                self.state = GrantState::Sent;
                Ok(())
            }
        }
    }

    /// The request passed on was answered with `status`.
    pub fn answered(&mut self, status: Status) {
        self.state = if status == OK {
            GrantState::Spent
        } else {
            GrantState::Ready
        };
    }

    /// Whether one request is on its way.
    pub fn sending(&self) -> bool {
        self.state == GrantState::Sent
    }

    /// Whether it was used.
    pub fn spent(&self) -> bool {
        self.state == GrantState::Spent
    }
}

/// The `ADD_USER` `privd` sends `accountd` for an `accounts.add NAME` grant (ruling 76-C8
/// K1): built from the grant's name and the full name of the request the grant passed
/// (`msg`), nothing else of it: uid and gid 0 (`accountd` picks), home `/home/NAME`, shell
/// `/bin/fude`. `None` if `msg` is no `ADD_USER`.
pub fn add_user_request(name: &str, msg: &[u8]) -> Option<Vec<u8>> {
    let full_name = AddUser::decode(msg).ok()?.user.full_name;
    let home = home_of(name);
    let add = AddUser {
        user: User {
            name,
            uid: sumi_accounts::PICK,
            gid: sumi_accounts::PICK,
            full_name,
            home: &home,
            shell: NEW_USER_SHELL,
        },
    };
    let mut buf = vec![0u8; sumi_abi::MSG_MAX_BYTES];
    let n = add.encode(&mut buf).ok()?;
    buf.truncate(n);
    Some(buf)
}

/// Who holds the one account change ([`AccountChanges`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Holder {
    /// A request of this app, until it is decided.
    Asking(u64),
    /// The grant served on this connection, until it is spent or closed.
    Grant(u64),
}

/// One account change at a time (phase 7.6 spec §5.2, ruling 76-D9; pre-flight A6): `privd`'s
/// check-then-act steps (no home, add, make the home; look up, no session, remove the home,
/// remove the user) need no lock in `accountd` or `ramfsd` because no second change runs
/// between them. The change is held from the moment the policy allows its `REQUEST`
/// ([`AccountChanges::begin_if_allowed`]; a second is `BUSY` there, before any box: no admin
/// types a password for nothing; a refused one never holds it, review I4) through its grant,
/// until the grant is spent or its connection closes. A worker that panics takes `privd`
/// down with it (`panic = "abort"`), and `init` restarts it with no change held.
#[derive(Debug, Default)]
pub struct AccountChanges {
    holder: Option<Holder>,
}

impl AccountChanges {
    /// `app` wants `wanted`, which [`Privilege::decide`] decided: an account change the policy
    /// allows (asked or remembered) takes the lock (`Ok(true)`; `BUSY` if a change is under
    /// way), before the box. Anything else takes nothing (`Ok(false)`): a request the policy
    /// refused, or the box could not show, never holds the lock, so no one outside the policy
    /// can keep the admins out (review I4).
    pub fn begin_if_allowed(
        &mut self,
        app: u64,
        wanted: &Wanted,
        decision: &Decision,
    ) -> Result<bool, Status> {
        let allowed = matches!(decision, Decision::Ask(_) | Decision::Remembered(_));
        if !wanted.is_account_change() || !allowed {
            return Ok(false);
        }
        self.begin(app).map(|()| true)
    }

    /// `app` asks for an account change: `BUSY` if one is under way.
    pub(crate) fn begin(&mut self, app: u64) -> Result<(), Status> {
        if self.holder.is_some() {
            return Err(BUSY);
        }
        self.holder = Some(Holder::Asking(app));
        Ok(())
    }

    /// `app`'s request was granted: the grant on connection `key` holds the change now.
    pub fn granted(&mut self, app: u64, key: u64) {
        if self.holder == Some(Holder::Asking(app)) {
            self.holder = Some(Holder::Grant(key));
        }
    }

    /// `app`'s request ended without a grant (refused, cancelled, failed, withdrawn).
    pub fn not_granted(&mut self, app: u64) {
        if self.holder == Some(Holder::Asking(app)) {
            self.holder = None;
        }
    }

    /// The grant on connection `key` is spent, or closed.
    pub fn grant_ended(&mut self, key: u64) {
        if self.holder == Some(Holder::Grant(key)) {
            self.holder = None;
        }
    }

    /// Whether a change is under way.
    pub fn busy(&self) -> bool {
        self.holder.is_some()
    }
}

/// The most processes one `processes.list` snapshot holds (phase 7.6 spec §5.4): what one
/// `job_list` of the root job is asked for. Its parts fit a channel's queue
/// (`process_list_parts_fit`), so `privd` writes them all before the requester reads.
pub const PROCESS_LIST_MAX: usize = 4096;

/// The messages of a `processes.list` snapshot of `infos`: [`ProcessesPart`]s of at most
/// [`PROCESSES_PER_PART`] entries each, in order, the last marked; one empty last part for
/// none.
///
/// # Errors
///
/// What encoding refuses (never, for at most [`PROCESS_LIST_MAX`] entries).
pub fn process_list_parts(infos: &[ProcessInfo]) -> Result<Vec<Vec<u8>>, Status> {
    let chunks: Vec<&[ProcessInfo]> = if infos.is_empty() {
        vec![&[]]
    } else {
        infos.chunks(PROCESSES_PER_PART).collect()
    };
    let count = chunks.len();
    chunks
        .into_iter()
        .enumerate()
        .map(|(i, chunk)| {
            let entries: Vec<u8> = chunk.iter().flat_map(ProcessInfo::to_bytes).collect();
            let mut bytes = vec![0u8; sumi_abi::MSG_MAX_BYTES];
            let n = ProcessesPart {
                last: i + 1 == count,
                entries: &entries,
            }
            .encode(&mut bytes)?;
            bytes.truncate(n);
            Ok(bytes)
        })
        .collect()
}

/// The one message of a `net.sockets` snapshot (phase 11 milestone 4, plan decision 5), from
/// `reply`, `netd`'s whole answer to `Sockets` on `/admin/net`, and its `status`: the
/// [`net::SocketList`] it carries written anew (`txid` 0: a message of its own, not the reply
/// to `privd`'s call), so only a well-formed list of at most [`net::MAX_SOCKETS`] rows reaches
/// the requester. It always fits (at most 512 rows of 23 bytes after the header, well under
/// `MSG_MAX_BYTES`), so `privd` writes it before the requester reads, and nothing follows it.
///
/// # Errors
///
/// `status` if it is not `OK` (a refusal carries no list); `BAD_MESSAGE` if the reply is not a
/// `SocketList`.
pub fn socket_list_snapshot(status: Status, reply: &[u8]) -> Result<Vec<u8>, Status> {
    if status != OK {
        return Err(status);
    }
    let list = net::SocketList::decode(reply)?;
    let mut bytes = vec![0u8; sumi_abi::MSG_MAX_BYTES];
    let n = list.encode(&mut bytes)?;
    bytes.truncate(n);
    Ok(bytes)
}

#[test]
fn desktop_power_is_closed_and_uses_the_sudo_rule() {
    use sumi_proto::privilege::SYSTEM_POWER;
    for name in ["shutdown", "reboot"] {
        let w = Wanted::from_request(SYSTEM_POWER, name).unwrap();
        assert_eq!(w.action(), RUN_AS_ROOT_ACTION);
        assert_eq!(w.target(), name);
        assert!(w.words().ends_with("now"));
    }
    for name in ["", "poweroff", "shutdown +1", "reboot -f", "/bin/shutdown"] {
        assert!(Wanted::from_request(SYSTEM_POWER, name).is_err());
    }
}
