//! Management flows through a live /home connection or a single-use
//! approval prepared on privd's private node. All authority comes from
//! the opener, the sender stamp or the private control capability.
mod maintenance;
use crate::{Fs, Node, point_name, status};
use alloc::sync::Arc;
use alloc::vec::Vec;
use alloc::{
    format,
    string::{String, ToString},
};
pub use maintenance::{Checks, Clocks};
use sumi_kurafs::{CleanPlan, purge};
use sumi_kurafs::{Disk, Edit, Owner, ROOT_OBJ, SnapshotKind, VolumeInfo, VolumeKind};
use sumi_proto::{
    BAD_MESSAGE, BUSY, EXISTS, IO, NOT_EMPTY, NOT_FOUND, Status, from_error,
    kura::{Op, Page, Prepare, Request, Row},
};

const TTL: u64 = 120_000_000_000;
/// The trusted prompt's three rows (privd shows at most this much).
const PREVIEW_MAX: usize = 672;
fn denied() -> Status {
    from_error(sumi_abi::Error::AccessDenied)
}
fn managed(name: &str) -> bool {
    name.strip_prefix("data/")
        .is_some_and(|s| !s.is_empty() && !s.contains('/'))
}
#[derive(Debug)]
pub struct Approval {
    grant: Prepare,
    /// The mount it was prepared on, and the maintenance it approves.
    maintenance: Option<(Arc<()>, alloc::boxed::Box<maintenance::Plan>)>,
    clean: Option<CleanPlan>,
    purge: Option<(VolumeInfo, String, purge::Review)>,
    revision: u64,
    uuid: Option<[u8; 16]>,
    retry: bool,
    expires: u64,
}
impl Approval {
    /// Until when this unconsumed approval holds background publication
    /// (K-I2; KuraFS 6G-R). Every approval binds the exact committed
    /// revision it was prepared at, and [`Fs::consume_with`] answers `BUSY`
    /// once the pool has moved: maintenance, a change (clean, purge, quota,
    /// a volume, a snapshot) and an approved read (usage, info, a snapshot
    /// list) alike. So while one waits for its password box the server
    /// takes no scrub, repair, conversion, history or health turn and no
    /// commit that only background work asked for: at most one approval
    /// lifetime, within `kurafsd`'s hold budget. None from its expiry on.
    pub fn holds_background(&self, clock: u64) -> Option<u64> {
        (clock < self.expires).then_some(self.expires)
    }
    pub fn preview(&self) -> sumi_proto::kura::Preview {
        let q = &self.grant.request;
        if let Some((_, plan)) = &self.maintenance {
            return sumi_proto::kura::Preview(plan.preview(q, self.revision));
        }
        if let Some((_, _, r)) = &self.purge {
            return sumi_proto::kura::Preview(format!(
                "purge '{}' tree uid {:?} live + {} saves. Lose ALL users' rewind {}-{}. Wipe exclusive blocks. {} shared stay.",
                q.volume,
                r.owners,
                r.points.len(),
                r.oldest,
                r.newest,
                r.shared_blocks
            ));
        }
        let Some(p) = &self.clean else {
            return sumi_proto::kura::Preview(if self.retry {
                String::from("read prior Kura result")
            } else {
                format!("Kura {}", q.description())
            });
        };
        let owners = p
            .owners()
            .map(|u| u.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let text = if p.points().is_empty() {
            let scope = if p.recursive() { "tree" } else { "file" };
            format!(
                "remove {scope} '{}' ({} items, {} B, uid {owners})",
                q.volume,
                p.entries().len(),
                p.bytes()
            )
        } else {
            let when = if q.value == 0 {
                String::new()
            } else {
                format!(
                    " before {}-{:02}-{:02} UTC",
                    q.value / 10000,
                    q.value / 100 % 100,
                    q.value % 100
                )
            };
            format!(
                "remove {} automatic cuts of {}{when} ({} unique B, uid {owners})",
                p.points().len(),
                q.volume,
                p.bytes()
            )
        };
        sumi_proto::kura::Preview(text)
    }
}
impl<D: Disk> Fs<D> {
    fn selection(&mut self, q: &Request) -> Result<Option<CleanPlan>, Status> {
        if !matches!(q.op, Op::Clean | Op::Trim) {
            return Ok(None);
        }
        let v = self.target(0, q, true)?.ok_or(NOT_FOUND)?;
        if v.kind != VolumeKind::File
            || v.name.starts_with("service/")
            || matches!(
                q.volume.as_str(),
                "/var/private" | "/var/state" | "/var/state/kurafsd"
            )
            || q.volume.starts_with("/var/private/")
            || q.volume.starts_with("/var/state/kurafsd/")
        {
            return Err(denied());
        }
        let cutoff = if q.op == Op::Trim {
            Some(sumi_proto::kura::cutoff(q.value)?)
        } else {
            None
        };
        self.pool
            .clean_plan(v.id, &q.volume, cutoff)
            .map(Some)
            .map_err(status)
    }
    fn cleaned(&mut self, p: &CleanPlan) {
        let vol = p.volume();
        for e in p.entries() {
            if let Ok(name) = core::str::from_utf8(&e.name) {
                self.watch_name(
                    Node::In { vol, obj: e.parent },
                    sumi_proto::dir::watch::REMOVE,
                    e.object,
                    name,
                    "",
                );
            }
            self.watch_removed(Node::In { vol, obj: e.object });
        }
    }
}

impl<D: Disk> Fs<D> {
    fn target(&mut self, uid: u32, q: &Request, admin: bool) -> Result<Option<VolumeInfo>, Status> {
        let mut own = None;
        let mut named = None;
        for v in self.pool.volumes().map_err(status)? {
            if v.kind == VolumeKind::Service {
                continue;
            }
            if matches!(q.op, Op::Clean | Op::Purge) {
                if q.volume
                    .strip_prefix('/')
                    .and_then(|s| s.strip_prefix(&v.name))
                    .is_some_and(|rest| rest.starts_with('/'))
                {
                    if named.is_some() {
                        return Err(denied());
                    }
                    named = Some(v.clone());
                }
            } else if v.name == q.volume {
                named = Some(v.clone());
            }
            if v.name.starts_with("home/")
                && self.pool.stat(v.id, ROOT_OBJ).map_err(status)?.uid == uid
            {
                if own.is_some() {
                    return Err(IO);
                }
                own = Some(v);
            }
        }
        if q.op == Op::Volumes {
            return Ok(None);
        }
        if !admin
            && (!matches!(
                q.op,
                Op::Usage | Op::Save | Op::Drop | Op::Info | Op::Points
            ) || !q.volume.is_empty() && !own.as_ref().is_some_and(|v| v.name == q.volume))
        {
            return Err(denied());
        }
        let target = if q.volume.is_empty() { own } else { named };
        match q.op {
            Op::Create if managed(&q.volume) => {
                return if target.is_none() {
                    Ok(None)
                } else {
                    Err(EXISTS)
                };
            }
            Op::Create => return Err(denied()),
            Op::Quota if !q.volume.starts_with("home/") => return Err(denied()),
            Op::Limit | Op::Reserve | Op::Remove if !managed(&q.volume) => return Err(denied()),
            _ => {}
        }
        let v = target.ok_or(NOT_FOUND)?;
        if q.op.changes() && v.kind != VolumeKind::File {
            return Err(denied());
        }
        Ok(Some(v))
    }
    /// Only accepted on the control connection initially held by privd.
    pub fn prepare(&mut self, p: Prepare, now: u64, clock: u64) -> Result<Approval, Status> {
        let q = &p.request;
        q.validate()?;
        // The public state is never a privd target.
        if q.op.public() {
            return Err(denied());
        }
        // Diagnosis and status never publish even an unrelated dirty batch.
        if q.op.maintenance() {
            return self.prepare_maintenance(p, clock);
        }
        if self.pool.dirty() {
            self.commit(now)?;
        }
        let revision = self.pool.last_commit();
        let args = q.target();
        let fingerprint = purge::binding(args.as_bytes());
        let binding = if q.op == Op::Purge {
            fingerprint.as_slice()
        } else {
            args.as_bytes()
        };
        let retry = q.op.changes()
            && self
                .pool
                .outcome(q.id(), u64::from(p.uid) | (1 << 32), binding)
                .map_err(status)?
                .is_some();
        let uuid = if retry {
            None
        } else {
            self.target(p.uid, q, true)?.map(|v| v.uuid)
        };
        if !retry && q.revision != 0 && revision != q.revision {
            return Err(BUSY);
        }
        let clean = if retry { None } else { self.selection(q)? };
        let purge = if !retry && q.op == Op::Purge {
            let v = self.target(p.uid, q, true)?.ok_or(NOT_FOUND)?;
            if v.kind != VolumeKind::File || !(v.name.starts_with("home/") || managed(&v.name)) {
                return Err(denied());
            }
            let rel = q
                .volume
                .strip_prefix('/')
                .and_then(|x| x.strip_prefix(&v.name))
                .and_then(|x| x.strip_prefix('/'))
                .ok_or(BAD_MESSAGE)?;
            let r = self.pool.review_purge(&v.name, rel).map_err(status)?;
            Some((v, rel.into(), r))
        } else {
            None
        };
        let approval = Approval {
            maintenance: None,
            purge,
            clean,
            grant: p,
            retry,
            revision,
            uuid,
            expires: clock.checked_add(TTL).ok_or(BUSY)?,
        };
        if approval.preview().0.len() > PREVIEW_MAX {
            return Err(BAD_MESSAGE);
        }
        Ok(approval)
    }

