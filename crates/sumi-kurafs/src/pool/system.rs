//! Retained sealed system volumes (stage 6L-2; owner ruling Q11: a trial is
//! a separate sealed system volume plus the default pointer of the
//! installation record). A pool may hold more than one sealed system: the
//! one xtask made first is named [`NAMED_SYSTEM`] (`sys`), and every system
//! staged next to it is named after its own identity,
//! [`staged_system_name`] (`system/<32 lowercase hex of its uuid>`). Names
//! never change: the engine has no volume rename, and a rename would live in
//! a rewindable tree that cannot move together with the record. Which system
//! a start serves is decided by the record's pointers alone, never by a name
//! (owner ruling 2026-12-19, K-L2 ruling 10): a pool whose record names no
//! default is not served at all ([`SystemError::NoDefault`]) and must be
//! recreated ([`Pool::system_to_serve`]). A trial is served only if it is
//! compatible with this system and pool (6L-3b, owner ruling 2026-12-19,
//! `Pool::compatibility`), checked when the start that consumed it chooses;
//! a restart within that boot serves it again from `init`'s boot latch
//! without checking it again ([`Pool::system_to_serve_again`]). The default
//! is not checked.
//!
//! The selected systems are protected: `remove_volume` refuses the default,
//! an armed or consumed trial, and, with no default set, the sealed `sys`
//! ([`Pool::protected_system`]; such a pool is to be recreated, and is kept
//! as it was until then). A writable rewind keeps the record and its
//! pointers consistent with the root it selects (`Pool::rewind_keeps_default`,
//! [`Pool::reconcile_rewind`]; recovery spec "Selections across rewind"),
//! and [`Pool::rewind_refusal`] previews a refusal on a read-only open of
//! the target.
use super::compat::Incompatibility;
use super::{Disk, Error, Pool};
use crate::format::history::Guid;
use crate::format::install::{InstallRecord, TrialState};
use crate::volume::Vol;
use crate::{VolId, VolumeKind};
use alloc::string::String;

/// The name of the first sealed system volume, the one xtask makes and names
/// the default. The name never chooses the system a start serves.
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
    /// The system this boot started with, served again after a restart
    /// although the record no longer selects it (another default named, or
    /// another trial armed since): only [`Pool::system_to_serve_again`]
    /// answers it (6L-2b).
    Retained,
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
    /// The pointer of `role` names one usable sealed volume whose system
    /// is not compatible with this system and pool (6L-3b, owner ruling
    /// 2026-12-19, `Pool::compatibility`): only the trial a start consumed
    /// is checked, by [`Pool::system_to_serve`] (a restart does not check
    /// again), so `role` is [`SystemRole::Trial`]. A start falls back to the
    /// default.
    Incompatible {
        role: SystemRole,
        uuid: Guid,
        why: Incompatibility,
    },
    /// The record names no default system (owner ruling 2026-12-19): a disk
    /// made before 6L-2, or one cut between `make_image`'s commit and its
    /// `set_default_system`. Nothing is served from it, not `sys` by name
    /// and not a trial, at any root; the disk must be recreated. Its
    /// `Display` says so. `kurafsd` learns it from [`crate::read_install_record`]
    /// before its first write and serves nothing (KuraFS 6L-2b).
    NoDefault,
}

impl core::fmt::Display for SystemError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let role = |role: &SystemRole| match role {
            SystemRole::Trial => "trial",
            SystemRole::Default => "default",
            SystemRole::Retained => "retained",
        };
        match self {
            SystemError::Pool(e) => write!(f, "the pool cannot answer: {e:?}"),
            SystemError::NoRecord => f.write_str("the pool has no installation record"),
            SystemError::NotTheTrial(_) => {
                f.write_str("the trial given is not the record's consumed trial")
            }
            SystemError::Missing { role: r, .. } => {
                write!(f, "the {} system is not a live volume", role(r))
            }
            SystemError::Unusable { role: r, .. } => write!(
                f,
                "the {} system is not one committed, attached sealed volume",
                role(r)
            ),
            SystemError::Incompatible {
                role: r,
                why: Incompatibility::Unreadable,
                ..
            } => write!(
                f,
                "the {} system's manifest (etc/system) cannot be read, a sign of damage, so \
                 what it was made for is unknown",
                role(r)
            ),
            SystemError::Incompatible { role: r, why, .. } => write!(
                f,
                "the {} system was not made for this system: {why}",
                role(r)
            ),
            SystemError::NoDefault => f.write_str(
                "the pool's installation record names no default system (a disk made before \
                 KuraFS 6L-2, or one cut before its default was named), so no system is served \
                 from it, not even the volume named sys, and it must be recreated; the storage \
                 service reads the record before it writes anything and stops there, and no tool \
                 names a default or recreates it on its own",
            ),
        }
    }
}

