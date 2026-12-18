//! Revision 6 singleton pool item (0, 37, 0), under POLICY_RO.
//! A cut names historical evidence only. A resumed pass always starts
//! at zero and must verify the live cut and its retained roots anew.
//!
//! The 184-byte value starts with version 2, phase and six zero bytes.
//! Pool, device and operation UUIDs occupy 8..24, 24..40 and 40..56.
//! The start commit, attempt time and success time follow at 56, 64
//! and 72. At 80 and 120 each cut holds a commit and 32-byte digest.
//! Verified block and finding counts occupy 160..168 and 168..176.
//! The device ledger generation the successful pass confirmed follows
//! at 176, zero without a success. All integers after the UUIDs are
//! little-endian u64.

use crate::{
    BLOCK, DamageKind, Error, Guid,
    format::{Key, rd64},
};

pub(crate) const TY_SCRUB: u8 = 37;
const SIZE: usize = 184;
pub(super) const FIRST: u64 = crate::snapshot::timing::START; // 2000-01-01 UTC
const BAD: DamageKind = DamageKind::Decode;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Phase {
    Active = 1,
    Paused = 2,
    Cancelled = 3,
    Failed = 4,
    Unresolved = 5,
    Clean = 6,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScrubCut {
    pub commit: u64,
    /// Bind the selected roots and all retained roots and maps.
    pub digest: [u8; 32],
}

impl ScrubCut {
    fn valid(&self) -> bool {
        self.commit != 0 && self.digest != [0; 32]
    }

    fn decode(b: &[u8; 40]) -> Result<Option<Self>, DamageKind> {
        if *b == [0; 40] {
            return Ok(None);
        }
        Ok(Some(Self {
            commit: rd64(b, 0),
            digest: b[8..].try_into().map_err(|_| BAD)?,
        }))
    }
}

/// A run starts with a durable Active record. The attempted cut is
/// selected afterwards. Only a completed pass carries verified counts.
/// A failed or interrupted run keeps any earlier success separately.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScrubRecord {
    pub pool: Guid,
    pub device: Guid,
    pub operation: Guid,
    pub phase: Phase,
    pub started: u64,
    /// Wall time at the end of this run, if known. Store None for an
    /// invalid or regressed clock. Time alone never implies coverage.
    pub attempt_ns: Option<u64>,
    pub success_ns: Option<u64>,
    pub attempted: Option<ScrubCut>,
    pub successful: Option<ScrubCut>,
    pub blocks_verified: u64,
    pub findings: u64,
    /// Device ledger generation confirmed by the pass that produced
    /// `successful`. A later generation names exclusions no full pass
    /// has seen. Zero without a success.
    pub ledger: u64,
}

impl ScrubRecord {
    pub(crate) const KEY: Key = Key {
        obj: 0,
        ty: TY_SCRUB,
        off: 0,
    };

    fn valid_at(&self, commit: u64) -> bool {
        use Phase::*;
        if self.pool == [0; 16]
            || self.device == [0; 16]
            || self.operation == [0; 16]
            || self.started == 0
            || self.started > commit
            || (self.phase != Active && self.started == commit)
            || self.blocks_verified > u64::MAX / BLOCK as u64
        {
            return false;
        }
        let invalid = |t| !(FIRST..u64::MAX).contains(&t);
        if self.attempt_ns.is_some_and(invalid)
            || self.success_ns.is_some_and(invalid)
            || (self.success_ns.is_some() && self.successful.is_none())
            || (self.ledger != 0 && self.successful.is_none())
            || matches!((self.success_ns, self.attempt_ns), (Some(s), Some(a)) if s > a)
            || (matches!(self.phase, Active | Paused) && self.attempt_ns.is_some())
        {
            return false;
        }
        // A run's first eligible cut includes its own start record. Its
        // result must appear in a later commit than the covered cut.
        if self
            .attempted
            .is_some_and(|c| !c.valid() || c.commit < self.started || c.commit >= commit)
            || self
                .successful
                .is_some_and(|c| !c.valid() || (self.phase != Clean && c.commit >= self.started))
        {
            return false;
        }
        match self.phase {
            Clean => {
                self.attempted.is_some()
                    && self.attempted == self.successful
                    && self.attempt_ns == self.success_ns
                    && self.blocks_verified != 0
                    && self.findings == 0
            }
            Unresolved => self.attempted.is_some() && self.findings != 0,
            Active | Paused | Cancelled | Failed => {
                self.attempted.is_none() && self.blocks_verified == 0 && self.findings == 0
            }
        }
    }

