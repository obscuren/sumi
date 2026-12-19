//! Ordering and damage for the two private host resources populated from
//! the seat. The control queue has one owner. A cursor move may overlap it.
//! See OASIS virtio-spec bb1dd2e1fe89b862f38f15873d835a698b196f89,
//! device-types/gpu/description.tex (pageflip, fencing and cursor setup).
use super::{
    DETACH, FLUSH, GET_DISPLAY_INFO, Invalid, MOVE_CURSOR, SET_SCANOUT, TRANSFER, UNREF,
    UPDATE_CURSOR,
};

/// [x, y, width, height], excluding pitch padding.
pub type Rect = [u32; 4];

/// At most one extra control fence. Coverage includes each change missed
/// by this particular host resource, even when the producer skips a slot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Regions {
    pub first: Rect,
    pub second: Option<Rect>,
}

fn pixels([_, _, w, h]: Rect) -> u64 {
    u64::from(w) * u64::from(h)
}

impl Regions {
    pub fn one(first: Rect) -> Self {
        Self {
            first,
            second: None,
        }
    }
    pub fn bounds(self) -> Rect {
        union(self.second, self.first)
    }

    fn cost(self) -> u64 {
        pixels(self.first).saturating_add(self.second.map_or(0, pixels))
    }
    fn add(self, next: Rect) -> Self {
        let a = self.first;
        let Some(b) = self.second else {
            return Self {
                first: a,
                second: Some(next),
            };
        };
        // Choose which two of three to merge by total transfer bytes.
        let pair = |a, b, c| Self {
            first: union(Some(a), b),
            second: Some(c),
        };
        let mut best = pair(a, b, next);
        for candidate in [pair(a, next, b), pair(b, next, a)] {
            if candidate.cost() < best.cost() {
                best = candidate;
            }
        }
        best
    }
    fn repair(self, previous: Option<Self>) -> Self {
        let Some(prev) = previous else {
            return self;
        };
        let both = self.add(prev.first);
        prev.second.map_or(both, |r| both.add(r))
    }
    fn transfers(self) -> Self {
        // A second kick and interrupt must avoid at least 256 KiB and
        // halve the transfer. Never split the common small-motion path.
        let bounds = self.bounds();
        let total = pixels(bounds);
        let separate = self.cost();
        if total.saturating_sub(separate) >= 65536 && separate <= total / 2 {
            self
        } else {
            Self::one(bounds)
        }
    }
}

/// Damage on the wire is relative to the preceding submission. Each host
/// resource independently missed all updates since its last transfer.
pub struct Pool {
    generation: u64,
    epoch: u64,
    submission: u64,
    full: Rect,
    missed: [Option<Regions>; 2],
    active: bool,
}

