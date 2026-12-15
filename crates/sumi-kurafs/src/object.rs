//! Objects (spec §5.4): a file or directory is an object of a volume, its `TY_INODE` item
//! (volume tree, obj = object id, off 0) holding what `stat` tells. Ids come from the volume's
//! `next_obj`; `ROOT_OBJ` (1) is the root directory `create_volume` makes.
//!
//! ```text
//! TY_INODE (85 bytes)  0 kind (ObjKind)  1..5 nlink u32  5..9 uid u32  9..13 gid u32
//!                      13..17 mode u32 (0o7777)  17..25 size u64  25..33 mtime_ns
//!                      33..41 ctime_ns  41..49 btime_ns  49..53 key_id u32 (0)
//!                      53..57 flags u32 (bit 0 NO_BACKUP, spec §22; nothing sets it in
//!                      stage 1)  57..65 data_gen u64  65..85 reserved (0)
//! ```
//!
//! `data_gen` is the file's data generation (R87): every `write` and `set_size` that changes
//! the file adds 1 (data.rs), nothing else touches it, so `(volume, object, data_gen)` names
//! one version of a file's bytes. An inode written before it existed has zeros there and reads
//! 0, so the format version did not change. `key_id`, unknown flag bits and the reserved bytes
//! are kept as read. No access time (spec §5.2 item 13). `nlink` is 1 for a file and
//! `2 + subdirectories` for a directory. Times follow Unix: a change to an object's inode data
//! (`set_mode`, `set_owner`, `set_mtime`, a rename of it) sets its `ctime`; dir.rs sets a
//! directory's `mtime` and `ctime` when its names change. The library never reads a clock:
//! every time is the caller's `now_ns`, stored as given.

use crate::allocator::{Need, Purpose};
use crate::format::{Key, TY_INODE};
use crate::pool::Pool;
use crate::volume::in_vol;
use crate::{Damage, DamageKind, Disk, Error, ObjId, ObjKind, Owner, VolId};

/// Bytes of a `TY_INODE` value.
pub(crate) const INODE_VALUE: usize = 85;
/// The bits of a mode an object keeps.
pub(crate) const MODE_MASK: u32 = 0o7777;

/// What `stat` tells of an object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stat {
    pub kind: ObjKind,
    pub size: u64,
    pub nlink: u32,
    pub uid: u32,
    pub gid: u32,
    pub mode: u32,
    pub mtime_ns: u64,
    pub ctime_ns: u64,
    pub btime_ns: u64,
    /// The data generation (R87): with the volume and object, it names a version of the file.
    pub data_gen: u64,
}

/// A `TY_INODE` item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Inode {
    pub(crate) kind: ObjKind,
    pub(crate) nlink: u32,
    pub(crate) uid: u32,
    pub(crate) gid: u32,
    pub(crate) mode: u32,
    pub(crate) size: u64,
    pub(crate) mtime: u64,
    pub(crate) ctime: u64,
    pub(crate) btime: u64,
    key_id: u32,
    flags: u32,
    pub(crate) data_gen: u64,
    reserved: [u8; 20],
}

pub(crate) fn obj_kind(b: u8) -> Option<ObjKind> {
    match b {
        1 => Some(ObjKind::File),
        2 => Some(ObjKind::Dir),
        3 => Some(ObjKind::Symlink),
        _ => None,
    }
}

pub(crate) fn inode_key(obj: ObjId) -> Key {
    Key {
        obj: obj.0,
        ty: TY_INODE,
        off: 0,
    }
}

fn rd32(v: &[u8; INODE_VALUE], at: usize) -> Result<u32, DamageKind> {
    let a = v.get(at..at + 4).and_then(|s| <[u8; 4]>::try_from(s).ok());
    a.map(u32::from_le_bytes).ok_or(DamageKind::Decode)
}

fn rd64(v: &[u8; INODE_VALUE], at: usize) -> Result<u64, DamageKind> {
    let a = v.get(at..at + 8).and_then(|s| <[u8; 8]>::try_from(s).ok());
    a.map(u64::from_le_bytes).ok_or(DamageKind::Decode)
}