    /// A zero timestamp or entirely zero cut denotes absent evidence.
    pub(crate) fn encode(&self) -> Result<[u8; SIZE], Error> {
        if !self.valid_at(u64::MAX) {
            return Err(Error::Invalid);
        }
        let mut b = [0; SIZE];
        b[0] = 2;
        b[1] = self.phase as u8;
        b[8..24].copy_from_slice(&self.pool);
        b[24..40].copy_from_slice(&self.device);
        b[40..56].copy_from_slice(&self.operation);
        b[56..64].copy_from_slice(&self.started.to_le_bytes());
        b[64..72].copy_from_slice(&self.attempt_ns.unwrap_or(0).to_le_bytes());
        b[72..80].copy_from_slice(&self.success_ns.unwrap_or(0).to_le_bytes());
        if let Some(cut) = self.attempted {
            b[80..88].copy_from_slice(&cut.commit.to_le_bytes());
            b[88..120].copy_from_slice(&cut.digest);
        }
        if let Some(cut) = self.successful {
            b[120..128].copy_from_slice(&cut.commit.to_le_bytes());
            b[128..160].copy_from_slice(&cut.digest);
        }
        b[160..168].copy_from_slice(&self.blocks_verified.to_le_bytes());
        b[168..176].copy_from_slice(&self.findings.to_le_bytes());
        b[176..184].copy_from_slice(&self.ledger.to_le_bytes());
        Ok(b)
    }

