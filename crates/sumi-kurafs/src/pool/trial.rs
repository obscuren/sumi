//! Choosing a trial system (stage 6L-3). Owner ruling Q12 ("`kura system
//! keep` under `kura.maintenance`, plus a rescue action"; "startup
//! succeeded" is never detected) covers keep and the rescue action; try,
//! discard and the list are 6L-3's own rulings, not yet seen by the owner
//! (ruling 13 in the plan's "Rulings the owner has not yet seen (6L-3)").
//! The operator's three choices on the installation record, and the list
//! they choose from:
//!
//! - **Try** a retained sealed system once: [`Pool::arm_trial`] (6L-1).
//! - **Keep** the trial a start consumed: [`Pool::promote_trial`] (6L-1).
//! - **Discard** an armed or consumed trial: [`Pool::discard_trial`]. The
//!   default stays. This closes 6L-2's "operator stuck" gap: with a trial
//!   armed, `set_default_system` is `Busy`, and a rewind target without the
//!   default is refused before the reconciliation could disarm; a discard
//!   frees the selector without a start or a rewind.
//!
//! [`Pool::trial_refusal`] previews a choice and [`Pool::choose_trial`] makes
//! it, bound to the record the preview saw, so a confirmation given for one
//! record never changes another (recovery spec "Menu and confirmation":
//! "Never accept a stale confirmation after a replug or changed preview").
//! The serve operations (`kura system`) and the rescue menu (6J-7) both call
//! these. Each change is one record change in K-L1's write order.
//!
//! Compatibility (6L-3b, owner ruling 2026-12-19, which superseded 6L-3's
//! unseen ruling 7): a system is offered, tried and kept only if
//! `Pool::compatibility` accepts it (its architecture, the pool format
//! revision and the feature bits, from the manifest in its tree); the list
//! marks every other system other than the default as refused, with why;
//! and the start falls back to the default for an incompatible trial as for
//! a missing or unusable one. Stage 7D adds a single data version and
//! checks the stored accounts and services before a record change.
//! Discard can still release a trial whose sealed image is missing.
use super::compat::{Compatibility, Incompatibility};
use super::system::Fault;
use super::{Disk, Error, Pool};
use crate::VolId;
use crate::VolumeKind;
use crate::format::history::Guid;
use crate::format::install::{InstallRecord, TrialState};
use alloc::string::String;
use alloc::vec::Vec;

/// How the record names a system as its trial.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrialMark {
    /// Selected for the next start, which has not consumed it yet.
    Armed,
    /// Consumed by a start: kept until it is kept, discarded or replaced.
    Consumed,
}

/// One system a pool keeps, as [`Pool::systems`] lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemEntry {
    pub uuid: Guid,
    /// The live volume with this uuid, if there is one: its id and name. A
    /// record pointer that names no live volume is listed with `None`.
    pub volume: Option<(VolId, String)>,
    /// The record's default system.
    pub default: bool,
    /// The record's trial, armed or consumed.
    pub trial: Option<TrialMark>,
    /// Whether it can be served or tried: the one live, committed, attached
    /// sealed volume with this uuid (6L-2, `system_to_serve`).
    pub usable: bool,
    /// Whether this system can try it (6L-3b, `Pool::compatibility`):
    /// checked for every usable system other than the default, else
    /// `NotChecked`.
    pub compatibility: Compatibility,
}

/// One of the operator's choices ([`Pool::choose_trial`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrialChoice {
    /// Arm the system with this uuid for the next start.
    Try(Guid),
    /// Make the consumed trial the default.
    Keep,
    /// Clear an armed or consumed trial; the default stays.
    Discard,
}

/// Why a choice is refused before anything is written. Each says what to
/// do instead (`Display`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrialRefusal {
    /// A pool without an installation record (a revision 5 fixture).
    NoRecord,
    /// The record names no default system: the disk must be recreated
    /// (owner ruling 2026-12-19, K-L2 ruling 10).
    NoDefault,
    /// The pool has unsaved changes. A record update must use the
    /// system and service data from the newest durable root.
    Uncommitted,
    /// Try: no live volume has this uuid. Keep: the consumed trial's volume
    /// is gone.
    NoSuchSystem(Guid),
    /// The system is not one committed, attached sealed volume.
    Unusable(Guid),
    /// Try: this is the default system already.
    IsDefault(Guid),
    /// Try: this trial is armed already; discard it first.
    AlreadyArmed(Guid),
    /// Try or keep: the system is not compatible with this system and pool
    /// (6L-3b, owner ruling 2026-12-19). With [`Incompatibility::Unreadable`]
    /// it is damage, not a judgement: what the system was made for is
    /// unknown until the damage is repaired, and its `Display` says so.
    Incompatible(Guid, Incompatibility),
    /// Keep or discard: there is no trial.
    NoTrial,
    /// Keep: this trial is armed and no start has tried it yet.
    NotStarted(Guid),
    /// The record changed since the choice was previewed.
    Stale,
}

