//! The installation record (stage 6L-1): who this installation is, which
//! sealed system boots by default, the one-shot trial selector and the
//! provisioning boundary. It lives outside every rewindable tree, so a
//! rewind can neither revive a consumed trial nor forget provisioning.
//! Since 6M-3 it also says whether the installation was explicitly made
//! fresh, waiting for its first administrator: only a format sets that
//! flag, and the change that records the provisioning boundary clears it,
//! so a rewind cannot bring it back either.
//!
//! Two copies sit one block inward from the ledger pages: blocks 77 and
//! N−78 of an N-block pool. Each copy is sealed over its first 4064 bytes
//! and names the pool, the pool size and its **own** block, so a copy read
//! from the other location, another pool or another size is refused.
//! A writer replaces the first copy, flushes, then the second. A reader
//! takes the newer of two valid copies whose generations differ by one,
//! or the single valid copy; the other copy is then stale and repairable.
//! Two valid copies of one generation must be byte-identical apart from
//! the address and seal. No disk writes are performed by this codec.
//!
//! Copy v1 (little endian):
//!
//! ```text
//! 0..8      "KURAFS\0I"
//! 8..10     record version (1)
//! 10        trial: 0 none, 1 armed, 2 consumed
//! 11        flags: bit 0 provisioned, bit 1 default system, bit 2 fresh
//!           (awaiting its first administrator; never with bit 0, 6M-3);
//!           others zero
//! 12..16    zero
//! 16..32    pool UUID (the label's)
//! 32..40    pool blocks (the label's)
//! 40..48    this copy's own block
//! 48..56    generation (from 1)
//! 56..72    installation identity (nonzero)
//! 72..88    default system volume UUID (nonzero iff flag bit 1, else zero)
//! 88..104   trial system volume UUID (nonzero iff trial is not none, else
//!           zero; never the default; needs a default)
//! 104..112  provisioning-complete commit (zero unless flag bit 0)
//! 112..4064 zero
//! 4064..4096 BLAKE3(bytes 0..4064)
//! ```

use super::{SUM_AT, all_zero, check_seal, history::fence_blocks, rd16, rd64, seal};
use crate::{
    BLOCK, DamageKind, Guid, MIN_POOL_BYTES,
    chunks::{DATA_START, DATA_TAIL},
};

/// Pool incompatibility bit 1. Every slot a revision 6 writer publishes
/// carries it; a pool without it predates the record and is refused.
pub const INSTALL_INCOMPAT: u64 = 1 << 1;
pub const MAGIC: [u8; 8] = *b"KURAFS\0I";
pub const VERSION: u16 = 1;
const PROVISIONED: u8 = 1;
const DEFAULT: u8 = 2;
/// Flag bit 2 (6M-3): an explicitly initialized fresh installation, waiting
/// for its first administrator. A record from before 6M-3 has it clear.
const FRESH: u8 = 4;
const END: usize = 112;
const BAD: DamageKind = DamageKind::Decode;
type Page = [u8; BLOCK];

/// The one-shot trial selector. `Armed` names the sealed system the next
/// start boots once; consuming it before handoff makes it `Consumed`,
/// which keeps naming that system until it is promoted or replaced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrialState {
    None,
    Armed(Guid),
    Consumed(Guid),
}

impl TrialState {
    fn system(self) -> Option<Guid> {
        match self {
            TrialState::None => None,
            TrialState::Armed(g) | TrialState::Consumed(g) => Some(g),
        }
    }
}

/// The record's meaning, the same in both copies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InstallRecord {
    pub generation: u64,
    pub install: Guid,
    pub default_system: Option<Guid>,
    pub trial: TrialState,
    /// The newest durable commit when provisioning completed. A rewind to
    /// an older root is refused (owner ruling Q13).
    pub provisioned: Option<u64>,
    /// An explicitly initialized fresh installation, waiting for its first
    /// administrator (6M-3; recovery spec "First boot": "a separately
    /// validated fresh-install state"). Only `Pool::format_fresh_install`
    /// sets it, and `Pool::mark_provisioned` clears it in the same change
    /// that records the boundary, so it is never set beside `provisioned`
    /// and nothing sets it again. A pool without it is never a first boot.
    pub fresh: bool,
}

