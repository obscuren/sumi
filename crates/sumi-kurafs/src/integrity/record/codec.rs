//! The durable row of format item 38 and the checks every row passes.
//! The stage 6 format spec documents the layout ("Revision 6 integrity
//! evidence"); keep the two in step.
//!
//! (volume number, 38, object) under POLICY_RO. Header bytes 0..4 hold
//! version, flags, span count and unit count. Owner is u32 at 4..8, UUID
//! at 8..24, then object, data generation, length, revision and UTC
//! (zero unless verified at a valid time). Flag 16 marks a completion
//! under an invalid clock. Each covered span is [start, end). Each
//! 64-byte unit holds a full pointer identity and per-copy masks.
//! Integers other than owner and one-byte tags are little-endian u64.
//! A stored row holds only unresolved evidence ([`IntegrityRecord::durable`]).
use super::{
    FIRST, IntegrityRecord, Issue, Repair, Replicas, SPANS, Span, State, UNITS, Unit, Verified,
};
use crate::{
    DamageKind, Error, FileRange, ObjId,
    format::{BlockPtr, CSUM_BLAKE3, KIND_DATA, Key, rd64},
};
use alloc::vec::Vec;

pub(crate) const TY_INTEGRITY: u8 = 38;
const HEADER: usize = 64;
const BAD: DamageKind = DamageKind::Decode;
const _: () = assert!(HEADER + SPANS * 16 + UNITS * 64 <= crate::format::VALUE_MAX);

impl IntegrityRecord {
    pub(super) fn valid(&self) -> bool {
        let n = self.file.length;
        let absent = self.verified == Verified::Absent;
        if self.covered.len() > SPANS
            || self.units.len() > UNITS
            || self.incomplete && (self.all_copies || !self.covered.is_empty() || !absent)
            // Summaries of lost findings outlive the units resolved since.
            || (self.lost_damage || self.lost_degraded) && !self.incomplete
            || matches!(self.verified, Verified::At(t) if !(FIRST..u64::MAX).contains(&t))
            || self.revision == 0
                && (self.all_copies
                    || self.incomplete
                    || !self.covered.is_empty()
                    || !self.units.is_empty())
        {
            return false;
        }
        let mut last = None;
        for s in &self.covered {
            if s.start >= s.end || s.end > n || last.is_some_and(|end| s.start <= end) {
                return false;
            }
            last = Some(s.end);
        }
        let mut end = 0;
        let mut damaged = 0;
        for u in &self.units {
            if !u.valid(n) || u.offset < end || self.all_copies && u.bad != 0 {
                return false;
            }
            end = u.span(n).end;
            if u.damaged {
                if self
                    .covered
                    .iter()
                    .any(|s| s.start < end && s.end > u.offset)
                {
                    return false;
                }
                damaged += end - u.offset;
            } else if u.repaired != 0
                && !self.incomplete
                && !self
                    .covered
                    .iter()
                    .any(|s| s.start <= u.offset && s.end >= end)
            {
                return false;
            }
        }
        // A prior complete timestamp survives a newly damaged unit, but
        // never a loss of coverage elsewhere in the file.
        let verified = self.verified_bytes();
        (!self.all_copies || verified == n)
            && (absent || self.all_copies || n > 0 && verified + damaged == n)
            && self.wire_consistent()
    }

    /// The consistency rules of `sumi_proto::kura::integrity::Page`,
    /// restated over engine evidence. The engine never produces a row the
    /// wire would refuse.
    pub(crate) fn wire_consistent(&self) -> bool {
        let size = self.file.length;
        let bytes = self.verified_bytes();
        let absent = self.verified == Verified::Absent;
        let state = self.state();
        let repair = self.repair();
        let replicas = self.replicas();
        let coverage = match state {
            State::Unknown | State::NeverVerified => bytes == 0 && absent,
            State::PartiallyVerified => bytes > 0 && bytes < size,
            State::Verified => bytes == size && repair != Repair::Verified && !absent,
            State::RepairedAndVerified => bytes == size && repair == Repair::Verified && !absent,
            State::Damaged => bytes < size,
        };
        if !coverage
            || matches!(self.verified, Verified::At(0 | u64::MAX))
            || self.incomplete && !matches!(state, State::Unknown | State::Damaged)
            || replicas == Replicas::Healthy && state == State::Damaged
            || replicas == Replicas::Unavailable
                && matches!(state, State::Verified | State::RepairedAndVerified)
        {
            return false;
        }
        let mut damaged = 0u64;
        self.details().all(|d| {
            if d.issue == Issue::Damaged {
                damaged += d.length;
            }
            d.length > 0
                && d.offset.checked_add(d.length).is_some_and(|e| e <= size)
                && match d.issue {
                    Issue::Damaged => state == State::Damaged && damaged <= size - bytes,
                    Issue::Degraded => replicas == Replicas::Degraded,
                    Issue::Repaired => repair != Repair::None,
                }
        })
    }

    /// The part of this row that outlives the mount: unresolved findings,
    /// summaries of lost findings and the incomplete marker. Coverage,
    /// completion time, repaired copies and resolved units stay local to
    /// the mount, so a restart never replays positive evidence. None when
    /// nothing is unresolved.
    pub(crate) fn durable(&self) -> Option<Self> {
        if !self.unresolved() {
            return None;
        }
        let mut row = self.clone();
        row.covered.clear();
        row.all_copies = false;
        row.verified = Verified::Absent;
        row.units.retain_mut(|u| {
            u.repaired = 0;
            u.bad != 0
        });
        Some(row)
    }