    /// Tests: consume without check sessions or a validated wall time.
    /// The server's only entry point is [`consume_with`](Self::consume_with).
    #[cfg(test)]
    pub fn consume(
        &mut self,
        approval: Approval,
        s: &sumi_abi::Stamp,
        q: &Request,
        now: u64,
        clock: u64,
    ) -> Result<Page, Status> {
        // Maintenance needs the validated wall time and the check sessions
        // only consume_with has: refuse it before anything is checked.
        if approval.maintenance.is_some() {
            return Err(sumi_proto::UNSUPPORTED);
        }
        let at = Clocks {
            now,
            wall: 0,
            clock,
        };
        self.consume_with(approval, s, q, at, None)
    }

    /// Consume a single-use approval: the one public entry point. It
    /// carries the validated wall time and the check sessions maintenance
    /// needs. A check can start only with `checks`.
    pub fn consume_with(
        &mut self,
        approval: Approval,
        s: &sumi_abi::Stamp,
        q: &Request,
        at: Clocks,
        checks: Option<&mut Checks>,
    ) -> Result<Page, Status> {
        let Clocks { now, clock, .. } = at;
        let grant = approval.grant;
        if (s.uid, s.app, s.pid) != (grant.uid, grant.app, grant.pid)
            || grant.request != *q
            || clock >= approval.expires
        {
            return Err(denied());
        }
        if let Some((mount, plan)) = approval.maintenance {
            if !maintenance::same_mount(self, &mount)
                || approval.uuid != Some(self.pool.uuid())
                || approval.revision != self.pool.last_commit()
                || clock < approval.expires.saturating_sub(TTL)
            {
                return Err(BUSY);
            }
            return self.consume_maintenance(*plan, s, q, at, checks);
        }
        if self.pool.dirty()
            || self.pool.last_commit() != approval.revision
            || !approval.retry && self.target(s.uid, q, true)?.map(|v| v.uuid) != approval.uuid
        {
            return Err(BUSY);
        }
        if let Some((v, path, review)) = approval.purge {
            let commit = self
                .pool
                .purge_authorized(purge::Authorized {
                    volume: &v.name,
                    path: &path,
                    review: &review,
                    op: q.id(),
                    actor: s.uid,
                    now,
                    request_hash: purge::binding(q.target().as_bytes()),
                })
                .map_err(status)?;
            self.watch_detach(v.id);
            self.changed = 0;
            self.rearm(now);
            return Ok(Page {
                revision: commit,
                next: 0,
                row: Row::Applied { id: v.uuid, commit },
            });
        }
        if let Some(plan) = approval.clean {
            if self.selection(q)?.as_ref() != Some(&plan) {
                return Err(BUSY);
            }
            let result = self
                .pool
                .apply_management(
                    q.id(),
                    u64::from(s.uid) | (1 << 32),
                    q.target().as_bytes(),
                    Edit::Clean(&plan),
                    now,
                )
                .map_err(status)?;
            self.cleaned(&plan);
            self.changed = 0;
            self.rearm(now);
            return Ok(Page {
                revision: result.commit,
                next: 0,
                row: Row::Applied {
                    id: result.id,
                    commit: result.commit,
                },
            });
        }
        self.manage(s.uid, q, now, true)
    }
    pub fn personal(&mut self, uid: u32, q: &Request, now: u64) -> Result<Page, Status> {
        if q.op.maintenance() || q.op.public() {
            return self.personal_maintenance(q);
        }
        self.target(uid, q, false)?;
        self.manage(uid, q, now, false)
    }

