//! Retained sealed system volumes (stage 6L-2; owner ruling Q11: a trial is
//! a separate sealed system volume plus the default pointer of the
//! installation record). A pool may hold more than one sealed system: the
//! one xtask made first is named [`NAMED_SYSTEM`] (`sys`), and every system
//! staged next to it is named after its own identity,
//! [`staged_system_name`] (`system/<32 lowercase hex of its uuid>`). Names
//! never change: the engine has no volume rename, and a rename would live in
//! a rewindable tree that cannot move together with the record. Which system
//! a start serves is decided by the record's pointers alone, and by the name
//! `sys` only on a pool whose record names no default yet
//! ([`Pool::system_to_serve`]).
//!
//! The selected systems are protected: `remove_volume` refuses the default,
//! an armed or consumed trial, and, with no default set, the sealed `sys`
//! ([`Pool::protected_system`]). A writable rewind keeps the record and its
//! pointers consistent with the root it selects ([`Pool::rewind_keeps_default`],
//! [`Pool::reconcile_rewind`]; recovery spec "Selections across rewind"),
//! and [`Pool::rewind_refusal`] previews a refusal on a read-only open of
//! the target.
use super::{Disk, Error, Pool};
use crate::format::history::Guid;
use crate::format::install::{InstallRecord, TrialState};
use crate::volume::Vol;
use crate::{VolId, VolumeKind};
use alloc::string::String;

/// The name of the first sealed system volume, the one xtask makes. With no
/// default in the record, it is the system a start serves.
pub const NAMED_SYSTEM: &str = "sys";
/// The prefix of a staged system's name: `system/` and 32 lowercase hex
/// digits of the volume's uuid.
pub const STAGED_SYSTEM_PREFIX: &str = "system/";

/// The name a system staged next to `sys` gets: `system/` and its uuid in
/// 32 lowercase hex digits. Stable (one uuid, one name), unique while uuids
/// are, and never `sys` (39 bytes, a valid volume name).
pub fn staged_system_name(uuid: &Guid) -> String {
    let hex = |n: u8| char::from_digit(u32::from(n), 16).unwrap_or('0');
    let mut name = String::from(STAGED_SYSTEM_PREFIX);
    for b in uuid {
        name.push(hex(b >> 4));
        name.push(hex(b & 15));
    }
    name
}

/// The uuid a staged system's name carries: exactly [`STAGED_SYSTEM_PREFIX`]
/// and 32 lowercase hex digits, else `None`.
pub fn staged_system_uuid(name: &str) -> Option<Guid> {
    let hex = name.strip_prefix(STAGED_SYSTEM_PREFIX)?.as_bytes();
    if hex.len() != 32 {
        return None;
    }
    let digit = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    };
    let mut uuid = [0; 16];
    let (pairs, _) = hex.as_chunks::<2>();
    for (out, &[high, low]) in uuid.iter_mut().zip(pairs) {
        *out = (digit(high)? << 4) | digit(low)?;
    }
    Some(uuid)
}

/// The trial this start consumed: [`Pool::consume_trial`]'s answer, and the
/// only way to ask [`Pool::system_to_serve`] for a trial. Neither `Clone` nor
/// `Copy`, and made only inside this crate, so a caller cannot pass a guid it
/// read elsewhere in its place (`install_record()`'s `Consumed`, a value kept
/// from an earlier start): a consumed trial is served only to the start that
/// consumed it. `system_to_serve` still checks it against the record, so a
/// token outliving its trial (promoted or replaced since) is refused.
///
/// Outside this crate it can be read and lent:
///
/// ```
/// fn uuid(t: &sumi_kurafs::StartedTrial) -> sumi_kurafs::Guid {
///     t.uuid()
/// }
/// ```
///
/// but neither made nor copied:
///
/// ```compile_fail
/// fn forge(uuid: sumi_kurafs::Guid) -> sumi_kurafs::StartedTrial {
///     sumi_kurafs::StartedTrial { uuid }
/// }
/// ```
///
/// ```compile_fail
/// fn forge(uuid: sumi_kurafs::Guid) -> sumi_kurafs::StartedTrial {
///     sumi_kurafs::StartedTrial::new(uuid)
/// }
/// ```
///
/// ```compile_fail
/// fn twice(t: &sumi_kurafs::StartedTrial) -> sumi_kurafs::StartedTrial {
///     t.clone()
/// }
/// ```
///
/// ```compile_fail
/// fn twice(t: &sumi_kurafs::StartedTrial) -> sumi_kurafs::StartedTrial {
///     *t
/// }
/// ```
#[derive(Debug, PartialEq, Eq)]
pub struct StartedTrial {
    uuid: Guid,
}

impl StartedTrial {
    pub(super) fn new(uuid: Guid) -> Self {
        StartedTrial { uuid }
    }

