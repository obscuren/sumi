//! Exact historical lifetimes for COW nodes and data affected by a purge.
//! The key is (birth, TY_SPAN, logical address). Never key by address alone.
//! A final open interval means later snapshots see the live allocation
//! until its actual retirement, which is independently bound by its list.
use super::*;
use crate::{
    format::{VALUE_MAX, rd64},
    quota::Membership,
};

pub(crate) const TY_TRACE: u8 = 34;
/// Record the most recent rewrite. Use a digest of the relative path so
/// erased names are not reintroduced as plaintext in a new pool tree.
#[derive(Clone)]
pub(crate) struct Trace {
    pub(crate) guid: Guid,
    actor: u32,
    utc: u64,
    op: Guid,
    path: [u8; 32],
    count: u32,
}
fn trace_key(row: Row) -> Key {
    Key {
        obj: row.0,
        ty: TY_TRACE,
        off: row.1,
    }
}
impl Catalogue {
    pub(crate) fn add_trace(&mut self, k: Key, v: &[u8]) -> Result<(), DamageKind> {
        let bad = DamageKind::Decode;
        let v: &[u8; 80] = v.try_into().map_err(|_| bad)?;
        let t = Trace {
            guid: v[..16].try_into().map_err(|_| bad)?,
            actor: u32::from_le_bytes(v[16..20].try_into().map_err(|_| bad)?),
            utc: rd64(v, 20),
            op: v[28..44].try_into().map_err(|_| bad)?,
            path: v[44..76].try_into().map_err(|_| bad)?,
            count: u32::from_le_bytes(v[76..].try_into().map_err(|_| bad)?),
        };
        if t.count == 0
            || t.op == [0; 16]
            || t.path == [0; 32]
            || self.traces.len() >= MAX_SNAPSHOTS
            || self.traces.insert((k.obj, k.off), t).is_some()
        {
            return Err(bad);
        }
        Ok(())
    }

    /// Every purge trace this root records, by row: the snapshot's guid, the
    /// purge count and the operation. A trace is added or counted up only by
    /// a purge and otherwise only removed with its snapshot, so a trace the
    /// newest root holds that an older root lacks or holds otherwise proves a
    /// purge after that root (the rewind preview, pool/rewind.rs).
    pub(crate) fn trace_marks(&self) -> BTreeMap<Row, (Guid, u32, Guid)> {
        self.traces
            .iter()
            .map(|(&row, t)| (row, (t.guid, t.count, t.op)))
            .collect()
    }
}
impl<D: Disk> Pool<D> {
    pub fn purge_trace(&self, id: SnapshotId) -> Option<(u32, u32, u64, Guid)> {
        let t = self.history.catalogue.traces.get(&id.row())?;
        (t.guid == id.guid).then_some((t.count, t.actor, t.utc, t.op))
    }
    pub(super) fn remove_trace(&mut self, row: Row) -> Result<(), Error> {
        if self.history.catalogue.traces.remove(&row).is_some() {
            self.pool_tree
                .remove(&mut self.cache, &mut self.store, &trace_key(row))?
                .ok_or(Error::Invalid)?;
        }
        Ok(())
    }
    pub(crate) fn record_rewrite(
        &mut self,
        row: Row,
        old: Guid,
        new: Guid,
        q: &crate::purge::Authorized<'_>,
    ) -> Result<(), Error> {
        // Released tokens remain consumed. An active hold is never transferable.
        for (&token, h) in &mut self.history.records.holds {
            if h.snapshot == old {
                if h.active {
                    return Err(Error::Busy);
                }
                h.snapshot = new;
                let mut bytes = [0u8; 25];
                bytes[..8].copy_from_slice(&h.principal.to_le_bytes());
                bytes[8..24].copy_from_slice(&new);
                self.pool_tree.insert(
                    &mut self.cache,
                    &mut self.store,
                    binding_key(TY_HOLD, token),
                    &bytes,
                )?;
            }
        }
        let count = self
            .history
            .catalogue
            .traces
            .remove(&row)
            .map_or(0, |t| t.count)
            .checked_add(1)
            .ok_or(Error::TooBig)?;
        let mut v = new.to_vec();
        v.extend_from_slice(&q.actor.to_le_bytes());
        v.extend_from_slice(&q.now.to_le_bytes());
        v.extend_from_slice(&q.op);
        v.extend_from_slice(&crate::purge::binding(q.path.as_bytes()));
        v.extend_from_slice(&count.to_le_bytes());
        let k = trace_key(row);
        self.history
            .catalogue
            .add_trace(k, &v)
            .map_err(|_| Error::Invalid)?;
        self.pool_tree
            .insert(&mut self.cache, &mut self.store, k, &v)?;
        self.ro_compat |= PURGE_RO;
        Ok(())
    }
}

