//! A pinned scan proves one durable cut, excluding later commits.
//!
//! On a read-only mount nothing commits, releases or reuses blocks, so the
//! selected cut stays intact without a scrub pin: the scan holds none and
//! never blocks a scrub. It stays valid only while the pool neither fails
//! nor moves to another commit. This is what lets a strictly read-only
//! diagnosis (`kura check`, design Q3 and Q6) run when writes are unsafe.
//! The caller passes the read-only mount itself, never a read-only view of
//! a pool another writer still advances (a recovery or repair view): the
//! mode alone cannot tell the two apart.
use crate::{
    BLOCK, CheckReport, CheckSteps, Disk, DiskError, Error, Mode, Pool,
    format::{Label, Slot},
    health::Cut,
    pool::{ScrubPin, Slots, checked_header},
    ring::{COPIES, RECENT_SLOTS, RING_SLOTS, recent_pos, slot_block},
};
use alloc::{boxed::Box, rc::Rc};
use core::{
    cell::RefCell,
    future::Future,
    pin::Pin,
    task::{Context, Poll, Waker},
};

#[derive(Debug)]
pub struct Observation {
    pub cut: Cut,
    /// Includes both ring copies and the selected generation.
    pub digest: [u8; 32],
    pub report: CheckReport,
    pub header_fault: bool,
    /// Device ledger generation confirmed before the walk.
    pub ledger: u64,
}
impl Observation {
    pub fn clean(&self) -> bool {
        !self.header_fault && self.report.is_clean()
    }
}

struct Reader<D> {
    disk: D,
    slots: Rc<RefCell<Slots>>,
    label: Label,
    ring: crate::ring::Ring,
    hash: blake3::Hasher,
    count: usize,
    fault: bool,
}
impl<D: Disk> Reader<D> {
    fn observe(&mut self, off: u64, buf: &[u8]) {
        let n = self.label.pool_blocks;
        let at = off / BLOCK as u64;
        if at == 0 || at == n - 1 {
            self.fault |= buf != self.label.encode();
            return;
        }
        let Some((copy, pos)) = (0..COPIES).find_map(|copy| {
            at.checked_sub(slot_block(n, copy, 0))
                .filter(|&p| p < RING_SLOTS as u64)
                .map(|p| (copy, p as usize))
        }) else {
            return;
        };
        let Ok(b) = <&[u8; BLOCK]>::try_from(buf) else {
            self.fault = true;
            return;
        };
        self.hash.update(&off.to_le_bytes());
        self.hash.update(b);
        self.count += 1;
        let held = self.ring.get(copy, pos);
        if b.iter().any(|&v| v != 0) {
            self.fault |= !Slot::decode(b).is_ok_and(|s| {
                held.is_some_and(|h| h.commit == s.commit && h.time_ns == s.time_ns)
                    && (pos >= RECENT_SLOTS || recent_pos(s.commit) == pos)
                    && s.encode().is_ok_and(|bytes| &bytes == b)
            });
        } else if held.is_some() {
            self.fault = true;
        }
    }
}
impl<D: Disk> Disk for Reader<D> {
    fn size(&self) -> u64 {
        self.disk.size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        let result = match self.slots.borrow().get(&off).and_then(Option::as_ref) {
            Some(Ok(page)) if buf.len() == BLOCK => {
                buf.copy_from_slice(page.as_ref());
                Ok(())
            }
            Some(Ok(_)) => Err(DiskError::OutOfRange),
            Some(Err(e)) => Err(*e),
            None => self.disk.read(off, buf),
        };
        if result.is_ok() {
            self.observe(off, buf);
        } else if off == 0 || off / BLOCK as u64 == self.label.pool_blocks - 1 {
            self.fault = true;
        }
        result
    }
    fn write(&mut self, _: u64, _: &[u8]) -> Result<(), DiskError> {
        Err(DiskError::Io)
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        Err(DiskError::Io)
    }
}

struct Job {
    /// None on a read-only mount, which keeps `commit` selected.
    pin: Option<ScrubPin>,
    commit: u64,
    slots: Rc<RefCell<Slots>>,
    future: Pin<Box<dyn Future<Output = Result<Observation, Error>>>>,
}

/// Drop to cancel. A failed or expired pass never yields positive
/// evidence. Disk clones must refer to the same serialized device.
#[derive(Default)]
pub struct Scan {
    job: Option<Job>,
}
impl Job {
    fn valid<D: Disk>(&self, pool: &Pool<D>) -> bool {
        match &self.pin {
            Some(pin) => pin.valid(pool),
            None => {
                !pool.failed && pool.mode() == Mode::ReadOnly && pool.last_commit() == self.commit
            }
        }
    }
}

impl Scan {
    pub fn step<D: Disk + Clone + 'static>(
        &mut self,
        pool: &mut Pool<D>,
        budget: usize,
    ) -> Result<Option<Observation>, Error> {
        if !(1..=CheckSteps::MAX_BUDGET).contains(&budget) {
            return Err(Error::Invalid);
        }
        if self.job.as_ref().is_some_and(|job| !job.valid(pool)) {
            self.job = None;
            return Err(Error::Busy);
        }
        if self.job.is_none() {
            let pin = if pool.mode() == Mode::ReadOnly && !pool.failed {
                None
            } else {
                Some(pool.pin_scrub()?)
            };
            let cut = Cut::of(pool)?;
            let commit = cut.commit;
            let slots = Rc::new(RefCell::new(Slots::new()));
            let label = pool.label;
            let ring = pool.ring.clone();
            let mut hash = blake3::Hasher::new();
            hash.update(b"KuraFS retained cut v1");
            hash.update(&cut.pool);
            hash.update(&cut.device);
            hash.update(&cut.commit.to_le_bytes());
            let mut view = pool.scan_view(|disk| Reader {
                disk,
                slots: slots.clone(),
                label,
                ring,
                hash,
                count: 0,
                fault: false,
            });
            self.job = Some(Job {
                pin,
                commit,
                slots,
                future: Box::pin(async move {
                    let observed =
                        checked_header(view.store.disk_mut()).map_err(|why| match why {
                            crate::OpenError::Disk(e) => Error::Disk(e),
                            _ => Error::ReadOnly,
                        })?;
                    if observed != label {
                        return Err(Error::ReadOnly);
                    }
                    crate::check::checkpoint().await;
                    view.confirm_ledger(Mode::ReadOnly)?;
                    let ledger = view.store.chunks().ledger().generation;
                    let report = view.check_inner().await?;
                    let reader = view.store.disk_mut();
                    Ok(Observation {
                        cut,
                        digest: *reader.hash.finalize().as_bytes(),
                        header_fault: reader.fault || reader.count != COPIES * RING_SLOTS,
                        report,
                        ledger,
                    })
                }),
            });
        }
        let job = self.job.as_mut().ok_or(Error::Invalid)?;
        // Take slot preimages before polling. Retain the earliest value
        // even if the foreground has wrapped around the ring again.
        pool.handoff_slots(&mut job.slots.borrow_mut());
        let mut cx = Context::from_waker(Waker::noop());
        for _ in 0..budget {
            if let Poll::Ready(result) = job.future.as_mut().poll(&mut cx) {
                let valid = job.valid(pool);
                self.job = None;
                return if valid {
                    result.map(Some)
                } else {
                    Err(Error::Busy)
                };
            }
        }
        Ok(None)
    }
}
