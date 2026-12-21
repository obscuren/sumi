//! The installation record on an open pool (stage 6L-1, format
//! "Installation record"). Open reads both copies after the maintenance
//! guards and the ring and before any tree; a writable open rewrites a
//! stale copy only after the ownership checks. Every change writes the
//! first copy, flushes and reads it back, then the second, then reads the
//! first again. A failure after the first write fails the pool: only a
//! fresh open decides which copy survived, and both answers are whole.
//! Consuming a trial returns only after both copies say `Consumed`, so a
//! boot supervisor that hands off after it can never start the trial twice.
use super::system::{Fault, StartedTrial};
use super::{Disk, Error, Pool, STAGE6, checked_header, read_label};
use crate::format::install::{InstallRecord, Place, Selected, TrialState, select};
use crate::format::{Label, history::Guid};
use crate::{BLOCK, Damage, DamageKind, DiskError, Event, OpenError};

fn place(label: &Label) -> Place {
    Place {
        pool: label.pool_uuid,
        blocks: label.pool_blocks,
    }
}

/// Read and choose before any root is selected. A read the disk refuses
/// (`Io`) counts as a bad copy; a gone disk stops the open.
pub(crate) fn read_install(disk: &mut impl Disk, label: &Label) -> Result<Selected, OpenError> {
    let place = place(label);
    let damaged = |addr, what| {
        OpenError::Damaged(Damage {
            addr,
            what,
            vol: None,
            obj: None,
        })
    };
    let copies = place.copies().map_err(|why| damaged(0, why))?;
    let mut decoded = [Err(DamageKind::Unreadable); 2];
    for (out, at) in decoded.iter_mut().zip(copies) {
        let mut bytes = [0; BLOCK];
        *out = match disk.read(at * BLOCK as u64, &mut bytes) {
            Ok(()) => InstallRecord::decode(place, at, &bytes),
            Err(DiskError::Io) => Err(DamageKind::Unreadable),
            Err(e) => return Err(OpenError::Disk(e)),
        };
    }
    select(decoded).map_err(|why| damaged(copies[0], why))
}

/// The installation record an open of the pool on `disk` would read, read before anything
/// else and with nothing written (KuraFS 6L-2b: `kurafsd`'s start asks it before its purge
/// guard replay and its writable open, so a pool whose record names no default system is
/// stopped untouched, owner ruling 2026-12-19). Reads the labels (as the open does, a damaged
/// primary recovered from its twin) and both record copies, and chooses between them as the
/// open does ([`select`]); a writable open would repair the other copy to this one. It reads
/// neither the guards, the rings nor the format bits, so an answer here does not mean the
/// pool opens: a pool from before the record (no copy decodes) or with both copies damaged
/// is `Damaged`, which the caller leaves to the open to classify.
pub fn read_install_record<D: Disk>(disk: &mut D) -> Result<InstallRecord, OpenError> {
    let label = read_label(disk)?;
    read_install(disk, &label).map(|selected| selected.record)
}

fn verify(disk: &mut impl Disk, at: u64, expected: &[u8; BLOCK]) -> Result<(), Error> {
    let mut found = [0; BLOCK];
    disk.read(at * BLOCK as u64, &mut found)
        .map_err(Error::Disk)?;
    if found != *expected {
        return Err(Error::Disk(DiskError::Io));
    }
    Ok(())
}

impl<D: Disk> Pool<D> {
    /// The record this pool opened or last wrote. `None` only on a
    /// revision 5 fixture, which has no record.
    pub fn install_record(&self) -> Option<InstallRecord> {
        self.install
    }

    /// Whether `commit` is at or past the record's provisioning boundary: a
    /// writable rewind to a root older than provisioning completion is
    /// refused (owner ruling Q13). This is the boundary check alone, not
    /// the whole answer: a writable `open_at` also refuses a root that does
    /// not hold the record's default system as a committed sealed volume
    /// (6L-2, `rewind_keeps_default`), and the ring's own rules
    /// (`NoSuchRoot`) apply on top. A rewind preview asks
    /// `rewind_refusal` on a read-only open of that root, which checks both.
    pub fn rewind_eligible(&self, commit: u64) -> bool {
        self.install
            .and_then(|r| r.provisioned)
            .is_none_or(|boundary| commit >= boundary)
    }

    /// Whether the record says this is an explicitly initialized fresh
    /// installation that has no first administrator yet (6M-3): set only by
    /// [`Pool::format_fresh_install`], cleared by [`Pool::mark_provisioned`].
    /// While it is, a writable `open_at` of any root but the newest is
    /// `OpenError::Ineligible`.
    pub fn awaiting_first_administrator(&self) -> bool {
        self.install.is_some_and(|r| r.fresh)
    }

