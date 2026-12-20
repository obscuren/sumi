//! The supervisor policy state machine (design spec §12.1, §12.4).
//!
//! A [`Supervisor`] is fed "child `i` ended (how)" ([`Supervisor::exited`]) and "the time is
//! now" ([`Supervisor::tick`]) and answers with [`Action`]s for its caller to apply in order.
//! It knows nothing about system calls or clocks: times are nanoseconds on whatever monotonic
//! clock the caller uses, and the caller arms one timer at [`Supervisor::next_deadline`].
//! `init`, `supervisor` and `devd` all drive it.
//!
//! - **Policy:** an ended child is restarted after any end (`always`), after a crash
//!   (`on-crash`: killed or a nonzero exit code; the caller decides which [`Ended`] it was),
//!   or never.
//! - **Backoff:** the n-th restart within the window waits
//!   `min(backoff_min × 2^(n−1), backoff_max)`.
//! - **The cap:** a restart is counted at the end that caused it. If a child ends while
//!   `max_restarts` restarts already lie within the last `window` (a sliding window), the
//!   supervisor gives up on it instead.
//! - **Escalation:** a supervisor that `escalates` answers giving up with `Stop(j)` for every
//!   other running child, in reverse start (index) order, then [`Action::Escalate`]; its
//!   caller then exits with [`EXIT_ESCALATE`], and nothing more happens. Otherwise (the root,
//!   the device manager) it answers [`Action::GiveUp`] and the other children carry on.
//!
//! - **Serving waits:** [`after_packet`] ends a wait that serves meanwhile at its deadline,
//!   whatever keeps arriving (`init`'s storage steps, phase 10 stage 3).
//! - **Storage steps:** [`storage_again`] asks `kurafsd` again while it answers
//!   `UNAVAILABLE` (starting or restarting, KuraFS 6J-5b), within the step's bound.
//! - **The keep wait:** [`missing_keeps`] says which path a node's view keeps is not bound yet,
//!   from its parent's listing (phase 10 stage 4, R85); `sumi-rt` waits until there is none.
//! - **Listen grants:** [`net_listen`] says which `Grant`s `init` asks `netd` for a node with
//!   `net_listen`, one per item for the child's app before it is spawned, when a start fails
//!   for want of one, and the start handle names the grants go under (`net_listen`,
//!   `net_listen:1`, ...; phase 11 milestone 2, NET4).
//! - **The identity:** [`spawn_identity`] says who a node's process is spawned as: its
//!   supervisor's identity, or the fixed one its `identity` names (KuraFS 6J-6b).
//! - **`Busy`:** [`BusyRetry`] paces the device manager's retries of a create call whose
//!   resource the previous driver instance still holds (50 ms, doubling, for up to 2 s).
//!
//! - **The boot decision** ([`boot`], KuraFS 6J-5): `init`'s choice between the normal start
//!   and the rescue stage, from the Shift answer, the storage report and the second stage, and
//!   the teardown of a normal start that failed late.
//!
//! - **Stopping everything:** [`Supervisor::stop_all`] (the system is going down) lists the
//!   running children, last first, and restarts nothing from then on.
//!
//! Every input is accepted: an out-of-range index or the end of a child that is not running
//! does nothing, and time arithmetic saturates.
#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

pub mod boot;
pub mod latch;
pub mod net_listen;

use alloc::string::String;
use alloc::vec::Vec;
use sumi_abi::{MAX_GROUPS, SpawnIdentity};
pub use sumi_config::Restart;
use sumi_proto::{Status, UNAVAILABLE};

/// What a wait that serves meanwhile (`init`'s, while a start waits for `kurafsd`: phase 10
/// stage 3, Task 11) does with a packet it took off its port ([`after_packet`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterPacket {
    /// It is the awaited channel's: the wait is over (the caller reads the channel).
    Done,
    /// Another: serve it (or hold it for the loop) and wait on.
    Serve,
    /// Another, at or past the deadline: serve it (or hold it) all the same, it is off the
    /// port, then end the wait with `TimedOut`. A port answers a queued packet even past the
    /// deadline, so without this steady traffic would keep the wait going for ever.
    ServeThenTimedOut,
}

/// What to do with a packet a serving wait took at `now` (monotonic), waiting until
/// `deadline`: see [`AfterPacket`]. `awaited` says whether it is the awaited channel's.
pub fn after_packet(awaited: bool, now: u64, deadline: u64) -> AfterPacket {
    if awaited {
        AfterPacket::Done
    } else if now >= deadline {
        AfterPacket::ServeThenTimedOut
    } else {
        AfterPacket::Serve
    }
}

