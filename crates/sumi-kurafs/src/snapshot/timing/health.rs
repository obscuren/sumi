//! Health events (design Q9–Q10) reuse the Stage 5 private event ring,
//! notice queue and acknowledgement. The ring entry names no file: no
//! object, volume, path or client ("Never place raw private paths or
//! contents in public diagnostics"). Only the owner's notice of a file
//! event carries the file's identity (owner ruling 2026-12-18: notices
//! name the file to its owner). The service resolves it to a path under
//! the owner's current rights at delivery ("Resolve paths under current
//! rights"), so no path is ever stored. Format: "Revision 6 health events".
mod live;
pub use live::{LiveHealth, ReadOnlyWarning};

use super::{Audit, BAD, Disk, Error, HOUR, NOTICES, Pending, Pool, Reason, START, action};
use crate::{
    DamageKind, FileRange, Guid, ObjId, ObjKind, VolId, VolumeKind,
    format::{STAGE6, rd64},
};

/// Result of a successful health publication.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HealthDisposition {
    /// The ring entry and any owner notice are durable.
    Recorded,
    /// An existing record covers this event: the owner's pending notice
    /// for the same file and reason, or the ring's latest entry of the same
    /// reason and owner (same UTC hour, or for an unknown clock fewer than
    /// 64 commits back). Counted in `dropped_diagnostics`.
    Coalesced,
    /// The notice queue had no room for the owner's notice. The ring entry
    /// is durable or coalesced and the loss is counted. Keep an in-memory
    /// warning and retry once the owner acknowledges a notice.
    Dropped,
}

/// The file an owner notice names. The service resolves it to the
/// owner's current path at delivery; a volume whose UUID no longer
/// matches, or a missing object, cannot be resolved and needs a fallback
/// text, so a queued notice is always deliverable and acknowledgeable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoticeFile {
    pub volume: VolId,
    pub uuid: Guid,
    pub object: ObjId,
    /// The data generation the event was about. A later one is a newer
    /// version of the same file.
    pub data_generation: u64,
}

/// Bytes after the 64-byte header of a file-health notice.
pub(super) const FILE_BYTES: usize = 40;
/// File notices stop at half the queue, so quota, trim and cleaning
/// notices, which Stage 5 refuses with `NoSpace` when it is full, keep room.
const HEALTH_ROOM: usize = NOTICES / 2;
/// One owner's file notices never take the room of every other owner.
const OWNER_ROOM: usize = 64;
/// Unknown-clock entries coalesce within this many commits of the last
/// one, never by hour. Each coalesced call is itself a commit, so a flood
/// writes one entry per this many calls.
const UNKNOWN_COMMITS: u64 = 64;

impl NoticeFile {
    pub(super) fn encode(self) -> [u8; FILE_BYTES] {
        let mut b = [0; FILE_BYTES];
        b[..8].copy_from_slice(&self.volume.0.to_le_bytes());
        b[8..24].copy_from_slice(&self.uuid);
        b[24..32].copy_from_slice(&self.object.0.to_le_bytes());
        b[32..].copy_from_slice(&self.data_generation.to_le_bytes());
        b
    }
    pub(super) fn decode(bytes: &[u8]) -> Result<Self, DamageKind> {
        let b: &[u8; FILE_BYTES] = bytes.try_into().map_err(|_| BAD)?;
        let file = Self {
            volume: VolId(rd64(b, 0)),
            uuid: b[8..24].try_into().map_err(|_| BAD)?,
            object: ObjId(rd64(b, 24)),
            data_generation: rd64(b, 32),
        };
        if file.volume.0 == 0 || file.uuid == [0; 16] || file.object.0 == 0 {
            return Err(BAD);
        }
        Ok(file)
    }
}

/// The canonical shape of a health entry, checked by every decoder.
/// Stage 5 reasons pass unchanged.
pub(super) fn shape(a: &Audit) -> Result<(), DamageKind> {
    if a.reason.health()
        && (!STAGE6
            || a.actor != u32::MAX
            || (a.owner != u32::MAX) != a.reason.warns()
            || a.volume != 0
            || a.number == 0
            || a.target != [0; 16]
            || a.utc != 0 && !(START..u64::MAX).contains(&a.utc))
    {
        return Err(BAD);
    }
    Ok(())
}

