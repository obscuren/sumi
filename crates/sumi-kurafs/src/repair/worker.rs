//! Run one deferred repair across foreground dispatch turns. A job owns
//! its read-only view. Every turn checks that the original queue, cut and
//! head still match. No publication lock or writable handle spans turns.

use super::{fallback::Source, queue::Request};
use crate::{
    Disk, Error, Event, ObjKind, Pool, VolId,
    data::{decode_extent, extent_key},
    format::{KIND_DATA, STAGE6},
    health::Cut,
    pool::{Charge, checked_header},
    snapshot::View,
    store::Rewrite,
};
use alloc::{boxed::Box, sync::Arc};
use core::{
    future::Future,
    pin::Pin,
    task::{Context, Poll, Waker},
};

/// Verified confirms an exact in-place repair. Relocated publishes a
/// fresh live extent and leaves every historical hold intact.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepairProgress {
    Idle,
    Checking,
    Stale,
    Blocked,
    AlreadyGood,
    NoSource,
    Verified,
    Relocated,
}

enum Proof {
    Current(Option<VolId>, Option<Box<Source>>, Option<Charge>),
    NoSource(VolId),
    Refused(RepairProgress),
}

struct Job {
    session: Arc<()>,
    request: Request,
    proof: Pin<Box<dyn Future<Output = Result<Proof, Error>>>>,
}

/// A single ongoing repair. Dropping the worker cancels its proof and
/// leaves the request queued. The next worker starts from fresh evidence.
#[derive(Default)]
pub struct RepairWorker {
    job: Option<Job>,
}