/// A node with an `identity` whose supervisor holds no identity authority: it is not started
/// ([`spawn_identity`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoAuthority;

/// The identity a node's process is spawned as (KuraFS 6J-6b), `identity` the node's
/// `identity` and `authority` its supervisor's identity-authority handle, if it holds one
/// (`init` alone does). `Ok(None)` for no `identity`: the child acts as its supervisor does
/// (a null `SpawnArgs::identity`), whatever the supervisor holds. Otherwise the identity's
/// fixed uid, gid and groups, spawned with `authority`, or [`NoAuthority`] without one: the
/// node is then not started at all, never started as its supervisor instead.
///
/// The authority goes only into the spawn's identity, never into the child's handles, so a
/// child started this way holds no authority to spawn as anyone else: what it starts acts as
/// it (`rescued` and the recovery console's programs, owner ruling of 2026-12-19).
pub fn spawn_identity(
    identity: Option<sumi_config::NodeIdentity>,
    authority: Option<u64>,
) -> Result<Option<SpawnIdentity>, NoAuthority> {
    let Some(identity) = identity else {
        return Ok(None);
    };
    let authority = authority.ok_or(NoAuthority)?;
    let mut groups = [0u32; MAX_GROUPS];
    let own = identity.groups();
    let n = own.len().min(MAX_GROUPS);
    groups[..n].copy_from_slice(&own[..n]);
    Ok(Some(SpawnIdentity {
        authority,
        uid: identity.uid(),
        gid: identity.gid(),
        ngroups: n as u32,
        groups,
    }))
}

/// The keep wait (phase 10 stage 4, R85): of a node's kept paths (`keeps`), the first that is
/// not bound yet, if any, judged from its parent's listing alone, never by opening the path
/// (a device node may admit one reader, and an open of the raw disk makes a client).
/// `listed(dir, name)` says whether the listing of `dir` holds `name`, or `None` when `dir`
/// cannot be read yet: its path counts as missing. `/`, which has no parent, is always there.
pub fn missing_keeps(
    keeps: &[&str],
    listed: impl Fn(&str, &str) -> Option<bool>,
) -> Option<String> {
    keeps
        .iter()
        .find(|path| {
            let Some((dir, name)) = path.rsplit_once('/') else {
                return false;
            };
            if name.is_empty() {
                return false;
            }
            let dir = if dir.is_empty() { "/" } else { dir };
            listed(dir, name) != Some(true)
        })
        .map(|path| String::from(*path))
}

/// The end of a keep wait that ran out (KuraFS 6J-6, `ns_optional`): which of `keeps` the
/// start goes on without. Each path still unbound is dropped when `optional` names it; the
/// first one still unbound that `optional` does not name is the error (the start fails as it
/// did before `ns_optional`). `Ok` with the dropped paths, in keep order (empty when all are
/// bound). `listed` as for [`missing_keeps`].
pub fn settle_keeps(
    keeps: &[&str],
    optional: &[&str],
    listed: impl Fn(&str, &str) -> Option<bool>,
) -> Result<Vec<String>, String> {
    let mut left: Vec<&str> = keeps.to_vec();
    let mut dropped = Vec::new();
    while let Some(path) = missing_keeps(&left, &listed) {
        if !optional.contains(&path.as_str()) {
            return Err(path);
        }
        left.retain(|k| *k != path);
        dropped.push(path);
    }
    Ok(dropped)
}

/// How long a storage step of a start waits before it asks again ([`storage_again`]).
pub const STORAGE_AGAIN_NS: u64 = 50 * NS_PER_MS;

/// Whether a storage step of a start (`sumi-rt`'s `open_storage`: the open of the storage
/// node, then `OpenStorage`, `OpenLimited` or `OpenDesktop` on it) that was answered `status`
/// at `now` is tried again, and when (KuraFS 6J-5b). `UNAVAILABLE` says `kurafsd` is starting
/// and holds more requests than it keeps (it holds a volume request until its pool is open,
/// at most `HELD_MAX`: invariant K9) or restarting (its mount is dead until it publishes
/// again): asked again [`STORAGE_AGAIN_NS`] later, while that is before `deadline`. Every
/// other status is the answer.
pub fn storage_again(status: Status, now: u64, deadline: u64) -> Option<u64> {
    let at = now.saturating_add(STORAGE_AGAIN_NS);
    (status == UNAVAILABLE && at < deadline).then_some(at)
}

/// The exit code of a supervisor that escalates (§12.4): its own supervisor sees a crash.
pub const EXIT_ESCALATE: i64 = 3;

