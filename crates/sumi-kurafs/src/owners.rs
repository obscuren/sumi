//! Derived index. A cold live scan includes the current dirty generation.
//! Saved roots are immutable. Rebuild their UID intervals only when
//! membership changes. Never cache a partial result after a read error.
use crate::{
    DamageKind, Disk, Error, Pool, VolId, VolumeKind,
    btree::Tree,
    format::{BlockPtr, Key, Node, TY_INODE},
    object::Inode,
    pool::damaged,
    volume::tree_id,
};
use alloc::{
    collections::{BTreeMap, BTreeSet},
    vec::Vec,
};

type Counts = BTreeMap<u32, u64>;
#[derive(Clone, Default)]
struct Saved {
    roots: Vec<(u64, BlockPtr)>,
    intervals: BTreeMap<u32, Vec<(u64, u64)>>,
}
#[derive(Clone, Default)]
pub(crate) struct Index {
    live: BTreeMap<VolId, Counts>,
    saved: BTreeMap<VolId, Saved>,
}
impl Index {
    pub(crate) fn discard(&mut self, v: VolId) {
        self.live.remove(&v);
        self.saved.remove(&v);
    }
    pub(crate) fn update(&mut self, v: VolId, old: Option<u32>, new: Option<u32>) {
        if old == new {
            return;
        }
        let Some(counts) = self.live.get_mut(&v) else {
            return;
        };
        if let Some(uid) = old {
            let Some(n) = counts.get_mut(&uid) else {
                self.live.remove(&v);
                return;
            };
            *n -= 1;
            if *n == 0 {
                counts.remove(&uid);
            }
        }
        if let Some(uid) = new {
            *counts.entry(uid).or_default() += 1;
        }
    }
}
impl<D: Disk> Pool<D> {
    fn index_live(&mut self, v: VolId) -> Result<(), Error> {
        if self.policy.owners.live.contains_key(&v) {
            return Ok(());
        }
        let mut counts = Counts::new();
        let mut from = Key {
            obj: 0,
            ty: 0,
            off: 0,
        };
        let end = Key {
            obj: u64::MAX,
            ty: u8::MAX,
            off: u64::MAX,
        };
        loop {
            let page = self.vrange(v, &from, &end, 96)?;
            for (k, b) in &page {
                if k.ty == TY_INODE {
                    let i = Inode::decode(b).map_err(|_| damaged(0, DamageKind::Decode))?;
                    *counts.entry(i.uid).or_default() += 1;
                }
            }
            if page.len() < 96 {
                break;
            }
            from = page.last().ok_or(Error::Invalid)?.0;
            from.off = from.off.wrapping_add(1);
            if from.off == 0 {
                from.ty = from.ty.wrapping_add(1);
                if from.ty == 0 {
                    from.obj = from.obj.checked_add(1).ok_or(Error::Invalid)?;
                }
            }
        }
        self.policy.owners.live.insert(v, counts);
        Ok(())
    }
    fn index_saved(&mut self, v: VolId) -> Result<(), Error> {
        let roots: Vec<_> = self
            .history
            .catalogue
            .rows
            .range((v.0, 0)..=(v.0, u64::MAX))
            .filter(|(_, s)| s.drain.is_none())
            .map(|(_, s)| (s.cut, s.root))
            .collect();
        if self
            .policy
            .owners
            .saved
            .get(&v)
            .is_some_and(|s| s.roots == roots)
        {
            return Ok(());
        }
        let mut saved = Saved {
            roots,
            ..Default::default()
        };
        let mut prev = None;
        for &(cut, root) in &saved.roots {
            let mut uids = BTreeSet::new();
            Tree::open(tree_id(v.0)?, root).walk(
                &mut self.cache,
                &mut self.store,
                &mut |ptr, node| {
                    let bad = damaged(ptr.addr, DamageKind::Decode);
                    if let Node::Leaf { items, .. } = node.ok_or(bad)? {
                        for (k, b) in items {
                            if k.ty == TY_INODE {
                                uids.insert(Inode::decode(b).map_err(|_| bad)?.uid);
                            }
                        }
                    }
                    Ok(())
                },
            )?;
            for uid in uids {
                let ranges = saved.intervals.entry(uid).or_default();
                if let Some((_, end)) = ranges.last_mut().filter(|(_, end)| Some(*end) == prev) {
                    *end = cut;
                } else {
                    ranges.push((cut, cut));
                }
            }
            prev = Some(cut);
        }
        self.policy.owners.saved.insert(v, saved);
        Ok(())
    }

    /// Does any live or retained File inode belong to this UID?
    pub fn owns_uid(&mut self, uid: u32) -> Result<bool, Error> {
        self.usable()?;
        let ids: Vec<_> = self
            .vols
            .live
            .iter()
            .filter(|(_, v)| v.kind == VolumeKind::File)
            .map(|(&id, _)| VolId(id))
            .collect();
        for v in ids {
            self.index_live(v)?;
            if self
                .policy
                .owners
                .live
                .get(&v)
                .is_some_and(|c| c.contains_key(&uid))
            {
                return Ok(true);
            }
            self.index_saved(v)?;
            if self
                .policy
                .owners
                .saved
                .get(&v)
                .is_some_and(|s| s.intervals.contains_key(&uid))
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}
