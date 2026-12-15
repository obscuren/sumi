//! A bounded immutable selection. The trusted caller reviews this exact
//! object, then hands it back under a one-use approval. An oversized
//! selection is refused intact. File contents never enter a preview.
use super::*;
use crate::{ObjId, ObjKind, ROOT_OBJ};
use alloc::string::String;

const MAX_ITEMS: usize = 256;
const MAX_OWNERS: usize = 16;
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CleanEntry {
    pub parent: ObjId,
    pub object: ObjId,
    pub name: Vec<u8>,
    pub owner: u32,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CleanPlan {
    pub(crate) volume: VolId,
    pub(crate) uuid: Guid,
    path: String,
    revision: u64,
    points: Vec<SnapshotId>,
    entries: Vec<CleanEntry>,
    owners: BTreeSet<u32>,
    bytes: u64,
    recursive: bool,
}
impl CleanPlan {
    pub fn uuid(&self) -> Guid {
        self.uuid
    }
    pub fn volume(&self) -> VolId {
        self.volume
    }
    pub fn entries(&self) -> &[CleanEntry] {
        &self.entries
    }
    pub fn points(&self) -> &[SnapshotId] {
        &self.points
    }
    pub fn owners(&self) -> impl Iterator<Item = u32> + '_ {
        self.owners.iter().copied()
    }
    pub fn bytes(&self) -> u64 {
        self.bytes
    }
    pub fn recursive(&self) -> bool {
        self.recursive
    }
}
impl<D: Disk> Pool<D> {
    pub fn clean_plan(
        &mut self,
        volume: VolId,
        path: &str,
        before: Option<u64>,
    ) -> Result<CleanPlan, Error> {
        self.writable()?;
        if self.uncommitted() || self.changing_membership(volume) {
            return Err(Error::Busy);
        }
        let v = self.vol(volume)?;
        if v.room.flags != 0
            || v.kind != VolumeKind::File
            || path.len() > 160
            || path.chars().any(|c| c.is_control())
        {
            return Err(Error::Invalid);
        }
        let mut plan = CleanPlan {
            volume,
            uuid: v.uuid,
            path: path.into(),
            revision: self.last,
            entries: Vec::new(),
            points: Vec::new(),
            owners: BTreeSet::new(),
            bytes: 0,
            recursive: false,
        };
        if let Some(cutoff) = before {
            if v.name != path || !path.starts_with("home/") {
                return Err(Error::Invalid);
            }
            let u = self.volume_usage(volume, self.last)?;
            for s in self.snapshots(volume)? {
                if s.kind != Kind::Automatic
                    || s.holds != 0
                    || s.utc_ns.is_none_or(|t| t >= cutoff)
                    || self.pinned(s.id)
                {
                    continue;
                }
                if plan.points.len() == MAX_ITEMS {
                    return Err(Error::TooBig);
                }
                plan.points.push(s.id);
                plan.bytes = plan
                    .bytes
                    .checked_add(u.unique.get(&s.id.number).copied().unwrap_or_default())
                    .ok_or(Error::TooBig)?;
            }
            if plan.points.is_empty() {
                return Err(Error::NotFound);
            }
            plan.owners.insert(self.stat(volume, ROOT_OBJ)?.uid);
            return Ok(plan);
        }
        let rest = path
            .strip_prefix('/')
            .and_then(|s| s.strip_prefix(&v.name))
            .and_then(|s| s.strip_prefix('/'))
            .ok_or(Error::Invalid)?;
        let mut parent = ROOT_OBJ;
        let mut pending = Vec::new();
        let mut names = rest.split('/').peekable();
        while let Some(name) = names.next() {
            if matches!(name, "" | ".versions" | "." | "..") {
                return Err(Error::Invalid);
            }
            let obj = self
                .lookup(volume, parent, name.as_bytes())?
                .ok_or(Error::NotFound)?;
            if names.peek().is_none() {
                pending.push((parent, obj, Vec::from(name.as_bytes())));
            }
            parent = obj;
        }
        let mut seen = BTreeSet::new();
        while let Some((parent, object, name)) = pending.pop() {
            if !seen.insert(object.0) {
                return Err(Error::Invalid);
            }
            let s = self.stat(volume, object)?;
            plan.owners.insert(s.uid);
            if plan.owners.len() > MAX_OWNERS {
                return Err(Error::TooBig);
            }
            plan.entries.push(CleanEntry {
                parent,
                object,
                name,
                owner: s.uid,
            });
            if s.kind == ObjKind::Dir {
                plan.recursive = true;
                let mut cursor = 0;
                loop {
                    let page = self.read_dir(volume, object, cursor, 32)?;
                    for e in page.entries {
                        if plan.entries.len() + pending.len() >= MAX_ITEMS {
                            return Err(Error::TooBig);
                        }
                        pending.push((object, e.obj, e.name));
                    }
                    let Some(next) = page.next else {
                        break;
                    };
                    if next <= cursor {
                        return Err(Error::Invalid);
                    }
                    cursor = next;
                }
            } else {
                plan.bytes = plan.bytes.checked_add(s.size).ok_or(Error::TooBig)?;
            }
        }
        if plan.entries.is_empty() {
            return Err(Error::Invalid);
        }
        plan.entries.reverse();
        Ok(plan)
    }
    fn pinned(&self, p: SnapshotId) -> bool {
        self.history
            .pins
            .get(&p.row())
            .is_some_and(|pin| Arc::strong_count(pin) > 1)
    }
    pub(super) fn clean(
        &mut self,
        plan: &CleanPlan,
        op: Guid,
        actor: u32,
        now: u64,
    ) -> Result<(), Error> {
        if self.last != plan.revision
            || self.vol(plan.volume)?.uuid != plan.uuid
            || self.changing_membership(plan.volume)
            || plan.points.iter().any(|p| self.pinned(*p))
        {
            return Err(Error::Busy);
        }
        // Admission executes all removals in a private overlay, including
        // the final publication. No part of a refused tree can become visible.
        {
            let mut trial = self.trial();
            trial.history.pins.clear();
            trial.stage_clean(plan, op, actor, now)?;
            trial.commit(now)?;
        }
        let r = self.stage_clean(plan, op, actor, now);
        self.settled(r)
    }
    fn stage_clean(
        &mut self,
        plan: &CleanPlan,
        op: Guid,
        actor: u32,
        now: u64,
    ) -> Result<(), Error> {
        let mut notices = Vec::new();
        for owner in plan.owners() {
            let root = plan.entries.last();
            let reason = if root.is_some() {
                timing::Reason::CleanFile
            } else {
                timing::Reason::CleanPoint
            };
            let number = root.map_or(plan.points.len() as u64, |e| e.object.0);
            let a = timing::Audit {
                seq: 0,
                utc: now,
                actor,
                owner,
                reason,
                volume: plan.volume.0,
                number,
                target: op,
            };
            // Do not disclose a containing private path to a different owner.
            let detail = if root.is_none_or(|e| e.owner == owner) {
                plan.path.as_bytes().to_vec()
            } else {
                Vec::new()
            };
            notices.push((a, detail));
        }
        self.queue_clean(notices)?;
        for item in &plan.entries {
            if self.lookup(plan.volume, item.parent, &item.name)? != Some(item.object) {
                return Err(Error::Busy);
            }
            self.unlink(plan.volume, item.parent, &item.name, now)?;
        }
        // Oldest first is important. Work at the same epoch is drained in
        // increasing row order so a young list never transfers to a tombstone.
        for point in &plan.points {
            let mut h = blake3::Hasher::new();
            h.update(b"sumi.clean.1");
            h.update(&op);
            h.update(&point.guid);
            let mut token = [0; 16];
            token.copy_from_slice(&h.finalize().as_bytes()[..16]);
            self.start_removal(*point, u64::from(actor) | (2 << 32), token, now, true)?;
        }
        Ok(())
    }
}