impl core::fmt::Display for TrialRefusal {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            TrialRefusal::Incompatible(_, Incompatibility::Unreadable) => {
                "the system's manifest (etc/system) cannot be read, a sign of damage, so what \
                 it was made for is unknown and it cannot be tried or kept until the damage is \
                 repaired; a scrub finds such damage"
            }
            TrialRefusal::Incompatible(_, why @ Incompatibility::Data) => {
                return write!(f, "{why}");
            }
            TrialRefusal::Incompatible(_, why) => {
                return write!(
                    f,
                    "the system was not made for this system, so it cannot be tried or kept: \
                     {why}"
                );
            }
            TrialRefusal::NoRecord => "the pool has no installation record",
            TrialRefusal::NoDefault => {
                "the pool's installation record names no default system, so it serves nothing \
                 and must be recreated; no trial can be chosen on it"
            }
            TrialRefusal::Uncommitted => {
                "the pool has unsaved changes; try again after the next commit"
            }
            TrialRefusal::NoSuchSystem(_) => "there is no such system on the pool",
            TrialRefusal::Unusable(_) => {
                "the system is not one committed, attached sealed volume, so it cannot be used"
            }
            TrialRefusal::IsDefault(_) => "the system is already the default",
            TrialRefusal::AlreadyArmed(_) => {
                "a trial is already armed for the next start; discard it first"
            }
            TrialRefusal::NoTrial => "there is no trial",
            TrialRefusal::NotStarted(_) => {
                "the trial has not been started yet; a trial is kept only after the start that \
                 tried it, and an armed trial can be discarded"
            }
            TrialRefusal::Stale => "the systems changed since this was shown; look again",
        })
    }
}

/// Why [`Pool::choose_trial`] did not make a choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrialError {
    /// Refused before anything was written; the pool is as it was.
    Refused(TrialRefusal),
    /// The pool refused (`ReadOnly`, `Failed`) or the record change failed,
    /// which fails the pool (K-L1, "Writing").
    Pool(Error),
}

impl<D: Disk> Pool<D> {
    /// The systems this pool keeps: one entry per uuid, for every live sealed
    /// volume and every system the record names. The default first, then the
    /// trial, then the rest by volume name. Writes nothing; reads from the
    /// disk the manifest of every usable system other than the default
    /// and checks the stored service data for this list (7D).
    pub fn systems(&mut self) -> Result<Vec<SystemEntry>, Error> {
        self.usable()?;
        let record = self.install;
        let default = record.and_then(|r| r.default_system);
        let trial = record.and_then(|r| match r.trial {
            TrialState::None => None,
            TrialState::Armed(t) => Some((t, TrialMark::Armed)),
            TrialState::Consumed(t) => Some((t, TrialMark::Consumed)),
        });
        let mut rest: Vec<(&String, Guid)> = self
            .vols
            .live
            .values()
            .filter(|v| v.kind == VolumeKind::Sealed)
            .map(|v| (&v.name, v.uuid))
            .collect();
        rest.sort();
        let order = default
            .into_iter()
            .chain(trial.map(|(t, _)| t))
            .chain(rest.into_iter().map(|(_, uuid)| uuid));
        let mut out: Vec<SystemEntry> = Vec::new();
        for uuid in order {
            if out.iter().any(|e| e.uuid == uuid) {
                continue;
            }
            // A sealed volume names the system before any other kind.
            let mut owners = self.vols.live.iter().filter(|(_, v)| v.uuid == uuid);
            let volume = owners
                .clone()
                .find(|(_, v)| v.kind == VolumeKind::Sealed)
                .or_else(|| owners.next())
                .map(|(&id, v)| (VolId(id), v.name.clone()));
            out.push(SystemEntry {
                uuid,
                volume,
                default: default == Some(uuid),
                trial: trial.filter(|(t, _)| *t == uuid).map(|(_, m)| m),
                usable: self.system_volume(uuid).is_ok(),
                compatibility: Compatibility::NotChecked,
            });
        }
        // The entire list comes from one pinned view. Inspect service
        // data at most once here, but never carry it across a request.
        let mut data = None;
        for entry in &mut out {
            if let (false, Ok(vol)) = (entry.default, self.system_volume(entry.uuid)) {
                entry.compatibility = match self.compatibility_in_view(vol, &mut data) {
                    Ok(()) => Compatibility::Compatible,
                    Err(why) => Compatibility::Incompatible(why),
                };
            }
        }
        Ok(out)
    }