/// `number` is the commit that published a health entry: never later
/// than the root that holds it.
pub(super) fn committed(a: &Audit, commit: u64) -> Result<(), DamageKind> {
    if a.reason.health() && a.number > commit {
        return Err(BAD);
    }
    Ok(())
}

/// Whether the ring's latest entry already covers `e`. A valid clock
/// coalesces within one UTC hour; an unknown one only with another
/// unknown-clock entry a bounded number of commits back. A valid time is
/// never in hour zero, so the two never cover each other.
fn covers(last: &Audit, e: &Audit) -> bool {
    last.reason == e.reason
        && last.owner == e.owner
        && match (last.utc, e.utc) {
            (0, 0) => e.number.saturating_sub(last.number) < UNKNOWN_COMMITS,
            (a, b) => a / HOUR == b / HOUR,
        }
}

impl<D: Disk> Pool<D> {
    /// Only the trusted storage service supplies health events. Pass the
    /// file for `FileRepaired` and `FileDamaged` and `None` for the pool
    /// reasons. The file's owner gets a private notice naming it; the ring
    /// keeps only the reason, time, owner UID and commit. A file notice is
    /// dropped, not refused, under queue pressure: its ring entry is still
    /// recorded (design: an unrecoverable file gives an owner notice and
    /// an administrative alert).
    ///
    /// Pass validated UTC nanoseconds or zero for an unknown clock. Retry
    /// `Busy` (pending repairs included) or `NoSpace` on a later turn.
    /// Each call publishes one maintenance commit: it never changes the
    /// repair queue, its epoch or the scrub record, so it earns no scrub
    /// credit (K-M1). When the pool cannot be written, use [`LiveHealth`].
    pub fn record_health(
        &mut self,
        reason: Reason,
        file: Option<&FileRange>,
        now: u64,
    ) -> Result<HealthDisposition, Error> {
        self.record_dated(reason, file, now, now, 0)
    }

    /// As [`Pool::record_health`], adding `suppressed` events the caller
    /// could not keep to the ring's durable suppressed diagnostics count in
    /// the same commit (`dropped_diagnostics`), so a loss is never silent.
    pub fn record_health_counting(
        &mut self,
        reason: Reason,
        file: Option<&FileRange>,
        now: u64,
        suppressed: u64,
    ) -> Result<HealthDisposition, Error> {
        self.record_dated(reason, file, now, now, suppressed)
    }

    /// As [`Pool::record_health`], dating the event `at` (validated UTC or
    /// zero) and the publication `now`: an event observed earlier, such as
    /// a read-only transition, keeps its own time without setting the
    /// session clock back.
    pub(super) fn record_dated(
        &mut self,
        reason: Reason,
        file: Option<&FileRange>,
        at: u64,
        now: u64,
        suppressed: u64,
    ) -> Result<HealthDisposition, Error> {
        self.writable()?;
        if !STAGE6 || !reason.health() || reason.warns() != file.is_some() {
            return Err(Error::Invalid);
        }
        // Refuse before resolving the file, so a refusal reads nothing.
        self.health_ready()?;
        let target = match file {
            Some(f) => Some(self.notice_target(f)?),
            None => None,
        };
        let utc = self.health_utc(at).unwrap_or_default();
        let mut event = Audit {
            number: self.next_commit()?,
            ..action(reason, utc)
        };
        let ledger = &self.history.records.ledger;
        let mut pending = self.begin_event();
        let mut disposition = HealthDisposition::Recorded;
        if let Some((owner, f)) = target {
            event.owner = owner;
            let mut mine = 0;
            for (key, a) in ledger.notices.range((owner, 0)..=(owner, u64::MAX)) {
                if a.reason.health() {
                    mine += 1;
                }
                let same = ledger
                    .files
                    .get(key)
                    .is_some_and(|g| (g.volume, g.object) == (f.volume, f.object));
                if a.reason == reason && same {
                    disposition = HealthDisposition::Coalesced;
                }
            }
            if disposition == HealthDisposition::Recorded {
                if ledger.notices.len() >= HEALTH_ROOM || mine >= OWNER_ROOM {
                    disposition = HealthDisposition::Dropped;
                } else {
                    pending.batch.push((event, f.encode().to_vec()));
                }
            }
        }
        let covered = ledger
            .events
            .last_key_value()
            .is_some_and(|(_, last)| covers(last, &event));
        match disposition {
            HealthDisposition::Recorded if target.is_some() => {}
            HealthDisposition::Recorded if covered => {
                disposition = HealthDisposition::Coalesced;
            }
            HealthDisposition::Recorded => pending.event = Some(event),
            HealthDisposition::Coalesced => {}
            HealthDisposition::Dropped => {
                pending.silent = true;
                pending.event = (!covered).then_some(event);
            }
        }
        // A diagnostics count saturates; it never refuses an event.
        let extra =
            suppressed.saturating_add(u64::from(disposition != HealthDisposition::Recorded));
        pending.water.dropped = pending.water.dropped.saturating_add(extra);
        self.publish_health(pending, now)?;
        Ok(disposition)
    }

