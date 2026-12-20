//! Derive membership from the saved roots. Lists are claims to check against
//! that evidence, never authority to free a missing or unverified subtree.

use super::{
    BTreeMap, BlockPtr, Catalogue, DEAD_TREE, DamageKind, Disk, Error, Exp, Meet, Named, Owner,
    Store, TreeOut, Walk, tree_id,
};
use crate::format::KIND_DATA;
use crate::format::history::Retained;
use alloc::{format, vec::Vec};

#[derive(Default)]
pub(super) struct Holders {
    // At most one entry per distinct extent. Per-snapshot membership would
    // require memory proportional to the product of extents and snapshots.
    observed: BTreeMap<(u64, u64), Span>,
    // Check inclusion while walking, then compare cardinality against
    // the active cuts. No bitset per snapshot and no trust in list owners.
    exceptions: BTreeMap<u64, crate::snapshot::spans::Exception>,
    cut: u64,
    invalid: bool,
}
struct Span {
    ptr: BlockPtr,
    live: bool,
    first: u64,
    last: u64,
    count: usize,
}

impl Holders {
    pub(super) fn record(&mut self, volume: u64, view: u64, ptr: BlockPtr) {
        if view != 0
            && let Some(e) = self.exceptions.get(&ptr.addr)
        {
            self.invalid |= e.volume != volume || e.ptr != ptr || !e.cuts.contains(self.cut)
        }
        let s = self.observed.entry((volume, ptr.addr)).or_insert(Span {
            ptr,
            live: false,
            first: 0,
            last: 0,
            count: 0,
        });
        if view == 0 {
            s.live = true;
        } else {
            if s.count == 0 {
                s.first = view;
            }
            s.last = view;
            s.count += 1;
        }
    }
}

