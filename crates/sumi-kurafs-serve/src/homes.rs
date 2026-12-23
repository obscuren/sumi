//! Homes and service storage as Kura volumes (plan "Homes on Kura", "Service storage").
//!
//! - **A home** is the `File` volume `home/NAME`, its root `uid/gid/`[`HOME_MODE`], holding the
//!   skeleton ([`SkelEntry`]): directories [`SKEL_DIR_MODE`], files [`CREATE_MODE`], every
//!   object the new owner's. [`Fs::make_home`] keeps 7.6's rules: `EXISTS` if the volume is
//!   there, and, unless `again`, if the uid owns any object in a `File` volume
//!   ([`Fs::owns_any`]: files left by an earlier holder of the uid are never handed to a new
//!   user). `Service` and `Sealed` volumes are not asked, nor `/tmp`, which is `ramfsd`'s:
//!   `accountd` never gives a uid twice, so a new uid owns nothing there.
//! - [`Fs::remove_home`] keeps 7.6's rules too (`NOT_FOUND`, `ACCESS_DENIED` for another
//!   owner, `NOT_EMPTY` without `recursive` unless the home holds only the skeleton, byte for
//!   byte) and removes the volume: a home made again under the name is a new volume, with
//!   nothing of the old one in it.
//! - **Homes at start** ([`Fs::homes_from`]): every missing home of root and of each person
//!   in a `passwd` text, made with `again`.
//! - **A service's storage** ([`Fs::open_storage`]) is the `Service` volume `service/NAME`,
//!   root `0/0/0o700`, made the first time it is asked for.
//!
//! A checked owner index covers live and saved roots. The skeleton check
//! reads one directory page at a time and never recurses.

mod removal;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use sumi_kurafs::{DirEntry, Disk, Error, ObjId, ObjKind, Owner, ROOT_OBJ, VolId, VolumeKind};
use sumi_proto::{BAD_MESSAGE, BAD_PATH, EXISTS, IO, NOT_EMPTY, NOT_FOUND, Status, path};
use sumi_ramfs::{CREATE_MODE, HOME_MODE, SKEL_DIR_MODE};

use crate::tree::PAGE_ENTRIES;
use crate::{Fs, HOME_PREFIX, Node, status};

/// A service's storage volume is named `service/NAME` (`kurafsd` asks whether one is there
/// before it opens it: making it is a change, opening it is not).
pub const STORAGE_PREFIX: &str = "service/";
/// The longest storage name.
const STORAGE_NAME_MAX: usize = 32;
/// A storage volume's root: root's alone (every service runs as uid 0 today; the uid is the
/// service's identity, not a privilege).
const STORAGE_ROOT: Owner = Owner {
    uid: 0,
    gid: 0,
    mode: 0o700,
};
/// The bytes of a skeleton file compared at a time.
const COMPARE_BYTES: usize = 4096;

#[cfg(test)]
std::thread_local! {
    /// The directory pages the walks read on this thread (what the host tests measure).
    pub(crate) static WALK_PAGES: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
}

/// One entry of the skeleton a new home gets (the start files of `/boot/share/skel`, read once
/// by `kurafsd`, and [`skel_dirs`]): a directory, or a file and its bytes, at `path` below the
/// home. The directories above an entry are made too, so they need no entries of their own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkelEntry {
    pub path: String,
    pub dir: bool,
    pub data: Vec<u8>,
}

/// The empty directories of the skeleton. `applications` is where a person's apps go: copying
/// one there installs it, and `cp -r` needs the directory to be there. A home that was made
/// without it is not changed here. `appd` adds it when a desktop session starts.
pub fn skel_dirs() -> Vec<SkelEntry> {
    Vec::from([SkelEntry {
        path: String::from("applications"),
        dir: true,
        data: Vec::new(),
    }])
}

/// The whole skeleton: [`skel_dirs`] and those of `files` that `read` finds.
pub fn skeleton(files: &[&str], mut read: impl FnMut(&str) -> Option<Vec<u8>>) -> Vec<SkelEntry> {
    let mut all = skel_dirs();
    all.extend(files.iter().filter_map(|&rel| {
        Some(SkelEntry {
            path: rel.into(),
            dir: false,
            data: read(rel)?,
        })
    }));
    all
}

