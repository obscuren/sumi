//! Directories (spec §5.4): a directory's entries are `TY_DIR_ENTRY` items of its volume's tree,
//! keyed by a hash of the name, so a listing has resumable cookies and stays correct while the
//! directory changes.
//!
//! ```text
//! TY_DIR_ENTRY  volume tree, obj = the directory, off = the entry's cookie (10 + L bytes):
//!               0..8 object id  8 kind (ObjKind)  9 L = name length (1..=255)  10.. the name
//! ```
//!
//! **Cookies.** `h` = the first 8 bytes of `blake3::hash(name)` as a little-endian `u64`; an
//! entry's cookie is `(h & !0xFF) | i` for the smallest `i` in 0..=255 not taken by another
//! name of the same `h & !0xFF` (all 256 taken: `NoSpace`). A name keeps its cookie while it
//! exists (a rename over it keeps the replaced entry's cookie). Lookups compare the stored name:
//! cookies collide. Volume names (`TY_VOLUME_NAME`, volume.rs) follow the same rule. In the
//! tests a hook makes every name hash to one value.
//!
//! **Listings.** `read_dir(start, max)` gives the entries with `cookie >= start` in cookie
//! order, at most `max` (at least 1: `max = 0` is `Invalid`, M-2), and `next` = the last one's
//! cookie + 1 (`None` at the end, or past `u64::MAX`). So every entry present for a whole listing is returned exactly once, whatever
//! is created or removed between pages. No `.` or `..`: only real entries.
//!
//! **Names:** 1..=255 bytes, without `/` or NUL, not `.`, `..` or `.versions` (any other bytes,
//! UTF-8 or not). **Rules:** `unlink` of a directory with entries is `NotEmpty`; `rename`
//! replaces a file by a file and a directory by an empty directory (`NotEmpty` otherwise),
//! refuses a file over a directory (`IsDir`), a directory over a file (`NotDir`) and a directory
//! into itself or below it (`Invalid`); a name renamed onto itself changes nothing. A change of
//! names sets the directory's `mtime` and `ctime`; a rename sets the moved object's `ctime`.
//! Every call checks all it can refuse before it changes anything (decision 2), so a refused
//! call leaves the pool as it was; an error after the first change fails the pool.

use crate::allocator::{Need, Purpose};
use crate::format::{Key, TY_DIR_ENTRY};
use crate::object::{Inode, bad_obj, inode_key, obj_kind};
use crate::pool::Pool;
use crate::{Damage, DamageKind, Disk, Error, Event, ObjId, ObjKind, Owner, VolId};
use alloc::collections::BTreeSet;
use alloc::vec;
use alloc::vec::Vec;

/// The longest name.
pub(crate) const NAME_MAX: usize = 255;
/// Bytes of a `TY_DIR_ENTRY` value before the name.
const ENTRY_HEAD: usize = 10;
/// Names a bucket of cookies holds.
const BUCKET: u64 = 256;

/// One page of a directory listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirPage {
    pub entries: Vec<DirEntry>,
    /// The `start` of the next page; `None` at the end.
    pub next: Option<u64>,
}

/// A directory entry as `read_dir` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    pub name: Vec<u8>,
    pub obj: ObjId,
    pub kind: ObjKind,
    pub cookie: u64,
}

/// A name a directory may hold (module header), else `InvalidName`.
pub(crate) fn check_name(name: &[u8]) -> Result<(), Error> {
    let ok = (1..=NAME_MAX).contains(&name.len())
        && !name.iter().any(|&b| b == b'/' || b == 0)
        && !matches!(name, b"." | b".." | b".versions");
    if ok { Ok(()) } else { Err(Error::InvalidName) }
}

/// The keys of the bucket of hash `h` under `(obj, ty)`: `from` inclusive, `to` exclusive.
pub(crate) fn bucket(obj: u64, ty: u8, h: u64) -> (Key, Key) {
    let base = h & !0xFF;
    let from = Key { obj, ty, off: base };
    let to = match base.checked_add(BUCKET) {
        Some(off) => Key { obj, ty, off },
        None => Key {
            obj,
            ty: ty.wrapping_add(1),
            off: 0,
        },
    };
    (from, to)
}