pub(crate) const TY_SPAN: u8 = 31;
pub(crate) const PURGE_RO: u64 = 64;
const MAX_SPANS: usize = 32768;

#[derive(Clone)]
pub(crate) struct Exception {
    pub(crate) volume: u64,
    pub(crate) ptr: BlockPtr,
    pub(crate) cuts: Membership,
}

fn span_key(ptr: BlockPtr) -> Key {
    Key {
        obj: ptr.birth,
        ty: TY_SPAN,
        off: ptr.addr,
    }
}
impl Catalogue {
    pub(crate) fn add_span(&mut self, k: Key, v: &[u8], commit: u64) -> Result<(), DamageKind> {
        let bad = DamageKind::Decode;
        if v.len() < 120
            || v.len() > VALUE_MAX
            || !(v.len() - 104).is_multiple_of(16)
            || self.spans.len() >= MAX_SPANS
        {
            return Err(bad);
        }
        let volume = rd64(v, 0);
        let ptr = crate::space::decode_ptr(v.get(8..104).ok_or(bad)?)?;
        if volume == 0
            || k != span_key(ptr)
            || ptr.is_null()
            || ptr.birth == 0
            || ptr.birth > commit
        {
            return Err(bad);
        }
        let ranges: Vec<_> = v
            .get(104..)
            .ok_or(bad)?
            .as_chunks::<16>()
            .0
            .iter()
            .map(|p| (rd64(p, 0), rd64(p, 8)))
            .collect();
        if ranges
            .iter()
            .any(|&(lo, hi)| lo > commit || hi != u64::MAX && hi > commit)
        {
            return Err(bad);
        }
        let cuts = Membership::new(&ranges).map_err(|_| bad)?;
        if self
            .spans
            .insert(ptr.addr, Exception { volume, ptr, cuts })
            .is_some()
        {
            return Err(bad);
        }
        Ok(())
    }

    pub(crate) fn holds(&self, v: u64, ptr: BlockPtr, cut: u64, retired: u64) -> bool {
        cut < retired
            && self.spans.get(&ptr.addr).map_or(ptr.birth <= cut, |e| {
                e.volume == v && e.ptr == ptr && e.cuts.contains(cut)
            })
    }
}
impl<D: Disk> Pool<D> {
    pub(crate) fn forget_span(&mut self, p: BlockPtr) -> Result<(), Error> {
        if let Some(e) = self.history.catalogue.spans.remove(&p.addr) {
            if e.ptr != p {
                return Err(Error::Invalid);
            }
            self.pool_tree
                .remove(&mut self.cache, &mut self.store, &span_key(p))?
                .ok_or(Error::Invalid)?;
        }
        Ok(())
    }
    pub(crate) fn install_span(
        &mut self,
        volume: VolId,
        p: BlockPtr,
        cuts: &Membership,
        n: u64,
    ) -> Result<(), Error> {
        if cuts.0.len() > (VALUE_MAX - 104) / 16 {
            return Err(Error::TooBig);
        }
        let mut v = volume.0.to_le_bytes().to_vec();
        v.extend_from_slice(&crate::space::encode_ptr(&p));
        for &(lo, hi) in &cuts.0 {
            v.extend_from_slice(&lo.to_le_bytes());
            v.extend_from_slice(&hi.to_le_bytes());
        }
        let k = span_key(p);
        self.history
            .catalogue
            .add_span(k, &v, n)
            .map_err(|_| Error::Invalid)?;
        if self
            .pool_tree
            .insert(&mut self.cache, &mut self.store, k, &v)?
            .is_some()
        {
            return Err(Error::Invalid);
        }
        self.ro_compat |= PURGE_RO;
        Ok(())
    }
}