    /// The consumed trial system's uuid.
    pub fn uuid(&self) -> Guid {
        self.uuid
    }
}

/// Which rule chose the system a start serves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemRole {
    /// The trial this start consumed ([`StartedTrial`]).
    Trial,
    /// The record's default pointer.
    Default,
    /// No default in the record: the volume named `sys`.
    Named,
}

/// The sealed system a start serves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServedSystem {
    pub role: SystemRole,
    pub uuid: Guid,
    pub vol: VolId,
}

/// Why no system can be served. Every case fails closed: no rule falls back
/// to the next when the one that applies names something unusable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemError {
    /// The pool cannot answer (`Failed`).
    Pool(Error),
    /// A pool without an installation record (a revision 5 fixture).
    NoRecord,
    /// The trial given is not the record's consumed trial: a stale answer,
    /// an armed trial not consumed, or none at all.
    NotTheTrial(Guid),
    /// The pointer of `role` names no live volume of this root.
    Missing { role: SystemRole, uuid: Guid },
    /// The pointer of `role` names a volume that is not a sealed volume in
    /// the newest durable root, is detached, or shares its uuid with
    /// another live volume.
    Unusable { role: SystemRole, uuid: Guid },
    /// No default in the record and no volume named `sys`.
    NoSystem,
}

/// Why a writable `open_at` of a root would be refused by the installation
/// record ([`Pool::rewind_refusal`]); both reasons when both apply. Both are
/// `OpenError::Ineligible` to the open itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RewindRefusal {
    /// The root is older than provisioning completion (owner ruling Q13).
    pub before_provisioning: bool,
    /// The root lacks the record's default system as a committed sealed
    /// volume: [`SystemError::Missing`] or [`SystemError::Unusable`], role
    /// [`SystemRole::Default`] (6L-2).
    pub default_system: Option<SystemError>,
}

/// Why one volume cannot stand for a system.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fault {
    Missing,
    Unusable,
}

/// A sealed volume, committed (in the newest durable root), attached.
fn servable(v: &Vol) -> bool {
    v.kind == VolumeKind::Sealed && v.disk_root.is_some() && v.room.flags == 0
}

impl<D: Disk> Pool<D> {
    /// The one live volume with `uuid`, if it can stand for a system. Two
    /// live volumes with one uuid are ambiguous and unusable.
    pub(crate) fn system_volume(&self, uuid: Guid) -> Result<VolId, Fault> {
        let mut found = self.vols.live.iter().filter(|(_, v)| v.uuid == uuid);
        let (&id, v) = found.next().ok_or(Fault::Missing)?;
        if found.next().is_some() || !servable(v) {
            return Err(Fault::Unusable);
        }
        Ok(VolId(id))
    }

    /// The sealed system a start serves, in this order:
    ///
    /// 1. `started_trial`, the [`StartedTrial`] this start's `consume_trial`
    ///    gave, when it is some: it must still be the record's consumed
    ///    trial (else `NotTheTrial`). A consumed trial is served only to the start
    ///    that consumed it; a later start passes `None` and gets the default,
    ///    so a trial that is never promoted boots exactly once.
    /// 2. Else the record's default pointer.
    /// 3. Else, with no default set (a pool xtask made before 6L-2, or one
    ///    cut between `make_image`'s commit and its default), the volume
    ///    named `sys`, whatever the provisioning state (a ruling the owner
    ///    has not yet seen, K-L2).
    ///
    /// The rule that applies must name the one live, committed, attached
    /// sealed volume with that uuid (for rule 3, `sys`'s own uuid, so a
    /// second live volume sharing it makes `sys` unusable); anything else is a typed error and no
    /// later rule is tried. A supervisor whose trial is refused may ask
    /// again with `None` for the default (the recovery spec's "a failed
    /// trial returns to the previous safe default or recovery"). Reads
    /// nothing from the disk and writes nothing; a read-only preview of an
    /// older root answers for that root, so it shows whether a writable
    /// rewind there would keep its default ([`Pool::rewind_keeps_default`]).
    pub fn system_to_serve(
        &self,
        started_trial: Option<&StartedTrial>,
    ) -> Result<ServedSystem, SystemError> {
        self.usable().map_err(SystemError::Pool)?;
        let record = self.install.ok_or(SystemError::NoRecord)?;
        let pick = |role, uuid| match self.system_volume(uuid) {
            Ok(vol) => Ok(ServedSystem { role, uuid, vol }),
            Err(Fault::Missing) => Err(SystemError::Missing { role, uuid }),
            Err(Fault::Unusable) => Err(SystemError::Unusable { role, uuid }),
        };
        if let Some(trial) = started_trial.map(StartedTrial::uuid) {
            if record.trial != TrialState::Consumed(trial) {
                return Err(SystemError::NotTheTrial(trial));
            }
            return pick(SystemRole::Trial, trial);
        }
        if let Some(default) = record.default_system {
            return pick(SystemRole::Default, default);
        }
        let named = self.vols.live.values().find(|v| v.name == NAMED_SYSTEM);
        let uuid = named.ok_or(SystemError::NoSystem)?.uuid;
        pick(SystemRole::Named, uuid)
    }

