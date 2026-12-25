//! Producer-side image leases. An image may still be read by the display
//! after feedback. Conversely a copy can finish before its display outcome.
//! Only the consumer's explicit release permits another writer.

pub const MAX_SLOTS: usize = 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Frame {
    pub generation: u64,
    pub epoch: u64,
    pub submission: u64,
    pub slot: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Invalid,
    Busy,
    Lost,
    Exhausted,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    Committed,
    Skipped,
    Lost,
}

/// One terminal result. A late commit can still retire its original client
/// work, but must never promote an older scene into the current epoch.
#[derive(Debug, Eq, PartialEq)]
pub struct Feedback<T> {
    pub data: T,
    pub current: bool,
    pub outcome: Outcome,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    Writing,
    Offered,
    Accepted,
}

struct Pending<T> {
    frame: Frame,
    phase: Phase,
    data: Option<T>,
    released: bool,
}

/// A fixed credit bound covers both outstanding outcomes and missing
/// releases. Acquiring reserves the record, so returning feedback never
/// needs to allocate. Epoch transitions retain the old readers.
pub struct Pool<T> {
    generation: u64,
    epoch: u64,
    depth: usize,
    last: u64,
    resolved: u64,
    pending: [Option<Pending<T>>; MAX_SLOTS],
    lost: bool,
}

impl<T> Default for Pool<T> {
    fn default() -> Self {
        // Legacy, single-image peers have no generation on their events.
        Self::new(1, 1).unwrap()
    }
}

impl<T> Pool<T> {
    pub fn new(generation: u64, depth: usize) -> Result<Self, Error> {
        if generation == 0 || !(1..=MAX_SLOTS).contains(&depth) {
            return Err(Error::Invalid);
        }
        Ok(Self {
            generation,
            depth,
            epoch: 0,
            last: 0,
            resolved: 0,
            pending: [const { None }; MAX_SLOTS],
            lost: false,
        })
    }

    pub fn advance(&mut self, epoch: u64) -> Result<(), Error> {
        if self.lost {
            return Err(Error::Lost);
        }
        if epoch <= self.epoch {
            return Err(Error::Invalid);
        }
        self.epoch = epoch;
        Ok(())
    }

    pub fn is_idle(&self) -> bool {
        self.pending.iter().all(Option::is_none)
    }

    pub fn depth(&self) -> usize {
        self.depth
    }

    pub fn next_slot(&self) -> Option<u8> {
        if self.lost
            || self.epoch == 0
            || self.last == u64::MAX
            || self.pending[..self.depth].iter().all(Option::is_some)
        {
            return None;
        }
        (0..self.depth as u8).find(|&slot| !self.busy(slot))
    }

    pub fn writable(&self, slot: u8) -> bool {
        (slot as usize) < self.depth && self.next_slot().is_some() && !self.busy(slot)
    }

    fn busy(&self, slot: u8) -> bool {
        self.pending
            .iter()
            .flatten()
            .any(|p| p.frame.slot == slot && !p.released)
    }

    pub fn acquire(&mut self, slot: u8) -> Result<Frame, Error> {
        if self.lost {
            return Err(Error::Lost);
        }
        if slot as usize >= self.depth || self.epoch == 0 {
            return Err(Error::Invalid);
        }
        if self.busy(slot) {
            return Err(Error::Busy);
        }
        let entry = self.pending[..self.depth]
            .iter_mut()
            .find(|p| p.is_none())
            .ok_or(Error::Busy)?;
        self.last = self.last.checked_add(1).ok_or(Error::Exhausted)?;
        let frame = Frame {
            slot,
            generation: self.generation,
            epoch: self.epoch,
            submission: self.last,
        };
        *entry = Some(Pending {
            frame,
            phase: Phase::Writing,
            data: None,
            released: false,
        });
        Ok(frame)
    }

    fn find(&mut self, frame: Frame) -> Result<&mut Option<Pending<T>>, Error> {
        self.pending
            .iter_mut()
            .find(|p| p.as_ref().is_some_and(|p| p.frame == frame))
            .ok_or(Error::Invalid)
    }

