//! Stage 6 pool maintenance under `kura.maintenance` (plan 6I-5, design
//! Q6–Q8). An approval names one mount, pool and committed revision. The
//! legacy management path is not used: its preliminary commit would turn a
//! read-only diagnosis into a publication. Service storage stays out (owner
//! ruling 2026-12-18): copy and protection controls refuse every volume that
//! is not ordinary file storage.
mod check;
mod report;
mod system;
pub use check::Checks;

use super::{Approval, Arc, Fs, PREVIEW_MAX, TTL, denied, status};
use alloc::{boxed::Box, format, string::String};
use sumi_abi::Stamp;
use sumi_kurafs::{
    Disk, VolId, VolumeKind,
    protection::{Conversion, ConversionAction, CopyPolicy, Preview},
    scrub::{Phase, ScrubAction, ScrubRecord},
};
use sumi_proto::{
    BAD_MESSAGE, BUSY, EXISTS, IO, NOT_FOUND, Status,
    kura::{Control, Op, Page, Prepare, REPORT_MAX, Request, Row},
};

/// The three clocks of an approved request. `now` is the raw wall time the
/// commit policy uses. `wall` is the validated wall time (zero when the
/// clock is invalid or ran backward) that persisted ages and scrub records
/// use (design Q6–Q8: "validated wall time for persisted age"). `clock` is
/// monotonic and bounds approvals and checks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Clocks {
    pub now: u64,
    pub wall: u64,
    pub clock: u64,
}

#[derive(Debug)]
pub(super) struct Target {
    volume: VolId,
    policy: CopyPolicy,
    job: Option<Conversion>,
}

impl Target {
    /// The same volume, policy and job. A running job's position and
    /// counters are not part of what was approved: a pause or cancel
    /// names the job, and the engine checks the row it is handed. This is
    /// belt and braces: the exact-commit binding already means no step can
    /// have moved the job, since every step publishes.
    fn same(&self, other: &Self) -> bool {
        let id = |j: &Option<Conversion>| {
            j.map(|c| {
                (
                    c.operation,
                    c.root,
                    c.generation,
                    c.copies,
                    c.paused,
                    c.started,
                )
            })
        };
        self.volume == other.volume
            && self.policy == other.policy
            && id(&self.job) == id(&other.job)
    }
}

#[derive(Debug)]
pub(super) enum Plan {
    Status,
    Check,
    Scrub(Option<ScrubRecord>),
    Volume(Target, Option<Box<Preview>>),
    /// `kura system` (6L-3).
    System(system::SystemPlan),
}

impl Plan {
    /// Keep the approved action visible in the three 56-column rows of
    /// the trusted prompt, including the caller prefix and a 64-byte name.
    pub(super) fn preview(&self, q: &Request, revision: u64) -> String {
        let name = &q.volume;
        match self {
            Self::System(s) => s.preview(q, revision),
            Self::Scrub(_) => format!(
                "{} at commit {revision}. Automatic repairs use verified copies only.",
                q.description()
            ),
            Self::Volume(target, preview) => {
                let single = target.policy.copies == 1;
                if q.op == Op::Copies {
                    let direction = if single { "raise" } else { "reduce" };
                    return format!("{direction} copies on {name} to {} for new data", q.value);
                }
                if let Some(p) = preview {
                    // The policy already names the target; the conversion follows it.
                    let direction = if single {
                        "reduce to 1 copy"
                    } else {
                        "raise to 2 copies"
                    };
                    return format!(
                        "{direction} {name} {} B new data, keep history",
                        p.replacement_data
                    );
                }
                if q.op == Op::Protect {
                    let count = if single { "one copy" } else { "two copies" };
                    return match Control::try_from(q.value) {
                        Ok(Control::Resume) => format!("resume conversion {name} to {count}"),
                        Ok(Control::Pause) => format!("pause conversion {name} to {count}"),
                        _ => format!("cancel conversion {name} to {count}, keep completed work"),
                    };
                }
                format!("preview copies on {name}")
            }
            _ => format!("Kura {} at commit {revision}.", q.description()),
        }
    }
}

