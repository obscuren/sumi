//! Bound a management result to the same durable publication as its
//! mutation. Unknown old IDs cannot be executed as new operations.
use super::*;
use crate::{Owner, format::history::POLICY_RO, quota::Limits};
const KEEP: usize = 512;
pub(crate) const TY_RESULT: u8 = 26;
const META: u64 = 2 * (2 * MAX_HEIGHT as u64 + 1);
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Outcome {
    pub id: Guid,
    pub commit: u64,
}
#[derive(Clone, Copy)]
pub(super) struct Receipt {
    hash: [u8; 32],
    result: Outcome,
}
impl Receipt {
    fn bytes(self) -> [u8; 56] {
        let mut bytes = [0; 56];
        bytes[..32].copy_from_slice(&self.hash);
        bytes[32..48].copy_from_slice(&self.result.id);
        bytes[48..].copy_from_slice(&self.result.commit.to_le_bytes());
        bytes
    }
}
impl Records {
    pub(crate) fn add_result(
        &mut self,
        key: Key,
        bytes: &[u8],
        latest: u64,
    ) -> Result<(), DamageKind> {
        let bad = DamageKind::Decode;
        let b: &[u8; 56] = bytes.try_into().map_err(|_| bad)?;
        let result = Outcome {
            id: b[32..48].try_into().map_err(|_| bad)?,
            commit: crate::format::rd64(b, 48),
        };
        if self.results.len() >= KEEP
            || key.obj == 0
            || key.off == 0
            || key.obj >= result.commit
            || result.commit > latest
            || result.id == [0; 16]
        {
            return Err(bad);
        }
        let row = Receipt {
            result,
            hash: b[..32].try_into().map_err(|_| bad)?,
        };
        if self.results.insert(binding_id(key), row).is_some() {
            return Err(bad);
        }
        Ok(())
    }
}
pub enum Edit<'a> {
    Clean(&'a CleanPlan),
    Save {
        vol: VolId,
        label: &'a [u8],
        id: Guid,
        utc_ns: Option<u64>,
    },
    Drop(SnapshotId),
    Limits(VolId, Limits),
    Create(&'a str, Guid, Owner),
    Remove(VolId),
}
fn digest_request(principal: u64, args: &[u8]) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(b"sumi.management.v1");
    h.update(&principal.to_le_bytes());
    h.update(args);
    *h.finalize().as_bytes()
}
impl<D: Disk> Pool<D> {
    pub fn outcome(&self, op: Guid, principal: u64, args: &[u8]) -> Result<Option<Outcome>, Error> {
        self.usable()?;
        let Some(row) = self.history.records.results.get(&op) else {
            return Ok(None);
        };
        if row.hash != digest_request(principal, args) {
            return Err(Error::Exists);
        }
        Ok(Some(row.result))
    }
    pub fn dirty(&self) -> bool {
        self.uncommitted()
    }
    pub fn busy_volume(&self, v: VolId) -> bool {
        self.changing_membership(v) || self.has_history(v)
    }
    pub(crate) fn bind_result(
        &mut self,
        op: Guid,
        principal: u64,
        args: &[u8],
        id: Guid,
    ) -> Result<(), Error> {
        let key = binding_key(TY_RESULT, op);
        if key.obj != self.last
            || key.off == 0
            || key.obj == 0
            || id == [0; 16]
            || self.history.records.results.contains_key(&op)
            || self.history.submitting.is_some()
        {
            return Err(Error::Busy);
        }
        self.history.submitting = Some((
            op,
            Receipt {
                hash: digest_request(principal, args),
                result: Outcome {
                    id,
                    commit: self.next_commit()?,
                },
            },
        ));
        Ok(())
    }
    pub fn apply_management(
        &mut self,
        op: Guid,
        principal: u64,
        args: &[u8],
        change: Edit<'_>,
        now: u64,
    ) -> Result<Outcome, Error> {
        self.writable()?;
        if let Some(ok) = self.outcome(op, principal, args)? {
            return Ok(ok);
        }
        let key = binding_key(TY_RESULT, op);
        if key.obj != self.last
            || key.off == 0
            || self.uncommitted()
            || self.history.submitting.is_some()
        {
            return Err(Error::Busy);
        }
        let id = match change {
            Edit::Clean(p) => p.uuid,
            Edit::Create(_, id, _) | Edit::Save { id, .. } => id,
            Edit::Drop(p) => p.guid,
            Edit::Limits(v, _) | Edit::Remove(v) => self.vol(v)?.uuid,
        };
        if id == [0; 16] {
            return Err(Error::Invalid);
        }
        let freeing = matches!(
            change,
            Edit::Clean(_) | Edit::Drop(_) | Edit::Remove(_) | Edit::Limits(_, _)
        );
        let result = Outcome {
            id,
            commit: self.next_commit()?,
        };
        self.store.space_mut().reserve_quiet(
            Need {
                meta: META,
                data: 0,
                dup: 0,
            },
            if freeing {
                Purpose::Freeing
            } else {
                Purpose::Normal
            },
        )?;
        self.history.submitting = Some((
            op,
            Receipt {
                hash: digest_request(principal, args),
                result,
            },
        ));
        let done = match change {
            Edit::Clean(p) => self.clean(p, op, principal as u32, now),
            Edit::Save {
                vol,
                label,
                id,
                utc_ns,
            } => self
                .create_snapshot_set(
                    SnapshotRequest {
                        principal,
                        set: op,
                        members: &[vol],
                        kind: Kind::Manual,
                        utc_ns,
                        bucket: 0,
                        label,
                    },
                    now,
                    || Ok(id),
                )
                .map(|_| ()),
            Edit::Drop(point) => self.remove_snapshot(point, principal, op, now).map(|_| ()),
            Edit::Limits(v, l) => self.set_limits(v, l, now).map(|_| ()),
            Edit::Create(name, uuid, owner) => self
                .create_volume(name, uuid, VolumeKind::File, owner, now)
                .map(|_| ()),
            Edit::Remove(v) => self.remove_volume(v),
        };
        if let Err(e) = done {
            if self.history.submitting.take().is_some() {
                self.store.space_mut().cancel_management(META);
            }
            return Err(e);
        }
        if self.history.submitting.is_some() {
            self.commit(now)?;
        }
        Ok(result)
    }
    pub(crate) fn publish_result(&mut self) -> Result<(), Error> {
        let Some((op, row)) = self.history.submitting.take() else {
            return Ok(());
        };
        let map = &mut self.history.records.results;
        if map.len() == KEEP {
            let (&old, _) = map
                .iter()
                .min_by_key(|(_, r)| r.result.commit)
                .ok_or(Error::Invalid)?;
            self.pool_tree
                .remove(
                    &mut self.cache,
                    &mut self.store,
                    &binding_key(TY_RESULT, old),
                )?
                .ok_or(Error::Invalid)?;
            map.remove(&old);
        }
        self.pool_tree.insert(
            &mut self.cache,
            &mut self.store,
            binding_key(TY_RESULT, op),
            &row.bytes(),
        )?;
        map.insert(op, row);
        self.ro_compat |= POLICY_RO;
        Ok(())
    }
}
impl History {
    pub(crate) fn submission_meta(&self) -> u64 {
        if self.submitting.is_some() { META } else { 0 }
    }
}
