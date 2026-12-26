#![cfg_attr(target_os = "sumi", feature(sumi_ext))]
//! A single owner serialises reservations for one authenticated session.
//! Tickets remain charged until the waiting caller takes its outcome.
pub mod actions;
#[cfg(target_os = "sumi")]
pub mod admission;
pub mod checkpoint;
pub mod choices;
pub mod delivery;
pub mod direct;
pub mod exchange;
pub mod home;
pub mod kura_feed;
pub mod launch;
pub mod notices;
pub mod open;
pub mod opening;
#[cfg(target_os = "sumi")]
pub mod picker;
pub mod policy;
pub mod programs;
pub mod reads;
pub mod saving;
pub mod settings;
pub mod starter;
pub mod starting;
pub mod system;
pub mod terminal;
pub mod termination;
pub mod tool;
pub mod tray;
use std::collections::{BTreeMap, VecDeque};
use sumi_bundle::code::Digest;
use sumi_proto::{
    Stamp, Status,
    app::{Event, Instance, Intent, Packet, Reply},
    window::starting::Shown,
};

pub const MAX_PENDING: usize = 32;
pub const MAX_TICKETS: usize = 128;
pub const MAX_RUNNING: usize = 32;
pub const STARTUP: u64 = 8_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Profile {
    pub installation: Digest,
    pub multiple: bool,
    pub document: bool,
    pub background: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Owner {
    pub pid: u64,
    pub app: u64,
    pub uid: u32,
}
impl From<&Stamp> for Owner {
    fn from(s: &Stamp) -> Self {
        Self {
            pid: s.pid,
            app: s.app,
            uid: s.uid,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Busy,
    Ambiguous,
    Stale,
    Locked,
    Expired,
    Denied,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Denied,
    Replied(Reply),
    Cancelled,
    Expired,
    Lost,
    Uncertain,
    /// The app is [outdated](Session::outdated), so it was not given the file.
    Outdated,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket {
    pub instance: Instance,
    pub id: u64,
    pub startup: Option<Packet>,
}
/// By what an app said that it handles.
fn old(mask: u16) -> bool {
    mask & Intent::OLD_DOCUMENTS != 0 && mask & Intent::Documents.bit() == 0
}
struct Work<T> {
    id: u64,
    deadline: u64,
    intent: Intent,
    payload: T,
}
struct Running<T> {
    profile: Profile,
    owner: Option<Owner>,
    /// Its first limit, by the clock.
    first: u64,
    /// The limit without the time in which the desktop was away. It moves only
    /// once `first` is over.
    start_by: u64,
    awaiting_first_delivery: bool,
    handlers: Option<u16>,
    pending: VecDeque<Work<T>>,
    sent: Option<(u64, u64)>,
}
pub struct Session<T> {
    generation: u64,
    user: u32,
    locked: bool,
    direct_epoch: u64,
    ending: termination::Ending,
    seq: u64,
    live: BTreeMap<Instance, Running<T>>,
    results: BTreeMap<u64, Option<Outcome>>,
    windowd: starting::Patience,
    /// The one with the place of the sheet. It is none of the apps for their limit.
    pub sheet: Option<Instance>,
}
impl<T> Session<T> {
    pub fn new(generation: u64, user: u32) -> Result<Self, Refusal> {
        if generation == 0 {
            return Err(Refusal::Stale);
        }
        Ok(Self {
            generation,
            user,
            locked: false,
            direct_epoch: 1,
            ending: Default::default(),
            seq: 0,
            live: BTreeMap::new(),
            results: BTreeMap::new(),
            windowd: Default::default(),
            sheet: None,
        })
    }
    pub fn running(&self) -> impl Iterator<Item = (Instance, Profile, bool)> + '_ {
        self.live
            .iter()
            .map(|(i, r)| (*i, r.profile, r.handlers.is_some()))
    }
    pub fn submit(
        &mut self,
        profile: Profile,
        target: Option<Instance>,
        intent: Intent,
        now: u64,
        deadline: u64,
        payload: T,
    ) -> Result<Ticket, (Refusal, T)> {
        // Return an untouched payload to the caller on every refusal.
        let (ticket, first) = match self.reserve(profile, target, intent, now, deadline) {
            Ok(x) => x,
            Err(e) => return Err((e, payload)),
        };
        self.live
            .get_mut(&ticket.instance)
            .unwrap()
            .pending
            .push_back(Work {
                id: ticket.id,
                deadline,
                intent: first,
                payload,
            });
        self.results.insert(ticket.id, None);
        Ok(ticket)
    }
    /// The running copy that takes the request. None if it needs a new one.
    fn existing(
        &self,
        profile: Profile,
        target: Option<Instance>,
        intent: Intent,
    ) -> Result<Option<Instance>, Refusal> {
        if let Some(i) = target {
            if self.live.get(&i).is_none_or(|r| r.profile != profile) {
                return Err(Refusal::Stale);
            }
            Ok(Some(i))
        } else if profile.multiple
            && matches!(
                intent,
                Intent::Launch | Intent::Restore | Intent::Direct | Intent::Documents
            )
        {
            Ok(None)
        } else {
            let mut choices = self
                .live
                .iter()
                .filter(|(_, r)| r.profile.installation == profile.installation);
            let first = choices.next();
            if choices.next().is_some() {
                return Err(Refusal::Ambiguous);
            }
            if first.is_some_and(|(_, r)| r.profile != profile) {
                return Err(Refusal::Stale);
            }
            Ok(first.map(|(i, _)| *i))
        }
    }
    fn reserve(
        &mut self,
        profile: Profile,
        target: Option<Instance>,
        intent: Intent,
        now: u64,
        deadline: u64,
    ) -> Result<(Ticket, Intent), Refusal> {
        if self.locked || self.committed() {
            return Err(Refusal::Locked);
        }
        if self.ending.busy() {
            return Err(Refusal::Busy);
        }
        if intent == Intent::Documents && !profile.document {
            return Err(Refusal::Denied);
        }
        if deadline <= now {
            return Err(Refusal::Expired);
        }
        if self.results.len() >= MAX_TICKETS {
            return Err(Refusal::Busy);
        }
        let id = self
            .seq
            .checked_add(1)
            .filter(|v| *v < (1 << 60)) // upper key ranges belong to desktop and review ports
            .ok_or(Refusal::Busy)?;
        let existing = self.existing(profile, target, intent)?;
        let mut kind = intent;
        let (instance, startup) = if let Some(i) = existing {
            let r = &self.live[&i];
            if r.pending.len() + usize::from(r.sent.is_some()) >= MAX_PENDING {
                return Err(Refusal::Busy);
            }
            if intent == Intent::Launch {
                kind = Intent::Reopen
            }
            (i, None)
        } else {
            if matches!(intent, Intent::Reopen | Intent::Quit) {
                return Err(Refusal::Stale);
            }
            if self.live.len() >= MAX_RUNNING {
                return Err(Refusal::Busy);
            }
            let first = now.saturating_add(STARTUP);
            let i = Instance {
                session: self.generation,
                serial: id,
            };
            if intent == Intent::Launch && profile.document {
                kind = Intent::New
            }
            self.live.insert(
                i,
                Running {
                    profile,
                    owner: None,
                    awaiting_first_delivery: matches!(intent, Intent::Action | Intent::Documents),
                    first,
                    start_by: first,
                    handlers: None,
                    pending: VecDeque::new(),
                    sent: None,
                },
            );
            (
                i,
                Some(Packet {
                    instance: i,
                    request: id,
                    event: Event::Context(intent),
                }),
            )
        };
        self.seq = id;
        Ok((
            Ticket {
                instance,
                id,
                startup,
            },
            kind,
        ))
    }
    pub fn bind(&mut self, i: Instance, owner: Owner) -> Result<(), Refusal> {
        if self.committed() {
            return Err(Refusal::Locked);
        }
        if owner.pid == 0
            || owner.app == 0
            || owner.uid != self.user
            || self.live.values().any(|r| r.owner == Some(owner))
        {
            return Err(Refusal::Denied);
        }
        let r = self.live.get_mut(&i).ok_or(Refusal::Stale)?;
        if r.owner.is_some() {
            return Err(Refusal::Stale);
        }
        r.owner = Some(owner);
        Ok(())
    }
    pub fn receive(
        &mut self,
        connection: Instance,
        stamp: &Stamp,
        p: Packet,
        now: u64,
    ) -> Result<(), Refusal> {
        if self.committed() {
            return Err(Refusal::Locked);
        }
        if p.instance != connection {
            return Err(Refusal::Denied);
        }
        let r = self.live.get_mut(&connection).ok_or(Refusal::Stale)?;
        if r.owner != Some(Owner::from(stamp)) {
            return Err(Refusal::Denied);
        }
        match p.event {
            Event::Ready(mask)
                if r.handlers.is_none() && mask & !Intent::ALL == 0 && p.request == 0 =>
            {
                r.handlers = Some(mask)
            }
            Event::Complete(answer) if r.sent.is_some_and(|(id, _)| id == p.request) => {
                let (_, deadline) = r.sent.take().unwrap();
                self.results.insert(
                    p.request,
                    Some(if now >= deadline {
                        Outcome::Uncertain
                    } else {
                        Outcome::Replied(answer)
                    }),
                );
            }
            _ => return Err(Refusal::Stale),
        }
        Ok(())
    }
    /// Call immediately before writing the payload. On a transport error
    /// retire the connection. Never issue the same request a second time.
    pub fn next(&mut self, i: Instance, now: u64) -> Option<(Packet, T)> {
        if self.locked || self.ending.busy() {
            return None;
        }
        let r = self.live.get_mut(&i)?;
        let mask = r.handlers?;
        if r.sent.is_some() {
            return None;
        }
        while let Some(w) = r.pending.pop_front() {
            let outcome = if w.deadline <= now {
                Outcome::Expired
            } else if mask & w.intent.bit() == 0 {
                if w.intent == Intent::Documents && old(mask) {
                    Outcome::Outdated
                } else {
                    Outcome::Replied(Reply::Unsupported)
                }
            } else {
                r.awaiting_first_delivery = false;
                r.sent = Some((w.id, w.deadline));
                return Some((
                    Packet {
                        instance: i,
                        request: w.id,
                        event: Event::Deliver(w.intent),
                    },
                    w.payload,
                ));
            };
            self.results.insert(w.id, Some(outcome));
        }
        None
    }
    /// Whether a running app was built when an opened file came without its
    /// name. It cannot read the message of today, so it never gets a file.
    pub fn outdated(&self, i: Instance) -> bool {
        self.live.get(&i).and_then(|r| r.handlers).is_some_and(old)
    }
    /// An instance waiting for an action or selected file must not survive if all
    /// requests were withdrawn before the first delivery. Another queued
    /// request, even a plain open, still owns the start.
    pub fn abandoned_starts(&self) -> impl Iterator<Item = Instance> + '_ {
        self.live
            .iter()
            .filter(|(_, r)| r.awaiting_first_delivery && r.pending.is_empty())
            .map(|(&i, _)| i)
    }
    pub fn cancel(&mut self, id: u64) -> bool {
        self.withdraw(id, Outcome::Cancelled)
    }
    /// Whoever asked is gone. Take the request back if no app has it yet, and
    /// give up an app that was only started for it.
    pub fn abandon(&mut self, t: Ticket) {
        if self.cancel(t.id)
            && t.startup.is_some()
            && let Some(r) = self.live.get_mut(&t.instance)
        {
            r.awaiting_first_delivery = true;
        }
    }
    pub fn unsupported(&mut self, id: u64) -> bool {
        self.withdraw(id, Outcome::Replied(Reply::Unsupported))
    }
    fn withdraw(&mut self, id: u64, why: Outcome) -> bool {
        for r in self.live.values_mut() {
            if let Some(pos) = r.pending.iter().position(|w| w.id == id) {
                let gone = r.pending.remove(pos);
                // The app still starts, or asks the user, for the next in line.
                // That one now has the time that the first had for it.
                if pos == 0
                    && r.handlers.is_none()
                    && let (Some(gone), Some(next)) = (gone, r.pending.front_mut())
                {
                    next.deadline = next.deadline.max(gone.deadline);
                }
                self.results.insert(id, Some(why));
                return true;
            }
        }
        false
    }
    pub fn retire(&mut self, i: Instance) {
        self.end(i, Outcome::Lost)
    }
    /// Only the launch request may extend its deadline for a protected
    /// review, or the next in line once that one is gone. Independent callers
    /// retain their own expiry times.
    pub fn hold(&mut self, t: Ticket, until: u64) -> Result<(), Refusal> {
        let r = self.live.get_mut(&t.instance).ok_or(Refusal::Stale)?;
        if r.owner.is_some() || r.handlers.is_some() || t.startup.is_none() {
            return Err(Refusal::Denied);
        }
        // The one that started it, or the next in line if that one is gone.
        let w = r.pending.front_mut().ok_or(Refusal::Stale)?;
        w.deadline = until;
        r.first = until;
        r.start_by = until;
        Ok(())
    }
    pub fn reject(&mut self, i: Instance, result: Outcome) {
        self.end(i, result)
    }
    fn end(&mut self, i: Instance, why: Outcome) {
        self.ending.remove(i);
        if let Some(r) = self.live.remove(&i) {
            for w in r.pending {
                self.results.insert(w.id, Some(why));
            }
            if let Some((id, _)) = r.sent {
                self.results.insert(id, Some(Outcome::Uncertain));
            }
        }
    }
    /// Return expired instances to the platform owner to close their jobs.
    /// `shown` asks `windowd` about a program that is not ready in time.
    pub fn expire(
        &mut self,
        now: u64,
        mut shown: impl FnMut(Instance) -> Result<Shown, Status>,
    ) -> Vec<Instance> {
        let ending = self.ending.busy();
        let mut dead = Vec::new();
        for (&i, r) in &mut self.live {
            // A log-out or a shutdown waits for every program, and behind the lock
            // nobody could answer for this one.
            let limit = if ending { r.first } else { r.start_by };
            let mut late = r.handlers.is_none() && now >= limit;
            if late
                && !ending
                && let Some(until) = starting::longer(now, self.windowd.ask(now, || shown(i)))
            {
                r.start_by = until;
                late = false;
            }
            if late || r.sent.is_some_and(|(_, until)| now >= until) {
                dead.push(i);
                continue;
            }
            let before = r.pending.len();
            r.pending.retain(|w| {
                if w.deadline <= now {
                    self.results.insert(w.id, Some(Outcome::Expired));
                    false
                } else {
                    true
                }
            });
            // The last request that it was started for is over, and it never answered.
            let expired = r.pending.is_empty() && before != 0;
            if expired && r.awaiting_first_delivery && r.handlers.is_none() {
                dead.push(i)
            }
        }
        for i in &dead {
            self.end(*i, Outcome::Expired)
        }
        dead
    }
    /// Tells `windowd` why a program goes, unless `windowd` has just been too slow
    /// to answer. Then only the line in the log is missing.
    pub fn tell(&mut self, now: u64, message: impl FnOnce() -> Result<(), Status>) {
        let _ = self.windowd.ask(now, message);
    }
    pub fn deadline(&self) -> Option<u64> {
        self.live
            .values()
            .flat_map(|r| {
                r.pending
                    .iter()
                    .map(|w| w.deadline)
                    .chain(r.sent.map(|(_, d)| d))
                    .chain(r.handlers.is_none().then_some(r.start_by))
            })
            .min()
    }
    /// Deliver the returned aborts to surviving participants.
    #[must_use]
    pub fn lock(&mut self, locked: bool) -> Vec<sumi_proto::app::termination::Message> {
        self.locked = locked;
        if locked {
            // No pending or queued shell child may cross a lock boundary.
            self.direct_epoch = self.direct_epoch.checked_add(1).unwrap_or(0);
            self.cancel_pending();
            if let Some(attempt) = self.preparing() {
                return self
                    .finish(attempt, termination::Decision::Abort)
                    .expect("current attempt");
            }
        }
        Vec::new()
    }
    pub fn take(&mut self, id: u64) -> Option<Outcome> {
        let result = (*self.results.get(&id)?)?;
        self.results.remove(&id);
        Some(result)
    }
}
#[cfg(test)]
mod tests;

#[cfg(all(test, not(target_os = "sumi")))]
#[path = "driver/watches.rs"]
mod watches;