/// What a bucket holds for a name.
pub(crate) struct BucketScan {
    /// The name's cookie and value, if it is there.
    pub(crate) found: Option<(u64, Vec<u8>)>,
    /// The cookie a new name would take (`None`: the bucket is full).
    pub(crate) free: Option<u64>,
}

/// Looks for `name` among a bucket's items (from `base`), naming each value's name with
/// `name_of`; `Decode` for a value it cannot read or a key outside the bucket.
pub(crate) fn scan_bucket(
    items: &[(Key, Vec<u8>)],
    base: u64,
    name: &[u8],
    name_of: fn(&[u8]) -> Option<&[u8]>,
) -> Result<BucketScan, DamageKind> {
    let mut taken = [false; BUCKET as usize];
    let mut found = None;
    for (k, v) in items {
        let i = k
            .off
            .checked_sub(base)
            .filter(|&i| i < BUCKET)
            .ok_or(DamageKind::Decode)?;
        if let Some(t) = taken.get_mut(i as usize) {
            *t = true;
        }
        if name_of(v).ok_or(DamageKind::Decode)? == name {
            found = Some((k.off, v.clone()));
        }
    }
    let free = taken.iter().position(|&t| !t).map(|i| base | i as u64);
    Ok(BucketScan { found, free })
}

fn entry_key(dir: ObjId, cookie: u64) -> Key {
    Key {
        obj: dir.0,
        ty: TY_DIR_ENTRY,
        off: cookie,
    }
}

/// The keys just past directory `dir`'s entries.
fn entries_end(dir: ObjId) -> Key {
    Key {
        obj: dir.0,
        ty: TY_DIR_ENTRY + 1,
        off: 0,
    }
}

fn encode_entry(obj: ObjId, kind: ObjKind, name: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(ENTRY_HEAD + name.len());
    out.extend_from_slice(&obj.0.to_le_bytes());
    out.push(kind as u8);
    out.push(name.len() as u8);
    out.extend_from_slice(name);
    out
}

/// An entry's object, kind and name; `None` for a value that does not decode.
pub(crate) fn decode_entry(v: &[u8]) -> Option<(ObjId, ObjKind, &[u8])> {
    let mut a = [0u8; 8];
    a.copy_from_slice(v.get(0..8)?);
    let kind = obj_kind(*v.get(8)?)?;
    let len = usize::from(*v.get(9)?);
    let name = v.get(ENTRY_HEAD..)?;
    if name.len() != len || len == 0 {
        return None;
    }
    Some((ObjId(u64::from_le_bytes(a)), kind, name))
}

fn entry_name(v: &[u8]) -> Option<&[u8]> {
    decode_entry(v).map(|e| e.2)
}

/// An entry found by name.
#[derive(Debug, Clone, Copy)]
struct Found {
    cookie: u64,
    obj: ObjId,
}

/// The two directories of a rename, with the inode changes it makes.
struct Parents {
    from: Inode,
    /// `None` when both are one directory.
    to: Option<Inode>,
}

impl<D: Disk> Pool<D> {
    /// The hash a name's cookie comes from (module header).
    pub(crate) fn name_hash(&self, name: &[u8]) -> u64 {
        #[cfg(test)]
        if let Some(h) = self.vols.hash_hook {
            return h;
        }
        let h = blake3::hash(name);
        let mut a = [0u8; 8];
        a.copy_from_slice(&h.as_bytes()[..8]);
        u64::from_le_bytes(a)
    }

    /// Directory `dir`'s inode: `NotFound` if there is no such object, `NotDir` if it is not a
    /// directory.
    fn dir_inode(&mut self, vol: VolId, dir: ObjId) -> Result<Inode, Error> {
        self.dir_inode_in(vol.into(), dir)
    }
    fn dir_inode_in(&mut self, view: crate::snapshot::View, dir: ObjId) -> Result<Inode, Error> {
        let inode = self.view_inode(view, dir)?;
        if inode.kind != ObjKind::Dir {
            return Err(Error::NotDir);
        }
        Ok(inode)
    }