    /// The caller has stopped writing. If the atomic send fails, call
    /// refuse. Once sent, only a consumer refusal may take that route.
    pub fn offer(&mut self, frame: Frame, data: T) -> Result<(), Error> {
        if self.lost || frame.epoch != self.epoch {
            return Err(Error::Lost);
        }
        let p = self.find(frame)?.as_mut().ok_or(Error::Invalid)?;
        if p.phase != Phase::Writing {
            return Err(Error::Invalid);
        }
        p.phase = Phase::Offered;
        p.data = Some(data);
        Ok(())
    }

    pub fn refuse(&mut self, frame: Frame) -> Result<Option<T>, Error> {
        let entry = self.find(frame)?;
        if entry.as_ref().is_some_and(|p| p.phase == Phase::Accepted) {
            return Err(Error::Invalid);
        }
        Ok(entry.take().and_then(|p| p.data))
    }

    /// A frame offered just before an epoch change may be accepted by the
    /// peer before it sees the invalidation. It must still be retired.
    pub fn accept(&mut self, frame: Frame) -> Result<(), Error> {
        if self.lost {
            return Err(Error::Lost);
        }
        let p = self.find(frame)?.as_mut().ok_or(Error::Invalid)?;
        if p.phase != Phase::Offered {
            return Err(Error::Invalid);
        }
        p.phase = Phase::Accepted;
        Ok(())
    }

    pub fn lookup(&self, submission: u64) -> Option<Frame> {
        self.pending
            .iter()
            .flatten()
            .find(|p| p.frame.submission == submission)
            .map(|p| p.frame)
    }

    /// The frames that can still come on the screen, in no order.
    pub fn coming(&self) -> impl Iterator<Item = (Frame, &T)> {
        self.pending
            .iter()
            .flatten()
            .filter(|p| p.frame.epoch == self.epoch && p.frame.submission > self.resolved)
            .filter_map(|p| Some((p.frame, p.data.as_ref()?)))
    }

    pub fn latest(&self) -> Option<(Frame, &T)> {
        self.coming().max_by_key(|(f, _)| f.submission)
    }

    pub fn feedback(&mut self, frame: Frame, outcome: Outcome) -> Result<Feedback<T>, Error> {
        let entry = self.find(frame)?;
        let p = entry.as_mut().ok_or(Error::Invalid)?;
        if p.phase != Phase::Accepted {
            return Err(Error::Invalid);
        }
        let data = p.data.take().ok_or(Error::Invalid)?;
        if p.released {
            *entry = None;
        }
        let current = !self.lost && self.epoch == frame.epoch && frame.submission > self.resolved;
        if current {
            self.resolved = frame.submission;
        }
        Ok(Feedback {
            data,
            current,
            outcome,
        })
    }

    /// Evidence of *last reader* completion is required, even for skipped
    /// frames. Never call this just because an operation timed out.
    pub fn release(&mut self, frame: Frame) -> Result<(), Error> {
        let entry = self.find(frame)?;
        let p = entry.as_mut().ok_or(Error::Invalid)?;
        if p.phase != Phase::Accepted || p.released {
            return Err(Error::Invalid);
        }
        p.released = true;
        if p.data.is_none() {
            *entry = None;
        }
        Ok(())
    }

    /// Resolve local waiters exactly once. Keep all unretired slots fenced
    /// off until the device owner has actually torn down the old generation.
    pub fn lose(&mut self, mut notify: impl FnMut(Frame, T)) {
        self.lost = true;
        for entry in &mut self.pending {
            if let Some(p) = entry {
                if let Some(data) = p.data.take() {
                    notify(p.frame, data);
                }
                if p.phase == Phase::Writing || p.released {
                    *entry = None;
                } else {
                    p.phase = Phase::Accepted;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exhausted_pool_stops_advertising_writable_slots_but_still_drains() {
        let mut pool = Pool::new(1, 2).unwrap();
        pool.advance(1).unwrap();
        pool.last = u64::MAX - 1;
        let frame = pool.acquire(0).unwrap();
        assert_eq!(frame.submission, u64::MAX);
        assert_eq!(pool.next_slot(), None);
        assert!(!pool.writable(1));
        assert_eq!(pool.acquire(1), Err(Error::Exhausted));
        pool.offer(frame, ()).unwrap();
        pool.accept(frame).unwrap();
        pool.feedback(frame, Outcome::Committed).unwrap();
        pool.release(frame).unwrap();
        assert!(pool.is_idle());
        assert_eq!(pool.next_slot(), None);
    }
}