impl Inode {
    /// A new object of `kind` owned by `owner` (its mode cut to `0o7777`), every time `now_ns`.
    pub(crate) fn new(kind: ObjKind, owner: Owner, nlink: u32, now_ns: u64) -> Inode {
        Inode {
            kind,
            nlink,
            uid: owner.uid,
            gid: owner.gid,
            mode: owner.mode & MODE_MASK,
            size: 0,
            mtime: now_ns,
            ctime: now_ns,
            btime: now_ns,
            key_id: 0,
            flags: 0,
            data_gen: 0,
            reserved: [0; 20],
        }
    }

    pub(crate) fn encode(&self) -> [u8; INODE_VALUE] {
        let mut out = [0u8; INODE_VALUE];
        out[0] = self.kind as u8;
        out[1..5].copy_from_slice(&self.nlink.to_le_bytes());
        out[5..9].copy_from_slice(&self.uid.to_le_bytes());
        out[9..13].copy_from_slice(&self.gid.to_le_bytes());
        out[13..17].copy_from_slice(&self.mode.to_le_bytes());
        out[17..25].copy_from_slice(&self.size.to_le_bytes());
        out[25..33].copy_from_slice(&self.mtime.to_le_bytes());
        out[33..41].copy_from_slice(&self.ctime.to_le_bytes());
        out[41..49].copy_from_slice(&self.btime.to_le_bytes());
        out[49..53].copy_from_slice(&self.key_id.to_le_bytes());
        out[53..57].copy_from_slice(&self.flags.to_le_bytes());
        out[57..65].copy_from_slice(&self.data_gen.to_le_bytes());
        out[65..].copy_from_slice(&self.reserved);
        out
    }

    /// `Decode` for a wrong length, an unknown kind or a mode with bits above `0o7777`.
    pub(crate) fn decode(v: &[u8]) -> Result<Inode, DamageKind> {
        let v: &[u8; INODE_VALUE] = v.try_into().map_err(|_| DamageKind::Decode)?;
        let kind = obj_kind(v[0]).ok_or(DamageKind::Decode)?;
        let mode = rd32(v, 13)?;
        if mode & !MODE_MASK != 0 {
            return Err(DamageKind::Decode);
        }
        let mut reserved = [0u8; 20];
        reserved.copy_from_slice(&v[65..]);
        Ok(Inode {
            kind,
            nlink: rd32(v, 1)?,
            uid: rd32(v, 5)?,
            gid: rd32(v, 9)?,
            mode,
            size: rd64(v, 17)?,
            mtime: rd64(v, 25)?,
            ctime: rd64(v, 33)?,
            btime: rd64(v, 41)?,
            key_id: rd32(v, 49)?,
            flags: rd32(v, 53)?,
            data_gen: rd64(v, 57)?,
            reserved,
        })
    }

    fn stat(&self) -> Stat {
        Stat {
            kind: self.kind,
            size: self.size,
            nlink: self.nlink,
            uid: self.uid,
            gid: self.gid,
            mode: self.mode,
            mtime_ns: self.mtime,
            ctime_ns: self.ctime,
            btime_ns: self.btime,
            data_gen: self.data_gen,
        }
    }
}

/// `Damaged(Decode)` of object `obj` in volume `vol`.
pub(crate) fn bad_obj(vol: VolId, obj: ObjId) -> Error {
    Error::Damaged(Damage {
        addr: 0,
        what: DamageKind::Decode,
        vol: Some(vol),
        obj: Some(obj),
    })
}

impl<D: Disk> Pool<D> {
    /// Object `obj`'s inode (`NotFound` if there is none).
    pub(crate) fn inode(&mut self, vol: VolId, obj: ObjId) -> Result<Inode, Error> {
        self.view_inode(vol.into(), obj)
    }
    pub(crate) fn view_inode(
        &mut self,
        view: crate::snapshot::View,
        obj: ObjId,
    ) -> Result<Inode, Error> {
        let vol = view.vol;
        let v = self
            .view_get(view, &inode_key(obj))
            .map_err(|e| in_vol(e, vol, Some(obj)))?
            .ok_or(Error::NotFound)?;
        Inode::decode(&v).map_err(|_| bad_obj(vol, obj))
    }

