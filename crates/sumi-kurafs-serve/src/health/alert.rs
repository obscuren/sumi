//! The source of immediate pool alerts (owner ruling 2026-12-19 (a), in
//! the style of ZFS's zed; invariant K-I4). One [`Alerts`] per service
//! run, owned by [`Health`](super::Health), in memory only.
//!
//! | Class | Raised when |
//! | --- | --- |
//! | Degraded | the shown state enters Degraded ([`Alerts::observe_state`]) |
//! | Stopped | the shown state enters Stopped, or the pool fails ([`Alerts::fail`]) |
//! | ReadOnly | the shown state enters ReadOnly |
//! | Damage | a repair ends `NoSource`, a scrub ends `Unresolved`, or repeated damage (`Health::note`) |
//!
//! The first observation counts as a change from "unknown", so a pool
//! that starts Degraded raises one alert per start. At most one alert per
//! (pool, class) is emitted per [`WINDOW_NS`] of monotonic time; repeats
//! inside the window are dropped, never emitted later. For the state
//! classes they are counted and the next alert of that class carries the
//! count: they are transitions of the public state, which every user sees
//! anyway. Damage is never counted (its `suppressed` is always zero), as
//! a count of damage would tell a user about other users' files, and a
//! dropped Damage repeat must stay dropped: emitting it when the window
//! ends would tell users damage was found inside it. Delivery and viewing
//! never touch the limit, so an alert is never repeated because it was
//! seen. Nothing here is saved:
//! a restart resets the limit and the ring (K-I4 gaps).
//!
//! **Audiences** (owner ruling 2026-12-19, "Admins only"): Degraded,
//! ReadOnly and Stopped go to every logged-in session ([`Audience::Everyone`]);
//! Damage goes only to administrator sessions ([`Audience::Admins`], who
//! also get the rest). Each audience has its own instance, ring and
//! sequence ([`Instances`]), so a session's sequence, `latest`, `lost`
//! and replay are computed from its own audience's alerts only: a hidden
//! Damage alert leaves no gap, no early `lost` and no shorter replay for
//! anyone else. The rate limits and `suppressed` are shared per class,
//! and [`Alerts::changes`] is one counter: a Damage alert makes the other
//! audience's waits answer `Park` again. Who is an administrator is the
//! service's to say (`kurafsd` reads `privd`'s policy), never this
//! module's.
//!
//! Each uid also has a notice count, bumped when its file notice (code
//! 18 or 19) is recorded. A wake carries only the caller's own count, so
//! the client knows to fetch through `NOTICE`; the alert itself names
//! nothing and counts nothing about anyone's files.
use alloc::collections::VecDeque;
use sumi_proto::kura::{
    Alert, PoolState, Wait, Wake,
    alert::{DAMAGE, DEGRADED, NOWAIT, READ_ONLY, STOPPED},
};

mod waiters;
pub use waiters::{Waited, Waiters, Woken};

/// Alerts kept for late waiters.
pub const RING: usize = 16;
/// At most one alert per class in this much monotonic time.
pub const WINDOW_NS: u64 = 3600 * 1_000_000_000;
/// Uids whose notice count is kept; beyond it the oldest is evicted.
pub const OWNERS: usize = 256;
/// The only pool so far.
const POOL: u8 = 0;

/// Who an alert is for: a session's audience is decided by the service.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Audience {
    /// Every logged-in session: Degraded, ReadOnly and Stopped.
    Everyone,
    /// Administrator sessions: every class, Damage included.
    Admins,
}

/// This run's instances, one per audience: nonzero and distinct, so a
/// cursor from one audience reads as foreign in the other. Random per
/// start; [`Health::new`](super::Health::new) requires them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Instances {
    everyone: u64,
    admins: u64,
}

impl Instances {
    /// Zero becomes one (zero means "register" on the wire), and an
    /// `admins` equal to `everyone` is moved off it.
    pub const fn new(everyone: u64, admins: u64) -> Self {
        let everyone = if everyone == 0 { 1 } else { everyone };
        let admins = if admins == 0 || admins == everyone {
            if everyone == u64::MAX {
                1
            } else {
                everyone + 1
            }
        } else {
            admins
        };
        Self { everyone, admins }
    }

    pub fn of(&self, audience: Audience) -> u64 {
        match audience {
            Audience::Everyone => self.everyone,
            Audience::Admins => self.admins,
        }
    }
}

/// One audience's alerts: its instance, its ring and its newest sequence.
#[derive(Debug)]
struct Feed {
    instance: u64,
    ring: VecDeque<Alert>,
    latest: u64,
}

