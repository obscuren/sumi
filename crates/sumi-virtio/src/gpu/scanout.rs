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

/// Damage on the wire is relative to the preceding submission. Each host
/// resource independently missed all updates since its last transfer.
pub struct Pool {
    generation: u64,
    epoch: u64,
    submission: u64,
    full: Rect,
    missed: [Option<Rect>; 2],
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
            missed: [Some(full); 2],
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
        let i = usize::from(slot);
        let [x, y, w, h] = damage;
        if generation != self.generation
            || epoch == 0
            || epoch < self.epoch
            || submission <= self.submission
            || i >= self.missed.len()
            || w == 0
            || h == 0
            || x.checked_add(w).is_none_or(|n| n > self.full[2])
            || y.checked_add(h).is_none_or(|n| n > self.full[3])
        {
            return Err(Invalid);
        }
        if epoch != self.epoch || self.submission.checked_add(1) != Some(submission) {
            self.missed.fill(Some(self.full));
        }
        self.epoch = epoch;
        self.submission = submission;
        self.active = true;
        self.missed[1 - i] = Some(union(self.missed[1 - i], damage));
        Ok(union(self.missed[i].take(), damage))
    }

    pub fn barrier(&mut self, generation: u64, epoch: u64) -> Result<(), Invalid> {
        if generation != self.generation || epoch == 0 || epoch < self.epoch {
            return Err(Invalid);
        }
        self.epoch = epoch;
        self.active = false;
        self.missed.fill(Some(self.full));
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
        if self.control.is_some() || self.barrier.is_some() || self.moving {
            return Err(Invalid);
        }
        self.switching = switching || resized;
        Ok(self.start(if resized { GET_DISPLAY_INFO } else { TRANSFER }))
    }

    pub fn movement(&mut self) -> Result<(), Invalid> {
        if self.barrier.is_some() || self.moving {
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
            TRANSFER if self.switching => self.start(SET_SCANOUT),
            TRANSFER | SET_SCANOUT => self.start(FLUSH),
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