impl RepairWorker {
    /// Advance up to 64 proof checkpoints, then at most one serialized
    /// repair and readback. The disk clone must provide a read handle to
    /// the same backing device, as for Pool::recovery_read_view.
    pub fn step<D: Disk + Clone + 'static>(
        &mut self,
        pool: &mut Pool<D>,
        budget: usize,
    ) -> Result<RepairProgress, Error> {
        self.step_at(pool, budget, 0)
    }

    /// As [`step`](Self::step), dating any verification the repair
    /// completes with wall time the caller validated against its
    /// high-water mark, as for scrub timing. Pass zero when unknown.
    pub fn step_at<D: Disk + Clone + 'static>(
        &mut self,
        pool: &mut Pool<D>,
        budget: usize,
        utc_ns: u64,
    ) -> Result<RepairProgress, Error> {
        let head = pool.store.repairs.front();
        let progress = self.advance(pool, budget, utc_ns)?;
        // Only a consumed hint can be deferred. A busy view or an
        // interrupted proof leaves the request at the front for retry.
        // The queue itself records a proof that a newer cut retired.
        if let Some(request) = head
            && matches!(
                progress,
                RepairProgress::NoSource | RepairProgress::Blocked | RepairProgress::Stale
            )
            && !pool.is_failed()
        {
            pool.store.repairs.defer(request);
        }
        Ok(progress)
    }

    fn advance<D: Disk + Clone + 'static>(
        &mut self,
        pool: &mut Pool<D>,
        budget: usize,
        utc_ns: u64,
    ) -> Result<RepairProgress, Error> {
        pool.writable()?;
        if !(1..=crate::CheckSteps::MAX_BUDGET).contains(&budget) {
            return Err(Error::Invalid);
        }
        let head = pool.store.repairs.front();
        // A changed failure reason on the same target keeps the proof.
        if let Some(job) = &self.job
            && (!head.is_some_and(|h| h.same_target(&job.request))
                || !pool.store.repairs.owns(&job.session)
                || pool.uncommitted())
        {
            self.job = None;
            return Ok(RepairProgress::Stale);
        }
        let Some(request) = head else {
            return Ok(RepairProgress::Idle);
        };
        if !STAGE6 || pool.uncommitted() || pool.has_background_work() {
            return Ok(RepairProgress::Blocked);
        }
        if self.job.is_none() {
            let mut view = match pool.repair_read_view() {
                Ok(view) => view,
                Err(Error::Busy) => return Ok(RepairProgress::Blocked),
                Err(e) => return Err(e),
            };
            pool.store.repairs.begin(request);
            self.job = Some(Job {
                session: pool.store.repairs.session(),
                request,
                proof: Box::pin(async move {
                    let f = request.finding;
                    let identity = match f.file {
                        Some(file) => {
                            let mut volumes =
                                view.vols.live.iter().filter(|(_, v)| v.uuid == file.volume);
                            let Some((&id, _)) = volumes.next() else {
                                return Ok(Proof::Refused(RepairProgress::Stale));
                            };
                            if volumes.next().is_some() {
                                return Ok(Proof::Refused(RepairProgress::Stale));
                            }
                            Some((id, file))
                        }
                        None => None,
                    };
                    let fallback = view.repair_authority(&f.pointer, identity).await?;
                    match view.confirm_file(request, identity.map(|(id, _)| id)) {
                        Ok(()) => (),
                        Err(Error::Busy | Error::NotFound) => {
                            return Ok(Proof::Refused(RepairProgress::Stale));
                        }
                        Err(e) => return Err(e),
                    }
                    let mut charge = None;
                    if let Some((id, file)) = identity
                        && file.snapshot.is_none()
                        && view
                            .store
                            .chunks()
                            .excluded(f.fault.physical, u64::from(f.pointer.blocks))
                    {
                        charge = match view
                            .project_evacuation(VolId(id), file, f.pointer, fallback.as_ref())
                            .await
                        {
                            Ok(charge) => charge,
                            Err(Error::Busy | Error::NoSpace) => {
                                return Ok(Proof::Refused(RepairProgress::Blocked));
                            }
                            Err(Error::NotFound) => {
                                return Ok(Proof::NoSource(VolId(id)));
                            }
                            Err(e) => return Err(e),
                        };
                    }
                    let live = identity
                        .filter(|(_, f)| f.snapshot.is_none())
                        .map(|(id, _)| VolId(id));
                    Ok(Proof::Current(live, fallback.map(Box::new), charge))
                }),
            });
        }
        let job = self.job.as_mut().ok_or(Error::Invalid)?;
        let mut cx = Context::from_waker(Waker::noop());
        for _ in 0..budget {
            if let Poll::Ready(result) = job.proof.as_mut().poll(&mut cx) {
                self.job = None;
                // From this point through flush and readback the original
                // pool is exclusively borrowed. No yield or foreground work.
                pool.store.repairs.pop();
                match result {
                    Ok(Proof::Current(live, source, charge)) => {
                        return pool.complete_repair(
                            request,
                            live,
                            source.as_deref(),
                            charge,
                            utc_ns,
                        );
                    }
                    Ok(Proof::NoSource(vol)) => {
                        pool.store.repairs.require_rescan();
                        // Unreachable today: advance() retires a job on any commit; guards a future yield.
                        if Cut::of(pool).is_ok_and(|c| c == request.cut) && !pool.uncommitted() {
                            pool.note_no_source(&request.finding, Some(vol));
                        }
                        return Ok(RepairProgress::NoSource);
                    }
                    Ok(Proof::Refused(progress)) => {
                        pool.store.repairs.require_rescan();
                        return Ok(progress);
                    }
                    Err(e) => {
                        // This was an ownership or admission failure on an
                        // unchanged cut. No more mutations until a checked
                        // reopen, even if the foreground is still active.
                        pool.failed = true;
                        return if matches!(e, Error::Disk(crate::DiskError::Gone)) {
                            Err(e)
                        } else {
                            Ok(RepairProgress::Blocked)
                        };
                    }
                }
            }
        }
        Ok(RepairProgress::Checking)
    }
}

impl<D: Disk> Pool<D> {
    /// Bind an observation from a file read to the exact published file
    /// version. The ownership walk has checked the trees independently.
    fn confirm_file(&mut self, request: Request, id: Option<u64>) -> Result<(), Error> {
        let f = request.finding;
        if Cut::of(self)? != request.cut || f.commit != self.last_commit() {
            return Err(Error::Busy);
        }
        let Some(file) = f.file else {
            return if f.pointer.kind == KIND_DATA {
                Err(Error::Busy)
            } else {
                Ok(())
            };
        };
        let id = id.ok_or(Error::Busy)?;
        let root = match file.snapshot {
            None => None,
            Some(number) => {
                let s = self
                    .history
                    .catalogue
                    .rows
                    .get(&(id, number))
                    .ok_or(Error::Busy)?;
                if s.drain.is_some() || s.volume != file.volume {
                    return Err(Error::Busy);
                }
                Some(s.root)
            }
        };
        let view = View {
            vol: VolId(id),
            root,
        };
        let inode = self.view_inode(view, file.object)?;
        if inode.kind != ObjKind::File
            || inode.data_gen != file.data_generation
            || inode.size != file.length
            || inode.uid != file.owner
            || file.offset >= inode.size
        {
            return Err(Error::Busy);
        }
        let bytes = self
            .view_get(view, &extent_key(file.object, file.offset))?
            .ok_or(Error::Busy)?;
        if decode_extent(file.offset, &bytes) != Ok(f.pointer) {
            return Err(Error::Busy);
        }
        Ok(())
    }