    pub(crate) fn put_inode(&mut self, vol: VolId, obj: ObjId, inode: &Inode) -> Result<(), Error> {
        self.vput(vol, inode_key(obj), &inode.encode())
    }

    /// Removes every item of object `obj`: its inode, and its data, which the next commit
    /// releases (data.rs; its dirty pages are forgotten).
    pub(crate) fn remove_object(&mut self, vol: VolId, obj: ObjId) -> Result<(), Error> {
        let owner = self.inode(vol, obj)?.uid;
        self.policy.owners.update(vol, Some(owner), None);
        self.vol_mut(vol)?.data.remove(&obj.0);
        self.release_tail(vol, obj, 0)?;
        let from = Key {
            obj: obj.0,
            ty: 0,
            off: 0,
        };
        let to = match obj.0.checked_add(1) {
            Some(o) => Key {
                obj: o,
                ty: 0,
                off: 0,
            },
            None => Key {
                obj: obj.0,
                ty: u8::MAX,
                off: u64::MAX,
            },
        };
        loop {
            let items = self.vrange(vol, &from, &to, 64)?;
            if items.is_empty() {
                return Ok(());
            }
            for (k, v) in items {
                self.vdel(vol, &k)?;
                self.drop_item(vol, &k, &v)?;
            }
        }
    }

    /// What object `obj` of volume `vol` is (`NotFound` for no such volume or object).
    pub fn stat(&mut self, vol: VolId, obj: ObjId) -> Result<Stat, Error> {
        self.usable()?;
        Ok(self.inode(vol, obj)?.stat())
    }

    /// Attributes in the saved volume, including the saved generation.
    pub fn snapshot_stat(
        &mut self,
        reader: &crate::SnapshotReader,
        obj: ObjId,
    ) -> Result<Stat, Error> {
        let view = self.saved_view(reader)?;
        Ok(self.view_inode(view, obj)?.stat())
    }

    /// Sets the object's mode (cut to `0o7777`) and its `ctime` to `now_ns`.
    pub fn set_mode(
        &mut self,
        vol: VolId,
        obj: ObjId,
        mode: u32,
        now_ns: u64,
    ) -> Result<(), Error> {
        self.change_inode(vol, obj, |i| {
            i.mode = mode & MODE_MASK;
            i.ctime = now_ns;
        })
    }

    /// Sets the object's owner and group, and its `ctime` to `now_ns`.
    pub fn set_owner(
        &mut self,
        vol: VolId,
        obj: ObjId,
        uid: u32,
        gid: u32,
        now_ns: u64,
    ) -> Result<(), Error> {
        self.change_inode(vol, obj, |i| {
            i.uid = uid;
            i.gid = gid;
            i.ctime = now_ns;
        })
    }

    /// Sets the object's `mtime` to `mtime_ns` and its `ctime` to `now_ns` (spec §21.4: the
    /// file protocol's `SET_TIMES`).
    pub fn set_mtime(
        &mut self,
        vol: VolId,
        obj: ObjId,
        mtime_ns: u64,
        now_ns: u64,
    ) -> Result<(), Error> {
        self.change_inode(vol, obj, |i| {
            i.mtime = mtime_ns;
            i.ctime = now_ns;
        })
    }

    fn change_inode(
        &mut self,
        vol: VolId,
        obj: ObjId,
        f: impl Fn(&mut Inode) + Copy,
    ) -> Result<(), Error> {
        self.writable()?;
        self.admit(vol, |p| p.change_inode(vol, obj, f))?;
        let mut inode = self.inode(vol, obj)?;
        self.reserve_volume(vol, Need::call(0, 0), Default::default(), Purpose::Normal)?;
        let old = inode.uid;
        f(&mut inode);
        self.policy.owners.update(vol, Some(old), Some(inode.uid));
        let r = self.put_inode(vol, obj, &inode);
        self.settled(r)
    }
}