    pub(crate) fn decode(key: Key, raw: &[u8], commit: u64) -> Result<Self, DamageKind> {
        let b: &[u8; SIZE] = raw.try_into().map_err(|_| BAD)?;
        if key != Self::KEY || b[0] != 2 || b[2..8] != [0; 6] {
            return Err(BAD);
        }
        let phase = match b[1] {
            1 => Phase::Active,
            2 => Phase::Paused,
            3 => Phase::Cancelled,
            4 => Phase::Failed,
            5 => Phase::Unresolved,
            6 => Phase::Clean,
            _ => return Err(BAD),
        };
        let stamp = |n| (n != 0).then_some(n);
        let record = Self {
            pool: b[8..24].try_into().map_err(|_| BAD)?,
            device: b[24..40].try_into().map_err(|_| BAD)?,
            operation: b[40..56].try_into().map_err(|_| BAD)?,
            phase,
            started: rd64(b, 56),
            attempt_ns: stamp(rd64(b, 64)),
            success_ns: stamp(rd64(b, 72)),
            attempted: ScrubCut::decode(b[80..120].try_into().map_err(|_| BAD)?)?,
            successful: ScrubCut::decode(b[120..160].try_into().map_err(|_| BAD)?)?,
            blocks_verified: rd64(b, 160),
            findings: rd64(b, 168),
            ledger: rd64(b, 176),
        };
        record.valid_at(commit).then_some(record).ok_or(BAD)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const KEY: Key = Key {
        obj: 0,
        ty: 37,
        off: 0,
    };
    const OLD: ScrubCut = ScrubCut {
        commit: 4,
        digest: [4; 32],
    };
    const CUT: ScrubCut = ScrubCut {
        commit: 8,
        digest: [5; 32],
    };
    const START: ScrubRecord = ScrubRecord {
        pool: [1; 16],
        device: [2; 16],
        operation: [3; 16],
        phase: Phase::Active,
        started: 7,
        attempt_ns: None,
        success_ns: None,
        attempted: None,
        successful: None,
        blocks_verified: 0,
        findings: 0,
        ledger: 0,
    };
    const CLEAN: ScrubRecord = ScrubRecord {
        phase: Phase::Clean,
        attempted: Some(CUT),
        successful: Some(CUT),
        blocks_verified: 0x0102,
        ledger: 3,
        ..START
    };
    const UNRESOLVED: ScrubRecord = ScrubRecord {
        phase: Phase::Unresolved,
        attempt_ns: Some(FIRST + 1),
        success_ns: Some(FIRST),
        successful: Some(OLD),
        findings: 0x0304,
        ..CLEAN
    };

    #[test]
    fn golden_run_keeps_prior_success_separate_from_unresolved_findings() {
        let mut b = [0; SIZE];
        b[0] = 2;
        b[1] = 5;
        b[8..24].fill(1);
        b[24..40].fill(2);
        b[40..56].fill(3);
        b[56] = 7;
        b[64..72].copy_from_slice(&[1, 0, 0x43, 0x52, 0xcf, 0x4c, 0x23, 0x0d]);
        b[72..80].copy_from_slice(&[0, 0, 0x43, 0x52, 0xcf, 0x4c, 0x23, 0x0d]);
        b[80] = 8;
        b[88..120].fill(5);
        b[120] = 4;
        b[128..160].fill(4);
        b[160..162].copy_from_slice(&[2, 1]);
        b[168..170].copy_from_slice(&[4, 3]);
        b[176] = 3;
        assert_eq!(ScrubRecord::KEY, KEY);
        assert_eq!(UNRESOLVED.encode(), Ok(b));
        assert_eq!(ScrubRecord::decode(KEY, &b, 9), Ok(UNRESOLVED));
        assert_eq!(ScrubRecord::decode(KEY, &b, 8), Err(BAD));
        assert_eq!(ScrubRecord::decode(KEY, &b, 100), Ok(UNRESOLVED));
    }

    #[test]
    fn noncanonical_keys_lengths_padding_and_missing_identities_are_refused() {
        let raw = UNRESOLVED.encode().unwrap();
        for key in [
            Key { obj: 1, ..KEY },
            Key { ty: 36, ..KEY },
            Key { off: 1, ..KEY },
        ] {
            assert_eq!(ScrubRecord::decode(key, &raw, 9), Err(BAD));
        }
        let mut long = [0; SIZE + 1];
        long[..SIZE].copy_from_slice(&raw);
        for n in (0..SIZE).chain([SIZE + 1]) {
            assert_eq!(ScrubRecord::decode(KEY, &long[..n], 9), Err(BAD));
        }
        for (i, v) in [(0, 0), (0, 1), (0, 3), (1, 0), (1, 7), (2, 1), (7, 1)] {
            let mut b = raw;
            b[i] = v;
            assert_eq!(ScrubRecord::decode(KEY, &b, 9), Err(BAD));
        }
        for range in [
            8..24,
            24..40,
            40..56,
            56..64,
            80..88,
            88..120,
            120..128,
            128..160,
            168..176,
        ] {
            let mut b = raw;
            b[range].fill(0);
            assert_eq!(ScrubRecord::decode(KEY, &b, 9), Err(BAD));
        }
    }

    #[test]
    fn incomplete_runs_retain_only_previous_success_even_without_a_clock() {
        let b = START.encode().unwrap();
        assert_eq!(ScrubRecord::decode(KEY, &b, 7), Ok(START));
        assert_eq!(ScrubRecord::decode(KEY, &b, 6), Err(BAD));
        for phase in [
            Phase::Active,
            Phase::Paused,
            Phase::Cancelled,
            Phase::Failed,
        ] {
            let r = ScrubRecord {
                phase,
                successful: Some(OLD),
                success_ns: Some(FIRST),
                ..START
            };
            let b = r.encode().unwrap();
            assert_eq!(ScrubRecord::decode(KEY, &b, 9), Ok(r));
            if phase != Phase::Active {
                assert_eq!(ScrubRecord::decode(KEY, &b, 7), Err(BAD));
            }
            for bad in [
                ScrubRecord {
                    blocks_verified: 1,
                    ..r
                },
                ScrubRecord { findings: 1, ..r },
                ScrubRecord {
                    attempted: Some(CUT),
                    ..r
                },
                ScrubRecord {
                    successful: Some(CUT),
                    ..r
                },
            ] {
                assert_eq!(bad.encode(), Err(Error::Invalid));
            }
        }
        for ns in [Some(FIRST), None] {
            let clean = ScrubRecord {
                success_ns: ns,
                attempt_ns: ns,
                ..CLEAN
            };
            assert_eq!(
                ScrubRecord::decode(KEY, &clean.encode().unwrap(), 9),
                Ok(clean)
            );
        }
    }

    #[test]
    fn invalid_timestamps_and_conflicting_evidence_cannot_certify_a_pass() {
        let raw = CLEAN.encode().unwrap();
        for (offset, value) in [
            (56, 9u64),
            (64, FIRST),
            (72, FIRST),
            (80, 6),
            (120, 7),
            (128, 1),
            (160, 0),
            (160, u64::MAX),
            (168, 1),
        ] {
            let mut b = raw;
            b[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
            assert_eq!(ScrubRecord::decode(KEY, &b, 9), Err(BAD));
        }
        for ns in [0, FIRST - 1, u64::MAX] {
            let bad = ScrubRecord {
                attempt_ns: Some(ns),
                success_ns: Some(ns),
                ..CLEAN
            };
            assert_eq!(bad.encode(), Err(Error::Invalid));
            if ns != 0 {
                let mut b = raw;
                b[64..72].copy_from_slice(&ns.to_le_bytes());
                b[72..80].copy_from_slice(&ns.to_le_bytes());
                assert_eq!(ScrubRecord::decode(KEY, &b, 9), Err(BAD));
            }
        }
        for bad in [
            ScrubRecord {
                phase: Phase::Clean,
                ..START
            },
            ScrubRecord {
                attempted: None,
                ..UNRESOLVED
            },
            ScrubRecord {
                successful: None,
                ..UNRESOLVED
            },
            ScrubRecord {
                success_ns: Some(FIRST + 2),
                ..UNRESOLVED
            },
            ScrubRecord {
                phase: Phase::Paused,
                started: u64::MAX,
                ..START
            },
            ScrubRecord {
                attempt_ns: Some(FIRST),
                ..START
            },
            ScrubRecord { ledger: 1, ..START },
        ] {
            assert_eq!(bad.encode(), Err(Error::Invalid));
        }
    }
}