pub(super) fn report(revision: u64, poll: u64, text: String) -> Result<Page, Status> {
    if text.len() > REPORT_MAX {
        return Err(BAD_MESSAGE);
    }
    Ok(Page {
        revision,
        next: 0,
        row: Row::Report { poll, text },
    })
}

/// None to start; else the control's action on a running job.
fn action<A>(q: &Request, [pause, resume, cancel]: [A; 3]) -> Result<Option<A>, Status> {
    Ok(match Control::try_from(q.value)? {
        Control::Start => None,
        Control::Pause => Some(pause),
        Control::Resume => Some(resume),
        Control::Cancel => Some(cancel),
    })
}

/// Whether `control` fits the job's state (`paused`, None with no job). A misfit is lasting,
/// so it is never `BUSY` (kept for a moved revision, an uncommitted pool or a request in
/// flight, which clear by themselves): `EXISTS` when the job runs already or is already as
/// asked, `NOT_FOUND` when there is no job to pause, resume or cancel.
fn check_control(control: Control, paused: Option<bool>) -> Result<(), Status> {
    match (control, paused) {
        (Control::Start, None)
        | (Control::Pause, Some(false))
        | (Control::Resume, Some(true))
        | (Control::Cancel, Some(_)) => Ok(()),
        (_, None) => Err(NOT_FOUND),
        (_, Some(_)) => Err(EXISTS),
    }
}

/// Whether a conversion may start from preview `p`: `EXISTS` with nothing to convert,
/// `DAMAGED` while a live mapping has a quarantined copy (it waits for a repair, not time).
fn check_start(p: &Preview) -> Result<(), Status> {
    if p.remaining_extents == 0 {
        return Err(EXISTS);
    }
    if p.excluded_extents != 0 {
        return Err(sumi_proto::DAMAGED);
    }
    Ok(())
}

impl<D: Disk> Fs<D> {
    /// Resolve only volume descriptors: no owner paths, no service
    /// storage, no sealed system image.
    fn maintenance_target(&mut self, q: &Request) -> Result<Target, Status> {
        if q.volume.starts_with("service/") || q.volume == crate::SYS_VOLUME {
            return Err(denied());
        }
        let v = self
            .pool
            .volumes()
            .map_err(status)?
            .into_iter()
            .find(|v| v.name == q.volume)
            .ok_or(NOT_FOUND)?;
        if v.kind != VolumeKind::File {
            return Err(denied());
        }
        Ok(Target {
            volume: v.id,
            policy: self.pool.copy_policy(v.id).map_err(status)?,
            job: self.pool.conversion(v.id).map_err(status)?,
        })
    }

    /// A personal connection reads the public state, or the revision a
    /// later approval binds to. Nothing else runs without privd.
    pub(super) fn personal_maintenance(&mut self, q: &Request) -> Result<Page, Status> {
        q.validate()?;
        match q.op {
            Op::Health => Ok(self.health()),
            Op::PoolStatus => {
                let revision = self.pool.last_commit();
                if q.revision != 0 && q.revision != revision {
                    return Err(BUSY);
                }
                Ok(Page {
                    revision,
                    next: 0,
                    row: Row::End,
                })
            }
            _ => Err(denied()),
        }
    }

