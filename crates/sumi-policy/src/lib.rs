//! The privilege policy (consoles spec §16.5; plan 7d Task 5): which user or group may do which
//! action through `privd`, and how `privd` asks first.
//!
//! **The file** (`/boot/etc/policy.conf`): one rule a line, an action and then `key=value`
//! words, separated by spaces or tabs; `#` starts a comment, blank lines are skipped.
//!
//! ```text
//! devices.restart   group=admin  password=yes  remember=5m
//! accounts.change   group=admin  password=yes  remember=0
//! run-as-root       group=admin  password=yes  remember=5m
//! ```
//!
//! - an action is 1 to [`ACTION_MAX`] bytes of `a-z`, `0-9`, `.` and `-`;
//! - `group=NAME`: the requester is in that group (primary or supplementary);
//! - `user=NAME`: the requester is that user (a line with both needs both, one with neither
//!   matches anyone);
//! - `password=yes|no` (default `yes`): whether `privd` asks for the requester's password;
//! - `remember=0|Ns|Nm` (default `0`, at most a day, [`REMEMBER_MAX`]): for how long a grant
//!   covers the same action again in the same session ([`Remember`]: sudo's "don't ask again
//!   for 5 minutes"; per session, as the spec proposes).
//!
//! [`parse`] refuses a bad line with its number. Names are resolved to ids by the caller
//! ([`Policy::resolve`], `privd` asks `accountd`); a name that does not resolve matches nobody.
//! [`Policy::decide`] takes the **first** line whose action and conditions match the
//! requester's uid and groups (the kernel's stamp, never what the requester says); no match is
//! a refusal. Root is no exception (invariant N10): it is matched by these rules like anyone, so
//! the shipped file, which names only `admin`, refuses root unless root is in `admin`.
//!
//! This is the only place in the system that decides by user and group (spec §16.5, invariant
//! N10), files (`ramfsd`) excepted.
#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

#[cfg(test)]
mod tests;

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// The longest action name.
pub const ACTION_MAX: usize = 64;
/// The longest user or group name (as `accountd`'s).
pub const NAME_MAX: usize = 32;
/// The longest a grant is remembered: a day.
pub const REMEMBER_MAX: u64 = 24 * 60 * 60 * SECOND;

const SECOND: u64 = 1_000_000_000;

/// Why a line was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The action's name breaks its rules.
    Action,
    /// A key that is not `group`, `user`, `password` or `remember`.
    UnknownKey,
    /// A key given twice on one line.
    Twice,
    /// A word with no `=`, or a value that key does not take.
    Value,
}

/// What a matching line says: whether to ask for the password, for how long to remember the
/// grant, and which line it is (from 1, for the log).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rule {
    pub password: bool,
    pub remember_ns: u64,
    pub line: usize,
}

/// One line of the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub action: String,
    pub user: Option<String>,
    pub group: Option<String>,
    pub rule: Rule,
    /// `user` and `group` as ids, once [`Policy::resolve`] found them (`None` inside: not
    /// found, so the line matches nobody).
    uid: Option<Option<u32>>,
    gid: Option<Option<u32>>,
}

impl Line {
    /// Whether the line is for `action` and its conditions hold for `uid` in `groups`.
    fn matches(&self, action: &str, uid: u32, groups: &[u32]) -> bool {
        if self.action != action {
            return false;
        }
        let user = match (&self.user, self.uid) {
            (None, _) => true,
            (Some(_), Some(Some(id))) => id == uid,
            // Not resolved, or not found: nobody.
            (Some(_), _) => false,
        };
        let group = match (&self.group, self.gid) {
            (None, _) => true,
            (Some(_), Some(Some(id))) => groups.contains(&id),
            (Some(_), _) => false,
        };
        user && group
    }
}

/// The parsed file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Policy {
    lines: Vec<Line>,
}

fn valid_action(a: &str) -> bool {
    (1..=ACTION_MAX).contains(&a.len())
        && a.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
}