impl Pool {
    pub fn new(generation: u64, width: u32, height: u32) -> Result<Self, Invalid> {
        if generation == 0 || width == 0 || height == 0 {
            return Err(Invalid);
        }
        let full = [0, 0, width, height];
        Ok(Self {
            generation,
            full,
            missed: [Some(Regions::one(full)); 2],
            epoch: 0,
            submission: 0,
            active: false,
        })
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The driver cannot select a private frame or retire backing until
    /// the barrier has drained any work and confirmed a blank scanout.
    pub fn active(&self) -> bool {
        self.active
    }

    /// Only call after reserving the control queue. Admission consumes the
    /// sequence. Every subsequent failure invalidates both histories through
    /// a barrier or device reset, even if a transfer partially completed.
    pub fn submit(
        &mut self,
        generation: u64,
        epoch: u64,
        submission: u64,
        slot: u8,
        damage: Rect,
    ) -> Result<Rect, Invalid> {
        self.submit_regions(generation, epoch, submission, slot, Regions::one(damage))
            .map(Regions::bounds)
    }

    pub fn submit_regions(
        &mut self,
        generation: u64,
        epoch: u64,
        submission: u64,
        slot: u8,
        damage: Regions,
    ) -> Result<Regions, Invalid> {
        let i = usize::from(slot);
        let valid = |[x, y, w, h]: Rect| {
            w > 0
                && h > 0
                && x.checked_add(w).is_some_and(|n| n <= self.full[2])
                && y.checked_add(h).is_some_and(|n| n <= self.full[3])
        };
        if generation != self.generation
            || epoch == 0
            || epoch < self.epoch
            || submission <= self.submission
            || i >= self.missed.len()
            || !valid(damage.first)
            || !damage.second.is_none_or(valid)
        {
            return Err(Invalid);
        }
        if epoch != self.epoch || self.submission.checked_add(1) != Some(submission) {
            self.missed.fill(Some(Regions::one(self.full)));
        }
        self.epoch = epoch;
        self.submission = submission;
        self.active = true;
        self.missed[1 - i] = Some(damage.repair(self.missed[1 - i]));
        Ok(damage.repair(self.missed[i].take()).transfers())
    }

    pub fn barrier(&mut self, generation: u64, epoch: u64) -> Result<(), Invalid> {
        if generation != self.generation || epoch == 0 || epoch < self.epoch {
            return Err(Invalid);
        }
        self.epoch = epoch;
        self.active = false;
        self.missed.fill(Some(Regions::one(self.full)));
        Ok(())
    }
}

fn union(prev: Option<Rect>, damage: Rect) -> Rect {
    let Some([a, b, w, h]) = prev else {
        return damage;
    };
    let [x, y, dx, dy] = damage;
    let left = x.min(a);
    let top = y.min(b);
    [
        left,
        top,
        (a + w).max(x + dx) - left,
        (b + h).max(y + dy) - top,
    ]
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Next {
    Send(u32),
    Wait,
    FrameDone,
    MoveDone,
    BarrierDone,
}

#[derive(Default)]
pub struct Flow {
    control: Option<u32>,
    switching: bool,
    second: bool,
    joined: bool,
    moving: bool,
    barrier: Option<Barrier>,
}

enum Barrier {
    Drain { cursor: bool },
    Blank { cursor: bool },
    Hide,
    Detach,
    Unref,
}

impl Flow {
    pub fn present(&mut self, resized: bool, switching: bool) -> Result<Next, Invalid> {
        self.regions(resized, switching, false)
    }

    pub fn regions(
        &mut self,
        resized: bool,
        switching: bool,
        second: bool,
    ) -> Result<Next, Invalid> {
        if self.control.is_some() || self.barrier.is_some() || self.moving || (resized && second) {
            return Err(Invalid);
        }
        self.second = second;
        self.switching = switching || resized;
        Ok(self.start(if resized { GET_DISPLAY_INFO } else { TRANSFER }))
    }

    /// Post ties the two queue completions to one client request. A
    /// separate motion may still overlap an ordinary, unjoined frame.
    pub fn join_motion(&mut self) -> Result<(), Invalid> {
        if self.control.is_none() || self.joined {
            return Err(Invalid);
        }
        self.movement()?;
        self.joined = true;
        Ok(())
    }
    pub fn joined(&self) -> bool {
        self.joined
    }

    pub fn movement(&mut self) -> Result<(), Invalid> {
        if self.barrier.is_some() || self.moving || self.joined {
            return Err(Invalid);
        }
        self.moving = true;
        Ok(())
    }

    fn start(&mut self, op: u32) -> Next {
        self.control = Some(op);
        Next::Send(op)
    }

    /// Takes priority even if both queues are busy. From this point an
    /// interrupted command has no successor except a disable operation.
    pub fn barrier(&mut self, cursor: bool) -> Result<Next, Invalid> {
        if self.barrier.is_some() || (self.moving && !cursor) {
            return Err(Invalid);
        }
        self.joined = false;
        self.barrier = Some(Barrier::Drain { cursor });
        self.advance_barrier()
    }

    /// Called only on a validated completion. Never infer completion of
    /// the other queue from a shared interrupt or a later fence number.
    pub fn complete(&mut self, op: u32) -> Result<Next, Invalid> {
        if op == MOVE_CURSOR && self.moving {
            self.moving = false;
        } else if self.control == Some(op) {
            self.control = None;
        } else {
            return Err(Invalid);
        }
        if self.barrier.is_some() {
            return self.advance_barrier();
        }
        Ok(match op {
            GET_DISPLAY_INFO => self.start(TRANSFER),
            TRANSFER if self.second => {
                self.second = false;
                self.start(TRANSFER)
            }
            TRANSFER if self.switching => self.start(SET_SCANOUT),
            TRANSFER | SET_SCANOUT => self.start(FLUSH),
            FLUSH | MOVE_CURSOR if self.joined => {
                if self.control.is_some() || self.moving {
                    Next::Wait
                } else {
                    self.joined = false;
                    Next::FrameDone
                }
            }
            FLUSH => Next::FrameDone,
            MOVE_CURSOR => Next::MoveDone,
            _ => return Err(Invalid),
        })
    }

    fn advance_barrier(&mut self) -> Result<Next, Invalid> {
        if self.control.is_some() || self.moving {
            return Ok(Next::Wait);
        }
        let (phase, op) = match self.barrier.take().ok_or(Invalid)? {
            Barrier::Drain { cursor } => (Barrier::Blank { cursor }, SET_SCANOUT),
            Barrier::Blank { cursor: true } => (Barrier::Hide, UPDATE_CURSOR),
            Barrier::Hide => (Barrier::Detach, DETACH),
            Barrier::Detach => (Barrier::Unref, UNREF),
            Barrier::Blank { cursor: false } | Barrier::Unref => return Ok(Next::BarrierDone),
        };
        self.barrier = Some(phase);
        Ok(self.start(op))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Next::*;

    #[test]
    fn post_replies_once_after_both_queues_or_a_drain() {
        for order in [
            [MOVE_CURSOR, TRANSFER, FLUSH],
            [TRANSFER, MOVE_CURSOR, FLUSH],
            [TRANSFER, FLUSH, MOVE_CURSOR],
        ] {
            for cut in 0..=3 {
                let mut f = Flow::default();
                assert!(f.join_motion().is_err());
                assert_eq!(f.present(false, false), Ok(Send(TRANSFER)));
                f.join_motion().unwrap();
                for (i, &op) in order.iter().take(cut).enumerate() {
                    assert!(f.joined());
                    assert!(f.movement().is_err());
                    let expect = if i == 2 {
                        FrameDone
                    } else if op == TRANSFER {
                        Send(FLUSH)
                    } else {
                        Wait
                    };
                    assert_eq!(f.complete(op), Ok(expect));
                }
                if cut == 3 {
                    assert!(!f.joined());
                    assert!(f.complete(MOVE_CURSOR).is_err());
                } else {
                    assert_eq!(f.barrier(true), Ok(Wait));
                    let mut next = Wait;
                    for &op in &order[cut..] {
                        if op == FLUSH && !order[..cut].contains(&TRANSFER) {
                            continue;
                        }
                        next = f.complete(op).unwrap();
                    }
                    assert_eq!(next, Send(SET_SCANOUT));
                    assert_eq!(f.complete(SET_SCANOUT), Ok(Send(UPDATE_CURSOR)));
                    assert_eq!(f.complete(UPDATE_CURSOR), Ok(Send(DETACH)));
                    assert_eq!(f.complete(DETACH), Ok(Send(UNREF)));
                    assert_eq!(f.complete(UNREF), Ok(BarrierDone));
                }
            }
        }
    }

    #[test]
    fn distant_changes_are_preserved_across_slots_until_a_gap() {
        let mut p = Pool::new(1, 1920, 1200).unwrap();
        let a = [2, 2, 8, 7];
        let b = [1900, 1100, 9, 10];
        let full = Regions::one([0, 0, 1920, 1200]);
        let pair = Regions {
            first: a,
            second: Some(b),
        };
        assert_eq!(p.submit_regions(1, 1, 1, 0, pair), Ok(full));
        assert_eq!(p.submit_regions(1, 1, 2, 1, pair), Ok(full));
        let bad = Regions {
            second: Some([1919, 1100, 3, 10]),
            ..pair
        };
        assert_eq!(p.submit_regions(1, 1, 3, 0, bad), Err(Invalid));
        let regions = p.submit_regions(1, 1, 3, 0, pair).unwrap();
        assert_eq!(regions.bounds(), [2, 2, 1907, 1108]);
        assert!(
            regions == pair
                || regions
                    == Regions {
                        first: b,
                        second: Some(a)
                    }
        );
        assert_eq!(p.submit_regions(1, 1, 5, 0, pair), Ok(full));
        assert_eq!(
            p.submit_regions(
                1,
                1,
                6,
                0,
                Regions {
                    first: a,
                    second: Some([10, 2, 2, 7])
                }
            ),
            Ok(Regions::one([2, 2, 10, 7]))
        );
        assert_eq!(
            p.submit_regions(
                1,
                1,
                7,
                0,
                Regions {
                    first: a,
                    second: Some([100, 100, 2, 2])
                }
            ),
            Ok(Regions::one([2, 2, 100, 100]))
        );
    }

    #[test]
    fn sparse_frame_fences_both_transfers_and_revocation_can_interrupt_either() {
        for cancel in [0, 1, 2] {
            let mut f = Flow::default();
            assert_eq!(f.regions(false, true, true), Ok(Send(TRANSFER)));
            if cancel != 1 {
                assert_eq!(f.complete(TRANSFER), Ok(Send(TRANSFER)));
            }
            if cancel == 0 {
                assert_eq!(f.complete(TRANSFER), Ok(Send(SET_SCANOUT)));
                assert_eq!(f.complete(SET_SCANOUT), Ok(Send(FLUSH)));
                assert_eq!(f.complete(FLUSH), Ok(FrameDone));
            } else {
                assert_eq!(f.barrier(false), Ok(Wait));
                assert_eq!(f.complete(TRANSFER), Ok(Send(SET_SCANOUT)));
                assert_eq!(f.complete(SET_SCANOUT), Ok(BarrierDone));
                assert_eq!(f.present(false, false), Ok(Send(TRANSFER)));
                assert_eq!(f.complete(TRANSFER), Ok(Send(FLUSH)));
            }
        }
    }

    #[test]
    fn stable_and_alternating_hosts_match_fully_repainted_source() {
        let mut pool = Pool::new(1, 23, 19).unwrap();
        let mut scene = [[0u32; 23]; 19];
        let mut host = [[[u32::MAX; 26]; 19]; 2];
        let mut state = 0xdbc0_1221u32;
        let mut rand = |n: u32| {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            state % n
        };
        let mut area = 0;
        for seq in 1..=1024u32 {
            let slot = if seq <= 8 { 0 } else { rand(2) as u8 };
            let x = rand(23);
            let y = rand(19);
            let w = 1 + rand(23 - x);
            let h = 1 + rand(19 - y);
            let damage = [x, y, w, h];
            for row in &mut scene[y as usize..(y + h) as usize] {
                row[x as usize..(x + w) as usize].fill(seq);
            }
            let r = pool.submit(1, 1, seq.into(), slot, damage).unwrap();
            if seq == 1 {
                assert_eq!(r, [0, 0, 23, 19]);
            } else if seq <= 8 {
                assert_eq!(r, damage);
            }
            let [x, y, w, h] = r;
            area += w * h;
            let source = &mut host[slot as usize];
            for row in y as usize..(y + h) as usize {
                let col = x as usize..(x + w) as usize;
                source[row][col.clone()].copy_from_slice(&scene[row][col]);
            }
            for (row, want) in source.iter().zip(scene.iter()) {
                assert_eq!(&row[..23], want);
                assert_eq!(&row[23..], &[u32::MAX; 3]);
            }
        }
        assert!(area < 1024 * 23 * 19 / 2);
    }

    #[test]
    fn stale_or_duplicate_work_cannot_consume_damage_or_resurrect_a_generation() {
        let mut p = Pool::new(99, 640, 480).unwrap();
        let full = [0, 0, 640, 480];
        let a = [0, 0, 1, 1];
        let b = [4, 5, 1, 1];
        assert_eq!(p.submit(99, 2, 1, 0, a), Ok(full));
        assert_eq!(p.submit(99, 2, 2, 1, b), Ok(full));
        assert!(p.active());
        for r in [[0, 0, 0, 2], [639, 479, 2, 1], [1, u32::MAX, 1, 1]] {
            assert_eq!(p.submit(99, 2, 3, 0, r), Err(Invalid));
        }
        assert_eq!(p.submit(98, 2, 3, 0, a), Err(Invalid));
        assert_eq!(p.submit(99, 1, 3, 0, a), Err(Invalid));
        assert_eq!(p.submit(99, 2, 2, 0, a), Err(Invalid));
        assert_eq!(p.submit(99, 2, 3, 2, a), Err(Invalid));
        assert_eq!(p.submit(99, 2, 3, 0, a), Ok([0, 0, 5, 6]));
        assert_eq!(p.barrier(98, 3), Err(Invalid));
        assert_eq!(p.barrier(99, 1), Err(Invalid));
        assert!(p.active());
        p.barrier(99, 3).unwrap();
        assert!(!p.active());
        assert_eq!(p.submit(99, 2, 4, 0, a), Err(Invalid));
        assert_eq!(p.submit(99, 3, 4, 0, a), Ok(full));
        assert_eq!(p.submit(99, 3, 5, 1, b), Ok(full));
        assert_eq!(p.submit(99, 3, 7, 0, a), Ok(full));
        assert_eq!(p.submit(99, 3, 8, 1, b), Ok(full));
        assert_eq!(p.submit(99, 4, 9, 0, a), Ok(full));
        assert_eq!(p.submit(99, 4, u64::MAX, 0, a), Ok(full));
        assert_eq!(p.submit(99, 4, 1, 0, a), Err(Invalid));
    }

    #[test]
    fn stable_resource_needs_two_fences_and_switch_needs_three() {
        let mut f = Flow::default();
        for switching in [true, false] {
            assert_eq!(f.present(false, switching), Ok(Send(TRANSFER)));
            assert_eq!(f.complete(FLUSH), Err(Invalid));
            assert_eq!(f.present(false, true), Err(Invalid));
            f.movement().unwrap();
            assert_eq!(f.complete(MOVE_CURSOR), Ok(MoveDone));
            assert_eq!(f.complete(MOVE_CURSOR), Err(Invalid));
            let mut action = f.complete(TRANSFER).unwrap();
            if switching {
                assert_eq!(action, Send(SET_SCANOUT));
                action = f.complete(SET_SCANOUT).unwrap();
            }
            assert_eq!(action, Send(FLUSH));
            assert_eq!(f.complete(FLUSH), Ok(FrameDone));
            assert_eq!(f.complete(FLUSH), Err(Invalid));
        }
    }

    #[test]
    fn barrier_drains_in_either_order_then_blanks_and_destroys_cursor() {
        let chain = [GET_DISPLAY_INFO, TRANSFER, SET_SCANOUT, FLUSH];
        for index in 0..chain.len() {
            for cursor_first in [true, false] {
                let mut f = Flow::default();
                let mut next = f.present(true, false).unwrap();
                for &op in &chain[..index] {
                    assert_eq!(next, Send(op));
                    next = f.complete(op).unwrap();
                }
                assert_eq!(next, Send(chain[index]));
                f.movement().unwrap();
                assert_eq!(f.barrier(true), Ok(Wait));
                assert_eq!(f.barrier(true), Err(Invalid));
                let mut pending = [MOVE_CURSOR, chain[index]];
                if !cursor_first {
                    pending.reverse();
                }
                assert_eq!(f.complete(pending[0]), Ok(Wait));
                let mut next = f.complete(pending[1]).unwrap();
                for op in [SET_SCANOUT, UPDATE_CURSOR, DETACH, UNREF] {
                    assert_eq!(next, Send(op));
                    assert_eq!(f.present(false, true), Err(Invalid));
                    assert_eq!(f.movement(), Err(Invalid));
                    assert_eq!(f.complete(FLUSH), Err(Invalid));
                    next = f.complete(op).unwrap();
                }
                assert_eq!(next, BarrierDone);
                assert_eq!(f.barrier(false), Ok(Send(SET_SCANOUT)));
                assert_eq!(f.complete(SET_SCANOUT), Ok(BarrierDone));
                assert_eq!(f.present(false, true), Ok(Send(TRANSFER)));
            }
        }
    }
}