    pub(super) fn prepare_maintenance(
        &mut self,
        p: Prepare,
        clock: u64,
    ) -> Result<Approval, Status> {
        let q = &p.request;
        let revision = self.pool.last_commit();
        // A poll is never a privd target: it rides the poller's own stamp.
        if p.pid == 0 || q.op == Op::Check && q.value != 0 {
            return Err(denied());
        }
        // Reads (the status, the system list) take an unsaved pool as it is.
        let reads = matches!(q.op, Op::PoolStatus | Op::Systems);
        if q.revision != 0 && q.revision != revision || !reads && self.pool.dirty() {
            return Err(BUSY);
        }
        let plan = match q.op {
            Op::PoolStatus => Plan::Status,
            Op::Check => Plan::Check,
            Op::Scrub => {
                let current = self.pool.scrub_status();
                let paused = current.and_then(|s| match s.phase {
                    Phase::Active => Some(false),
                    Phase::Paused => Some(true),
                    _ => None,
                });
                check_control(Control::try_from(q.value)?, paused)?;
                Plan::Scrub(current)
            }
            Op::Copies | Op::Protect | Op::Protection => {
                let target = self.maintenance_target(q)?;
                if q.op == Op::Copies && q.value == u64::from(target.policy.copies) {
                    return Err(EXISTS);
                }
                let mut preview = None;
                if q.op == Op::Protect {
                    let control = Control::try_from(q.value)?;
                    check_control(control, target.job.map(|c| c.paused))?;
                    if control == Control::Start {
                        let p = self
                            .pool
                            .preview_conversion(target.volume)
                            .map_err(status)?;
                        check_start(&p)?;
                        preview = Some(Box::new(p));
                    }
                }
                Plan::Volume(target, preview)
            }
            op if op.system() => Plan::System(self.prepare_system(q)?),
            _ => return Err(BAD_MESSAGE),
        };
        let approval = Approval {
            grant: p,
            maintenance: Some((self.identity.clone(), Box::new(plan))),
            clean: None,
            purge: None,
            revision,
            uuid: Some(self.pool.uuid()),
            retry: false,
            expires: clock.checked_add(TTL).ok_or(BUSY)?,
        };
        if approval.preview().0.len() > PREVIEW_MAX {
            return Err(BAD_MESSAGE);
        }
        Ok(approval)
    }

    /// The caller already checked the complete request, the stamp, the
    /// mount, the pool, the committed revision and the grant's lifetime.
    pub(super) fn consume_maintenance(
        &mut self,
        plan: Plan,
        s: &Stamp,
        q: &Request,
        at: Clocks,
        checks: Option<&mut Checks>,
    ) -> Result<Page, Status> {
        let Clocks { now, wall, clock } = at;
        if matches!(plan, Plan::Status) {
            // An abandoned check is not reported active past its deadline.
            let active = checks.is_some_and(|c| {
                c.expire(clock);
                c.active()
            });
            return self.pool_report(wall, active);
        }
        let plan = match plan {
            Plan::System(s) if !s.changes() => return self.consume_system(s),
            plan => plan,
        };
        if self.pool.is_failed() {
            return Err(IO);
        }
        // Every change, a `kura system` choice too, waits for the commit.
        if self.pool.dirty() {
            return Err(BUSY);
        }
        let id = match plan {
            Plan::Check => {
                let checks = checks.ok_or(BAD_MESSAGE)?;
                return self.begin_check(checks, s, q, clock);
            }
            Plan::Scrub(prior) => {
                if self.pool.scrub_status() != prior {
                    return Err(BUSY);
                }
                let actions = [ScrubAction::Pause, ScrubAction::Resume, ScrubAction::Cancel];
                let record = if let Some(a) = action(q, actions)? {
                    self.pool.control_scrub(prior.ok_or(BUSY)?, a, wall)
                } else {
                    self.pool.start_scrub((self.random_id)()?, wall)
                }
                .map_err(status)?;
                record.operation
            }
            Plan::Volume(target, preview) => {
                let current = self.maintenance_target(q)?;
                if !current.same(&target) {
                    return Err(BUSY);
                }
                let v = current.volume;
                let copies = current.policy.copies;
                // Commit times come from the validated wall clock (design Q6–Q8).
                match q.op {
                    Op::Protection => {
                        let p = self.pool.preview_conversion(v).map_err(status)?;
                        return report::protection(&p, current.job);
                    }
                    Op::Copies => {
                        let new = u8::try_from(q.value).map_err(|_| BAD_MESSAGE)?;
                        self.pool
                            .set_copy_policy(v, current.policy, new, new < copies, wall)
                            .map_err(status)?;
                    }
                    Op::Protect => {
                        use ConversionAction as A;
                        if let Some(a) = action(q, [A::Pause, A::Resume, A::Cancel])? {
                            self.pool
                                .control_conversion(v, current.job.ok_or(BUSY)?, a, wall)
                                .map_err(status)?;
                        } else {
                            // start_conversion remeasures and compares the whole approved preview.
                            self.pool
                                .start_conversion(
                                    v,
                                    preview.as_deref().ok_or(BUSY)?,
                                    (self.random_id)()?,
                                    copies == 1,
                                    wall,
                                )
                                .map_err(status)?;
                        }
                    }
                    _ => return Err(BAD_MESSAGE),
                }
                current.policy.volume
            }
            Plan::System(s) => return self.consume_system(s),
            Plan::Status => return Err(BAD_MESSAGE),
        };
        self.changed = 0;
        self.rearm(now);
        let commit = self.pool.last_commit();
        Ok(Page {
            revision: commit,
            next: 0,
            row: Row::Applied { id, commit },
        })
    }
}