/// A user or group name as `accountd` allows one: 1 to [`NAME_MAX`] bytes of letters, digits,
/// `_`, `-` and `.`.
fn valid_name(n: &str) -> bool {
    (1..=NAME_MAX).contains(&n.len())
        && n.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

/// `0`, `Ns` or `Nm`, at most [`REMEMBER_MAX`], in nanoseconds.
fn remember(v: &str) -> Option<u64> {
    if v == "0" {
        return Some(0);
    }
    let (digits, unit) = match v.strip_suffix('s') {
        Some(d) => (d, SECOND),
        None => (v.strip_suffix('m')?, 60 * SECOND),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: u64 = digits.parse().ok()?;
    n.checked_mul(unit).filter(|&ns| ns <= REMEMBER_MAX)
}

/// One line (no comment, not blank), number `n`.
fn line(text: &str, n: usize) -> Result<Line, Error> {
    let mut words = text.split([' ', '\t']).filter(|w| !w.is_empty());
    let action = words.next().unwrap_or("");
    if !valid_action(action) {
        return Err(Error::Action);
    }
    let mut out = Line {
        action: action.to_string(),
        user: None,
        group: None,
        rule: Rule {
            password: true,
            remember_ns: 0,
            line: n,
        },
        uid: None,
        gid: None,
    };
    let (mut password, mut remembered) = (false, false);
    for word in words {
        let (key, value) = word.split_once('=').ok_or(Error::Value)?;
        let once = |seen: &mut bool| {
            if core::mem::replace(seen, true) {
                Err(Error::Twice)
            } else {
                Ok(())
            }
        };
        match key {
            "user" | "group" => {
                let slot = if key == "user" {
                    &mut out.user
                } else {
                    &mut out.group
                };
                if slot.is_some() {
                    return Err(Error::Twice);
                }
                if !valid_name(value) {
                    return Err(Error::Value);
                }
                *slot = Some(value.to_string());
            }
            "password" => {
                once(&mut password)?;
                out.rule.password = match value {
                    "yes" => true,
                    "no" => false,
                    _ => return Err(Error::Value),
                };
            }
            "remember" => {
                once(&mut remembered)?;
                out.rule.remember_ns = remember(value).ok_or(Error::Value)?;
            }
            _ => return Err(Error::UnknownKey),
        }
    }
    Ok(out)
}

/// Parses a policy file: `Err((line number from 1, why))` for the first bad line.
pub fn parse(text: &str) -> Result<Policy, (usize, Error)> {
    let mut lines = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let text = raw.split('#').next().unwrap_or("");
        if text.trim().is_empty() {
            continue;
        }
        lines.push(line(text, i + 1).map_err(|e| (i + 1, e))?);
    }
    Ok(Policy { lines })
}

impl Policy {
    /// The lines, in order.
    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    /// Finds the user and group ids of the lines not found yet with `uid_of` and `gid_of`
    /// (a line found keeps its id and is not asked again); returns the names still not found
    /// (`user NAME`, `group NAME`), which match nobody until a later `resolve` finds them
    /// (final review I2: `privd` asks again while any is missing).
    pub fn resolve(
        &mut self,
        uid_of: impl Fn(&str) -> Option<u32>,
        gid_of: impl Fn(&str) -> Option<u32>,
    ) -> Vec<String> {
        let mut missing = Vec::new();
        for l in &mut self.lines {
            if let (Some(name), None | Some(None)) = (&l.user, l.uid) {
                let id = uid_of(name);
                if id.is_none() {
                    missing.push(format!("user {name}"));
                }
                l.uid = Some(id);
            }
            if let (Some(name), None | Some(None)) = (&l.group, l.gid) {
                let id = gid_of(name);
                if id.is_none() {
                    missing.push(format!("group {name}"));
                }
                l.gid = Some(id);
            }
        }
        missing.sort();
        missing.dedup();
        missing
    }

    /// The user names and the group names no id was found for yet (each once, sorted).
    pub fn unresolved(&self) -> (Vec<String>, Vec<String>) {
        let (mut users, mut groups) = (Vec::new(), Vec::new());
        for l in &self.lines {
            if let (Some(name), None | Some(None)) = (&l.user, l.uid) {
                users.push(name.clone());
            }
            if let (Some(name), None | Some(None)) = (&l.group, l.gid) {
                groups.push(name.clone());
            }
        }
        for list in [&mut users, &mut groups] {
            list.sort();
            list.dedup();
        }
        (users, groups)
    }

    /// What the first line for `action` that matches the user `uid` in `groups` (its primary
    /// group and the others) says; `None`: refused.
    pub fn decide(&self, action: &str, uid: u32, groups: &[u32]) -> Option<Rule> {
        self.lines
            .iter()
            .find(|l| l.matches(action, uid, groups))
            .map(|l| l.rule)
    }
}

/// The grants remembered (`remember=`): per holder, action and (for the actions that name one)
/// target, until a time on the monotonic
/// clock. The holder `K` is the caller's: `privd` names the requester's app (its session's,
/// which no later session shares: app ids are never reused) and uid, the spec's "that user in
/// that session" (task 5 review M2). At most [`Remember::MAX`]: past that the one remembered
/// longest ago gives way.
#[derive(Debug)]
pub struct Remember<K> {
    /// `(holder, action, target, until_ns)`, oldest first.
    grants: VecDeque<(K, String, Option<String>, u64)>,
}

impl<K> Default for Remember<K> {
    fn default() -> Self {
        Remember {
            grants: VecDeque::new(),
        }
    }
}

impl<K: PartialEq> Remember<K> {
    /// The most grants remembered at once.
    pub const MAX: usize = 64;

    /// How many are remembered.
    pub fn len(&self) -> usize {
        self.grants.len()
    }

    /// Whether none is.
    pub fn is_empty(&self) -> bool {
        self.grants.is_empty()
    }

    /// `action` (on `target`, for an action that names one) was granted to `holder` at
    /// `now_ns` under `rule`: remembered for its `remember` (nothing for 0). A grant with a
    /// target replaces only the same target's earlier grant.
    pub fn grant(
        &mut self,
        holder: K,
        action: &str,
        target: Option<&str>,
        now_ns: u64,
        rule: &Rule,
    ) {
        self.grants.retain(|(s, a, t, until)| {
            !(*s == holder && a == action && t.as_deref() == target) && *until > now_ns
        });
        if rule.remember_ns == 0 {
            return;
        }
        if self.grants.len() >= Self::MAX {
            self.grants.pop_front();
        }
        let until = now_ns.saturating_add(rule.remember_ns);
        self.grants.push_back((
            holder,
            action.to_string(),
            target.map(str::to_string),
            until,
        ));
    }

    /// Whether a grant of `action` on `target` to `holder` covers `now_ns`: the same action
    /// and the same target (`None` only covers `None`).
    pub fn covers(&self, holder: K, action: &str, target: Option<&str>, now_ns: u64) -> bool {
        self.grants.iter().any(|(s, a, t, until)| {
            *s == holder && a == action && t.as_deref() == target && now_ns < *until
        })
    }

    /// `holder` is gone: its grants go.
    pub fn forget(&mut self, holder: K) {
        self.grants.retain(|(s, _, _, _)| *s != holder);
    }
}