/// Where a pool keeps its two copies: bound to the label's identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub pool: Guid,
    pub blocks: u64,
}

impl Place {
    /// `[77, N − 78]`: one block inward from the ledger pages, below the
    /// data region and above its tail.
    pub fn copies(self) -> Result<[u64; 2], DamageKind> {
        if self.blocks < MIN_POOL_BYTES / BLOCK as u64
            || self.blocks.checked_mul(BLOCK as u64).is_none()
        {
            return Err(BAD);
        }
        let [first, last] = fence_blocks(self.blocks);
        let copies = [first + 2, last - 2];
        if copies[0] >= DATA_START || copies[1] < self.blocks - DATA_TAIL {
            return Err(BAD);
        }
        Ok(copies)
    }
}

impl InstallRecord {
    /// What `Pool::format` writes: generation one, nothing selected yet.
    pub fn initial(install: Guid) -> Self {
        Self {
            generation: 1,
            install,
            default_system: None,
            trial: TrialState::None,
            provisioned: None,
            fresh: false,
        }
    }

    /// What `Pool::format_fresh_install` writes: [`InstallRecord::initial`]
    /// marked fresh, waiting for its first administrator (6M-3).
    pub fn initial_fresh(install: Guid) -> Self {
        Self {
            fresh: true,
            ..Self::initial(install)
        }
    }

    fn validate(&self) -> Result<(), DamageKind> {
        let trial = self.trial.system();
        if self.generation == 0
            || self.install == [0; 16]
            || self.default_system == Some([0; 16])
            || trial == Some([0; 16])
            || (trial.is_some() && (self.default_system.is_none() || trial == self.default_system))
            || (self.fresh && self.provisioned.is_some())
        {
            return Err(BAD);
        }
        Ok(())
    }

    /// The canonical copy for block `at`, which must be one of `place`'s.
    pub fn encode(&self, place: Place, at: u64) -> Result<Page, DamageKind> {
        if !place.copies()?.contains(&at) {
            return Err(BAD);
        }
        self.validate()?;
        let mut b = [0; BLOCK];
        b[..8].copy_from_slice(&MAGIC);
        b[8..10].copy_from_slice(&VERSION.to_le_bytes());
        b[10] = match self.trial {
            TrialState::None => 0,
            TrialState::Armed(_) => 1,
            TrialState::Consumed(_) => 2,
        };
        b[11] = if self.provisioned.is_some() {
            PROVISIONED
        } else {
            0
        } | if self.default_system.is_some() {
            DEFAULT
        } else {
            0
        } | if self.fresh { FRESH } else { 0 };
        b[16..32].copy_from_slice(&place.pool);
        b[32..40].copy_from_slice(&place.blocks.to_le_bytes());
        b[40..48].copy_from_slice(&at.to_le_bytes());
        b[48..56].copy_from_slice(&self.generation.to_le_bytes());
        b[56..72].copy_from_slice(&self.install);
        b[72..88].copy_from_slice(&self.default_system.unwrap_or_default());
        b[88..104].copy_from_slice(&self.trial.system().unwrap_or_default());
        b[104..112].copy_from_slice(&self.provisioned.unwrap_or_default().to_le_bytes());
        seal(&mut b);
        Ok(b)
    }

    /// One copy, read from block `at`. A bad seal is `Checksum`; anything
    /// else that is not the canonical encoding for `at` is `Decode`.
    pub fn decode(place: Place, at: u64, b: &Page) -> Result<Self, DamageKind> {
        check_seal(b)?;
        let guid = |from: usize| -> Guid {
            b.get(from..from + 16)
                .and_then(|s| s.try_into().ok())
                .unwrap_or_default()
        };
        let flags = b[11];
        if b[..8] != MAGIC
            || rd16(b, 8) != VERSION
            || flags & !(PROVISIONED | DEFAULT | FRESH) != 0
            || !all_zero(&b[12..16])
            || !all_zero(&b[END..SUM_AT])
        {
            return Err(BAD);
        }
        let some = |g: Guid| (g != [0; 16]).then_some(g);
        let default_system = if flags & DEFAULT != 0 {
            Some(some(guid(72)).ok_or(BAD)?)
        } else {
            None
        };
        let trial = match (b[10], some(guid(88))) {
            (0, None) => TrialState::None,
            (1, Some(g)) => TrialState::Armed(g),
            (2, Some(g)) => TrialState::Consumed(g),
            _ => return Err(BAD),
        };
        let record = Self {
            generation: rd64(b, 48),
            install: guid(56),
            default_system,
            trial,
            provisioned: (flags & PROVISIONED != 0).then(|| rd64(b, 104)),
            fresh: flags & FRESH != 0,
        };
        // Canonical re-encoding checks the pool, size, own address, zero
        // fields and padding together.
        if record.encode(place, at)? != *b {
            return Err(BAD);
        }
        Ok(record)
    }
}