impl<D: Disk> Fs<D> {
    /// The recovery console's read-only inspection (KuraFS 6J-7; recovery contract "Menu and
    /// confirmation": "Inspection and `kura check` never write"), answered by `kurafsd`'s
    /// rescue mode on a connection to its read-only tree, with no approval: in rescue there is
    /// no `privd`, and physical access to the console is what the contract trusts for reads.
    /// Only on a read-only mount (else `ACCESS_DENIED`, before anything is read):
    ///
    /// - `Health`: the public state, as any caller gets it;
    /// - with `admin_reads` only (`sumi_rescue::ADMIN_READS`, off pending the owner: ruling 20
    ///   lets the passwordless console read only what is open to everyone, and damage details
    ///   are administrators' alone; otherwise `ACCESS_DENIED`):
    ///   - `PoolStatus`: the administrator's summary (`kura status --details`), at the mount's
    ///     commit (a request naming another revision is `BUSY`);
    ///   - `Check` with no token (`value` 0): a new read-only check session, its token taken
    ///     from `random`, attached to `conn` at once (closing it before the first poll ends
    ///     it); with a token: one poll of the starter's session on `conn`, as a `/home` poll is
    ///     (only the starter's stamp and token advance it). On a read-only mount the fault a
    ///     check diagnoses is noted in memory only, as any read-only finding is (6I-10);
    /// - anything else, `ACCESS_DENIED`.
    ///
    /// Nothing here writes: a read-only pool cannot (`Mode::ReadOnly`), and rescue mode's disk
    /// refuses every write below it (K-R2).
    #[allow(clippy::too_many_arguments)]
    pub fn inspect_read_only(
        &mut self,
        checks: &mut Checks,
        conn: u64,
        s: &Stamp,
        q: &Request,
        admin_reads: bool,
        wall: u64,
        clock: u64,
        random: impl FnOnce() -> Result<[u8; 16], Status>,
    ) -> Result<Page, Status>
    where
        D: Clone + 'static,
    {
        q.validate()?;
        if self.pool.mode() != sumi_kurafs::Mode::ReadOnly {
            return Err(denied());
        }
        match q.op {
            Op::Health => Ok(self.health()),
            _ if !admin_reads => Err(denied()),
            Op::PoolStatus => {
                if q.revision != 0 && q.revision != self.pool.last_commit() {
                    return Err(BUSY);
                }
                checks.expire(clock);
                self.pool_report(wall, checks.active())
            }
            // No `is_failed` refusal as online: only a write fails a pool (`Pool::commit`,
            // `settled`), and a read-only pool refuses every write first.
            Op::Check if q.value == 0 => {
                let page = self.begin_check_with(checks, s, q, clock, random()?)?;
                checks.attach(conn);
                Ok(page)
            }
            Op::Check => self.poll_check_on(checks, conn, s, q, clock),
            _ => Err(denied()),
        }
    }
}

impl Approval {
    /// Until when this unconsumed approval holds publishing maintenance.
    /// A maintenance approval binds the exact committed revision, so the
    /// server takes no scrub, repair, conversion or history turn while one
    /// waits for its password box, at most one approval lifetime (K-I2).
    /// None for any other approval, and from its expiry on.
    pub fn holds_maintenance(&self, clock: u64) -> Option<u64> {
        (self.maintenance.is_some() && clock < self.expires).then_some(self.expires)
    }
}

/// Whether `mount` is this server's mounted instance.
pub(super) fn same_mount<D: Disk>(fs: &Fs<D>, mount: &Arc<()>) -> bool {
    Arc::ptr_eq(mount, &fs.identity)
}

#[cfg(test)]
mod tests;
