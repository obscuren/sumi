//! A checked chunk mapping in the emergency reserve is the durable claim.
//! Proposing a claim neither publishes it nor makes its space available to
//! ordinary placement. Only evacuation may borrow these stripes.

use super::{Chunk, ChunkKind, ChunkMap, DATA_TAIL, Error, STAGE6};

impl ChunkMap {
    /// Ordinary placement and recovery share a single logical address space.
    pub(super) fn next_index(&self) -> Result<u64, Error> {
        let index = match self.chunks.last_key_value() {
            Some((&last, _)) => last.checked_add(1).ok_or(Error::NoSpace)?,
            None => 1,
        };
        index
            .checked_add(1)
            .and_then(|n| n.checked_mul(self.chunk_blocks))
            .ok_or(Error::NoSpace)?;
        Ok(index)
    }

    fn claim_stripes(&self, kind: ChunkKind) -> Option<[u64; 2]> {
        let base = self.data_end;
        let cb = self.chunk_blocks;
        // A raw map ends at the tail and has no reserve. Prove the whole
        // four-stripe interval fits before deriving any of its offsets.
        if !STAGE6
            || base.checked_add(cb.checked_mul(4)?)? != self.pool_blocks.checked_sub(DATA_TAIL)?
        {
            return None;
        }
        match kind {
            ChunkKind::Data => Some([base, 0]),
            ChunkKind::DataDup => Some([base, base + 2 * cb]),
            ChunkKind::Meta => Some([base + cb, base + 3 * cb]),
            ChunkKind::System => None,
        }
    }

    /// Check the mapping itself. A later quarantine must not invalidate a
    /// historical mapping or release its claim.
    pub(crate) fn is_claim(&self, c: &Chunk) -> bool {
        c.index != 0
            && c.index
                .checked_add(1)
                .and_then(|n| n.checked_mul(self.chunk_blocks))
                .is_some()
            && c.profile == c.kind.profile()
            && self.claim_stripes(c.kind) == Some(c.stripes)
    }

    pub(crate) fn claimed(&self, index: u64) -> bool {
        self.get(index).is_some_and(|c| self.is_claim(c))
    }

    /// Propose a fresh mapping against the current physical holds. The
    /// caller still needs to reserve the entire replacement before copying.
    pub(crate) fn claim(&self, kind: ChunkKind) -> Result<Chunk, Error> {
        let stripes = self.claim_stripes(kind).ok_or(Error::Invalid)?;
        let chunk = Chunk {
            index: self.next_index()?,
            kind,
            profile: kind.profile(),
            stripes,
        };
        let cb = self.chunk_blocks;
        for &start in chunk.used_stripes() {
            // All stripes have length cb. Of those beginning before this
            // stripe ends, only the last can reach furthest into it.
            if self.excluded(start, cb)
                || self
                    .stripes
                    .range(..start + cb)
                    .next_back()
                    .is_some_and(|(&s, _)| s.saturating_add(cb) > start)
            {
                return Err(Error::NoSpace);
            }
        }
        Ok(chunk)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BLOCK, MIN_POOL_BYTES, chunks::CHUNK_MIN};

    const N: u64 = MIN_POOL_BYTES / BLOCK as u64;
    const C: u64 = CHUNK_MIN;
    const BASE: u64 = N - DATA_TAIL - 4 * C;

    #[test]
    fn only_a_formatted_revision_six_pool_has_claims() {
        let raw = ChunkMap::new(N, C).unwrap();
        let m = ChunkMap::for_pool(N, C).unwrap();
        assert_eq!(m.claim(ChunkKind::System), Err(Error::Invalid));
        for (kind, stripes) in [
            (ChunkKind::Data, [BASE, 0]),
            (ChunkKind::DataDup, [BASE, BASE + 2 * C]),
            (ChunkKind::Meta, [BASE + C, BASE + 3 * C]),
        ] {
            let c = Chunk {
                index: 1,
                kind,
                profile: kind.profile(),
                stripes,
            };
            assert_eq!(raw.claim(kind), Err(Error::Invalid));
            assert!(!raw.is_claim(&c));
            assert_eq!(m.is_claim(&c), STAGE6);
            assert_eq!(
                m.claim(kind),
                if STAGE6 { Ok(c) } else { Err(Error::Invalid) }
            );
            assert!(!m.claimed(c.index));
        }
    }