impl Walk {
    pub(super) async fn history<D: Disk>(
        &mut self,
        store: &mut Store<D>,
        catalogue: &Catalogue,
        holders: &mut Holders,
    ) -> Result<(), Error> {
        let mut cuts: BTreeMap<u64, Vec<(u64, u64)>> = BTreeMap::new();
        for (&addr, span) in &catalogue.spans {
            super::checkpoint().await;
            holders.exceptions.insert(addr, span.clone());
        }
        // Walk every saved tree before considering any list. View numbers
        // are local to the volume, ordered by strictly increasing cut.
        for (&(id, number), s) in &catalogue.rows {
            super::checkpoint().await;
            if s.drain.is_some() {
                continue;
            }
            self.view = number;
            holders.cut = s.cut;
            cuts.entry(id).or_default().push((s.cut, number));
            let saved = Named::Live {
                id,
                uuid: s.volume,
                name: format!("#{id}@{number}"),
                root: s.root,
            };
            self.volume(store, &saved, self.root == 0, Some(holders), None)
                .await?;
        }
        self.view = 0;
        let mut claims = BTreeMap::new();
        for (&(id, number), s) in &catalogue.rows {
            super::checkpoint().await;
            if s.list.is_null() {
                continue;
            }
            let mut out = TreeOut::default();
            self.list = Some((id, number));
            self.tree(store, DEAD_TREE, &s.list, Exp::ROOT, None, 0, &mut out)
                .await?;
            self.list = None;
            if s.drain.is_some() && out.leaves.iter().all(Vec::is_empty) {
                self.pool_item(DamageKind::Tree);
            }
            for h in &out.hurt {
                super::checkpoint().await;
                self.pool_item(h.what);
            }
            for (k, v) in out.leaves.into_iter().flatten() {
                super::checkpoint().await;
                let Ok(entry) = Retained::decode(k, &v) else {
                    self.pool_item(DamageKind::Decode);
                    continue;
                };
                let ptr = entry.ptr;
                if entry.owner != s.guid
                    || !catalogue.holds(id, ptr, s.cut, entry.retired)
                    || entry.retired <= s.cut
                    || entry.retired > self.commit
                    || s.drain.and_then(|d| d.cursor).is_some_and(|c| k <= c)
                    || claims
                        .insert((id, ptr.addr), (number, entry, s.drain.is_some()))
                        .is_some()
                {
                    self.pool_item(DamageKind::Tree);
                }
            }
        }
        if holders.invalid {
            self.pool_item(DamageKind::Tree);
        }
        for (&addr, e) in &catalogue.spans {
            super::checkpoint().await;
            if !holders
                .observed
                .get(&(e.volume, addr))
                .is_some_and(|s| s.ptr == e.ptr && (!s.live || e.cuts.contains(u64::MAX)))
                && !claims
                    .get(&(e.volume, addr))
                    .is_some_and(|(_, r, draining)| *draining && r.ptr == e.ptr)
            {
                self.pool_item(DamageKind::Tree);
            }
        }
        for (&(id, addr), span) in &holders.observed {
            super::checkpoint().await;
            let active = cuts.get(&id).map_or(&[][..], Vec::as_slice);
            let start = active.partition_point(|(cut, _)| *cut < span.ptr.birth);
            let end = match (span.live, claims.remove(&(id, addr))) {
                (true, None) => active.len(),
                (false, Some((owner, e, draining))) if e.ptr == span.ptr => {
                    let end = active.partition_point(|(cut, _)| *cut < e.retired);
                    // During deletion some rows have not yet moved to the
                    // nearest remaining predecessor. Never trust a stale root.
                    if (!draining && owner != span.last) || (draining && owner <= span.last) {
                        self.pool_item(DamageKind::Tree);
                    }
                    end
                }
                _ => {
                    self.pool_item(DamageKind::Tree);
                    continue;
                }
            };
            if let Some(e) = catalogue.spans.get(&addr) {
                let actual = active
                    .iter()
                    .take(end)
                    .filter(|(cut, _)| e.cuts.contains(*cut))
                    .count();
                if e.ptr != span.ptr
                    || e.volume != id
                    || actual != span.count
                    || span.count > 0
                        && active
                            .get(end.saturating_sub(1))
                            .is_none_or(|(_, num)| *num < span.last)
                {
                    self.pool_item(DamageKind::Tree);
                }
                continue;
            }
            // Only distinct visits are valid (meet rejects duplicate
            // pointers). No version before birth or after retirement may
            // contain this block, even if an intermediate version is absent.
            if span.ptr.birth > self.commit
                || end.checked_sub(start) != Some(span.count)
                || (span.count != 0 && active.get(start).map(|(_, n)| *n) != Some(span.first))
                || (span.count != 0
                    && active.get(end.saturating_sub(1)).map(|(_, n)| *n) != Some(span.last))
            {
                self.pool_item(DamageKind::Tree);
            }
        }
        for ((id, _), (_, e, draining)) in claims {
            super::checkpoint().await;
            let ptr = e.ptr;
            if !draining
                || cuts.get(&id).is_some_and(|rows| {
                    rows.iter()
                        .any(|(cut, _)| catalogue.holds(id, ptr, *cut, e.retired))
                })
            {
                self.pool_item(DamageKind::Tree);
                continue;
            }
            // The only remaining owner is the unprocessed part of a drain.
            // Mark the allocation without following already retired children.
            let owner = if ptr.kind == KIND_DATA {
                Owner::Data(id)
            } else {
                Owner::Tree(tree_id(id)?)
            };
            let first = match self.meet(store.chunks(), &ptr, owner) {
                Meet::Shared => continue,
                Meet::New => true,
                Meet::Again => false,
            };
            let damage = match owner {
                Owner::Tree(tree) => self.node(store, tree, &ptr, Exp::ROOT, first).await?.err(),
                Owner::Data(_) if first && self.data => self.block(store, &ptr, first).await?.err(),
                _ => None,
            };
            if let Some(what) = damage {
                self.unreadable |= what == DamageKind::Unreadable;
                self.pool_item(what);
            }
        }
        Ok(())
    }
}