impl Feed {
    fn new(instance: u64) -> Self {
        Self {
            instance,
            ring: VecDeque::with_capacity(RING),
            latest: 0,
        }
    }

    /// `alert` numbered next in this feed.
    fn push(&mut self, alert: Alert) {
        self.latest += 1;
        if self.ring.len() == RING {
            self.ring.pop_front();
        }
        self.ring.push_back(Alert {
            seq: self.latest,
            ..alert
        });
    }
}

/// What a [`Wait`] gets now.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AlertAnswer {
    Now(Wake),
    /// Nothing new: keep the wait until [`Alerts::answer`] says otherwise.
    Park,
}

/// The rate limit of one class.
#[derive(Clone, Copy, Debug, Default)]
struct Limit {
    /// Monotonic time of the last alert emitted.
    last: Option<u64>,
    suppressed: u32,
}

#[derive(Debug)]
pub struct Alerts {
    everyone: Feed,
    admins: Feed,
    /// The shown state last observed; None before the first.
    shown: Option<PoolState>,
    /// A Stopped alert was emitted since the state last entered Stopped.
    stop_alerted: bool,
    /// Indexed by class - 1.
    limits: [Limit; 4],
    /// A damage outcome was noted since the last observation.
    damage: bool,
    /// (uid, count), least recently bumped first.
    owners: VecDeque<(u32, u64)>,
    /// Evictions so far: the high half of every new count, so an
    /// evicted uid reads as bumped (see [`Alerts::notices`]).
    era: u32,
    /// Moves on every emitted alert and every owner bump (wrapping).
    changes: u64,
}

impl Alerts {
    /// No default: the instances are random per start ([`Instances`]).
    pub fn new(instances: Instances) -> Self {
        Self {
            everyone: Feed::new(instances.everyone),
            admins: Feed::new(instances.admins),
            shown: None,
            stop_alerted: false,
            limits: [Limit::default(); 4],
            damage: false,
            owners: VecDeque::new(),
            era: 0,
            changes: 0,
        }
    }

    fn feed(&self, audience: Audience) -> &Feed {
        match audience {
            Audience::Everyone => &self.everyone,
            Audience::Admins => &self.admins,
        }
    }

    pub fn instance(&self, audience: Audience) -> u64 {
        self.feed(audience).instance
    }

    /// The newest sequence in `audience`'s feed, zero before its first.
    pub fn latest(&self, audience: Audience) -> u64 {
        self.feed(audience).latest
    }

    /// A counter that moves (wrapping) on every emitted alert, a failure's
    /// Stopped included, and on every owner notice bump. An owner bump
    /// happens inside `Health::turn` and returns nothing, so `kurafsd`
    /// must compare this before and after both the health turn and
    /// [`Alerts::observe_state`] (or [`Alerts::fail`]), and call
    /// [`Waiters::ready`] whenever it moved; otherwise a parked wait can
    /// miss its owner's new notice.
    pub fn changes(&self) -> u64 {
        self.changes
    }

    /// Call on every loop tick with the shown public state. Raises the
    /// state classes on entry and any damage noted since the last call,
    /// dated `utc` (validated, zero when unknown). True when an alert was
    /// emitted. The return value does not cover owner bumps made by the
    /// health turn: decide when to call [`Waiters::ready`] by
    /// [`Alerts::changes`], not by this.
    pub fn observe_state(
        &mut self,
        state: PoolState,
        read_only: bool,
        mono: u64,
        utc: u64,
    ) -> bool {
        let before = self.shown.replace(state);
        if state != PoolState::Stopped {
            self.stop_alerted = false;
        }
        let mut raised = false;
        if before != Some(state) {
            let class = match state {
                PoolState::Degraded => Some(DEGRADED),
                PoolState::ReadOnly => Some(READ_ONLY),
                PoolState::Stopped => Some(STOPPED),
                PoolState::Healthy | PoolState::Unavailable => None,
            };
            if let Some(class) = class {
                raised |= self.raise(class, read_only, mono, utc, false);
            }
        }
        if core::mem::take(&mut self.damage) {
            // Several outcomes in one tick are one alert, never a count.
            raised |= self.raise(DAMAGE, read_only, mono, utc, false);
        }
        raised
    }