/// The record both copies agree on, and which copies must be rewritten.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selected {
    pub record: InstallRecord,
    /// Copies (in `Place::copies` order) that are damaged, unreadable or
    /// one generation behind. A writable open rewrites them.
    pub stale: [bool; 2],
}

/// Choose from the two decoded copies (in `Place::copies` order). Both bad
/// returns the first copy's damage. A generation gap above one, or one
/// generation with two meanings, is `Decode`: neither copy can be trusted.
pub fn select(copies: [Result<InstallRecord, DamageKind>; 2]) -> Result<Selected, DamageKind> {
    match copies {
        [Ok(a), Ok(b)] if a == b => Ok(Selected {
            record: a,
            stale: [false, false],
        }),
        [Ok(a), Ok(b)] if a.generation.checked_add(1) == Some(b.generation) => Ok(Selected {
            record: b,
            stale: [true, false],
        }),
        [Ok(a), Ok(b)] if b.generation.checked_add(1) == Some(a.generation) => Ok(Selected {
            record: a,
            stale: [false, true],
        }),
        [Ok(_), Ok(_)] => Err(BAD),
        [Ok(a), Err(_)] => Ok(Selected {
            record: a,
            stale: [false, true],
        }),
        [Err(_), Ok(b)] => Ok(Selected {
            record: b,
            stale: [true, false],
        }),
        [Err(why), Err(_)] => Err(why),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::ledger::Device;
    use crate::ring::{RING_SLOTS, slot_block};
    use alloc::vec::Vec;

    const P: Place = Place {
        pool: [1; 16],
        blocks: 8192,
    };
    const A: Guid = [0xA1; 16];
    const B: Guid = [0xB2; 16];

    fn record(trial: TrialState, provisioned: Option<u64>) -> InstallRecord {
        InstallRecord {
            generation: 7,
            install: [0x49; 16],
            default_system: Some(A),
            trial,
            provisioned,
            fresh: false,
        }
    }

    fn resealed(mut b: Page, at: usize, value: u8) -> Page {
        b[at] = value;
        seal(&mut b);
        b
    }

    #[test]
    fn copies_sit_between_the_ledger_and_the_data_region() {
        for blocks in [8192, 1 << 28, u64::MAX / BLOCK as u64] {
            let place = Place { blocks, ..P };
            let [a, b] = place.copies().unwrap();
            assert_eq!([a, b], [77, blocks - 78]);
            assert!(a < DATA_START && b >= blocks - DATA_TAIL);
            let ledger = Device {
                pool: P.pool,
                device: [2; 16],
                blocks,
            }
            .pages()
            .unwrap();
            for at in [a, b] {
                assert!(!fence_blocks(blocks).contains(&at));
                assert!(!ledger.contains(&at));
                for copy in 0..2 {
                    assert!((0..RING_SLOTS).all(|s| slot_block(blocks, copy, s) != at));
                }
            }
        }
        for blocks in [0, 8191, u64::MAX] {
            assert!(Place { blocks, ..P }.copies().is_err());
        }
    }

    #[test]
    fn every_state_round_trips_at_both_copies_with_pinned_bytes() {
        let states = [
            InstallRecord::initial([0x49; 16]),
            record(TrialState::None, None),
            record(TrialState::Armed(B), Some(0)),
            record(TrialState::Consumed(B), Some(u64::MAX)),
        ];
        for r in states {
            for at in P.copies().unwrap() {
                let b = r.encode(P, at).unwrap();
                assert_eq!(InstallRecord::decode(P, at, &b), Ok(r));
                assert_eq!(&b[..8], b"KURAFS\0I");
                assert_eq!(&b[8..10], &1u16.to_le_bytes());
                assert_eq!(&b[16..32], &P.pool);
                assert_eq!(&b[32..40], &P.blocks.to_le_bytes());
                assert_eq!(&b[40..48], &at.to_le_bytes());
                assert_eq!(&b[48..56], &r.generation.to_le_bytes());
                assert_eq!(&b[56..72], &[0x49; 16]);
                assert!(b[112..4064].iter().all(|&x| x == 0));
                assert_eq!(&b[4064..], blake3::hash(&b[..4064]).as_bytes());
            }
        }
        let b = record(TrialState::Consumed(B), Some(9))
            .encode(P, 77)
            .unwrap();
        assert_eq!((b[10], b[11]), (2, 3));
        assert_eq!(&b[72..88], &A);
        assert_eq!(&b[88..104], &B);
        assert_eq!(&b[104..112], &9u64.to_le_bytes());
        let b = InstallRecord::initial([0x49; 16]).encode(P, 77).unwrap();
        assert_eq!((b[10], b[11]), (0, 0));
        assert!(b[72..112].iter().all(|&x| x == 0));
    }

    #[test]
    fn the_fresh_flag_is_bit_2_and_never_beside_provisioning() {
        // 6M-3: fresh round-trips at both copies, alone and with a default.
        let fresh = InstallRecord::initial_fresh([0x49; 16]);
        assert!(fresh.fresh && fresh.provisioned.is_none() && fresh.generation == 1);
        let with_default = InstallRecord {
            fresh: true,
            ..record(TrialState::Armed(B), None)
        };
        for (r, flags) in [(fresh, 4), (with_default, 6)] {
            for at in P.copies().unwrap() {
                let b = r.encode(P, at).unwrap();
                assert_eq!(b[11], flags);
                assert_eq!(InstallRecord::decode(P, at, &b), Ok(r));
            }
        }
        // Never beside a boundary: not encoded, and refused when read.
        let both = InstallRecord {
            fresh: true,
            ..record(TrialState::None, Some(3))
        };
        assert_eq!(both.encode(P, 77), Err(BAD));
        let provisioned = record(TrialState::None, Some(3)).encode(P, 77).unwrap();
        assert_eq!(provisioned[11], 3);
        assert_eq!(
            InstallRecord::decode(P, 77, &resealed(provisioned, 11, 7)),
            Err(BAD)
        );
        // Bit 3 is still unknown.
        let plain = fresh.encode(P, 77).unwrap();
        for flags in [8, 12] {
            assert_eq!(
                InstallRecord::decode(P, 77, &resealed(plain, 11, flags)),
                Err(BAD)
            );
        }
        // A copy written before 6M-3 (flag bit 2 clear) reads as not fresh,
        // and clearing the bit of a fresh copy is that record, not fresh.
        let old = resealed(plain, 11, 0);
        assert_eq!(
            InstallRecord::decode(P, 77, &old),
            Ok(InstallRecord::initial([0x49; 16]))
        );
    }

    #[test]
    fn invalid_records_do_not_encode() {
        let bad = [
            InstallRecord {
                generation: 0,
                ..record(TrialState::None, None)
            },
            InstallRecord {
                install: [0; 16],
                ..record(TrialState::None, None)
            },
            InstallRecord {
                default_system: Some([0; 16]),
                ..record(TrialState::None, None)
            },
            InstallRecord {
                default_system: None,
                ..record(TrialState::Armed(B), None)
            },
            record(TrialState::Armed(A), None),
            record(TrialState::Consumed(A), None),
            record(TrialState::Armed([0; 16]), None),
        ];
        for r in bad {
            assert_eq!(r.encode(P, 77), Err(BAD), "{r:?}");
        }
        let good = record(TrialState::None, None);
        for at in [0, 76, 78, P.blocks - 77, P.blocks - 79] {
            assert_eq!(good.encode(P, at), Err(BAD));
        }
    }

    #[test]
    fn every_malformed_copy_is_refused() {
        let r = record(TrialState::Armed(B), Some(5));
        let [a, b] = P.copies().unwrap();
        let good = r.encode(P, a).unwrap();
        let mut torn = good;
        torn[100] ^= 1;
        assert_eq!(
            InstallRecord::decode(P, a, &torn),
            Err(DamageKind::Checksum)
        );
        let mut changes: Vec<(usize, u8)> = alloc::vec![
            (0, b'X'), // magic
            (8, 2),    // version
            (9, 1),    // version high byte
            (10, 3),   // trial state
            (10, 0),   // trial none with a trial system
            (11, 1),   // default flag cleared with a default present
            (11, 7),   // fresh beside provisioned
            (11, 11),  // unknown flag (bit 3)
            (12, 1),   // reserved
            (15, 1),   // reserved
            (16, 2),   // pool
            (32, 1),   // pool blocks
            (40, 78),  // own address
            (112, 1),  // padding
            (4063, 1), // padding before the seal
        ];
        // Generation zero, a zero installation, a zero default and trial.
        changes.extend((48..56).map(|i| (i, 0)));
        for (at, value) in changes {
            let bytes = resealed(good, at, value);
            if bytes == good {
                continue;
            }
            assert_eq!(InstallRecord::decode(P, a, &bytes), Err(BAD), "byte {at}");
        }
        for range in [56..72, 72..88, 88..104] {
            let mut bytes = good;
            bytes[range].fill(0);
            seal(&mut bytes);
            assert_eq!(InstallRecord::decode(P, a, &bytes), Err(BAD));
        }
        // A boundary without the provisioned flag, a trial equal to the default.
        let unprovisioned = record(TrialState::Armed(B), None).encode(P, a).unwrap();
        assert_eq!(
            InstallRecord::decode(P, a, &resealed(unprovisioned, 104, 1)),
            Err(BAD)
        );
        let mut same = good;
        same[88..104].copy_from_slice(&A);
        seal(&mut same);
        assert_eq!(InstallRecord::decode(P, a, &same), Err(BAD));
        // The other copy's bytes, another pool and another size.
        assert_eq!(InstallRecord::decode(P, b, &good), Err(BAD));
        let other = Place { pool: [9; 16], ..P };
        assert_eq!(InstallRecord::decode(other, a, &good), Err(BAD));
        let bigger = Place {
            blocks: P.blocks + 1,
            ..P
        };
        assert_eq!(InstallRecord::decode(bigger, a, &good), Err(BAD));
        assert_eq!(
            InstallRecord::decode(P, a, &[0; BLOCK]),
            Err(DamageKind::Checksum)
        );
    }

    #[test]
    fn selection_takes_the_newer_adjacent_copy_and_marks_the_other_stale() {
        let old = record(TrialState::Armed(B), None);
        let new = InstallRecord {
            generation: 8,
            trial: TrialState::Consumed(B),
            ..old
        };
        let pick = |a, b| select([a, b]);
        assert_eq!(
            pick(Ok(old), Ok(old)),
            Ok(Selected {
                record: old,
                stale: [false; 2]
            })
        );
        assert_eq!(
            pick(Ok(new), Ok(old)).map(|s| (s.record, s.stale)),
            Ok((new, [false, true]))
        );
        assert_eq!(
            pick(Ok(old), Ok(new)).map(|s| (s.record, s.stale)),
            Ok((new, [true, false]))
        );
        let bad = Err(DamageKind::Checksum);
        assert_eq!(
            pick(Ok(old), bad).map(|s| (s.record, s.stale)),
            Ok((old, [false, true]))
        );
        assert_eq!(
            pick(bad, Ok(new)).map(|s| (s.record, s.stale)),
            Ok((new, [true, false]))
        );
        assert_eq!(
            pick(Err(DamageKind::Unreadable), bad),
            Err(DamageKind::Unreadable)
        );
        let gap = InstallRecord {
            generation: 9,
            ..new
        };
        assert_eq!(pick(Ok(old), Ok(gap)), Err(BAD));
        let twin = InstallRecord {
            trial: TrialState::None,
            ..old
        };
        assert_eq!(pick(Ok(old), Ok(twin)), Err(BAD));
        let top = InstallRecord {
            generation: u64::MAX,
            ..old
        };
        let wrapped = InstallRecord {
            generation: 1,
            ..old
        };
        assert_eq!(pick(Ok(top), Ok(wrapped)), Err(BAD));
    }
}
