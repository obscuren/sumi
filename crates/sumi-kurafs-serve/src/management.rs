//! Management flows through a live /home connection or a single-use
//! approval prepared on privd's private node. All authority comes from
//! the opener, the sender stamp or the private control capability.
use crate::{Fs, point_name, status};
use alloc::vec::Vec;
use sumi_kurafs::{Disk, Edit, Owner, ROOT_OBJ, SnapshotKind, VolumeInfo, VolumeKind};
use sumi_proto::{
    BAD_MESSAGE, BUSY, EXISTS, IO, NOT_EMPTY, NOT_FOUND, Status, from_error,
    kura::{Op, Page, Prepare, Request, Row},
};

const TTL: u64 = 120_000_000_000;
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
    revision: u64,
    uuid: Option<[u8; 16]>,
    retry: bool,
    expires: u64,
}
impl<D: Disk> Fs<D> {
    fn target(&mut self, uid: u32, q: &Request, admin: bool) -> Result<Option<VolumeInfo>, Status> {
        let mut own = None;
        let mut named = None;
        for v in self.pool.volumes().map_err(status)? {
            if v.kind == VolumeKind::Service {
                continue;
            }
            if v.name == q.volume {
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
        if self.pool.dirty() {
            self.commit(now)?;
        }
        let revision = self.pool.last_commit();
        let retry = q.op.changes()
            && self
                .pool
                .outcome(q.id(), u64::from(p.uid) | (1 << 32), q.target().as_bytes())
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
        Ok(Approval {
            grant: p,
            retry,
            revision,
            uuid,
            expires: clock.checked_add(TTL).ok_or(BUSY)?,
        })
    }

    pub fn consume(
        &mut self,
        approval: Approval,
        s: &sumi_abi::Stamp,
        q: &Request,
        now: u64,
        clock: u64,
    ) -> Result<Page, Status> {
        let grant = approval.grant;
        if (s.uid, s.app, s.pid) != (grant.uid, grant.app, grant.pid)
            || grant.request != *q
            || clock >= approval.expires
        {
            return Err(denied());
        }
        if self.pool.dirty()
            || self.pool.last_commit() != approval.revision
            || !approval.retry && self.target(s.uid, q, true)?.map(|v| v.uuid) != approval.uuid
        {
            return Err(BUSY);
        }
        self.manage(s.uid, q, now, true)
    }
    pub fn personal(&mut self, uid: u32, q: &Request, now: u64) -> Result<Page, Status> {
        self.target(uid, q, false)?;
        self.manage(uid, q, now, false)
    }

    fn manage(&mut self, uid: u32, q: &Request, now: u64, admin: bool) -> Result<Page, Status> {
        use Op::*;
        q.validate()?;
        let principal = u64::from(uid) | (u64::from(admin) << 32);
        let args = q.target();
        if q.op.changes()
            && let Some(old) = self
                .pool
                .outcome(q.id(), principal, args.as_bytes())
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
            self.first_change = self.pool.has_background_work().then_some(now);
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
