//! Build a single candidate generation on an isolated disk overlay.
//! No calls here may reach the physical writer.
use super::*;
use crate::{
    allocator::{Need, Purpose},
    format::history::DEAD_TREE,
    snapshot::timing::{Audit, Reason},
};
type Pointers = BTreeMap<u64, BlockPtr>;
fn add(map: &mut Pointers, p: BlockPtr) -> Result<(), Error> {
    if map.insert(p.addr, p).is_some_and(|x| x != p) {
        return Err(Error::Invalid);
    }
    Ok(())
}
impl View {
    fn pointers(&self, out: &mut Pointers) -> Result<(), Error> {
        for p in &self.nodes {
            add(out, *p)?
        }
        for (k, v) in &self.items {
            if k.ty == TY_EXTENT {
                add(out, decode_extent(k.off, v).map_err(|_| Error::Invalid)?)?
            }
        }
        Ok(())
    }
    fn encode<D: Disk>(&self, p: &mut Pool<D>, id: VolId, n: u64) -> Result<BlockPtr, Error> {
        let mut t = Tree::new_empty(tree_id(id.0)?, &mut p.cache);
        for (&k, v) in &self.items {
            t.insert(&mut p.cache, &mut p.store, k, v)?;
        }
        let mut freed = Vec::new();
        let root = t.write_dirty(&mut p.cache, &mut p.store, n, &mut freed, Purpose::Normal)?;
        if !freed.is_empty() {
            return Err(Error::Invalid);
        }
        Ok(root)
    }
}
pub(super) fn stage<D: Disk>(
    p: &mut Pool<D>,
    vol: VolId,
    req: &Authorized<'_>,
) -> Result<u64, Error> {
    let Authorized {
        path,
        review: r,
        actor,
        op,
        now,
        ..
    } = *req;
    if p.dirty()
        || p.last != r.newest
        || p.vol(vol)?.uuid != r.volume
        || p.uuid() != r.pool
        || p.has_background_work()
        || r.owners.len() > 32
    {
        return Err(Error::Busy);
    }
    let n = p.next_commit()?;
    let parts: Vec<_> = path.split('/').collect();
    let mut budget = r.clone();
    budget.bytes = 0;
    budget.keys = 0;
    budget.views = 0;
    let notices = r
        .owners
        .iter()
        .map(|&owner| {
            (
                Audit {
                    seq: 0,
                    utc: now,
                    actor,
                    owner,
                    reason: Reason::Purge,
                    volume: vol.0,
                    number: r.points.len() as u64,
                    target: op,
                },
                Vec::new(),
            )
        })
        .collect();
    p.queue_clean(notices)?;
    p.bind_result(
        op,
        u64::from(actor) | (1 << 32),
        &req.request_hash,
        r.volume,
    )?;
    let mut roots = alloc::vec![(p.vol(vol)?.disk_root.ok_or(Error::Invalid)?, None)];
    let mut old = Pointers::new();
    let mut new = Pointers::new();
    let mut cuts: BTreeMap<u64, Blocks> = BTreeMap::new();
    let mut live = Blocks::new();
    let mut rows = BTreeMap::new();
    for (&row, s) in p
        .history
        .catalogue
        .rows
        .range((vol.0, 0)..=(vol.0, u64::MAX))
    {
        if s.drain.is_some() {
            return Err(Error::Busy);
        }
        roots.push((s.root, Some((row, s.clone()))));
        if !s.list.is_null() {
            Tree::open(DEAD_TREE, s.list).walk(&mut p.cache, &mut p.store, &mut |ptr, node| {
                node.ok_or(Error::Invalid)?;
                add(&mut old, *ptr)
            })?;
        }
    }
    let estimate = 64
        + (r.points.len() as u64 + 1) * 8
        + (r.keys as u64).div_ceil(4)
        + p.integrity_removal_cost(vol, Some(&r.selected));
    p.store.space_mut().reserve_quiet(
        Need {
            meta: estimate,
            data: 0,
            dup: 0,
        },
        Purpose::Normal,
    )?;
    p.store.space_mut().set_logging(false);
    // Copy surviving pool rows out of any shared leaf before the barrier
    // retires that page, even for an object selected only in an old root.
    p.retire_integrity(vol, Some(&r.selected))?;
    for (root, point) in roots {
        let mut view = View::load(p, vol, root, &mut budget)?;
        view.pointers(&mut old)?;
        let selected = view.select(&parts)?;
        let mut restored = root;
        if let Some((entry, ids)) = selected.as_ref() {
            view.rewrite(*entry, ids)?;
            restored = view.encode(p, vol, n)?;
            let verify = View::load(p, vol, restored, &mut budget)?;
            if verify.items != view.items || verify.select(&parts)?.is_some() {
                return Err(Error::Invalid);
            }
            view = verify;
        }
        let mut used = Pointers::new();
        view.pointers(&mut used)?;
        for (&a, &ptr) in &used {
            add(&mut new, ptr)?;
            if let Some((_, s)) = &point {
                cuts.entry(a).or_default().insert(s.cut);
            } else {
                live.insert(a);
            }
        }
        match point {
            Some((row, mut s)) => {
                if selected.is_some() {
                    if s.holds > 0 || s.kind == Kind::Protected {
                        return Err(Error::Busy);
                    }
                    let old_guid = s.guid;
                    s.guid = *r.points.get(&s.guid).ok_or(Error::Invalid)?;
                    p.record_rewrite(row, old_guid, s.guid, req)?;
                }
                s.root = restored;
                s.list = BlockPtr::NULL;
                p.put_snapshot(row, s.clone())?;
                rows.insert(s.cut, (row, s));
            }
            None if selected.is_some() => {
                let tree = tree_id(vol.0)?;
                let vol = p.vol_mut(vol)?;
                vol.tree = Tree::open(tree, restored);
                vol.disk_root = Some(restored);
                vol.dirty = true;
            }
            None => {}
        }
    }
    for (addr, ptr) in old {
        if !new.contains_key(&addr) {
            p.retire(ptr, n, false)?;
        } else {
            p.forget_span(ptr)?;
        }
    }
    for (addr, ptr) in new {
        let mut held = cuts.remove(&addr).unwrap_or_default();
        let last = held.last().copied();
        let is_live = live.contains(&addr);
        if !is_live {
            let (row, s) = rows
                .get(&last.ok_or(Error::Invalid)?)
                .ok_or(Error::Invalid)?;
            p.retain_on(*row, s, ptr, n)?;
        }
        if rows.keys().any(|c| held.contains(c) != (*c >= ptr.birth)) {
            if is_live {
                held.insert(n);
            }
            let mut exact = membership(held)?;
            if is_live {
                exact.0.last_mut().ok_or(Error::Invalid)?.1 = u64::MAX;
            }
            p.install_span(vol, ptr, &exact, n)?;
        }
    }
    if !cuts.is_empty() {
        return Err(Error::Invalid);
    }
    // A trial commit skips the hook. Name unsaved evidence and known faults here.
    p.grow_unsaved()?;
    p.stage_fault()?;
    p.commit(now)
}