    /// Rewrite the copies a writable open found stale, from the selected
    /// record. Called after the ownership checks, before any rewind.
    pub(super) fn repair_install(&mut self, stale: [bool; 2]) -> Result<(), Error> {
        let Some(record) = self.install else {
            return Ok(());
        };
        let place = place(&self.label);
        let copies = place.copies().map_err(|_| Error::Invalid)?;
        let disk = self.store.disk_mut();
        for (at, _) in copies.into_iter().zip(stale).filter(|(_, s)| *s) {
            let bytes = record.encode(place, at).map_err(|_| Error::Invalid)?;
            disk.write(at * BLOCK as u64, &bytes).map_err(Error::Disk)?;
            disk.flush().map_err(Error::Disk)?;
            verify(disk, at, &bytes)?;
            self.events.push(Event::Repaired { addr: at });
        }
        Ok(())
    }

    /// The one live sealed volume with uuid `system`, committed in the
    /// newest root and attached (`system::Pool::system_volume`): `NotFound`
    /// if no live volume has it, `Invalid` for anything else.
    fn sealed_system(&self, system: Guid) -> Result<(), Error> {
        match self.system_volume(system) {
            Ok(_) => Ok(()),
            Err(Fault::Missing) => Err(Error::NotFound),
            Err(Fault::Unusable) => Err(Error::Invalid),
        }
    }

    /// Whether the sealed system `system` (found by
    /// [`Pool::sealed_system`]) may be a trial (arm, keep): compatible with
    /// this system and pool (6L-3b, owner ruling 2026-12-19,
    /// `Pool::compatibility`), else `Invalid`. Reads the manifest and
    /// stored data without changing either.
    fn compatible_system(&mut self, system: Guid) -> Result<(), Error> {
        let vol = self.system_volume(system).map_err(|_| Error::Invalid)?;
        self.compatibility(vol).map_err(|_| Error::Invalid)
    }

    /// Every check that can refuse comes before the first write; a refusal
    /// leaves the pool and both copies as they were.
    pub(super) fn publish_install(
        &mut self,
        change: impl FnOnce(&InstallRecord) -> Result<InstallRecord, Error>,
    ) -> Result<InstallRecord, Error> {
        self.writable()?;
        let current = self.install.ok_or(Error::Invalid)?;
        if !STAGE6 || self.policy.preview {
            return Err(Error::Invalid);
        }
        let mut next = change(&current)?;
        next.generation = current.generation.checked_add(1).ok_or(Error::ReadOnly)?;
        let place = place(&self.label);
        let copies = place.copies().map_err(|_| Error::Invalid)?;
        let mut pages = [[0; BLOCK]; 2];
        for (page, at) in pages.iter_mut().zip(copies) {
            *page = next.encode(place, at).map_err(|_| Error::Invalid)?;
        }
        let label = self.label;
        let disk = self.store.disk_mut();
        // The guards and both current copies, exactly, before the first write.
        if checked_header(disk) != Ok(label) {
            return Err(Error::ReadOnly);
        }
        for at in copies {
            let bytes = current.encode(place, at).map_err(|_| Error::Invalid)?;
            match verify(disk, at, &bytes) {
                Err(Error::Disk(DiskError::Io)) => return Err(Error::ReadOnly),
                other => other?,
            }
        }
        let result = (|| {
            for (at, page) in copies.into_iter().zip(&pages) {
                disk.write(at * BLOCK as u64, page).map_err(Error::Disk)?;
                disk.flush().map_err(Error::Disk)?;
                verify(disk, at, page)?;
            }
            // The second write could have reached the first location.
            verify(disk, copies[0], &pages[0])
        })();
        self.settled(result)?;
        self.install = Some(next);
        Ok(next)
    }

    /// Name the sealed system a normal start boots. Refused while a trial
    /// is armed or names that system, and while changes are uncommitted
    /// (the volume must be in the newest durable root).
    pub fn set_default_system(&mut self, system: Guid) -> Result<(), Error> {
        self.writable()?;
        if self.uncommitted() {
            return Err(Error::Busy);
        }
        self.sealed_system(system)?;
        self.publish_install(|r| match r.trial {
            TrialState::Armed(_) => Err(Error::Busy),
            TrialState::Consumed(t) if t == system => Err(Error::Busy),
            _ => Ok(InstallRecord {
                default_system: Some(system),
                ..*r
            }),
        })
        .map(|_| ())
    }