    /// Record the full unit. A checksum for 128 KiB cannot identify a
    /// particular bad sector. The incident is the ledger transition.
    fn retire_replica(&mut self, request: Request, what: crate::DamageKind) -> Result<(), Error> {
        use crate::format::ledger::{Device, Exclusion, Reason, publish};
        if checked_header(self.store.disk_mut()) != Ok(self.label) {
            return Err(Error::ReadOnly);
        }
        let device = Device {
            pool: self.label.pool_uuid,
            device: self.selected_device()?.uuid,
            blocks: self.label.pool_blocks,
        };
        let current = self.store.chunks().ledger().clone();
        let entry = Exclusion {
            start: request.finding.fault.physical,
            blocks: u64::from(request.finding.pointer.blocks),
            incident: current.generation,
            occurrences: 2,
            reason: match what {
                crate::DamageKind::Unreadable => Reason::Io,
                crate::DamageKind::Checksum => Reason::Checksum,
                _ => return Err(Error::Invalid),
            },
        };
        publish::append(self.store.disk_mut(), device, &current, entry)?;
        Ok(())
    }

    fn complete_repair(
        &mut self,
        request: Request,
        live: Option<VolId>,
        source: Option<&Source>,
        charge: Option<Charge>,
        utc_ns: u64,
    ) -> Result<RepairProgress, Error> {
        let f = request.finding;
        if Cut::of(self)? != request.cut
            || self.uncommitted()
            || self.ring.blind()
            || self.space_rebuilt.is_some()
            || !self.store.space().held().is_empty()
            || checked_header(self.store.disk_mut()) != Ok(self.label)
            || self.confirm_ledger(crate::Mode::ReadWrite).is_err()
        {
            self.failed = true;
            return Ok(RepairProgress::Blocked);
        }
        // Retirement forbids even an exact in-place rewrite. Keep the
        // finding unresolved until a fresh allocation can replace it.
        if self
            .store
            .chunks()
            .excluded(f.fault.physical, u64::from(f.pointer.blocks))
        {
            self.store.repairs.require_rescan();
            let Some(file) = f.file.filter(|f| f.snapshot.is_none()) else {
                return Ok(RepairProgress::Blocked);
            };
            return match self.evacuate_live(file, f.pointer, source, charge) {
                Ok(_) => {
                    self.note_relocated(&f, live, utc_ns);
                    Ok(RepairProgress::Relocated)
                }
                Err(Error::Busy | Error::NoSpace) if !self.failed => Ok(RepairProgress::Blocked),
                Err(Error::NotFound) if !self.failed => {
                    self.note_no_source(&f, live);
                    Ok(RepairProgress::NoSource)
                }
                Err(e) => {
                    self.failed = true;
                    Err(e)
                }
            };
        }
        match self.store.rewrite_replica(&f.pointer, f.fault, source) {
            Ok(outcome @ (Rewrite::Verified(other) | Rewrite::AlreadyGood(other))) => {
                if let Some(new_fault) = other {
                    self.store.repairs.observe(f.pointer, new_fault, f.file);
                }
                let written = matches!(outcome, Rewrite::Verified(_));
                self.note_rewrite(&f, live, other, written, utc_ns);
                if written {
                    self.events.push(Event::Repaired {
                        addr: f.pointer.addr,
                    });
                    Ok(RepairProgress::Verified)
                } else {
                    Ok(RepairProgress::AlreadyGood)
                }
            }
            Ok(Rewrite::Repeated(what)) => {
                // Both readbacks followed an acknowledged flush and the
                // original proof is still serialized. Stop the writer even
                // on a successfully published hold. Only a fresh admission
                // may use the changed allocator, or retry a different job.
                self.failed = true;
                self.note_repair_failed(&f, live);
                self.retire_replica(request, what)?;
                Err(if what == crate::DamageKind::Unreadable {
                    Error::Disk(crate::DiskError::Io)
                } else {
                    crate::pool::damaged(f.pointer.addr, what)
                })
            }
            Ok(Rewrite::NoSource) => {
                self.store.repairs.require_rescan();
                self.note_no_source(&f, live);
                Ok(RepairProgress::NoSource)
            }
            Err(e) => {
                self.note_repair_failed(&f, live);
                // In doubt, prohibit all further mutations until reopen.
                self.failed = true;
                Err(e)
            }
        }
    }
}
