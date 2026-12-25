//! How long each entry of a folder has for its answer.
//!
//! In `/` and `/svc` each entry can be another service, mounted there. One that hangs takes only its
//! own time. In any other folder one service has all entries, and when it hangs, none is asked any
//! more.
use super::{Kind, Meta, Trouble};
use std::collections::HashSet;
use sumi_proto::kind;

/// How long a service has for one answer.
pub const ANSWER_NS: u64 = 10_000_000_000;
/// How long one mount has to say what it is, before any name is told.
const MOUNT_NS: u64 = 250_000_000;
/// How long all of them have for it together.
const MOUNTS_NS: u64 = 1_000_000_000;
/// How long one mount has for its size and time. The names are there then, so this can be longer.
const MOUNT_ANSWER_NS: u64 = 1_000_000_000;

#[derive(Default)]
pub struct Turns {
    mounts: HashSet<String>,
    silent: bool,
}

/// Why there is no answer.
pub enum Failed {
    /// The time was over.
    Late,
    Said(Trouble),
}

fn of(name: &str, node: u32) -> Kind {
    match node {
        kind::DIR => Kind::of_folder(name),
        kind::FILE => Kind::File,
        _ => Kind::Other,
    }
}

impl Turns {
    /// The entries with their kinds. `ask` asks a mount what it is, until the given time. One that
    /// does not say it in time is [`Kind::Other`] until [`look`](Self::look) gets an answer.
    pub fn kinds(
        &mut self,
        entries: Vec<(String, u32)>,
        now: impl Fn() -> u64,
        ask: impl Fn(&str, u64) -> Option<u32>,
    ) -> Vec<(String, Kind)> {
        let end = now().saturating_add(MOUNTS_NS);
        let mut kinds = Vec::with_capacity(entries.len());
        for (name, node) in entries {
            let kind = if node == kind::REMOTE {
                self.mounts.insert(name.clone());
                let start = now();
                let until = start.saturating_add(MOUNT_NS).min(end);
                let node = (start < end).then(|| ask(&name, until)).flatten();
                node.map_or(Kind::Other, |node| of(&name, node))
            } else {
                of(&name, node)
            };
            kinds.push((name, kind));
        }
        kinds
    }

    /// What `ask` learns about the entry `name` until the given time, with its kind.
    pub fn look(
        &mut self,
        name: &str,
        now: u64,
        ask: impl FnOnce(u64) -> Result<(u32, Meta), Failed>,
    ) -> Result<(Kind, Meta), Trouble> {
        let mount = self.mounts.contains(name);
        let time = if mount { MOUNT_ANSWER_NS } else { ANSWER_NS };
        let told = ask(now.saturating_add(time));
        told.map(|(node, meta)| (of(name, node), meta))
            .map_err(|failed| match failed {
                Failed::Late => {
                    self.silent |= !mount;
                    Trouble::NotAnswered
                }
                Failed::Said(trouble) => trouble,
            })
    }

    /// Whether the service of the folder did not answer in time.
    pub fn silent(&self) -> bool {
        self.silent
    }
}

#[cfg(test)]
mod tests;
