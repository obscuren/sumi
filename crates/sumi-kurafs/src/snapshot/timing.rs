//! Time and audit metadata share the publication of the edit they describe.
//! Event records contain identifiers, never path components or file contents.
use super::*;
use crate::format::rd64;

pub(crate) const TY_CLOCK: u8 = 27;
pub(crate) const TY_LAST: u8 = 28;
pub(crate) const TY_EVENT: u8 = 29;
pub(crate) const TY_NOTICE: u8 = 30;
const KEEP: u64 = 10_000;
const NOTICES: usize = 8192;
const PATH: u64 = 2 * MAX_HEIGHT as u64 + 1;
const BAD: DamageKind = DamageKind::Decode;
pub const HOUR: u64 = 3_600_000_000_000;
const AUTO: u64 = u64::MAX;
/// The earliest wall time accepted as valid anywhere: 2000-01-01 UTC.
pub(crate) const START: u64 = 946_684_800_000_000_000;

/// A wall stamp that may date a record or a publication, or none: kurafsd
/// passes 0 for an unset clock or one behind its mark, and a time before
/// 2000 (or `u64::MAX`) dates nothing. Taken as `Some(0)` by
/// `publish_verified` it would become the session clock the next raw commit
/// counts from, and that commit would jump by its whole raw time
/// (`record_time`: a jump costs one step).
pub(crate) fn wall_stamp(now: u64) -> Option<u64> {
    (START..u64::MAX).contains(&now).then_some(now)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Reason {
    Created = 1,
    Expired,
    Pressure,
    InvalidTime,
    Regressed,
    Jump,
    Resumed,
    NoVictim,
    Shortened,
    Damage,
    CleanFile,
    CleanPoint,
    Purge,
    NoRoom,
    Warning,
    ScrubVerified = 16,
    MetadataRepaired,
    FileRepaired,
    FileDamaged,
    HealthAlert,
    RepeatedDamage,
    ReadOnly,
}
impl Reason {
    fn decode(n: u8) -> Result<Self, DamageKind> {
        use Reason::*;
        Ok(match n {
            1 => Created,
            2 => Expired,
            3 => Pressure,
            4 => InvalidTime,
            5 => Regressed,
            6 => Jump,
            7 => Resumed,
            8 => NoVictim,
            9 => Shortened,
            10 => Damage,
            11 => CleanFile,
            12 => CleanPoint,
            13 => Purge,
            14 => NoRoom,
            15 => Warning,
            16 => ScrubVerified,
            17 => MetadataRepaired,
            18 => FileRepaired,
            19 => FileDamaged,
            20 => HealthAlert,
            21 => RepeatedDamage,
            22 => ReadOnly,
            _ => return Err(BAD),
        })
    }
    fn health(self) -> bool {
        matches!(
            self,
            Self::ScrubVerified
                | Self::MetadataRepaired
                | Self::FileRepaired
                | Self::FileDamaged
                | Self::HealthAlert
                | Self::RepeatedDamage
                | Self::ReadOnly
        )
    }
    fn warns(self) -> bool {
        matches!(
            self,
            Self::Pressure
                | Self::CleanFile
                | Self::CleanPoint
                | Self::Purge
                | Self::Warning
                | Self::FileRepaired
                | Self::FileDamaged
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Audit {
    pub seq: u64,
    pub utc: u64,
    pub actor: u32,
    pub owner: u32,
    pub reason: Reason,
    pub volume: u64,
    pub number: u64,
    pub target: Guid,
}
impl Audit {
    fn encode(self) -> [u8; 64] {
        let mut b = [0; 64];
        b[..8].copy_from_slice(&self.seq.to_le_bytes());
        b[8..16].copy_from_slice(&self.utc.to_le_bytes());
        b[16..20].copy_from_slice(&self.actor.to_le_bytes());
        b[20..24].copy_from_slice(&self.owner.to_le_bytes());
        b[24] = self.reason as u8;
        b[32..40].copy_from_slice(&self.volume.to_le_bytes());
        b[40..48].copy_from_slice(&self.number.to_le_bytes());
        b[48..].copy_from_slice(&self.target);
        b
    }
    fn decode(bytes: &[u8]) -> Result<Self, DamageKind> {
        let b: &[u8; 64] = bytes.try_into().map_err(|_| BAD)?;
        if b[25..32] != [0; 7] || rd64(b, 0) == 0 {
            return Err(BAD);
        }
        let event = Self {
            seq: rd64(b, 0),
            utc: rd64(b, 8),
            actor: u32::from_le_bytes(b[16..20].try_into().map_err(|_| BAD)?),
            owner: u32::from_le_bytes(b[20..24].try_into().map_err(|_| BAD)?),
            reason: Reason::decode(b[24])?,
            volume: rd64(b, 32),
            number: rd64(b, 40),
            target: b[48..].try_into().map_err(|_| BAD)?,
        };
        health::shape(&event)?;
        Ok(event)
    }
}
#[derive(Clone, Copy, Default)]
struct Water {
    high: u64,
    mode: u64,
    seq: u64,
    pressure: u64,
    dropped: u64,
}
impl Water {
    fn encode(self) -> [u8; 40] {
        let mut b = [0; 40];
        for (slot, n) in b.as_chunks_mut::<8>().0.iter_mut().zip([
            self.high,
            self.mode,
            self.seq,
            self.pressure,
            self.dropped,
        ]) {
            slot.copy_from_slice(&n.to_le_bytes());
        }
        b
    }
}
/// Share the audit tail across read-only admission trials.
#[derive(Clone, Default)]
pub(super) struct Ledger {
    water: Water,
    last: BTreeMap<u64, u64>,
    events: Arc<BTreeMap<u64, Audit>>,
    notices: Arc<BTreeMap<(u32, u64), Audit>>,
    details: Arc<BTreeMap<(u32, u64), Vec<u8>>>,
    /// The file each pending file-health notice names (never a path).
    files: Arc<BTreeMap<(u32, u64), NoticeFile>>,
}
fn item(ty: u8, obj: u64, off: u64) -> Key {
    Key { ty, obj, off }
}
impl Records {
    pub(crate) fn load_time(
        &mut self,
        k: Key,
        bytes: &[u8],
        commit: u64,
    ) -> Result<(), DamageKind> {
        let l = &mut self.ledger;
        match k.ty {
            TY_CLOCK if k.obj == 0 && k.off == 0 && l.water.seq == 0 => {
                let b: &[u8; 40] = bytes.try_into().map_err(|_| BAD)?;
                l.water = Water {
                    high: rd64(b, 0),
                    mode: rd64(b, 8),
                    seq: rd64(b, 16),
                    pressure: rd64(b, 24),
                    dropped: rd64(b, 32),
                };
                if l.water.mode > 7 || l.water.seq == 0 || l.water.pressure > commit {
                    return Err(BAD);
                }
            }
            TY_LAST if k.obj != 0 && k.off == 0 => {
                let b: &[u8; 8] = bytes.try_into().map_err(|_| BAD)?;
                if l.last.insert(k.obj, rd64(b, 0)).is_some() {
                    return Err(BAD);
                }
            }
            TY_EVENT if k.obj < KEEP && k.off == 0 => {
                let event = Audit::decode(bytes)?;
                health::committed(&event, commit)?;
                if k.obj != event.seq % KEEP
                    || Arc::make_mut(&mut l.events)
                        .insert(event.seq, event)
                        .is_some()
                {
                    return Err(BAD);
                }
            }
            TY_NOTICE if l.notices.len() < NOTICES => {
                let a = Audit::decode(bytes.get(..64).ok_or(BAD)?)?;
                health::committed(&a, commit)?;
                let detail = bytes.get(64..).ok_or(BAD)?;
                if a.reason.health() {
                    let file = NoticeFile::decode(detail)?;
                    Arc::make_mut(&mut l.files).insert((a.owner, a.seq), file);
                } else if !detail.is_empty() {
                    let path = core::str::from_utf8(detail).map_err(|_| BAD)?;
                    if detail.len() > 160
                        || path.chars().any(|c| c.is_control())
                        || !matches!(
                            a.reason,
                            Reason::CleanFile | Reason::CleanPoint | Reason::Purge
                        )
                    {
                        return Err(BAD);
                    }
                    Arc::make_mut(&mut l.details).insert((a.owner, a.seq), detail.to_vec());
                }
                if !a.reason.warns()
                    || k.obj != u64::from(a.owner)
                    || k.off != a.seq
                    || Arc::make_mut(&mut l.notices)
                        .insert((a.owner, a.seq), a)
                        .is_some()
                {
                    return Err(BAD);
                }
            }
            _ => return Err(BAD),
        }
        Ok(())
    }
    pub(crate) fn check_time(
        &self,
        vs: &crate::volume::Volumes,
        c: &Catalogue,
    ) -> Result<(), DamageKind> {
        let l = &self.ledger;
        let n = l.water.seq;
        if n == 0
            || l.events.len() as u64 != n.min(KEEP)
            || l.events.last_key_value().map(|(&s, _)| s) != Some(n)
            || l.events.first_key_value().map(|(&s, _)| s) != Some(n.saturating_sub(KEEP) + 1)
        {
            return Err(BAD);
        }
        for (&id, &hour) in &l.last {
            let v = vs.live.get(&id).ok_or(BAD)?;
            if !v.name.starts_with("home/")
                || v.kind != VolumeKind::File
                || hour < START / HOUR
                || hour > l.water.high / HOUR
            {
                return Err(BAD);
            }
        }
        for (&(id, _), s) in &c.rows {
            if s.kind == Kind::Automatic
                && self.sets.get(&s.set).is_some_and(|x| x.0 == AUTO)
                && (s.utc_ns.map(|n| n / HOUR) != Some(s.bucket >> 2)
                    || l.last.get(&id).is_none_or(|&n| n < s.bucket >> 2))
            {
                return Err(BAD);
            }
        }
        for a in l.notices.values() {
            if a.seq > n || (n - a.seq < KEEP && l.events.get(&a.seq) != Some(a)) {
                return Err(BAD);
            }
        }
        Ok(())
    }
}
#[derive(Clone)]
pub(super) struct Pending {
    meta: u64,
    water: Water,
    event: Option<Audit>,
    batch: Vec<(Audit, Vec<u8>)>,
    mark: Option<(u64, u64)>,
    ack: Option<(u32, u64)>,
    gc: Option<(Guid, Guid)>,
    /// History only: the owner notice was dropped under queue pressure.
    silent: bool,
}
impl History {
    pub(crate) fn audit_meta(&self) -> u64 {
        self.pending.as_ref().map_or(0, |p| p.meta)
    }
}
mod health;
pub use health::{HealthDisposition, LiveHealth, NoticeFile, ReadOnlyWarning};

impl<D: Disk> Pool<D> {
    pub fn events_since(&self, after: u64) -> impl Iterator<Item = &Audit> {
        self.history
            .records
            .ledger
            .events
            .range((
                core::ops::Bound::Excluded(after),
                core::ops::Bound::Unbounded,
            ))
            .map(|(_, a)| a)
    }
    pub fn dropped_diagnostics(&self) -> u64 {
        self.history.records.ledger.water.dropped
    }
    pub fn notice(&self, uid: u32) -> Option<Audit> {
        self.history
            .records
            .ledger
            .notices
            .range((uid, 0)..=(uid, u64::MAX))
            .next()
            .map(|(_, a)| *a)
    }
    /// The owner's next pending notice after sequence `seq`, oldest first.
    pub fn notice_after(&self, uid: u32, seq: u64) -> Option<Audit> {
        let from = seq.checked_add(1)?;
        self.history
            .records
            .ledger
            .notices
            .range((uid, from)..=(uid, u64::MAX))
            .next()
            .map(|(_, a)| *a)
    }
    /// Called only on a fresh owner login, without accepting a client UID.
    /// Keep a durable warning outstanding until the receiving session confirms.
    pub fn login_notice(&mut self, uid: u32, now: u64) -> Result<Option<Audit>, Error> {
        if let Some(a) = self.notice(uid) {
            return Ok(Some(a));
        }
        let homes = self
            .vols
            .live
            .iter()
            .filter_map(|(&id, v)| {
                (v.kind == VolumeKind::File
                    && v.name.starts_with("home/")
                    && v.room.flags == 0
                    && v.room.warning != 0)
                    .then_some((VolId(id), v.uuid))
            })
            .collect::<Vec<_>>();
        for (v, target) in homes {
            if self.stat(v, crate::ROOT_OBJ)?.uid != uid {
                continue;
            }
            if self.history.records.ledger.events.values().rev().any(|a| {
                a.utc / HOUR == now / HOUR && a.target == target && a.reason == Reason::Warning
            }) {
                continue;
            }
            if self.uncommitted() {
                self.commit(now)?;
            }
            let u = self.volume_usage(v, self.last)?;
            if u.warning() {
                let mut p = self.begin_event();
                p.event = Some(Audit {
                    owner: uid,
                    volume: v.0,
                    number: u.charged(),
                    target,
                    ..action(Reason::Warning, now)
                });
                self.queue_event(p)?;
                self.commit(now)?;
                return Ok(self.notice(uid));
            }
        }
        Ok(None)
    }
    pub fn acknowledge(&mut self, uid: u32, seq: u64, now: u64) -> Result<(), Error> {
        let notice = self
            .notice(uid)
            .filter(|n| n.seq == seq)
            .ok_or(Error::NotFound)?;
        let mut p = self.begin_event();
        p.ack = Some((uid, seq));
        if notice.reason.health() {
            return self.publish_health(p, now);
        }
        self.queue_event(p)?;
        self.commit(now)?;
        Ok(())
    }
    fn begin_event(&self) -> Pending {
        Pending {
            meta: 0,
            water: self.history.records.ledger.water,
            event: None,
            batch: Vec::new(),
            mark: None,
            ack: None,
            gc: None,
            silent: false,
        }
    }
    pub fn notice_detail(&self, uid: u32, seq: u64) -> &str {
        self.history
            .records
            .ledger
            .details
            .get(&(uid, seq))
            .and_then(|b| core::str::from_utf8(b).ok())
            .unwrap_or_default()
    }
    pub(crate) fn queue_clean(&mut self, notices: Vec<(Audit, Vec<u8>)>) -> Result<(), Error> {
        let mut p = self.begin_event();
        p.batch = notices;
        self.queue_event(p)
    }
    fn queue_event(&mut self, p: Pending) -> Result<(), Error> {
        self.reserve_event(p, false).map(|_| ())
    }
    /// Reserve for `p` and stage it; returns the allowance it drew on.
    fn reserve_event(&mut self, mut p: Pending, health: bool) -> Result<Purpose, Error> {
        self.writable()?;
        if self.history.pending.is_some() || self.uncommitted() {
            return Err(Error::Busy);
        }
        let r = &self.history.records;
        let mut writes = 1 + u64::from(p.ack.is_some()) + u64::from(p.mark.is_some());
        let mut count = r.ledger.notices.len();
        for a in p.event.iter_mut().chain(p.batch.iter_mut().map(|(a, _)| a)) {
            p.water.seq = p.water.seq.checked_add(1).ok_or(Error::TooBig)?;
            a.seq = p.water.seq;
            writes += 1;
            if a.reason.warns() && !p.silent {
                count += 1;
                if count > NOTICES {
                    return Err(Error::NoSpace);
                }
                writes += 1;
            }
        }
        // Collect only internal single-home sets. Request receipts and the
        // selected bucket survive this. Client-named sets retain their evidence.
        if !health && (r.sets.len() >= MAX_SNAPSHOTS / 2 || r.removals.len() >= MAX_SNAPSHOTS / 2) {
            for (&op, t) in &r.removals {
                if t.state
                    .finished
                    .is_some_and(|n| p.water.pressure == 0 || n < p.water.pressure)
                    && r.sets.get(&t.set).is_some_and(|s| s.0 == AUTO)
                    && !r.holds.values().any(|h| h.snapshot == t.point.guid)
                    && !self.history.catalogue.rows.values().any(|s| s.set == t.set)
                    && r.removals.values().filter(|x| x.set == t.set).count() == 1
                {
                    p.gc = Some((op, t.set));
                    writes += 2;
                    break;
                }
            }
        }
        p.meta = writes * PATH;
        // A health event draws on the normal allowance; an acknowledgement
        // alone only removes a notice, so a full pool can still take it. A
        // raised `dropped` count draws on it too; once that count saturates
        // (`u64::MAX`) it no longer rises, so a coalesced health event, which
        // adds no ring entry, then reserves from the freeing allowance.
        let purpose = if (health && (p.event.is_some() || !p.batch.is_empty()))
            || p.mark.is_some()
            || p.event.is_some_and(|a| a.reason == Reason::Warning)
            || p.event.is_some_and(|a| {
                matches!(
                    a.reason,
                    Reason::NoRoom | Reason::Damage | Reason::NoVictim | Reason::Shortened
                )
            })
            || p.water.dropped > r.ledger.water.dropped
        {
            Purpose::Normal
        } else {
            Purpose::Freeing
        };
        #[cfg(test)]
        RESERVED_AS.with(|c| c.set(Some(purpose)));
        self.store.space_mut().reserve_quiet(
            Need {
                meta: p.meta,
                data: 0,
                dup: 0,
            },
            purpose,
        )?;
        self.history.pending = Some(p);
        Ok(purpose)
    }
    fn settled_event<T>(&mut self, result: Result<T, Error>) -> Result<T, Error> {
        if let Some(p) = self.history.pending.take() {
            self.store.space_mut().cancel_management(p.meta);
            return Err(result.err().unwrap_or(Error::Invalid));
        }
        result
    }
    pub(crate) fn has_bucket(&self, id: u64) -> bool {
        self.history.records.ledger.last.contains_key(&id)
    }
    pub(crate) fn forget_bucket(&mut self, id: u64) -> Result<(), Error> {
        if self.history.records.ledger.last.remove(&id).is_some() {
            self.pool_tree
                .remove(&mut self.cache, &mut self.store, &item(TY_LAST, id, 0))?
                .ok_or(Error::Invalid)?;
        }
        Ok(())
    }
    pub(crate) fn publish_event(&mut self) -> Result<(), Error> {
        let Some(p) = self.history.pending.take() else {
            return Ok(());
        };
        let r = &mut self.history.records;
        let l = &mut r.ledger;
        let t = &mut self.pool_tree;
        let c = &mut self.cache;
        let d = &mut self.store;
        if let Some((op, set)) = p.gc {
            t.remove(c, d, &binding_key(TY_REMOVAL, op))?
                .ok_or(Error::Invalid)?;
            t.remove(c, d, &binding_key(TY_SET, set))?
                .ok_or(Error::Invalid)?;
            r.sets.remove(&set);
            r.removals.remove(&op);
        }
        if let Some((uid, seq)) = p.ack {
            t.remove(c, d, &item(TY_NOTICE, u64::from(uid), seq))?
                .ok_or(Error::Invalid)?;
            Arc::make_mut(&mut l.notices).remove(&(uid, seq));
            Arc::make_mut(&mut l.details).remove(&(uid, seq));
            Arc::make_mut(&mut l.files).remove(&(uid, seq));
        }
        let silent = p.silent;
        for (a, detail) in p.event.into_iter().map(|a| (a, Vec::new())).chain(p.batch) {
            let b = a.encode();
            t.insert(c, d, item(TY_EVENT, a.seq % KEEP, 0), &b)?;
            let ring = Arc::make_mut(&mut l.events);
            if a.seq > KEEP {
                ring.remove(&(a.seq - KEEP));
            }
            ring.insert(a.seq, a);
            if a.reason.warns() && !silent {
                let mut notice = b.to_vec();
                if a.reason.health() {
                    let file = NoticeFile::decode(&detail).map_err(|_| Error::Invalid)?;
                    notice.extend_from_slice(&detail);
                    Arc::make_mut(&mut l.files).insert((a.owner, a.seq), file);
                } else if !detail.is_empty() {
                    notice.extend_from_slice(&detail);
                    Arc::make_mut(&mut l.details).insert((a.owner, a.seq), detail);
                }
                t.insert(c, d, item(TY_NOTICE, u64::from(a.owner), a.seq), &notice)?;
                Arc::make_mut(&mut l.notices).insert((a.owner, a.seq), a);
            }
        }
        if let Some((id, hour)) = p.mark {
            t.insert(c, d, item(TY_LAST, id, 0), &hour.to_le_bytes())?;
            l.last.insert(id, hour);
        }
        t.insert(c, d, item(TY_CLOCK, 0, 0), &p.water.encode())?;
        l.water = p.water;
        self.ro_compat |= TIME_RO;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_revision_six_accepts_health_reasons() {
        for code in 16..=22 {
            let reason = Reason::decode(code).unwrap();
            let a = Audit {
                seq: 1,
                number: 1,
                owner: if reason.warns() { 7 } else { u32::MAX },
                ..action(reason, START)
            };
            let expect = if crate::format::STAGE6 {
                Ok(a)
            } else {
                Err(BAD)
            };
            assert_eq!(Audit::decode(&a.encode()), expect);
        }
        let options = crate::FormatOptions {
            pool_uuid: [1; 16],
            device_uuid: [2; 16],
            install_uuid: [0x49; 16],
            now_ns: START,
        };
        let disk = crate::sim::SimDisk::new(crate::MIN_POOL_BYTES);
        let mut p = Pool::format(disk, &options).unwrap();
        let expect = if crate::format::STAGE6 {
            Ok(HealthDisposition::Recorded)
        } else {
            Err(Error::Invalid)
        };
        assert_eq!(p.record_health(Reason::HealthAlert, None, START), expect);
    }
    #[test]
    fn tiers_follow_utc_including_calendar_month_clamps() {
        const D: u64 = 24 * HOUR;
        let monday = 1_704_067_200_000_000_000u64;
        let h = monday / HOUR;
        assert_eq!(bucket(h, Some(h - 1)) & 3, 3);
        assert_eq!(bucket(h + 1, Some(h)) & 3, 0);
        assert_eq!(bucket(h + 24, Some(h)) & 3, 1);
        assert_eq!(bucket(h + 168, Some(h + 140)) & 3, 3);
        for (start, tier, days) in [
            (0, 0, 1),
            (0, 1, 14),
            (0, 3, 60),
            (59, 2, 60),
            (30, 2, 60),
            (334, 2, 61),
            (-1, 2, 60),
            (-366, 2, 59),
        ] {
            let t = (monday as i64 + start * D as i64) as u64;
            assert!(!expired(t, tier, t + days * D - 1), "{start}");
            assert!(expired(t, tier, t + days * D), "{start}");
        }
    }
}

/// Fixed-width lines allow bounded offset reads. Refuse stale ranges after wrap.
pub const EVENT_BYTES: u64 = 256;
impl<D: Disk> Pool<D> {
    pub fn event_range(&self) -> (u64, u64) {
        let l = &self.history.records.ledger;
        (
            l.water.seq.saturating_sub(KEEP),
            l.events.len() as u64 * EVENT_BYTES,
        )
    }
    pub fn event_read(
        &self,
        first: u64,
        size: u64,
        off: u64,
        max: usize,
    ) -> Result<Vec<u8>, Error> {
        if off >= size || max == 0 {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        let count = (size - off).min(max as u64) as usize;
        let mut pos = first.checked_add(off / EVENT_BYTES).ok_or(Error::Invalid)?;
        let mut start = (off % EVENT_BYTES) as usize;
        for a in self.events_since(pos) {
            pos = pos.checked_add(1).ok_or(Error::TooBig)?;
            if a.seq != pos {
                return Err(Error::Busy);
            }
            let valid = a.utc >= START;
            let result = match a.reason {
                Reason::NoRoom | Reason::NoVictim | Reason::Damage => "deferred",
                Reason::FileDamaged
                | Reason::HealthAlert
                | Reason::RepeatedDamage
                | Reason::ReadOnly => "warning",
                Reason::FileRepaired | Reason::MetadataRepaired | Reason::ScrubVerified => {
                    "verified"
                }
                Reason::InvalidTime | Reason::Jump | Reason::Regressed => "paused",
                _ => "applied",
            };
            let text = alloc::format!(
                "seq={} utc={} valid={} actor={} volume={} item={} target={:032x} op={:?} result={}",
                a.seq,
                a.utc,
                valid,
                a.actor,
                a.volume,
                a.number,
                u128::from_be_bytes(a.target),
                a.reason,
                result
            );
            let mut line = [b' '; EVENT_BYTES as usize];
            if text.len() >= line.len() {
                return Err(Error::TooBig);
            }
            line.get_mut(..text.len())
                .ok_or(Error::Invalid)?
                .copy_from_slice(text.as_bytes());
            *line.last_mut().ok_or(Error::Invalid)? = b'\n';
            let suffix = line.get(start..).ok_or(Error::Invalid)?;
            out.extend_from_slice(
                suffix
                    .get(..(count - out.len()).min(suffix.len()))
                    .ok_or(Error::Invalid)?,
            );
            if out.len() == count {
                return Ok(out);
            }
            start = 0;
        }
        Err(Error::Busy)
    }
}
/// Clock samples are injected by the service. Losing this volatile state
/// can only extend a forward-jump quarantine.
#[derive(Default)]
pub struct Cadence {
    stable: Option<(u64, u64)>,
}
impl Cadence {
    fn stable_hour(&mut self, utc: u64, mono: u64) -> bool {
        if let Some((wall, boot)) = self.stable
            && mono >= boot
            && utc >= wall
            && (mono - boot).abs_diff(utc - wall) <= 2_000_000_000
        {
            return mono - boot >= HOUR;
        }
        self.stable = Some((utc, mono));
        false
    }
}
/// UTC. The Unix epoch was Thursday. Weeks start on Monday.
fn bucket(h: u64, prev: Option<u64>) -> u64 {
    let first_day = prev.is_none_or(|p| p / 24 != h / 24);
    let first_week = prev.is_none_or(|p| (p / 24 + 3) / 7 != (h / 24 + 3) / 7);
    (h << 2) | u64::from(first_day) | (u64::from(first_week) << 1)
}
fn days(y: u64, m: u64) -> u64 {
    match m {
        2 if y.is_multiple_of(4) && (!y.is_multiple_of(100) || y.is_multiple_of(400)) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}
fn two_month_days(utc: u64) -> u64 {
    let mut day = utc / HOUR / 24;
    let mut y = 1970;
    loop {
        let n = 337 + days(y, 2);
        if day < n {
            break;
        }
        day -= n;
        y += 1;
    }
    let mut m = 1;
    while day >= days(y, m) {
        day -= days(y, m);
        m += 1;
    }
    let next = days(y + u64::from(m == 12), m % 12 + 1);
    let last = days(y + u64::from(m >= 11), (m + 1) % 12 + 1);
    days(y, m) + next - (day + 1).saturating_sub(last)
}
fn expired(at: u64, tier: u64, now: u64) -> bool {
    let duration = if tier & 2 != 0 {
        two_month_days(at)
    } else if tier & 1 != 0 {
        14
    } else {
        1
    };
    now.saturating_sub(at) >= duration * 24 * HOUR
}
fn action(reason: Reason, now: u64) -> Audit {
    Audit {
        seq: 0,
        utc: now,
        actor: u32::MAX,
        owner: u32::MAX,
        reason,
        volume: 0,
        number: 0,
        target: [0; 16],
    }
}
impl<D: Disk> Pool<D> {
    fn clock_change(
        &mut self,
        now: u64,
        mode: u64,
        reason: Reason,
    ) -> Result<Option<Reason>, Error> {
        let mut p = self.begin_event();
        if p.water.mode & 3 == mode {
            return Ok(None);
        }
        p.water.mode = if mode == 0 {
            0
        } else if mode == 3 {
            7
        } else {
            (p.water.mode & 4) | mode
        };
        if mode == 0 || mode == 3 {
            p.water.high = p.water.high.max(now);
        }
        p.event = Some(action(reason, now));
        self.queue_event(p)?;
        self.commit(now)?;
        Ok(Some(reason))
    }
    /// One home or decision per turn. Call again after yielding to clients.
    pub fn schedule(
        &mut self,
        cadence: &mut Cadence,
        sample: Option<u64>,
        mono: u64,
        mut random: impl FnMut() -> Result<Guid, Error>,
    ) -> Result<Option<Reason>, Error> {
        self.writable()?;
        if self.uncommitted() {
            return Err(Error::Busy);
        }
        let w = self.history.records.ledger.water;
        let Some(now) = sample.filter(|&t| t >= START) else {
            cadence.stable = None;
            return self.clock_change(0, 1, Reason::InvalidTime);
        };
        if now < w.high
            || ((w.mode & 3 == 1 || w.mode & 3 == 2) && w.high != 0 && now / HOUR == w.high / HOUR)
        {
            cadence.stable = None;
            return self.clock_change(now, 2, Reason::Regressed);
        }
        let jump = w.high != 0 && now - w.high > 24 * HOUR;
        if (jump || w.mode & 4 != 0) && w.mode & 3 != 3 {
            cadence.stable = Some((now, mono));
            return self.clock_change(now, 3, Reason::Jump);
        }
        if w.mode & 3 == 3 {
            if cadence.stable_hour(now, mono) {
                return self.clock_change(now, 0, Reason::Resumed);
            }
        } else if w.mode != 0 {
            return self.clock_change(now, 0, Reason::Resumed);
        } else {
            cadence.stable = None;
        }
        if w.pressure != 0 {
            self.pressure_clear(now)?;
        }
        let hour = now / HOUR;
        let home = self.vols.live.iter().find_map(|(&id, v)| {
            let prev = self.history.records.ledger.last.get(&id).copied();
            (v.kind == VolumeKind::File
                && v.name.starts_with("home/")
                && v.room.flags == 0
                && prev.is_none_or(|h| h < hour)
                && !self.changing_membership(VolId(id)))
            .then_some((VolId(id), bucket(hour, prev)))
        });
        if let Some((v, tier)) = home {
            let guid = random()?;
            let set = random()?;
            let mut p = self.begin_event();
            p.water.high = now;
            p.mark = Some((v.0, hour));
            p.event = Some(Audit {
                volume: v.0,
                number: self.vol(v)?.snapshot_number()?,
                target: guid,
                ..action(Reason::Created, now)
            });
            self.queue_event(p)?;
            let r = self.create_snapshot_set(
                SnapshotRequest {
                    principal: AUTO,
                    members: &[v],
                    set,
                    utc_ns: Some(now),
                    kind: Kind::Automatic,
                    bucket: tier,
                    label: b"",
                },
                now,
                || Ok(guid),
            );
            self.settled_event(r)?;
            return Ok(Some(Reason::Created));
        }
        if w.mode == 0
            && !self.has_background_work()
            && w.pressure == 0
            && let Some(id) = self.oldest_auto(Some(now))
        {
            self.retire_auto(id, Reason::Expired, now, random()?)?;
            return Ok(Some(Reason::Expired));
        }
        Ok(None)
    }
    fn oldest_auto(&self, expiry: Option<u64>) -> Option<SnapshotId> {
        self.history
            .catalogue
            .rows
            .iter()
            .filter_map(|(&row, s)| {
                let at = s.utc_ns?;
                if s.kind != Kind::Automatic
                    || s.drain.is_some()
                    || s.holds != 0
                    || self
                        .history
                        .pins
                        .get(&row)
                        .is_some_and(|p| Arc::strong_count(p) > 1)
                    || self.changing_membership(VolId(row.0))
                    || !self
                        .vols
                        .live
                        .get(&row.0)
                        .is_some_and(|v| v.room.flags == 0 && v.name.starts_with("home/"))
                    || expiry.is_some_and(|now| !expired(at, s.bucket, now))
                {
                    return None;
                }
                Some(((at, s.cut, row), id(row, s)))
            })
            .min_by_key(|x| x.0)
            .map(|x| x.1)
    }
    fn retire_auto(
        &mut self,
        id: SnapshotId,
        reason: Reason,
        now: u64,
        op: Guid,
    ) -> Result<(), Error> {
        let owner = self.stat(id.volume, crate::ROOT_OBJ)?.uid;
        let mut p = self.begin_event();
        if reason == Reason::Pressure {
            p.water.pressure = self.next_commit()?;
        }
        p.event = Some(Audit {
            owner,
            target: id.guid,
            volume: id.volume.0,
            number: id.number,
            ..action(reason, now)
        });
        self.queue_event(p)?;
        let result = self.remove_snapshot(id, AUTO, op, now);
        self.settled_event(result)?;
        Ok(())
    }
    /// Call only after a real allocation refusal, one commit and a failed
    /// retry. A persistent barrier survives restart and delayed list transfer.
    pub fn trim_one(&mut self, now: u64, op: Guid) -> Result<bool, Error> {
        self.writable()?;
        if self.uncommitted()
            || self.has_background_work()
            || self.ring.blind()
            || !self.store.space().held().is_empty()
        {
            return Ok(false);
        }
        let pressure = self.store.space().pressure();
        if pressure.data || pressure.meta {
            return Ok(false);
        }
        if !self.pressure_clear(now)? {
            return Ok(false);
        }
        let Some(point) = self.oldest_auto(None) else {
            if self
                .history
                .catalogue
                .rows
                .values()
                .any(|s| s.kind == Kind::Automatic)
            {
                self.diagnostic(Reason::NoVictim, now)?;
            }
            return Ok(false);
        };
        self.retire_auto(point, Reason::Pressure, now, op)?;
        Ok(true)
    }
    fn pressure_clear(&mut self, now: u64) -> Result<bool, Error> {
        let mut p = self.begin_event();
        if p.water.pressure == 0 {
            return Ok(true);
        }
        let barrier = self
            .history
            .records
            .removals
            .values()
            .filter_map(|t| t.state.finished)
            .max()
            .unwrap_or_default()
            .max(p.water.pressure);
        if self.has_background_work()
            || self.ring.blind()
            || self.kept_roots().first().is_none_or(|r| r.commit < barrier)
        {
            return Ok(false);
        }
        p.water.pressure = 0;
        self.queue_event(p)?;
        self.commit(now)?;
        Ok(true)
    }
    /// Consume service diagnostics before the next calendar decision.
    pub fn record_pending_diagnostics(&mut self, now: u64) -> Result<(), Error> {
        self.writable()?;
        if self.dirty() {
            return Err(Error::Busy);
        }
        let mut damage = false;
        let mut shortened = false;
        let events = self.take_events();
        for e in &events {
            if matches!(e, crate::Event::KeepShortened { .. }) {
                shortened = true;
            } else {
                damage = true;
            }
        }
        if damage && let Err(error) = self.diagnostic(Reason::Damage, now) {
            // A refused reservation cannot consume the only notification
            // for a blocked wipe. Keep it until the next idle tick.
            let space = self.store.space();
            let before = self.events.len();
            self.events.extend(events.into_iter().filter(
                |e| matches!(e, crate::Event::WipeFailed { addr } if space.blocked_wipe_warned(*addr)),
            ));
            // Normal reservations can remain unavailable while clock
            // changes and expiry still have room in the freeing margin.
            // A failed commit always stops the writer.
            if self.events.len() > before
                && error == Error::NoSpace
                && !self.is_failed()
                && !self.dirty()
            {
                return Ok(());
            }
            return Err(error);
        }
        if shortened {
            self.diagnostic(Reason::Shortened, now)?;
        }
        Ok(())
    }

    pub fn diagnostic(&mut self, reason: Reason, now: u64) -> Result<(), Error> {
        if !matches!(
            reason,
            Reason::Damage | Reason::NoVictim | Reason::NoRoom | Reason::Shortened
        ) {
            return Err(Error::Invalid);
        }
        let mut p = self.begin_event();
        if self
            .history
            .records
            .ledger
            .events
            .last_key_value()
            .is_some_and(|(_, a)| a.reason == reason && a.utc / HOUR == now / HOUR)
        {
            p.water.dropped = p.water.dropped.saturating_add(1);
        } else {
            p.event = Some(action(reason, now));
        }
        self.queue_event(p)?;
        self.commit(now)?;
        Ok(())
    }
    /// The updater supplies no arbitrary members.
    pub fn before_update(
        &mut self,
        principal: u64,
        set: Guid,
        utc_ns: Option<u64>,
        random: impl FnMut() -> Result<Guid, Error>,
    ) -> Result<SavedSet, Error> {
        let mut v = Vec::new();
        for name in ["sys", "usr", "applications", "etc"] {
            v.push(self.volume(name)?.ok_or(Error::NotFound)?);
        }
        self.create_snapshot_set(
            SnapshotRequest {
                principal,
                members: &v,
                set,
                kind: Kind::Protected,
                label: b"",
                bucket: 0,
                utc_ns,
            },
            utc_ns.unwrap_or_default(),
            random,
        )
    }
}

#[cfg(test)]
std::thread_local! {
    /// Tests only: the allowance the last ledger publication reserved from.
    pub(crate) static RESERVED_AS: core::cell::Cell<Option<Purpose>> =
        const { core::cell::Cell::new(None) };
}