const NS_PER_MS: u64 = 1_000_000;
const NS_PER_S: u64 = 1_000_000_000;

/// How a device manager retries a create call that says `Busy` (spec §13.1): the previous
/// driver instance's objects may still be closing. The first retry waits 50 ms, each next one
/// twice as long, and the last is cut so that retrying ends 2 s after the first try.
#[derive(Clone, Copy, Debug)]
pub struct BusyRetry {
    end: u64,
    wait: u64,
}

impl BusyRetry {
    /// The first wait.
    pub const FIRST_NS: u64 = 50 * NS_PER_MS;
    /// How long retrying may last, from the first try.
    pub const FOR_NS: u64 = 2 * NS_PER_S;

    /// Retries of a create first tried at `now`.
    pub const fn new(now: u64) -> BusyRetry {
        BusyRetry {
            end: now.saturating_add(Self::FOR_NS),
            wait: Self::FIRST_NS,
        }
    }

    /// The create said `Busy` again at `now`: how long to wait before the next try, or
    /// `None` once the 2 s are over.
    pub fn next(&mut self, now: u64) -> Option<u64> {
        let left = self.end.checked_sub(now).filter(|&l| l > 0)?;
        let wait = self.wait.min(left);
        self.wait = self.wait.saturating_mul(2);
        Some(wait)
    }
}

/// When a child is restarted and when its supervisor gives up on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    /// The most restarts within `window_ns`; one more end gives up.
    pub max_restarts: u32,
    pub window_ns: u64,
    pub backoff_min_ns: u64,
    pub backoff_max_ns: u64,
}

impl Policy {
    /// A configuration node's policy (`max_restarts`, `window_s`, `backoff_*_ms`).
    pub fn from_node(node: &sumi_config::Node) -> Policy {
        Policy {
            max_restarts: node.max_restarts,
            window_ns: u64::from(node.window_s) * NS_PER_S,
            backoff_min_ns: u64::from(node.backoff_min_ms) * NS_PER_MS,
            backoff_max_ns: u64::from(node.backoff_max_ms) * NS_PER_MS,
        }
    }

    /// The wait before the `n`-th restart within the window (`n` ≥ 1).
    fn backoff(&self, n: usize) -> u64 {
        let doubled = u32::try_from(n.saturating_sub(1))
            .ok()
            .and_then(|shift| 1u64.checked_shl(shift))
            .and_then(|factor| self.backoff_min_ns.checked_mul(factor))
            .unwrap_or(u64::MAX);
        doubled.min(self.backoff_max_ns)
    }
}

/// What a child is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChildSpec {
    pub restart: Restart,
}

/// How a child's instance ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    /// It exited with code 0.
    Clean,
    /// It was killed or exited with a nonzero code.
    Crash,
}

/// Where a child stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChildState {
    Running,
    /// Ended; restarted by the first [`Supervisor::tick`] at or after `until`.
    Waiting {
        until: u64,
    },
    /// Ended and not restarted (its policy, or stopped by an escalation).
    Stopped,
    /// Ended too often: its supervisor gave up on it.
    GaveUp,
}

/// What the caller does, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Start child `i` (a fresh instance).
    Start(usize),
    /// Stop child `i` (kill its job and wait for it to end).
    Stop(usize),
    /// Child `i` stays down; log it. The others carry on.
    GiveUp(usize),
    /// Exit with [`EXIT_ESCALATE`]; every other child has been stopped first.
    Escalate,
}

struct Child {
    spec: ChildSpec,
    policy: Policy,
    state: ChildState,
    /// When each restart within the window was decided (the end that caused it); at most
    /// `max_restarts` entries.
    restarts: Vec<u64>,
}

/// One supervisor's children and their state. See the crate documentation.
pub struct Supervisor {
    children: Vec<Child>,
    escalates: bool,
    started: bool,
    /// It escalated: it stopped everything and answers nothing more.
    escalated: bool,
    /// [`Supervisor::stop_all`] ran: nothing is restarted any more.
    stopping: bool,
}

impl Supervisor {
    /// A supervisor of these children, in start order. `escalates`: whether giving up on a
    /// child stops the rest and escalates (`supervisor`) or only gives up on it (`init`,
    /// `devd`).
    pub fn new(policy_per_child: Vec<(ChildSpec, Policy)>, escalates: bool) -> Supervisor {
        let children = policy_per_child
            .into_iter()
            .map(|(spec, policy)| Child {
                spec,
                policy,
                state: ChildState::Stopped,
                restarts: Vec::new(),
            })
            .collect();
        Supervisor {
            children,
            escalates,
            started: false,
            escalated: false,
            stopping: false,
        }
    }