    /// Only the durable projection of a row is ever stored.
    pub(crate) fn is_durable(&self) -> bool {
        self.durable().as_ref() == Some(self)
    }

    /// Every pointer the row names was born at or before `commit`.
    pub(crate) fn valid_at(&self, commit: u64) -> bool {
        self.units.iter().all(|u| u.ptr.birth <= commit)
    }

    /// The same observations, whatever the revision. A read that only
    /// moves the revision never needs a new durable row.
    pub(crate) fn same_evidence(&self, other: &Self) -> bool {
        Self {
            revision: other.revision,
            ..self.clone()
        } == *other
    }

    pub(crate) fn encode(&self) -> Result<Vec<u8>, Error> {
        if !self.valid() {
            return Err(Error::Invalid);
        }
        let mut b = Vec::with_capacity(HEADER + 16 * self.covered.len() + 64 * self.units.len());
        let flags = u8::from(self.all_copies)
            | u8::from(self.incomplete) << 1
            | u8::from(self.lost_damage) << 2
            | u8::from(self.lost_degraded) << 3
            | u8::from(self.verified == Verified::ClockInvalid) << 4;
        let f = self.file;
        b.extend_from_slice(&[1, flags, self.covered.len() as u8, self.units.len() as u8]);
        b.extend_from_slice(&f.owner.to_le_bytes());
        b.extend_from_slice(&f.volume);
        let utc = match self.verified {
            Verified::At(t) => t,
            Verified::Absent | Verified::ClockInvalid => 0,
        };
        for x in [f.object.0, f.data_generation, f.length, self.revision, utc] {
            b.extend_from_slice(&x.to_le_bytes());
        }
        for s in &self.covered {
            b.extend_from_slice(&s.start.to_le_bytes());
            b.extend_from_slice(&s.end.to_le_bytes());
        }
        for u in &self.units {
            b.extend_from_slice(&u.offset.to_le_bytes());
            b.extend_from_slice(&u.ptr.addr.to_le_bytes());
            b.extend_from_slice(&u.ptr.birth.to_le_bytes());
            b.extend_from_slice(&u.ptr.checksum);
            b.extend_from_slice(&[
                u.ptr.blocks as u8,
                u.bad,
                u.failed,
                u.repaired,
                u8::from(u.damaged),
                0,
                0,
                0,
            ]);
        }
        Ok(b)
    }

    /// The caller checks the volume number against its UUID and matches
    /// the current file generation before using any positive evidence.
    pub(crate) fn decode(key: Key, raw: &[u8]) -> Result<Self, DamageKind> {
        let (b, rest) = raw.split_first_chunk::<HEADER>().ok_or(BAD)?;
        let flags = b[1];
        let spans = usize::from(b[2]);
        let units = usize::from(b[3]);
        if key.obj == 0
            || crate::volume::tree_id(key.obj).is_err()
            || key.ty != TY_INTEGRITY
            || key.off != rd64(b, 24)
            || b[0] != 1
            || flags & !31 != 0
            || spans > SPANS
            || units > UNITS
            || rest.len() != 16 * spans + 64 * units
        {
            return Err(BAD);
        }
        let mut row = Self::new(FileRange {
            owner: u32::from_le_bytes(b[4..8].try_into().map_err(|_| BAD)?),
            volume: b[8..24].try_into().map_err(|_| BAD)?,
            object: ObjId(key.off),
            data_generation: rd64(b, 32),
            length: rd64(b, 40),
            offset: 0,
            snapshot: None,
        })
        .map_err(|_| BAD)?;
        row.revision = rd64(b, 48);
        let stamp = rd64(b, 56);
        row.verified = match (stamp, flags & 16 != 0) {
            (0, false) => Verified::Absent,
            (0, true) => Verified::ClockInvalid,
            (t, false) => Verified::At(t),
            (_, true) => return Err(BAD),
        };
        row.all_copies = flags & 1 != 0;
        row.incomplete = flags & 2 != 0;
        row.lost_damage = flags & 4 != 0;
        row.lost_degraded = flags & 8 != 0;
        let (ranges, details) = rest.split_at_checked(16 * spans).ok_or(BAD)?;
        for s in ranges.as_chunks::<16>().0 {
            row.covered.push(Span {
                start: rd64(s, 0),
                end: rd64(s, 8),
            });
        }
        for u in details.as_chunks::<64>().0 {
            if u[60] > 1 || u[61..] != [0; 3] {
                return Err(BAD);
            }
            row.units.push(Unit {
                offset: rd64(u, 0),
                ptr: BlockPtr {
                    addr: rd64(u, 8),
                    birth: rd64(u, 16),
                    checksum: u[24..56].try_into().map_err(|_| BAD)?,
                    blocks: u16::from(u[56]),
                    kind: KIND_DATA,
                    level: 0,
                    csum_alg: CSUM_BLAKE3,
                },
                bad: u[57],
                failed: u[58],
                repaired: u[59],
                damaged: u[60] != 0,
            });
        }
        row.valid().then_some(row).ok_or(BAD)
    }
}