    /// `name` in directory `dir`: its entry if there is one, and the cookie a new entry of the
    /// name would take (`None`: its bucket is full).
    fn find(
        &mut self,
        vol: VolId,
        dir: ObjId,
        name: &[u8],
    ) -> Result<(Option<Found>, Option<u64>), Error> {
        self.find_in(vol.into(), dir, name)
    }
    fn find_in(
        &mut self,
        view: crate::snapshot::View,
        dir: ObjId,
        name: &[u8],
    ) -> Result<(Option<Found>, Option<u64>), Error> {
        let vol = view.vol;
        let h = self.name_hash(name);
        let (from, to) = bucket(dir.0, TY_DIR_ENTRY, h);
        let items = self.view_range(view, &from, &to, BUCKET as usize)?;
        let scan =
            scan_bucket(&items, from.off, name, entry_name).map_err(|_| bad_obj(vol, dir))?;
        let found = match scan.found {
            Some((cookie, v)) => {
                let (obj, _, _) = decode_entry(&v).ok_or_else(|| bad_obj(vol, dir))?;
                Some(Found { cookie, obj })
            }
            None => None,
        };
        Ok((found, scan.free))
    }

    /// Whether volume `vol`'s tree holds any item of object `obj` (decision 42).
    pub(crate) fn object_has_items(&mut self, vol: VolId, obj: u64) -> Result<bool, Error> {
        let from = Key { obj, ty: 0, off: 0 };
        let to = Key {
            obj: obj.checked_add(1).ok_or(Error::NoSpace)?,
            ty: 0,
            off: 0,
        };
        Ok(!self.vrange(vol, &from, &to, 1)?.is_empty())
    }

    /// Whether directory `dir` has no entries.
    fn is_empty_dir(&mut self, vol: VolId, dir: ObjId) -> Result<bool, Error> {
        let first = self.vrange(vol, &entry_key(dir, 0), &entries_end(dir), 1)?;
        Ok(first.is_empty())
    }

    /// Whether `target` is directory `top` or lies below it: a walk down from `top` (an inode
    /// does not name its parent).
    fn within(&mut self, vol: VolId, target: ObjId, top: ObjId) -> Result<bool, Error> {
        if target == top {
            return Ok(true);
        }
        let mut todo = vec![top];
        let mut seen = BTreeSet::new();
        while let Some(d) = todo.pop() {
            let mut start = Some(0u64);
            while let Some(s) = start {
                let items = self.vrange(vol, &entry_key(d, s), &entries_end(d), 256)?;
                start = match items.last() {
                    Some((k, _)) if items.len() == 256 => k.off.checked_add(1),
                    _ => None,
                };
                for (_, v) in &items {
                    let (obj, kind, _) = decode_entry(v).ok_or_else(|| bad_obj(vol, d))?;
                    if kind != ObjKind::Dir {
                        continue;
                    }
                    if obj == target {
                        return Ok(true);
                    }
                    if seen.insert(obj) {
                        todo.push(obj);
                    }
                }
            }
        }
        Ok(false)
    }

    /// The object `name` names in directory `dir`.
    pub fn lookup(&mut self, vol: VolId, dir: ObjId, name: &[u8]) -> Result<Option<ObjId>, Error> {
        self.usable()?;
        check_name(name)?;
        self.dir_inode(vol, dir)?;
        Ok(self.find(vol, dir, name)?.0.map(|f| f.obj))
    }

    /// Resolve a component using the saved directory and its original name.
    pub fn snapshot_lookup(
        &mut self,
        reader: &crate::SnapshotReader,
        dir: ObjId,
        name: &[u8],
    ) -> Result<Option<ObjId>, Error> {
        let view = self.saved_view(reader)?;
        check_name(name)?;
        self.dir_inode_in(view, dir)?;
        Ok(self.find_in(view, dir, name)?.0.map(|f| f.obj))
    }