    /// The rewind preview (recovery spec "Whole-pool rewind": "Preview via
    /// read-only open_at"): on a read-only `open_at` of a root, what a
    /// writable `open_at` of that same root would be refused for by the
    /// record, every reason that applies, or `None` if the record allows it.
    /// It answers for the root this pool opened (`last_commit`), so it cannot
    /// be asked about another. The newest root is no rewind, so its default
    /// is not checked (as the open does not). Not previewed: the ring's own
    /// rules (`NoSuchRoot`), the disk's state, and the writable open's
    /// `Unsupported` refusal of `ro_compat` bits this build does not know
    /// (a read-only open admits them). Reads nothing from the disk.
    pub fn rewind_refusal(&self) -> Option<RewindRefusal> {
        let before_provisioning = !self.rewind_eligible(self.last);
        let below_newest = self.ring.newest().is_some_and(|h| self.last < h.commit);
        let default_system = self
            .install
            .and_then(|r| r.default_system)
            .filter(|_| below_newest)
            .and_then(|uuid| match self.system_volume(uuid) {
                Ok(_) => None,
                Err(Fault::Missing) => Some(SystemError::Missing {
                    role: SystemRole::Default,
                    uuid,
                }),
                Err(Fault::Unusable) => Some(SystemError::Unusable {
                    role: SystemRole::Default,
                    uuid,
                }),
            });
        (before_provisioning || default_system.is_some()).then_some(RewindRefusal {
            before_provisioning,
            default_system,
        })
    }

    /// Whether `remove_volume` must refuse `v` because the record selects
    /// it: the default, an armed or a consumed trial, and, while no default
    /// is set, the sealed volume named `sys` (rule 3 of
    /// [`Pool::system_to_serve`]). The default and the trial are matched by
    /// uuid, so a volume sharing a selected uuid is kept too; the no-default
    /// `sys` by name and kind (any sealed volume named `sys`).
    pub(crate) fn protected_system(&self, v: &Vol) -> bool {
        let Some(record) = self.install else {
            return false;
        };
        let trial = match record.trial {
            TrialState::None => None,
            TrialState::Armed(t) | TrialState::Consumed(t) => Some(t),
        };
        match record.default_system {
            Some(d) => d == v.uuid || trial == Some(v.uuid),
            None => v.name == NAMED_SYSTEM && v.kind == VolumeKind::Sealed,
        }
    }

    /// Before a writable rewind writes anything: the selected root must hold
    /// the record's default system, a committed sealed volume, so the
    /// independently bootable default survives the rewind (recovery spec
    /// "Selections across rewind": "Refuse such a target if the transition
    /// cannot be reconciled"). The record keeps no earlier default to fall
    /// back on, and falling back to the name `sys` would let a rewindable
    /// tree choose the system, so the rewind is refused instead. No default
    /// set: nothing to keep, and the rewound root's `sys` is then served by
    /// name (rule 3; a ruling the owner has not yet seen, K-L2 ruling 10,
    /// which conflicts with that very reason).
    pub(super) fn rewind_keeps_default(&self) -> bool {
        self.install
            .and_then(|r| r.default_system)
            .is_none_or(|d| self.system_volume(d).is_ok())
    }

    /// A writable rewind, after the stale copies are repaired and before any
    /// newer slot is dropped: an armed trial is disarmed (an old unconsumed
    /// selector must not start a trial after a rewind, and the record keeps
    /// no commit to tell one armed before the selected root from one armed
    /// after it), and a consumed trial whose system the root does not hold
    /// is cleared, leaving the default. A consumed trial the root holds
    /// stays, to be promoted or replaced. Nothing to change writes nothing.
    ///
    /// The record goes first: a cut before the slots are dropped leaves the
    /// pool at its newest root with the trial disarmed (safe: arm it again),
    /// never the rewound root with an old armed trial.
    pub(super) fn reconcile_rewind(&mut self) -> Result<(), Error> {
        let Some(record) = self.install else {
            return Ok(());
        };
        let trial = match record.trial {
            TrialState::Armed(_) => TrialState::None,
            TrialState::Consumed(t) if self.system_volume(t).is_err() => TrialState::None,
            kept => kept,
        };
        if trial == record.trial {
            return Ok(());
        }
        self.publish_install(|r| Ok(InstallRecord { trial, ..*r }))
            .map(|_| ())
    }
}

#[cfg(all(test, feature = "stage6-fixtures"))]
mod tests;