    /// Record provisioning as complete at the newest durable commit, which
    /// becomes the oldest root a rewind may select. Once only: `Exists`
    /// after that. Refused while changes are uncommitted. On a fresh
    /// installation (6M-3) the same record change clears `fresh`, so the
    /// completion evidence and the end of the fresh state are one durable
    /// write in K-L1's order: a cut leaves fresh without a boundary, or a
    /// boundary without fresh, never both and never neither.
    pub fn mark_provisioned(&mut self) -> Result<u64, Error> {
        self.writable()?;
        if self.uncommitted() {
            return Err(Error::Busy);
        }
        let boundary = self.last;
        self.publish_install(|r| match r.provisioned {
            Some(_) => Err(Error::Exists),
            None => Ok(InstallRecord {
                provisioned: Some(boundary),
                fresh: false,
                ..*r
            }),
        })?;
        Ok(boundary)
    }

    /// Select `system` (a committed sealed volume other than the default,
    /// compatible with this system and pool, 6L-3b: else `Invalid`, checked
    /// after the record's rules) for exactly one start. Needs a default to
    /// fall back on; a second arm while one is armed is `Busy`; a consumed
    /// trial is replaced.
    pub fn arm_trial(&mut self, system: Guid) -> Result<(), Error> {
        self.arm_trial_if(system, || true)
    }

    /// Preserving reinstall must check its source again *after* reading
    /// the potentially large account and service records. Once the first
    /// selector page is written, finish the paired publication even if
    /// the medium disappears. The durable system is self-contained.
    pub(super) fn arm_trial_if(
        &mut self,
        system: Guid,
        current: impl FnOnce() -> bool,
    ) -> Result<(), Error> {
        self.writable()?;
        if self.uncommitted() {
            return Err(Error::Busy);
        }
        self.sealed_system(system)?;
        let compatible = self.compatible_system(system);
        self.publish_install(|r| match (r.default_system, r.trial) {
            (None, _) => Err(Error::NotFound),
            (Some(d), _) if d == system => Err(Error::Invalid),
            (_, TrialState::Armed(_)) => Err(Error::Busy),
            _ => {
                compatible?;
                if !current() {
                    return Err(Error::ReadOnly);
                }
                Ok(InstallRecord {
                    trial: TrialState::Armed(system),
                    ..*r
                })
            }
        })
        .map(|_| ())
    }

    /// Before serving a start: an armed trial becomes consumed on disk
    /// (both copies flushed and read back) and its system is returned, to
    /// be booted once, as a [`StartedTrial`] for this start's
    /// `system_to_serve` (6L-2). `None` when nothing is armed; nothing is
    /// written. The service data must be committed and compatible (7D).
    /// An error means the trial must not be started.
    pub fn consume_trial(&mut self) -> Result<Option<StartedTrial>, Error> {
        self.writable()?;
        let record = self.install.ok_or(Error::Invalid)?;
        let TrialState::Armed(system) = record.trial else {
            return Ok(None);
        };
        // The selector lives outside the trees. Never change it using a
        // service format we cannot validate. A broken trial image can
        // still be consumed once and refused at handoff, as K-L2 requires.
        if self.uncommitted() {
            return Err(Error::Busy);
        }
        self.trial_data().map_err(|_| Error::Invalid)?;
        self.publish_install(|r| {
            Ok(InstallRecord {
                trial: TrialState::Consumed(system),
                ..*r
            })
        })?;
        Ok(Some(StartedTrial::new(system)))
    }

    /// Keep the consumed trial (`kura system keep`, or the rescue action):
    /// it becomes the default and the selector clears. Nothing detects a
    /// successful start (owner ruling Q12); this is the explicit choice. An
    /// incompatible trial (6L-3b) is `Invalid`: it would become a default
    /// no start checks.
    pub fn promote_trial(&mut self) -> Result<Guid, Error> {
        self.writable()?;
        let Some(TrialState::Consumed(system)) = self.install.map(|r| r.trial) else {
            return Err(Error::Invalid);
        };
        // Validating an unsaved service record could promote a default
        // whose durable inputs still require an unsupported migration.
        if self.uncommitted() {
            return Err(Error::Busy);
        }
        self.sealed_system(system)?;
        self.compatible_system(system)?;
        self.publish_install(|r| {
            Ok(InstallRecord {
                default_system: Some(system),
                trial: TrialState::None,
                ..*r
            })
        })?;
        Ok(system)
    }
}

#[cfg(all(test, feature = "stage6-fixtures"))]
mod tests;