    pub(crate) fn clone_destination(
        &mut self,
        vol: VolId,
        dir: ObjId,
        name: &[u8],
    ) -> Result<u64, Error> {
        check_name(name)?;
        self.dir_inode(vol, dir)?;
        let (found, cookie) = self.find(vol, dir, name)?;
        if found.is_some() {
            return Err(Error::Exists);
        }
        cookie.ok_or(Error::NoSpace)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn publish_clone(
        &mut self,
        vol: VolId,
        dir: ObjId,
        obj: ObjId,
        cookie: u64,
        name: &[u8],
        owner: Owner,
        size: u64,
        now: u64,
    ) -> Result<(), Error> {
        let mut parent = self.dir_inode(vol, dir)?;
        parent.mtime = now;
        parent.ctime = now;
        let mut inode = Inode::new(ObjKind::File, owner, 1, now);
        inode.size = size;
        self.create_in(
            vol,
            dir,
            &parent,
            obj,
            self.vol(vol)?.next_obj,
            &inode,
            entry_key(dir, cookie),
            name,
        )
    }

    /// Makes a file or a directory (`Symlink` is `Invalid` in stage 1) named `name` in `dir`,
    /// owned by `owner`, every time `now_ns`; the directory's `mtime` and `ctime` become
    /// `now_ns`. `Exists` if the name is taken.
    pub fn create(
        &mut self,
        vol: VolId,
        dir: ObjId,
        name: &[u8],
        kind: ObjKind,
        owner: Owner,
        now_ns: u64,
    ) -> Result<ObjId, Error> {
        self.writable()?;
        self.admit(vol, |p| p.create(vol, dir, name, kind, owner, now_ns))?;
        check_name(name)?;
        if kind == ObjKind::Symlink {
            return Err(Error::Invalid);
        }
        let mut parent = self.dir_inode(vol, dir)?;
        let (found, free) = self.find(vol, dir, name)?;
        if found.is_some() {
            return Err(Error::Exists);
        }
        let cookie = free.ok_or(Error::NoSpace)?;
        let obj = self.vol(vol)?.next_obj;
        let next = obj.checked_add(1).ok_or(Error::NoSpace)?;
        if self.object_has_items(vol, obj)? {
            // Move the counter past the highest object so the next create works (item 30); the
            // next commit writes it.
            if let Some(top) = self.highest_obj(vol)?
                && let Some(to) = top.checked_add(1)
            {
                let v = self.vol_mut(vol)?;
                v.next_obj = to;
                v.dirty = true;
                self.events.push(Event::NextObjMoved {
                    vol: vol.0,
                    from: obj,
                    to,
                });
            }
            return Err(Error::Damaged(Damage {
                addr: 0,
                what: DamageKind::Tree,
                vol: Some(vol),
                obj: Some(ObjId(obj)),
            }));
        }
        let nlink = if kind == ObjKind::Dir {
            parent.nlink = parent.nlink.checked_add(1).ok_or(Error::Invalid)?;
            2
        } else {
            1
        };
        parent.mtime = now_ns;
        parent.ctime = now_ns;
        let inode = Inode::new(kind, owner, nlink, now_ns);
        let obj = ObjId(obj);
        self.reserve_volume(vol, Need::call(0, 0), Default::default(), Purpose::Normal)?;
        let r = self.create_in(
            vol,
            dir,
            &parent,
            obj,
            next,
            &inode,
            entry_key(dir, cookie),
            name,
        );
        self.settled(r.map(|()| obj))
    }

    #[allow(clippy::too_many_arguments)]
    fn create_in(
        &mut self,
        vol: VolId,
        dir: ObjId,
        parent: &Inode,
        obj: ObjId,
        next: u64,
        inode: &Inode,
        key: Key,
        name: &[u8],
    ) -> Result<(), Error> {
        let v = self.vol_mut(vol)?;
        v.next_obj = next;
        v.dirty = true;
        self.policy.owners.update(vol, None, Some(inode.uid));
        self.vput(vol, inode_key(obj), &inode.encode())?;
        self.vput(vol, key, &encode_entry(obj, inode.kind, name))?;
        self.put_inode(vol, dir, parent)
    }

    /// Removes `name` from `dir`, and the object it names (`NotEmpty` for a directory with
    /// entries); the directory's `mtime` and `ctime` become `now_ns`.
    pub fn unlink(
        &mut self,
        vol: VolId,
        dir: ObjId,
        name: &[u8],
        now_ns: u64,
    ) -> Result<(), Error> {
        self.writable()?;
        check_name(name)?;
        let mut parent = self.dir_inode(vol, dir)?;
        let found = self.find(vol, dir, name)?.0.ok_or(Error::NotFound)?;
        let target = self.inode(vol, found.obj).map_err(|e| match e {
            Error::NotFound => bad_obj(vol, found.obj),
            e => e,
        })?;
        let extents = if target.kind == ObjKind::Dir {
            if !self.is_empty_dir(vol, found.obj)? {
                return Err(Error::NotEmpty);
            }
            parent.nlink = parent
                .nlink
                .checked_sub(1)
                .ok_or_else(|| bad_obj(vol, dir))?;
            crate::data::Releases::default()
        } else {
            self.retirement_need(vol, found.obj, 0)?
        };
        parent.mtime = now_ns;
        parent.ctime = now_ns;
        self.reserve_volume(vol, Need::call(0, extents.total), extents, Purpose::Freeing)?;
        let r = self.unlink_in(vol, dir, &parent, found);
        self.settled(r)
    }

    fn unlink_in(&mut self, vol: VolId, dir: ObjId, parent: &Inode, f: Found) -> Result<(), Error> {
        self.vdel(vol, &entry_key(dir, f.cookie))?;
        self.remove_object(vol, f.obj)?;
        self.put_inode(vol, dir, parent)
    }

    /// Moves `from_name` of `from_dir` to `to_name` of `to_dir`, replacing what `to_name` named
    /// by the rules of the module header. Both directories' `mtime` and `ctime`, and the moved
    /// object's `ctime`, become `now_ns`.
    pub fn rename(
        &mut self,
        vol: VolId,
        from_dir: ObjId,
        from_name: &[u8],
        to_dir: ObjId,
        to_name: &[u8],
        now_ns: u64,
    ) -> Result<(), Error> {
        self.writable()?;
        self.admit(vol, |p| {
            p.rename(vol, from_dir, from_name, to_dir, to_name, now_ns)
        })?;
        check_name(from_name)?;
        check_name(to_name)?;
        let from = self.dir_inode(vol, from_dir)?;
        let to = if to_dir == from_dir {
            None
        } else {
            Some(self.dir_inode(vol, to_dir)?)
        };
        let src = self
            .find(vol, from_dir, from_name)?
            .0
            .ok_or(Error::NotFound)?;
        if from_dir == to_dir && from_name == to_name {
            return Ok(());
        }
        // An entry whose object is not there is damage.
        let dangling = |obj| {
            move |e| match e {
                Error::NotFound => bad_obj(vol, obj),
                e => e,
            }
        };
        let mut moved = self.inode(vol, src.obj).map_err(dangling(src.obj))?;
        let src_dir = moved.kind == ObjKind::Dir;
        if src_dir && (to_dir == src.obj || (to.is_some() && self.within(vol, to_dir, src.obj)?)) {
            return Err(Error::Invalid);
        }
        let (dst, free) = self.find(vol, to_dir, to_name)?;
        let mut dst_dir = false;
        // A rename over a file frees it (and what it held); any other only adds.
        let mut reserve = (Need::call(0, 0), Purpose::Normal, Default::default());
        match dst {
            Some(d) if d.obj == src.obj => return Ok(()),
            Some(d) => {
                let kind = self.inode(vol, d.obj).map_err(dangling(d.obj))?.kind;
                dst_dir = kind == ObjKind::Dir;
                match (src_dir, dst_dir) {
                    (false, true) => return Err(Error::IsDir),
                    (true, false) => return Err(Error::NotDir),
                    (true, true) if !self.is_empty_dir(vol, d.obj)? => {
                        return Err(Error::NotEmpty);
                    }
                    (true, true) => reserve.1 = Purpose::Freeing,
                    (false, false) => {
                        let extents = self.retirement_need(vol, d.obj, 0)?;
                        reserve = (Need::call(0, extents.total), Purpose::Freeing, extents);
                    }
                }
            }
            None if free.is_none() => return Err(Error::NoSpace),
            None => {}
        }
        let mut parents = Parents { from, to };
        let damaged = || bad_obj(vol, to_dir);
        match &mut parents.to {
            None => {
                if dst_dir {
                    let p = &mut parents.from;
                    p.nlink = p.nlink.checked_sub(1).ok_or_else(damaged)?;
                }
            }
            Some(t) => {
                let gained = u32::from(src_dir);
                let lost = u32::from(dst_dir);
                t.nlink = t
                    .nlink
                    .checked_add(gained)
                    .and_then(|n| n.checked_sub(lost))
                    .ok_or_else(damaged)?;
                let f = &mut parents.from;
                f.nlink = f.nlink.checked_sub(gained).ok_or_else(damaged)?;
            }
        }
        for p in core::iter::once(&mut parents.from).chain(parents.to.as_mut()) {
            p.mtime = now_ns;
            p.ctime = now_ns;
        }
        moved.ctime = now_ns;
        let key = match dst {
            Some(d) => entry_key(to_dir, d.cookie),
            None => entry_key(to_dir, free.ok_or(Error::Invalid)?),
        };
        let plan = RenamePlan {
            from_dir,
            to_dir,
            src,
            dst,
            key,
            moved,
        };
        self.reserve_volume(vol, reserve.0, reserve.2, reserve.1)?;
        let r = self.rename_in(vol, &plan, &parents, to_name);
        self.settled(r)
    }

    fn rename_in(
        &mut self,
        vol: VolId,
        plan: &RenamePlan,
        parents: &Parents,
        to_name: &[u8],
    ) -> Result<(), Error> {
        self.vdel(vol, &entry_key(plan.from_dir, plan.src.cookie))?;
        if let Some(d) = plan.dst {
            self.remove_object(vol, d.obj)?;
        }
        let entry = encode_entry(plan.src.obj, plan.moved.kind, to_name);
        self.vput(vol, plan.key, &entry)?;
        self.put_inode(vol, plan.src.obj, &plan.moved)?;
        self.put_inode(vol, plan.from_dir, &parents.from)?;
        if let Some(t) = &parents.to {
            self.put_inode(vol, plan.to_dir, t)?;
        }
        Ok(())
    }

    /// The entries of `dir` with `cookie >= start`, in cookie order, at most `max` (module
    /// header).
    pub fn read_dir(
        &mut self,
        vol: VolId,
        dir: ObjId,
        start: u64,
        max: usize,
    ) -> Result<DirPage, Error> {
        self.usable()?;
        self.read_dir_in(vol.into(), dir, start, max)
    }

    /// Page through a saved directory with the usual cookie ordering.
    pub fn snapshot_read_dir(
        &mut self,
        reader: &crate::SnapshotReader,
        dir: ObjId,
        start: u64,
        max: usize,
    ) -> Result<DirPage, Error> {
        let view = self.saved_view(reader)?;
        self.read_dir_in(view, dir, start, max)
    }

    fn read_dir_in(
        &mut self,
        view: crate::snapshot::View,
        dir: ObjId,
        start: u64,
        max: usize,
    ) -> Result<DirPage, Error> {
        let vol = view.vol;
        if max == 0 {
            return Err(Error::Invalid);
        }
        self.dir_inode_in(view, dir)?;
        let items = self.view_range(
            view,
            &entry_key(dir, start),
            &entries_end(dir),
            max.saturating_add(1),
        )?;
        let more = items.len() > max;
        let mut entries = Vec::with_capacity(items.len().min(max));
        for (k, v) in items.into_iter().take(max) {
            let (obj, kind, name) = decode_entry(&v).ok_or_else(|| bad_obj(vol, dir))?;
            entries.push(DirEntry {
                name: name.to_vec(),
                obj,
                kind,
                cookie: k.off,
            });
        }
        let next = match (more, entries.last()) {
            (false, _) => None,
            (true, Some(e)) => e.cookie.checked_add(1),
            (true, None) => Some(start),
        };
        Ok(DirPage { entries, next })
    }
}

/// What `rename` checked before it changes anything.
struct RenamePlan {
    from_dir: ObjId,
    to_dir: ObjId,
    src: Found,
    dst: Option<Found>,
    /// The key the moved entry takes.
    key: Key,
    /// The moved object's inode, its `ctime` set.
    moved: Inode,
}