    /// The file named by the owner's pending notice `seq`, if it is a
    /// file-health notice. Only this owner's own notices answer.
    pub fn notice_file(&self, uid: u32, seq: u64) -> Option<NoticeFile> {
        self.history.records.ledger.files.get(&(uid, seq)).copied()
    }

    // A live file of a file volume, owned now by the UID the caller gives.
    // Service storage never gets file notices (K9).
    fn notice_target(&mut self, f: &FileRange) -> Result<(u32, NoticeFile), Error> {
        if f.owner == u32::MAX || f.snapshot.is_some() || f.volume == [0; 16] || f.object.0 == 0 {
            return Err(Error::Invalid);
        }
        let (id, v) = self
            .vols
            .live
            .iter()
            .find(|(_, v)| v.uuid == f.volume)
            .ok_or(Error::NotFound)?;
        if v.kind != VolumeKind::File || v.name.starts_with("service/") {
            return Err(Error::Invalid);
        }
        let volume = VolId(*id);
        let stat = self.stat(volume, f.object)?;
        if stat.kind != ObjKind::File || stat.uid != f.owner {
            return Err(Error::NotFound);
        }
        Ok((
            f.owner,
            NoticeFile {
                volume,
                uuid: f.volume,
                object: f.object,
                data_generation: f.data_generation,
            },
        ))
    }

    /// Validated UTC that never runs behind the ledger's high water.
    fn health_utc(&self, now: u64) -> Option<u64> {
        ((START..u64::MAX).contains(&now) && now >= self.history.records.ledger.water.high)
            .then_some(now)
    }

    fn health_ready(&self) -> Result<(), Error> {
        self.maintenance_ready()?;
        // A new commit retires outstanding repair proofs. A diagnostic must
        // never publish before the work it is meant to describe.
        if self.repair_status().pending != 0 {
            return Err(Error::Busy);
        }
        Ok(())
    }

    /// One maintenance publication of `pending`, carrying the known-fault
    /// mark and the unsaved filter as an ordinary commit would
    /// (integrity/carry.rs), so a restart after it never shows a pool
    /// healthier than the event it published.
    pub(super) fn publish_health(&mut self, pending: Pending, now: u64) -> Result<(), Error> {
        self.health_ready()?;
        let carry = self.integrity_carry()?;
        self.publish_verified(self.health_utc(now), None, |trial| {
            // What it carries draws on the same allowance as the event.
            let purpose = trial.reserve_event(pending, true)?;
            trial.publish_event()?;
            trial.stage_carry(&carry, purpose)?;
            Ok(None)
        })?;
        // The publication's rebind (`bind_repairs`) lets a standing mark
        // take over what the queue noted.
        Ok(())
    }
}

#[cfg(all(test, feature = "stage6-fixtures"))]
mod tests;