    fn manage(&mut self, uid: u32, q: &Request, now: u64, admin: bool) -> Result<Page, Status> {
        use Op::*;
        q.validate()?;
        let principal = u64::from(uid) | (u64::from(admin) << 32);
        let args = q.target();
        let fingerprint = purge::binding(args.as_bytes());
        let binding = if q.op == Op::Purge {
            fingerprint.as_slice()
        } else {
            args.as_bytes()
        };
        if q.op.changes()
            && let Some(old) = self
                .pool
                .outcome(q.id(), principal, binding)
                .map_err(status)?
        {
            return Ok(Page {
                revision: old.commit,
                next: 0,
                row: Row::Applied {
                    id: old.id,
                    commit: old.commit,
                },
            });
        }
        let target = self.target(uid, q, admin)?;
        if self.pool.dirty() {
            if q.revision != 0 {
                return Err(BUSY);
            }
            self.commit(now)?;
        }
        let revision = self.pool.last_commit();
        if q.revision != 0 && q.revision != revision {
            return Err(BUSY);
        }
        let mut next = 0;
        let page = |row| {
            Ok(Page {
                revision,
                next: 0,
                row,
            })
        };
        if q.op.changes() {
            let random = self.random_id;
            let edit = match q.op {
                Create => Edit::Create(
                    &q.volume,
                    random()?,
                    Owner {
                        uid,
                        gid: uid,
                        mode: 0o700,
                    },
                ),
                other => {
                    let v = target.ok_or(NOT_FOUND)?.id;
                    match other {
                        Save => Edit::Save {
                            vol: v,
                            label: q.label.as_bytes(),
                            id: random()?,
                            utc_ns: (now >= 946_684_800_000_000_000).then_some(now),
                        },
                        Drop => {
                            let s = self
                                .pool
                                .snapshots(v)
                                .map_err(status)?
                                .into_iter()
                                .find(|p| p.id.number == q.value)
                                .ok_or(NOT_FOUND)?;
                            if s.kind == SnapshotKind::Protected {
                                return Err(denied());
                            }
                            Edit::Drop(s.id)
                        }
                        Remove => {
                            if self.pool.busy_volume(v) {
                                return Err(BUSY);
                            }
                            if !self
                                .pool
                                .read_dir(v, ROOT_OBJ, 0, 1)
                                .map_err(status)?
                                .entries
                                .is_empty()
                            {
                                return Err(NOT_EMPTY);
                            }
                            Edit::Remove(v)
                        }
                        Quota | Limit | Reserve => {
                            let mut l = self.pool.limits(v).map_err(status)?;
                            if q.op == Reserve {
                                l.reserve = q.value;
                            } else {
                                l.limit = q.value;
                                l.warning = q.warning;
                            }
                            Edit::Limits(v, l)
                        }
                        _ => return Err(BAD_MESSAGE),
                    }
                }
            };
            let removed = if let Edit::Remove(v) = &edit {
                Some(*v)
            } else {
                None
            };
            let result = self
                .pool
                .apply_management(q.id(), principal, args.as_bytes(), edit, now)
                .map_err(status)?;
            if let Some(v) = removed {
                self.watch_detach(v);
            }
            self.changed = 0;
            self.rearm(now);
            return Ok(Page {
                revision: result.commit,
                next: 0,
                row: Row::Applied {
                    id: result.id,
                    commit: result.commit,
                },
            });
        }
        let index = usize::try_from(q.cursor).map_err(|_| BAD_MESSAGE)?;
        let row = match q.op {
            Usage | Volumes => {
                let v = if q.op == Volumes {
                    let mut visible = Vec::new();
                    for v in self.pool.volumes().map_err(status)? {
                        if v.kind == VolumeKind::Service {
                            continue;
                        }
                        if (v.name.starts_with("home/") || managed(&v.name))
                            && !admin
                            && self.pool.stat(v.id, ROOT_OBJ).map_err(status)?.uid != uid
                        {
                            continue;
                        }
                        visible.push(v);
                    }
                    if index.saturating_add(1) < visible.len() {
                        next = q.cursor + 1;
                    }
                    let Some(v) = visible.get(index) else {
                        return page(Row::End);
                    };
                    v.clone()
                } else {
                    target.ok_or(NOT_FOUND)?
                };
                let c = self.pool.capacity(revision).map_err(status)?;
                let u = self.pool.volume_usage(v.id, revision).map_err(status)?;
                Row::Volume {
                    name: v.name,
                    uuid: v.uuid,
                    logical: u.logical,
                    live: u.live,
                    history: u.history,
                    automatic: u.automatic,
                    charged: u.charged(),
                    limit: u.limits.limit,
                    warning: u.limits.warning,
                    reserve: u.limits.reserve,
                    jobs: u.jobs as u64,
                    total: c.total,
                    free: c.available,
                    pending: c.pending,
                    system: c.system_reserve,
                }
            }
            Points | Info => {
                let v = target.ok_or(NOT_FOUND)?.id;
                let list = self.pool.catalogue(v, true).map_err(status)?;
                let s = if q.op == Info {
                    list.iter()
                        .find(|s| s.id.number == q.value)
                        .ok_or(NOT_FOUND)?
                } else {
                    if index.saturating_add(1) < list.len() {
                        next = q.cursor + 1;
                    }
                    let Some(s) = list.iter().rev().nth(index) else {
                        return page(Row::End);
                    };
                    s
                };
                let u = self.pool.volume_usage(v, revision).map_err(status)?;
                Row::Point {
                    name: point_name(s),
                    number: s.id.number,
                    guid: s.id.guid,
                    kind: s.kind as u8,
                    cut: s.cut,
                    holds: s.holds,
                    unique: u.unique.get(&s.id.number).copied().unwrap_or(0),
                    removed: s.removing,
                    trace: self
                        .pool
                        .purge_trace(s.id)
                        .map(|(count, actor, utc, op)| {
                            format!(
                                "purges {count} last uid {actor} utc-ns {utc} op {:032x}",
                                u128::from_be_bytes(op)
                            )
                        })
                        .unwrap_or_default(),
                }
            }
            _ => return Err(BAD_MESSAGE),
        };
        Ok(Page {
            revision,
            next,
            row,
        })
    }
}