    /// Starts every child, in order. Only the first call does anything, and none once
    /// [`Supervisor::stop_all`] has run (a stop that came first leaves every child `Stopped`).
    pub fn start(&mut self, _now: u64) -> Vec<Action> {
        if self.started || self.stopping {
            return Vec::new();
        }
        self.started = true;
        self.children
            .iter_mut()
            .enumerate()
            .map(|(i, c)| {
                c.state = ChildState::Running;
                Action::Start(i)
            })
            .collect()
    }

    /// Child `i`'s instance ended at `now`. Nothing if it was not running.
    pub fn exited(&mut self, i: usize, how: Ended, now: u64) -> Vec<Action> {
        if self.escalated || self.stopping {
            return Vec::new();
        }
        let Some(child) = self.children.get_mut(i) else {
            return Vec::new();
        };
        if child.state != ChildState::Running {
            return Vec::new();
        }
        let restart = match child.spec.restart {
            Restart::Always => true,
            Restart::OnCrash => how == Ended::Crash,
            Restart::Never => false,
        };
        if !restart {
            child.state = ChildState::Stopped;
            return Vec::new();
        }
        let window = child.policy.window_ns;
        child.restarts.retain(|&t| now.saturating_sub(t) < window);
        if child.restarts.len() >= child.policy.max_restarts as usize {
            child.state = ChildState::GaveUp;
            return self.give_up(i);
        }
        child.restarts.push(now);
        let delay = child.policy.backoff(child.restarts.len());
        child.state = ChildState::Waiting {
            until: now.saturating_add(delay),
        };
        Vec::new()
    }

    /// The actions for giving up on child `i`.
    fn give_up(&mut self, i: usize) -> Vec<Action> {
        if !self.escalates {
            return [Action::GiveUp(i)].into();
        }
        self.escalated = true;
        let mut actions = Vec::new();
        for (j, c) in self.children.iter_mut().enumerate().rev() {
            match c.state {
                ChildState::Running if j != i => {
                    actions.push(Action::Stop(j));
                    c.state = ChildState::Stopped;
                }
                // A pending restart is dropped.
                ChildState::Waiting { .. } => c.state = ChildState::Stopped,
                _ => {}
            }
        }
        actions.push(Action::Escalate);
        actions
    }

    /// The time is `now`: starts every child whose restart is due, earliest first.
    pub fn tick(&mut self, now: u64) -> Vec<Action> {
        if self.stopping {
            return Vec::new();
        }
        let mut due: Vec<(u64, usize)> = self
            .children
            .iter()
            .enumerate()
            .filter_map(|(i, c)| match c.state {
                ChildState::Waiting { until } if until <= now => Some((until, i)),
                _ => None,
            })
            .collect();
        due.sort_unstable();
        due.into_iter()
            .map(|(_, i)| {
                self.children[i].state = ChildState::Running;
                Action::Start(i)
            })
            .collect()
    }

    /// The system is going down: the indices of the children that are running, last first, for
    /// the caller to stop in that order. Every child is `Stopped` from here on (a child
    /// waiting for its restart is dropped, not listed), the end of a listed child is
    /// expected ([`Supervisor::exited`] answers nothing), and [`Supervisor::tick`] starts
    /// nothing. A second call returns no one.
    pub fn stop_all(&mut self) -> Vec<usize> {
        self.stopping = true;
        let mut running = Vec::new();
        for (i, c) in self.children.iter_mut().enumerate().rev() {
            if c.state == ChildState::Running {
                running.push(i);
            }
            if matches!(c.state, ChildState::Running | ChildState::Waiting { .. }) {
                c.state = ChildState::Stopped;
            }
        }
        running
    }

    /// The earliest pending restart, for the caller's timer; `None` if there is none.
    pub fn next_deadline(&self) -> Option<u64> {
        self.children
            .iter()
            .filter_map(|c| match c.state {
                ChildState::Waiting { until } => Some(until),
                _ => None,
            })
            .min()
    }

    /// Child `i`'s state (`Stopped` for an index out of range).
    pub fn state(&self, i: usize) -> ChildState {
        self.children
            .get(i)
            .map_or(ChildState::Stopped, |c| c.state)
    }

    /// Child `i`'s restarts counted in the window at its last end, the pending one included:
    /// the `n` of "restart n of max" (0 for an index out of range).
    pub fn restarts(&self, i: usize) -> u32 {
        self.children
            .get(i)
            .map_or(0, |c| u32::try_from(c.restarts.len()).unwrap_or(u32::MAX))
    }
}

#[cfg(test)]
mod tests;
