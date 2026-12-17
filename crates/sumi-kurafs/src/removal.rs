//! A pending home keeps its original name, UUID, root and blocks until
//! the account store decides its fate. No pathname can replace the ticket.
use crate::{
    Disk, Error, Pool, ROOT_OBJ, VolId, VolumeKind,
    allocator::{Need, Purpose},
    format::history::POLICY_RO,
};
use alloc::{string::String, vec::Vec};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingHome {
    pub volume: VolId,
    pub uuid: [u8; 16],
    pub name: String,
    pub uid: u32,
}
impl<D: Disk> Pool<D> {
    pub fn pending_homes(&self) -> Result<Vec<PendingHome>, Error> {
        self.usable()?;
        let mut tickets = Vec::new();
        for (&id, v) in &self.vols.live {
            if v.room.flags != 0 {
                tickets.push(PendingHome {
                    volume: VolId(id),
                    uuid: v.uuid,
                    name: String::from(v.name.strip_prefix("home/").ok_or(Error::Invalid)?),
                    uid: (v.room.flags >> 1) as u32,
                });
            }
        }
        Ok(tickets)
    }
    pub fn prepare_home(&mut self, vol: VolId, uid: u32, now: u64) -> Result<(), Error> {
        self.writable()?;
        if self.history.records.conversions.contains_key(&vol.0)
            || !self.pending_homes()?.is_empty()
            || self.has_history(vol)
            || self.changing_membership(vol)
        {
            return Err(Error::Busy);
        }
        let v = self.vol(vol)?;
        if v.kind != VolumeKind::File
            || !v.name.starts_with("home/")
            || v.uuid == [0; 16]
            || self.stat(vol, ROOT_OBJ)?.uid != uid
        {
            return Err(Error::Invalid);
        }
        if self.uncommitted() {
            self.commit(now)?;
        }
        self.reserve(Need::call(0, 0), Purpose::Freeing)?;
        let v = self.vol_mut(vol)?;
        v.room.flags = (u64::from(uid) << 1) | 1;
        v.dirty = true;
        self.ro_compat |= POLICY_RO;
        self.commit(now)?;
        Ok(())
    }
    pub fn resolve_home(
        &mut self,
        ticket: &PendingHome,
        retired: bool,
        now: u64,
    ) -> Result<(), Error> {
        self.writable()?;
        if !self.pending_homes()?.contains(ticket) {
            return Err(Error::Invalid);
        }
        if self.uncommitted() {
            self.commit(now)?;
        }
        let id = ticket.volume;
        if !retired {
            self.reserve(Need::call(0, 0), Purpose::Freeing)?;
        }
        let flags = core::mem::take(&mut self.vol_mut(id)?.room.flags);
        if retired {
            if let Err(e) = self.remove_volume(id) {
                if let Ok(v) = self.vol_mut(id) {
                    v.room.flags = flags;
                }
                return Err(e);
            }
        } else {
            self.vol_mut(id)?.dirty = true;
        }
        self.commit(now)?;
        Ok(())
    }
}