/// Whether `rel` is one of the skeleton's directories: an entry of its own, or above one.
fn is_skel_dir(skel: &[SkelEntry], rel: &str) -> bool {
    skel.iter().any(|e| {
        (e.dir && e.path == rel)
            || e.path
                .strip_prefix(rel)
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

/// Whether `name` may name a service's storage: `[a-z0-9-]{1,32}`.
fn storage_name_ok(name: &str) -> bool {
    (1..=STORAGE_NAME_MAX).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

impl<D: Disk> Fs<D> {
    fn volume_uuid(&mut self) -> Result<[u8; 16], Status> {
        let id = (self.random_id)()?;
        if id == [0; 16]
            || self
                .pool
                .volumes()
                .map_err(status)?
                .iter()
                .any(|v| v.uuid == id)
        {
            return Err(IO);
        }
        Ok(id)
    }

    /// The volume `name`, if there is one: `None` too for a name no volume can have.
    fn volume_id(&mut self, name: &str) -> Result<Option<VolId>, Status> {
        match self.pool.volume(name) {
            Ok(v) => Ok(v),
            Err(Error::InvalidName) => Ok(None),
            Err(e) => Err(status(e)),
        }
    }

    /// One page of the directory `dir` of volume `vol` from the cursor `start`, and the next
    /// page's cursor (`None` at the end). The walks read a directory a page at a time and hold
    /// no more of it (a user's huge directory, held whole, could make an allocation that cannot
    /// fail softly abort `kurafsd`); each page first asks the heap for room
    /// ([`sumi_ramfs::heap_room`]: `NO_SPACE`, never an abort).
    fn page(
        &mut self,
        vol: VolId,
        dir: ObjId,
        start: u64,
    ) -> Result<(Vec<DirEntry>, Option<u64>), Status> {
        sumi_ramfs::heap_room()?;
        let page = self
            .pool
            .read_dir(vol, dir, start, PAGE_ENTRIES)
            .map_err(status)?;
        #[cfg(test)]
        WALK_PAGES.with(|n| n.set(n.get() + 1));
        // Each page moves on; one that does not would be damage (as `Fs::read_dir`).
        match page.next {
            Some(next) if next <= start => Err(IO),
            next => Ok((page.entries, next)),
        }
    }

    /// Service and sealed roots never participate in ownership checks.
    pub fn owns_any(&mut self, uid: u32) -> Result<bool, Status> {
        self.pool.owns_uid(uid).map_err(status)
    }

    /// Makes `name`'s home for `uid` and `gid` with the skeleton `skel` (plan "Homes on Kura";
    /// module header): `BAD_PATH` if `name` is not one path component (or no volume can be
    /// named by it); `EXISTS` if `home/NAME` is there, and also, unless `again`, if `uid`
    /// owns any object in a `File` volume; then the volume and the skeleton. A home that
    /// cannot be finished is removed again: all or nothing, so a `NO_SPACE` may be retried
    /// ([`Fs::with_room`]).
    pub fn make_home(
        &mut self,
        name: &str,
        uid: u32,
        gid: u32,
        skel: &[SkelEntry],
        again: bool,
        now: u64,
    ) -> Result<(), Status> {
        path::check_name(name).map_err(|_| BAD_PATH)?;
        if !self.pool.pending_homes().map_err(status)?.is_empty() {
            return Err(sumi_proto::BUSY);
        }
        let vol_name = format!("{HOME_PREFIX}{name}");
        if self.pool.volume(&vol_name).map_err(status)?.is_some()
            || (!again && self.owns_any(uid)?)
        {
            return Err(EXISTS);
        }
        let root = Owner {
            uid,
            gid,
            mode: u32::from(HOME_MODE),
        };
        let uuid = self.volume_uuid()?;
        let vol = self
            .pool
            .create_volume(&vol_name, uuid, VolumeKind::File, root, now)
            .map_err(status)?;
        if let Err(s) = self.fill_home(vol, uid, gid, skel, now) {
            // Best effort: a volume made in this commit leaves nothing on the disk.
            let _ = self.pool.remove_volume(vol);
            return Err(s);
        }
        Ok(())
    }

    /// The skeleton `skel` in the new home volume `vol` ([`Fs::make_home`]).
    fn fill_home(
        &mut self,
        vol: VolId,
        uid: u32,
        gid: u32,
        skel: &[SkelEntry],
        now: u64,
    ) -> Result<(), Status> {
        let owner = |mode: u16| Owner {
            uid,
            gid,
            mode: u32::from(mode),
        };
        for e in skel {
            let mut at = ROOT_OBJ;
            let mut parts = path::check_nonempty(&e.path, false)?.peekable();
            while let Some(part) = parts.next() {
                let last = parts.peek().is_none();
                if last && !e.dir {
                    let file = self
                        .pool
                        .create(
                            vol,
                            at,
                            part.as_bytes(),
                            ObjKind::File,
                            owner(CREATE_MODE),
                            now,
                        )
                        .map_err(status)?;
                    if !e.data.is_empty() {
                        self.pool
                            .write(vol, file, 0, &e.data, now)
                            .map_err(status)?;
                    }
                    break;
                }
                at = match self.pool.lookup(vol, at, part.as_bytes()).map_err(status)? {
                    Some(dir) => dir,
                    None => self
                        .pool
                        .create(
                            vol,
                            at,
                            part.as_bytes(),
                            ObjKind::Dir,
                            owner(SKEL_DIR_MODE),
                            now,
                        )
                        .map_err(status)?,
                };
            }
        }
        Ok(())
    }

    /// Removes `name`'s home, the volume `home/NAME`, for `uid` (plan "Homes on Kura"; module
    /// header): `NOT_FOUND` if there is none, `ACCESS_DENIED` if its root is not `uid`'s;
    /// without `recursive`, `NOT_EMPTY` unless it holds only the skeleton `skel`. A refusal
    /// changes nothing. `now` is not recorded: `/home` is a listing with no time of its own,
    /// and a removed volume has none.
    pub fn remove_home(
        &mut self,
        name: &str,
        uid: u32,
        recursive: bool,
        skel: &[SkelEntry],
        _now: u64,
    ) -> Result<(), Status> {
        let v = self.check_removal(name, uid, recursive, skel)?;
        self.pool.remove_volume(v).map_err(status)?;
        self.watch_detach(v);
        Ok(())
    }

    fn check_removal(
        &mut self,
        name: &str,
        uid: u32,
        recursive: bool,
        skel: &[SkelEntry],
    ) -> Result<VolId, Status> {
        path::check_name(name).map_err(|_| BAD_PATH)?;
        let vol = self
            .volume_id(&format!("{HOME_PREFIX}{name}"))?
            .ok_or(NOT_FOUND)?;
        if self.pool.stat(vol, ROOT_OBJ).map_err(status)?.uid != uid {
            return Err(sumi_proto::from_error(sumi_abi::Error::AccessDenied));
        }
        if !recursive && !self.is_skeleton_only(vol, skel)? {
            return Err(NOT_EMPTY);
        }
        Ok(vol)
    }

    /// Whether the volume `vol` holds only the skeleton `skel` (phase 7.6, ruling 76-C8 I5):
    /// every directory in it one of the skeleton's directories, every file one of its files,
    /// byte for byte. Some of the skeleton may be gone. The walk goes only into the skeleton's
    /// directories, so its depth is the skeleton's.
    fn is_skeleton_only(&mut self, vol: VolId, skel: &[SkelEntry]) -> Result<bool, Status> {
        let mut stack: Vec<(ObjId, String)> = Vec::from([(ROOT_OBJ, String::new())]);
        while let Some((dir, rel)) = stack.pop() {
            let mut at = Some(0);
            while let Some(start) = at {
                let (entries, next) = self.page(vol, dir, start)?;
                at = next;
                for e in entries {
                    let Ok(name) = core::str::from_utf8(&e.name) else {
                        return Ok(false);
                    };
                    let path = if rel.is_empty() {
                        String::from(name)
                    } else {
                        format!("{rel}/{name}")
                    };
                    match e.kind {
                        ObjKind::Dir if is_skel_dir(skel, &path) => stack.push((e.obj, path)),
                        ObjKind::File => {
                            let want = skel.iter().find(|s| !s.dir && s.path == path);
                            match want {
                                Some(s) if self.file_is(vol, e.obj, &s.data)? => {}
                                _ => return Ok(false),
                            }
                        }
                        _ => return Ok(false),
                    }
                }
            }
        }
        Ok(true)
    }

    /// Whether the file `obj` of volume `vol` holds exactly `bytes`.
    fn file_is(&mut self, vol: VolId, obj: ObjId, bytes: &[u8]) -> Result<bool, Status> {
        if self.pool.stat(vol, obj).map_err(status)?.size != bytes.len() as u64 {
            return Ok(false);
        }
        let mut page = [0u8; COMPARE_BYTES];
        let mut at = 0u64;
        for want in bytes.chunks(COMPARE_BYTES) {
            let got = page.get_mut(..want.len()).ok_or(IO)?;
            if self.pool.read(vol, obj, at, got).map_err(status)? != want.len() || got != want {
                return Ok(false);
            }
            at += want.len() as u64;
        }
        Ok(true)
    }

    /// Homes at start (plan "Homes at start"): makes, with `again`, the home of root and of
    /// each person (uid 1000 and up) in the `passwd` text `passwd` that is missing, with the
    /// skeleton `skel`, each through [`Fs::with_room`]. `(total, made)`: the accounts that
    /// get a home, and the homes made. A home that is there is left as it was; one that
    /// cannot be made is skipped (`kurafsd` logs the count). `BAD_MESSAGE` if `passwd` does
    /// not read; `IO` once the pool failed.
    pub fn homes_from(
        &mut self,
        passwd: &str,
        skel: &[SkelEntry],
        now: u64,
    ) -> Result<(usize, usize), Status> {
        let users = sumi_accounts::files::parse_passwd(passwd).map_err(|_| BAD_MESSAGE)?;
        let (mut total, mut made) = (0, 0);
        for u in sumi_accounts::files::with_homes(&users) {
            total += 1;
            let r = self.with_room(now, |fs| {
                fs.make_home(&u.name, u.uid, u.gid, skel, true, now)
            });
            if r.is_ok() {
                made += 1;
            } else if self.pool.is_failed() {
                return Err(IO);
            }
        }
        Ok((total, made))
    }

    /// The root of the service `name`'s storage, the `Service` volume `service/NAME`, made
    /// (`0/0/0o700`) if it is not there (plan "Service storage"). `BAD_MESSAGE` for a name
    /// outside `[a-z0-9-]{1,32}`.
    pub fn open_storage(&mut self, name: &str, now: u64) -> Result<Node, Status> {
        self.open_storage_limited(name, None, now)
    }
    /// An omitted cap preserves the volume's persistent settings.
    pub fn open_storage_limited(
        &mut self,
        name: &str,
        limit: Option<u64>,
        now: u64,
    ) -> Result<Node, Status> {
        if limit.is_some_and(|x| x < 8192) {
            return Err(BAD_MESSAGE);
        }
        if !storage_name_ok(name) {
            return Err(BAD_MESSAGE);
        }
        let vol_name = format!("{STORAGE_PREFIX}{name}");
        let vol = match self.volume_id(&vol_name)? {
            Some(vol) => vol,
            None => {
                let uuid = self.volume_uuid()?;
                self.pool
                    .create_volume(&vol_name, uuid, VolumeKind::Service, STORAGE_ROOT, now)
                    .map_err(status)?
            }
        };
        if !self
            .pool
            .volumes()
            .map_err(status)?
            .iter()
            .any(|v| v.id == vol && v.kind == VolumeKind::Service)
        {
            return Err(IO);
        }
        if let Some(limit) = limit {
            let mut limits = self.pool.limits(vol).map_err(status)?;
            if limits.limit != limit {
                limits.limit = limit;
                self.pool.set_limits(vol, limits, now).map_err(status)?;
            }
        }
        Ok(Node::In { vol, obj: ROOT_OBJ })
    }
    /// One Service volume for desktop state. nsd receives only the
    /// leaf, never the parent. UIDs are allocated once by accountd.
    /// No normal mount points into this volume. Do not repair an
    /// unexpected entry or relax its mode on behalf of a login.
    pub fn desktop_state(&mut self, uid: u32, now: u64) -> Result<Node, Status> {
        match self.open_desktop_leaf(uid, now, false) {
            Err(NOT_FOUND) => self.with_room(now, |s| s.open_desktop_leaf(uid, now, true)),
            r => r,
        }
    }

    fn open_desktop_leaf(&mut self, uid: u32, now: u64, create: bool) -> Result<Node, Status> {
        const NAME: &str = "desktop/state";
        let vol = match self.volume_id(NAME)? {
            Some(id) => {
                if !self
                    .pool
                    .volumes()
                    .map_err(status)?
                    .iter()
                    .any(|v| v.id == id && v.kind == VolumeKind::Service)
                {
                    return Err(IO);
                }
                id
            }
            None if !create => return Err(NOT_FOUND),
            None => {
                let uuid = self.volume_uuid()?;
                self.pool
                    .create_volume(NAME, uuid, VolumeKind::Service, STORAGE_ROOT, now)
                    .map_err(status)?
            }
        };
        let name = format!("user-{uid}");
        let obj = match self
            .pool
            .lookup(vol, ROOT_OBJ, name.as_bytes())
            .map_err(status)?
        {
            Some(id) => id,
            None if !create => return Err(NOT_FOUND),
            None => self
                .pool
                .create(
                    vol,
                    ROOT_OBJ,
                    name.as_bytes(),
                    ObjKind::Dir,
                    Owner {
                        uid,
                        gid: 0,
                        mode: 0o700,
                    },
                    now,
                )
                .map_err(status)?,
        };
        let st = self.pool.stat(vol, obj).map_err(status)?;
        if (st.kind, st.uid, st.gid, st.mode) != (ObjKind::Dir, uid, 0, 0o700) {
            return Err(IO);
        }
        Ok(Node::In { vol, obj })
    }
}