    /// The pool failed: raise Stopped whatever the rate limit says, unless
    /// one already stands for this stop, so Stopped is emitted once per
    /// start before the service exits. True when it emitted one. Damage
    /// noted since the last observation is dropped, not raised: the
    /// service exits next, so a parked administrator wait must be answered
    /// with Stopped, and a Damage alert after it would never be read.
    pub fn fail(&mut self, mono: u64, utc: u64) -> bool {
        let standing = self.shown == Some(PoolState::Stopped) && self.stop_alerted;
        self.shown = Some(PoolState::Stopped);
        self.damage = false;
        !standing && self.raise(STOPPED, true, mono, utc, true)
    }

    /// A damage outcome, raised at the next [`Alerts::observe_state`].
    pub(super) fn damage(&mut self) {
        self.damage = true;
    }

    fn limit(&mut self, class: u8) -> Option<&mut Limit> {
        self.limits.get_mut(usize::from(class).checked_sub(1)?)
    }

    /// Emit an alert of `class` unless its window is open; `force` skips
    /// the window (a failure).
    fn raise(&mut self, class: u8, read_only: bool, mono: u64, utc: u64, force: bool) -> bool {
        let Some(state) = self.shown else {
            return false;
        };
        let Some(limit) = self.limit(class) else {
            return false;
        };
        let open = limit
            .last
            .is_some_and(|last| mono.saturating_sub(last) < WINDOW_NS);
        if open && !force {
            // Damage repeats are dropped and never counted (K-I4).
            if class != DAMAGE {
                limit.suppressed = limit.suppressed.saturating_add(1);
            }
            return false;
        }
        let suppressed = core::mem::take(&mut limit.suppressed);
        limit.last = Some(mono);
        self.changes = self.changes.wrapping_add(1);
        let alert = Alert {
            seq: 0,
            pool: POOL,
            class,
            state,
            read_only: read_only || state.refuses_writes(),
            utc,
            suppressed,
        };
        // Damage is for administrators only ("Admins only"); each feed
        // numbers its own alerts.
        self.admins.push(alert);
        if class != DAMAGE {
            self.everyone.push(alert);
        }
        if class == STOPPED {
            self.stop_alerted = true;
        }
        true
    }

    /// `uid`'s notice count. An unknown uid reads as the current era with
    /// no bumps, so a uid evicted since its client last looked reads as
    /// bumped (its count was below this era), and a never-bumped one stays
    /// level until the next eviction.
    pub fn notices(&self, uid: u32) -> u64 {
        match self.owners.iter().find(|&&(owner, _)| owner == uid) {
            Some(&(_, count)) => count,
            None => u64::from(self.era) << 32,
        }
    }

    /// `uid` has a new file notice (recorded, code 18 or 19).
    pub(super) fn bump(&mut self, uid: u32) {
        let count = match self.owners.iter().position(|&(owner, _)| owner == uid) {
            Some(i) => {
                let (_, count) = self.owners.remove(i).unwrap_or_default();
                // The low half saturates, never carrying into the era.
                if count as u32 == u32::MAX {
                    count
                } else {
                    count + 1
                }
            }
            None => {
                if self.owners.len() == OWNERS {
                    self.owners.pop_front();
                    self.era = self.era.saturating_add(1);
                }
                (u64::from(self.era) << 32) | 1
            }
        };
        self.owners.push_back((uid, count));
        self.changes = self.changes.wrapping_add(1);
    }

    /// The answer to `wait` from `uid` in `audience`, read from memory
    /// only (module doc and format spec "ALERT"): from that audience's
    /// feed alone. Never changes anything, so answering, or a client
    /// seeing the answer, never affects what is emitted.
    pub fn answer(&self, wait: &Wait, uid: u32, audience: Audience) -> AlertAnswer {
        let notices = self.notices(uid);
        let feed = self.feed(audience);
        let now = |alert: Option<&Alert>, lost: bool| {
            AlertAnswer::Now(Wake {
                instance: feed.instance,
                latest: feed.latest,
                notices,
                lost,
                alert: alert.copied(),
            })
        };
        if wait.instance == 0 {
            return now(None, false);
        }
        if wait.instance != feed.instance || wait.after > feed.latest {
            // A previous run's client, another audience's cursor (the
            // caller's audience changed), or one ahead of this feed (it
            // can only have made that up): from the oldest alert kept.
            let first = feed.ring.front();
            return now(first, first.is_some_and(|a| a.seq > 1));
        }
        if let Some(a) = feed.ring.iter().find(|a| a.seq > wait.after) {
            return now(Some(a), a.seq - wait.after > 1);
        }
        if notices > wait.notices || wait.flags & NOWAIT != 0 {
            return now(None, false);
        }
        AlertAnswer::Park
    }
}