    /// Return the first reason to refuse `choice` or `None` if the checks
    /// pass. The recovery menu reports this reason during authenticated
    /// review. This method reads the stored data without changing it,
    /// so a read-only mount can preview a decision that [`Pool::choose_trial`]
    /// would refuse there. Try and Keep also check the candidate manifest.
    /// Discard must remain possible when the trial volume itself is missing.
    pub fn trial_refusal(&mut self, choice: TrialChoice) -> Option<TrialRefusal> {
        let Some(record) = self.install else {
            return Some(TrialRefusal::NoRecord);
        };
        let volume = |p: &mut Self, uuid| match p.system_volume(uuid) {
            Ok(vol) => p
                .compatibility(vol)
                .err()
                .map(|why| TrialRefusal::Incompatible(uuid, why)),
            Err(Fault::Missing) => Some(TrialRefusal::NoSuchSystem(uuid)),
            Err(Fault::Unusable) => Some(TrialRefusal::Unusable(uuid)),
        };
        match (choice, record.trial) {
            (TrialChoice::Try(uuid), trial) => {
                let Some(default) = record.default_system else {
                    return Some(TrialRefusal::NoDefault);
                };
                if self.uncommitted() {
                    return Some(TrialRefusal::Uncommitted);
                }
                if uuid == default {
                    return Some(TrialRefusal::IsDefault(uuid));
                }
                if let TrialState::Armed(armed) = trial {
                    return Some(TrialRefusal::AlreadyArmed(armed));
                }
                volume(self, uuid)
            }
            (TrialChoice::Keep | TrialChoice::Discard, TrialState::None) => {
                Some(TrialRefusal::NoTrial)
            }
            (TrialChoice::Keep, TrialState::Armed(armed)) => Some(TrialRefusal::NotStarted(armed)),
            _ if self.uncommitted() => Some(TrialRefusal::Uncommitted),
            (TrialChoice::Keep, TrialState::Consumed(trial)) => volume(self, trial),
            (TrialChoice::Discard, TrialState::Armed(id) | TrialState::Consumed(id)) => self
                .trial_data()
                .err()
                .map(|why| TrialRefusal::Incompatible(id, why)),
        }
    }

    /// Make `choice`, if the record is still `seen` (the record the choice
    /// was previewed and confirmed against, from [`Pool::install_record`])
    /// and [`Pool::trial_refusal`] allows it. Answers the system chosen: the
    /// trial armed, the trial kept (now the default) or the trial discarded.
    /// One record change in K-L1's write order; a refusal writes nothing.
    pub fn choose_trial(
        &mut self,
        choice: TrialChoice,
        seen: &InstallRecord,
    ) -> Result<Guid, TrialError> {
        self.writable().map_err(TrialError::Pool)?;
        if self.install != Some(*seen) {
            return Err(TrialError::Refused(TrialRefusal::Stale));
        }
        if let Some(refusal) = self.trial_refusal(choice) {
            return Err(TrialError::Refused(refusal));
        }
        match choice {
            TrialChoice::Try(uuid) => self.arm_trial(uuid).map(|()| uuid),
            TrialChoice::Keep => self.promote_trial(),
            TrialChoice::Discard => self.discard_trial(),
        }
        .map_err(TrialError::Pool)
    }

    /// Clear an armed or a consumed trial: the selector becomes none and the
    /// default stays. Answers the trial's uuid; `NotFound` with no trial,
    /// writing nothing. The trial's volume need not be usable, so a broken
    /// trial can still be dropped on a compatible, settled data root. Once
    /// discarded, the system is no longer
    /// protected from `remove_volume` (unless it is the default).
    pub fn discard_trial(&mut self) -> Result<Guid, Error> {
        self.writable()?;
        let record = self.install.ok_or(Error::Invalid)?;
        let (TrialState::Armed(trial) | TrialState::Consumed(trial)) = record.trial else {
            return Err(Error::NotFound);
        };
        if self.uncommitted() {
            return Err(Error::Busy);
        }
        self.trial_data().map_err(|_| Error::Invalid)?;
        self.publish_install(|r| {
            Ok(InstallRecord {
                trial: TrialState::None,
                ..*r
            })
        })?;
        Ok(trial)
    }
}

#[cfg(all(test, feature = "stage6-fixtures"))]
mod tests;