/// Why a writable `open_at` of a root would be refused by the installation
/// record ([`Pool::rewind_refusal`]); both reasons when both apply. Both are
/// `OpenError::Ineligible` to the open itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RewindRefusal {
    /// The root is older than provisioning completion (owner ruling Q13).
    pub before_provisioning: bool,
    /// The installation is fresh, with no first administrator yet, and the
    /// root is not the newest (6M-3): no rewind until provisioning is done.
    pub awaiting_first_administrator: bool,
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

    /// `uuid` as the system of `role`: the one usable sealed volume with it,
    /// else `Missing` or `Unusable`.
    fn pick(&self, role: SystemRole, uuid: Guid) -> Result<ServedSystem, SystemError> {
        match self.system_volume(uuid) {
            Ok(vol) => Ok(ServedSystem { role, uuid, vol }),
            Err(Fault::Missing) => Err(SystemError::Missing { role, uuid }),
            Err(Fault::Unusable) => Err(SystemError::Unusable { role, uuid }),
        }
    }

    /// A trial picked by [`Pool::pick`], if this system can use it
    /// (`Pool::compatibility`), else `Incompatible`.
    fn compatible_trial(&mut self, served: ServedSystem) -> Result<ServedSystem, SystemError> {
        self.compatibility(served.vol)
            .map_err(|why| SystemError::Incompatible {
                role: served.role,
                uuid: served.uuid,
                why,
            })?;
        Ok(served)
    }

    /// The sealed system a start serves, in this order:
    ///
    /// 1. `started_trial`, the [`StartedTrial`] this start's `consume_trial`
    ///    gave, when it is some: it must still be the record's consumed
    ///    trial (else `NotTheTrial`), and compatible with this system and
    ///    pool (else `Incompatible`, 6L-3b). A consumed trial is served only to the start
    ///    that consumed it; a later start passes `None` and gets the default,
    ///    so a trial that is never promoted boots exactly once.
    /// 2. Else the record's default pointer.
    ///
    /// A record with no default (a pool xtask made before 6L-2, or one cut
    /// between `make_image`'s commit and its default) serves nothing:
    /// [`SystemError::NoDefault`], checked first, so not a trial either (none
    /// can be armed without a default; a record that names one anyway is not
    /// trusted), and never the volume named `sys` (owner ruling 2026-12-19,
    /// K-L2 ruling 10: a name in a rewindable tree never chooses the system).
    ///
    /// The rule that applies must name the one live, committed, attached
    /// sealed volume with that uuid; anything else is a typed error and no
    /// later rule is tried. A supervisor whose trial is refused may ask
    /// again with `None` for the default (the recovery spec's "a failed
    /// trial returns to the previous safe default or recovery"). Writes
    /// nothing. A trial requires its manifest and stored data to agree (7D).
    /// The existing default does not require the new manifest. A
    /// read-only preview of an older root answers for that root,
    /// so it shows whether a writable
    /// rewind there would keep its default (`Pool::rewind_keeps_default`).
    pub fn system_to_serve(
        &mut self,
        started_trial: Option<&StartedTrial>,
    ) -> Result<ServedSystem, SystemError> {
        self.usable().map_err(SystemError::Pool)?;
        let record = self.install.ok_or(SystemError::NoRecord)?;
        let default = record.default_system.ok_or(SystemError::NoDefault)?;
        if let Some(trial) = started_trial.map(StartedTrial::uuid) {
            if record.trial != TrialState::Consumed(trial) {
                return Err(SystemError::NotTheTrial(trial));
            }
            let served = self.pick(SystemRole::Trial, trial)?;
            return self.compatible_trial(served);
        }
        self.pick(SystemRole::Default, default)
    }

    /// The system a restart of the storage service serves again within the
    /// boot whose first start chose `latched` (6L-2b): the boot latch `init`
    /// keeps for `kurafsd` holds that start's [`ServedSystem::uuid`], since
    /// its [`StartedTrial`] died with it. A restart consumes nothing (a trial
    /// armed during this boot is for the next one) and serves the system the
    /// boot started with, never another swapped in under the running boot:
    ///
    /// 1. A record with no default serves nothing: [`SystemError::NoDefault`],
    ///    checked first, as in [`Pool::system_to_serve`].
    /// 2. The volume must be the one live, committed, attached sealed volume
    ///    with `latched`, else `Missing` or `Unusable`; no fallback. This
    ///    stays on every restart: a volume that is no longer usable (removed,
    ///    detached, made ambiguous) cannot be served whatever chose it, so
    ///    the restart serves nothing, as before.
    /// 3. Its role says what selects it now: [`SystemRole::Default`] when it
    ///    is the record's default (also once a promotion made the boot's
    ///    trial the default), [`SystemRole::Trial`] when it is the consumed
    ///    trial, else [`SystemRole::Retained`]: the record moved on during the
    ///    boot (another default named, another trial armed), which takes
    ///    effect at the next boot, as a new selection does. Only homes are
    ///    removed while `kurafsd` runs, so a retained system stays in place.
    /// 4. No role is checked for compatibility again (6L-3b ruling 5, revised
    ///    2026-12-20 to follow the owner-accepted 6L-2b ruling 10): the
    ///    boot's first start checked its trial before serving it, the latch
    ///    carries that decision for the rest of the boot, and sealed
    ///    manifests are not written in a boot. Checking again could only refuse
    ///    because of a ro_compat bit the running engine set on the pool
    ///    during the boot (snapshots, scrub, timing), which would leave the
    ///    restart serving no `/sys` under a boot already running that trial.
    ///
    /// **This qualifies owner 6L-2 ruling 1 for restarts within one boot**
    /// (6L-2b's ruling 10, accepted by the owner on 2026-12-19 as the approved
    /// change to 6L-2 choice 1: "A kurafsd restart keeps that boot's trial
    /// through init's one-boot latch instead of the one-time token"): unlike
    /// [`Pool::system_to_serve`], it takes a bare uuid, not a [`StartedTrial`],
    /// so it serves a consumed trial to any caller that names it. The
    /// per-boot guarantee (a trial boots in one boot only) therefore rests on
    /// the caller: only the caller knows that `latched` came from this boot's
    /// own first start, and given a uuid kept across a reboot, a consumed
    /// trial would boot again. `kurafsd` passes only what `init`'s boot latch
    /// holds, a memory object that only `init` makes, once per boot, never on
    /// disk, and lends writable to one start; nothing else may call this.
    /// Writes nothing and reads nothing from the disk.
    pub fn system_to_serve_again(&mut self, latched: Guid) -> Result<ServedSystem, SystemError> {
        self.usable().map_err(SystemError::Pool)?;
        let record = self.install.ok_or(SystemError::NoRecord)?;
        let default = record.default_system.ok_or(SystemError::NoDefault)?;
        let role = if latched == default {
            SystemRole::Default
        } else if record.trial == TrialState::Consumed(latched) {
            SystemRole::Trial
        } else {
            SystemRole::Retained
        };
        self.pick(role, latched)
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
    ///
    /// A pool with no default is not refused for it: it is unservable at
    /// every root ([`SystemError::NoDefault`]), and a rewind does not make
    /// that worse, so only K-L1's boundary applies.
    pub fn rewind_refusal(&self) -> Option<RewindRefusal> {
        let before_provisioning = !self.rewind_eligible(self.last);
        let below_newest = self.ring.newest().is_some_and(|h| self.last < h.commit);
        let awaiting_first_administrator = self.awaiting_first_administrator() && below_newest;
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
        let refused =
            before_provisioning || awaiting_first_administrator || default_system.is_some();
        refused.then_some(RewindRefusal {
            before_provisioning,
            awaiting_first_administrator,
            default_system,
        })
    }

    /// Whether `remove_volume` must refuse `v` because the record selects
    /// it: the default, an armed or a consumed trial, and, while no default
    /// is set, the sealed volume named `sys`. The default and the trial are
    /// matched by uuid, so a volume sharing a selected uuid is kept too; the
    /// no-default `sys` by name and kind (any sealed volume named `sys`).
    ///
    /// A pool with no default is not served ([`SystemError::NoDefault`]) and
    /// is to be recreated (owner ruling 2026-12-19); its `sys` is still kept,
    /// which costs nothing and leaves the system it was made with in place
    /// until the disk is recreated, rather than letting a removal make the
    /// disk worse in the meantime.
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
    /// set: nothing to keep, and the rewind is allowed (only K-L1's boundary
    /// applies). It does not make the pool worse: a pool with no default is
    /// unservable whatever the root ([`SystemError::NoDefault`], owner ruling
    /// 2026-12-19), before the rewind and after it.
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
        let trial = self.trial_after_rewind(record.trial);
        if trial == record.trial {
            return Ok(());
        }
        self.publish_install(|r| Ok(InstallRecord { trial, ..*r }))
            .map(|_| ())
    }

    /// The trial selector a writable rewind to this root leaves in place of
    /// `trial` ([`Pool::reconcile_rewind`]): an armed trial is disarmed, a
    /// consumed trial whose system this root does not hold is cleared, and
    /// anything else stays. The rewind preview (pool/rewind.rs) asks it on a
    /// read-only open of the target, so it shows what the rewind writes.
    pub(super) fn trial_after_rewind(&self, trial: TrialState) -> TrialState {
        match trial {
            TrialState::Armed(_) => TrialState::None,
            TrialState::Consumed(t) if self.system_volume(t).is_err() => TrialState::None,
            kept => kept,
        }
    }
}

#[cfg(all(test, feature = "stage6-fixtures"))]
mod tests;