    #[cfg(feature = "stage6-fixtures")]
    #[test]
    fn claims_round_trip_without_exposing_holes_to_placement() {
        use crate::space::{decode_chunk, encode_chunk};

        for kind in [ChunkKind::Data, ChunkKind::DataDup] {
            let mut m = ChunkMap::for_pool(N, C).unwrap();
            let free = m.free_extents();
            for (index, class) in [(1, kind), (2, ChunkKind::Meta)] {
                let c = m.claim(class).unwrap();
                assert_eq!(c.index, index);
                m.insert(decode_chunk(index, &encode_chunk(&c)).unwrap())
                    .unwrap();
                assert!(m.claimed(index));
                assert_eq!(m.free_extents(), free);
            }
            for class in [ChunkKind::Data, ChunkKind::DataDup, ChunkKind::Meta] {
                assert_eq!(m.claim(class), Err(Error::NoSpace));
                assert!(
                    m.place(class)
                        .unwrap()
                        .used_stripes()
                        .iter()
                        .all(|&s| s + C <= BASE)
                );
            }
        }
    }

    #[cfg(feature = "stage6-fixtures")]
    #[test]
    fn one_excluded_block_prevents_borrowing_but_preserves_history() {
        use crate::format::ledger::{Exclusion, Reason};

        for kind in [ChunkKind::Data, ChunkKind::DataDup, ChunkKind::Meta] {
            let empty = ChunkMap::for_pool(N, C).unwrap();
            let c = empty.claim(kind).unwrap();
            for &start in c.used_stripes() {
                let mut m = empty.clone();
                m.ledger.generation = 2;
                m.ledger.exclusions.push(Exclusion {
                    start: start + C - 1,
                    blocks: 1,
                    incident: 1,
                    occurrences: 2,
                    reason: Reason::Io,
                });
                assert_eq!(m.claim(kind), Err(Error::NoSpace));
                let other = if kind.is_data() {
                    ChunkKind::Meta
                } else {
                    ChunkKind::DataDup
                };
                assert!(m.claim(other).is_ok());
                m.insert(c).unwrap();
                assert!(m.claimed(c.index));
                assert!(m.retired(c.index));
                assert_eq!(m.locate(c.index * C, 1).unwrap()[0], Some(c.stripes[0]));
            }
        }
    }

    #[cfg(feature = "stage6-fixtures")]
    #[test]
    fn even_a_partial_physical_hold_on_the_second_copy_blocks_a_proposal() {
        let mut m = ChunkMap::for_pool(N, C).unwrap();
        let second = BASE + 2 * C;
        for at in [second - C + 1, second + C - 1] {
            // Simulate an off-grid physical hold with a one-block overlap.
            m.stripes.insert(at, 2);
            assert_eq!(m.claim(ChunkKind::DataDup), Err(Error::NoSpace));
            assert!(m.claim(ChunkKind::Data).is_ok());
            m.stripes.remove(&at);
        }
    }

    #[cfg(feature = "stage6-fixtures")]
    #[test]
    fn malformed_claims_and_exhausted_logical_space_are_refused() {
        use crate::{DamageKind, format::PROFILE_DUP};

        let mut m = ChunkMap::for_pool(N, C).unwrap();
        let c = m.claim(ChunkKind::Data).unwrap();
        for bad in [
            Chunk { index: 0, ..c },
            Chunk {
                index: u64::MAX / C,
                ..c
            },
            Chunk {
                profile: PROFILE_DUP,
                ..c
            },
            Chunk {
                stripes: [BASE + 1, 0],
                ..c
            },
            Chunk {
                stripes: [BASE, BASE + 2 * C],
                ..c
            },
            Chunk {
                kind: ChunkKind::System,
                ..m.claim(ChunkKind::Meta).unwrap()
            },
            Chunk {
                stripes: [BASE, BASE + 3 * C],
                ..m.claim(ChunkKind::DataDup).unwrap()
            },
        ] {
            assert!(!m.is_claim(&bad));
            assert_eq!(m.insert(bad), Err(DamageKind::Decode));
        }
        let last = Chunk {
            index: u64::MAX / C - 1,
            ..m.place(ChunkKind::Data).unwrap()
        };
        m.insert(last).unwrap();
        assert!(!m.claimed(last.index));
        assert_eq!(m.claim(ChunkKind::Meta), Err(Error::NoSpace));
    }
}
