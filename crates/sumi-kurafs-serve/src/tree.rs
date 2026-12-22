//! The tree over the pool (crate docs): nodes, paths, the rule F1, `/home`, renames and stat
//! ids. Each method answers as `sumi_ramfs::Fs`'s of the same name, its checks in the same
//! order, so a refusal answers the same status on both.

mod history;
mod integrity;
mod watches;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
pub use history::{FileVersion, HistoryPin, RecoveryScope, RestorePlan, point_name};
use sumi_proto::dir::watch as w;

use sumi_kurafs::{Disk, Error, ObjId, ObjKind, Owner, Pool, ROOT_OBJ, VolId, VolumeKind};
use sumi_proto::dir::{self, CREATE, DIRECTORY, EXCLUSIVE, TRUNCATE, WRITE};
use sumi_proto::{
    BAD_PATH, CROSS_DEVICE, EXISTS, IO, MODE_BITS, NO_SPACE, NOT_DIR, NOT_FOUND, Status,
    UNSUPPORTED, from_error, kind, path,
};
use sumi_ramfs::{KEPT_MODE, STICKY, Who, check_mode, want};

use crate::policy::Mono;
use crate::status;
use crate::versions::{Ask, Budget, Version, VersionKey};

/// The volumes `/home` lists are named `home/NAME`, `NAME` one component.
pub const HOME_PREFIX: &str = "home/";
/// The name of the first sealed system volume, the engine's [`sumi_kurafs::NAMED_SYSTEM`]: the
/// one `make_image` makes. Since KuraFS 6L-2b the name chooses nothing: the system a start
/// serves (`/sys`, the one `GET_SLICE` answers on and whose versions are charged to
/// [`Budget::Sys`], R88, R89) is the volume the installation record selects, which `kurafsd`
/// gives [`Fs::serve_system`] once per process.
pub const SYS_VOLUME: &str = sumi_kurafs::NAMED_SYSTEM;
/// `/home` itself to the rule: root's, `rwxr-xr-x`.
const HOMES_MODE: u16 = 0o755;
/// The most entries one library `read_dir` call is asked for.
pub(crate) const PAGE_ENTRIES: usize = 256;

/// A node of the tree: `/home` itself, or an object of a volume.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Node {
    History {
        vol: VolId,
        dir: ObjId,
    },
    Saved {
        point: sumi_kurafs::SnapshotId,
        obj: ObjId,
    },
    /// `/home`: the listing of the home volumes (crate docs).
    Homes,
    /// Object `obj` of volume `vol`.
    In {
        vol: VolId,
        obj: ObjId,
    },
}

/// What [`Fs::open`] reached, and what the connection may do with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Opened {
    pub node: Node,
    /// `kind::FILE` or `kind::DIR`.
    pub kind: u32,
    /// The opener may read the file (it had read on it when it opened).
    pub read: bool,
    /// The opener may write the file (it asked for [`dir::WRITE`] and had write).
    pub write: bool,
}

/// A single, non-transferable copy in the live tree. The directory
/// connection grants lookup, not blanket write access.
pub struct LiveCopy {
    name: String,
    session: sumi_kurafs::CloneSession,
    source: Node,
    dir: Node,
    who: Who,
}

impl<D: Disk> Fs<D> {
    fn copy_access(
        &mut self,
        source: Node,
        dir: Node,
        who: &Who,
    ) -> Result<(VolId, ObjId, ObjId), Status> {
        let (vol, parent) = in_volume(dir, denied())?;
        let (from, file) = in_volume(source, denied())?;
        self.not_sealed(vol)?;
        if self.volume_kind(vol)?.0 != VolumeKind::File {
            return Err(denied());
        }
        if from != vol {
            return Err(CROSS_DEVICE);
        }
        if self.check(who, source, want::READ)?.is_dir() {
            return Err(invalid());
        }
        if !self.check(who, dir, want::WRITE | want::SEARCH)?.is_dir() {
            return Err(NOT_DIR);
        }
        Ok((vol, file, parent))
    }

    /// The caller verifies the identity and restrictions of both connections.
    pub fn begin_clone(
        &mut self,
        src: Opened,
        dir: Node,
        to: dir::cloning::CloneTo<'_>,
        who: &Who,
        now: u64,
    ) -> Result<LiveCopy, Status> {
        if !src.read || src.kind != kind::FILE {
            return Err(denied());
        }
        path::check_name(to.name)?;
        if to.mode & !dir::CREATE_MODE_BITS != 0 {
            return Err(invalid());
        }
        let (vol, file, parent) = self.copy_access(src.node, dir, who)?;
        let owner = Owner {
            uid: who.uid,
            gid: who.gid(),
            mode: u32::from(to.mode),
        };
        let session = self
            .pool
            .begin_clone(vol, file, parent, to.name.as_bytes(), owner, now)
            .map_err(status)?;
        Ok(LiveCopy {
            name: to.name.into(),
            session,
            source: src.node,
            dir,
            who: who.clone(),
        })
    }

    /// Recheck both modes on every batch, including publication. The engine
    /// itself revalidates the revision and the fresh name before admission.
    pub fn advance_clone(
        &mut self,
        copy: &mut LiveCopy,
        now: u64,
        admit: impl FnOnce(sumi_kurafs::CloneBudget) -> Result<(), Error>,
    ) -> Result<bool, Status> {
        self.copy_access(copy.source, copy.dir, &copy.who)?;
        let published = self
            .pool
            .advance_clone(&mut copy.session, now, admit)
            .map_err(status)?;
        self.changed = 0;
        self.rearm();
        if let Some(obj) = published {
            self.watch_name(copy.dir, w::CREATE, obj, &copy.name, "");
        }
        Ok(published.is_some())
    }
}

/// A node's size, kind, owner, mode, time and ids (the file protocol's `Stat`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stat {
    /// In bytes (0 for a directory).
    pub size: u64,
    /// `kind::FILE` or `kind::DIR`.
    pub kind: u32,
    pub uid: u32,
    pub gid: u32,
    /// Bits of [`MODE_BITS`].
    pub mode: u16,
    /// Nanoseconds since 1970 (as the caller gave them); 0 for `/home` itself.
    pub mtime_ns: u64,
    /// The object id ([`ROOT_OBJ`] for `/home` itself): never 0, kept by a rename.
    pub file_id: u64,
    /// The pool UUID's first 8 bytes (little-endian) XOR (volume id << 32); `/home` itself
    /// is volume 0.
    pub service_id: u64,
    /// The file's data generation (R87): with the volume and `file_id` it names a version of
    /// the file's bytes. 0 for a directory and for `/home` itself.
    pub data_gen: u64,
}

/// A directory entry as [`Fs::read_dir`] lists it: its name and kind.
pub type Entry = (String, u32);

/// What the rule reads of a node.
#[derive(Clone, Copy)]
struct Attr {
    uid: u32,
    gid: u32,
    mode: u16,
    kind: ObjKind,
    size: u64,
}

/// `/home` itself.
const HOMES: Attr = Attr {
    uid: 0,
    gid: 0,
    mode: HOMES_MODE,
    kind: ObjKind::Dir,
    size: 0,
};

impl Attr {
    /// Whether `who` has every right in `want` (F1, through the one rule).
    fn allows(&self, who: &Who, want: u16) -> bool {
        check_mode(who.uid, &who.groups, self.uid, self.gid, self.mode, want)
    }

    fn is_dir(&self) -> bool {
        self.kind == ObjKind::Dir
    }
}

fn denied() -> Status {
    from_error(sumi_abi::Error::AccessDenied)
}

fn invalid() -> Status {
    from_error(sumi_abi::Error::Invalid)
}

fn kind_of(k: ObjKind) -> u32 {
    if k == ObjKind::Dir {
        kind::DIR
    } else {
        kind::FILE
    }
}

/// An object's mode as the protocol carries it (Kura keeps `0o7777`, which fits).
pub(crate) fn mode_bits(mode: u32) -> u16 {
    u16::try_from(mode & u32::from(MODE_BITS)).unwrap_or(0)
}

/// The volume and object of `node`; `/home` itself answers `refused`.
fn in_volume(node: Node, refused: Status) -> Result<(VolId, ObjId), Status> {
    match node {
        Node::In { vol, obj } => Ok((vol, obj)),
        Node::Homes => Err(refused),
        Node::Saved { .. } | Node::History { .. } => Err(denied()),
    }
}

/// The tree over a pool (crate docs).
pub struct Fs<D: Disk> {
    watches: watches::Watches,
    /// This mounted instance. A maintenance approval or check binds to it,
    /// even when another mount shows the same pool UUID and commit.
    pub(crate) identity: alloc::sync::Arc<()>,
    pub(crate) pool: Pool<D>,
    pub(crate) pool_uuid: [u8; 16],
    pub(crate) random_id: fn() -> Result<[u8; 16], Status>,
    /// The commit policy's count (policy.rs): changing calls since the last commit.
    pub(crate) changed: u32,
    /// The commit policy's timer (policy.rs): when the first of those calls was made, on the
    /// monotonic clock.
    pub(crate) first_change: Option<Mono>,
    /// The monotonic clock at the last [`Fs::tick`] (policy.rs).
    pub(crate) mono: Mono,
    /// Each volume's kind, learned on first use (volumes are not re-kinded while the server
    /// runs): the cache behind [`Fs::sealed`] and [`Fs::version_of`].
    kinds: BTreeMap<u64, VolumeKind>,
    /// The sealed system this process serves as `/sys` ([`Fs::serve_system`], KuraFS 6L-2b):
    /// set at most once, after the start chose it from the installation record; `None` until
    /// then, and for good when no system is served (a pool with no default, a missing or
    /// unusable pointer). Slices and the `sys` budget follow it, never the name `sys`.
    served_system: Option<VolId>,
    /// The commit policy's interval (policy.rs): [`COMMIT_INTERVAL_NS`](crate::COMMIT_INTERVAL_NS)
    /// unless [`Fs::set_commit_interval`] set another.
    pub(crate) interval_ns: u64,
    /// Since when the repair worker has had a runnable request, with the queue filling it
    /// belongs to: set by [`Fs::commit_due`], stale once the queue fills again, cleared by every
    /// commit (policy.rs).
    pub(crate) fault_waiting: core::cell::Cell<Option<(Mono, u64)>>,
    /// Tests only: every commit finds no room for the known-fault mark (policy.rs).
    #[cfg(test)]
    pub(crate) mark_without_room: bool,
    /// The service observed that writes are refused (6I-8, [`Fs::set_read_only_warning`]).
    pub(crate) read_only_warning: bool,
}

impl<D: Disk> Fs<D> {
    /// The tree over `pool`, whose UUID is `pool_uuid` (for [`Stat::service_id`]).
    /// Supply fresh OS randomness for volume UUIDs, including after rewind.
    pub fn new(
        pool: Pool<D>,
        pool_uuid: [u8; 16],
        random_id: fn() -> Result<[u8; 16], Status>,
    ) -> Self {
        Fs {
            random_id,
            watches: Default::default(),
            identity: Default::default(),
            // Cleanup work found at the mount needs no time here: `next_commit_at` has it due
            // at once.
            first_change: None,
            pool,
            pool_uuid,
            changed: 0,
            mono: Mono(0),
            interval_ns: crate::COMMIT_INTERVAL_NS,
            kinds: BTreeMap::new(),
            served_system: None,
            fault_waiting: Default::default(),
            #[cfg(test)]
            mark_without_room: false,
            read_only_warning: false,
        }
    }

    /// The system-wide read-only warning the service keeps in memory
    /// ([`health::Health::read_only`](crate::health::Health::read_only); design Q9–Q10). The
    /// public state then answers read-only even before the pool's own mode says so.
    pub fn set_read_only_warning(&mut self, on: bool) {
        self.read_only_warning = on;
    }

    /// Keep health findings of this read-only mount in memory (6I-10; owner ruling
    /// 2026-12-19 (b), design Q10): the service that mounted the pool `ReadOnly` calls this
    /// once, after the open. Reads then record evidence as on a writable mount, queue
    /// nothing, write nothing, and the findings are lost at unmount; the administrator's
    /// report says so. The kernel's `Invalid` unless the pool is a read-only mount that has
    /// not failed.
    pub fn observe_read_only_mount(&mut self) -> Result<(), Status> {
        self.pool.observe_read_only_mount().map_err(status)
    }

    /// Unpublished read-only service view. Keep the live watch registry on
    /// the writer. New watch streams and history readers wait for publication.
    pub fn recovery_read_view(&mut self) -> Result<Self, Status>
    where
        D: Clone,
    {
        let pool = self.pool.recovery_read_view().map_err(status)?;
        let mut view = Self::new(pool, self.pool_uuid, self.random_id);
        view.served_system = self.served_system;
        Ok(view)
    }

    /// Serve the sealed volume `vol` as the system (`/sys`, KuraFS 6L-2b): the volume
    /// `sumi_kurafs::Pool::system_to_serve` (or `system_to_serve_again`, on a restart)
    /// answered, given once per process before `/sys` is published. Slices and the `sys`
    /// budget follow it from then on ([`Fs::version_of`]), and [`Fs::system_root`] names its
    /// root. A second call is refused with `EXISTS`, whatever it names, and changes nothing:
    /// one process serves one system. `NOT_FOUND` for a volume the pool does not list. The
    /// volume's kind is not checked here: a normal start passes only what the record selects,
    /// which `system_to_serve` and `system_to_serve_again` accept only as a committed sealed
    /// volume, and rescue (`kurafsd rescue`) passes the volume named `sys` whatever its kind,
    /// so that `/pool/sys` browses what it always did (nothing runs from rescue's tree).
    pub fn serve_system(&mut self, vol: VolId) -> Result<(), Status> {
        if self.served_system.is_some() {
            return Err(EXISTS);
        }
        self.volume_kind(vol)?;
        self.served_system = Some(vol);
        Ok(())
    }

    /// The system this process serves ([`Fs::serve_system`]), if any.
    pub fn served_system(&self) -> Option<VolId> {
        self.served_system
    }

    /// The root of the system this process serves (`/sys`): `NOT_FOUND` when it serves none
    /// ([`Fs::serve_system`] not called: a pool with no default, or a pointer that names no
    /// usable volume). Never the volume named `sys` by its name.
    pub fn system_root(&self) -> Result<Node, Status> {
        self.served_system
            .map(|vol| Node::In { vol, obj: ROOT_OBJ })
            .ok_or(NOT_FOUND)
    }
    /// Whether the volume `vol` is [`VolumeKind::Sealed`] (invariant K5): a sealed volume
    /// refuses every change through the tree, for everyone, and only the library changes it
    /// (xtask's path). `NOT_FOUND` if there is no such volume.
    pub fn sealed(&mut self, vol: VolId) -> Result<bool, Status> {
        Ok(self.volume_kind(vol)?.0 == VolumeKind::Sealed)
    }

    /// The volume `vol`'s kind (the cache `kinds`), and whether it is the system this process
    /// serves ([`Fs::serve_system`]; not its name). `NOT_FOUND` if there is no such volume.
    fn volume_kind(&mut self, vol: VolId) -> Result<(VolumeKind, bool), Status> {
        let served = self.served_system == Some(vol);
        if let Some(&known) = self.kinds.get(&vol.0) {
            return Ok((known, served));
        }
        let info = self.pool.volumes().map_err(status)?;
        let known = info
            .into_iter()
            .find(|v| v.id == vol)
            .map(|v| v.kind)
            .ok_or(NOT_FOUND)?;
        self.kinds.insert(vol.0, known);
        Ok((known, served))
    }

    /// `ACCESS_DENIED` if the volume `vol` is sealed (K5), else `Ok`.
    fn not_sealed(&mut self, vol: VolId) -> Result<(), Status> {
        if self.sealed(vol)? {
            Err(denied())
        } else {
            Ok(())
        }
    }

    /// The pool (its usage, its last commit, whether it failed).
    pub fn pool(&self) -> &Pool<D> {
        &self.pool
    }

    /// The pool, for what the tree does not do itself. A change made here is not counted by
    /// the commit policy (policy.rs), though [`Fs::sync`] still sees it; commit through
    /// [`Fs::commit`], which resets the policy's count and timer.
    pub fn pool_mut(&mut self) -> &mut Pool<D> {
        &mut self.pool
    }

    /// The pool back (to reopen its disk).
    pub fn into_pool(self) -> Pool<D> {
        self.pool
    }

    /// The root of the volume `name`: `NOT_FOUND` if there is none (or no volume can have
    /// that name).
    pub fn volume_root(&mut self, name: &str) -> Result<Node, Status> {
        match self.pool.volume(name) {
            Ok(Some(vol)) => Ok(Node::In { vol, obj: ROOT_OBJ }),
            Ok(None) | Err(Error::InvalidName) => Err(NOT_FOUND),
            Err(e) => Err(status(e)),
        }
    }

    fn service_id(&self, vol: VolId) -> u64 {
        let mut word = [0u8; 8];
        for (w, b) in word.iter_mut().zip(self.pool_uuid.iter()) {
            *w = *b;
        }
        u64::from_le_bytes(word) ^ (vol.0 << 32)
    }

    fn attr(&mut self, node: Node) -> Result<Attr, Status> {
        if node == Node::Homes {
            return Ok(HOMES);
        }
        if let Node::History { vol, dir } = node {
            let mut a = self.attr(Node::In { vol, obj: dir })?;
            a.mode &= 0o555;
            return Ok(a);
        }
        let st = self.view_stat(node)?;
        Ok(Attr {
            uid: st.uid,
            gid: st.gid,
            mode: mode_bits(st.mode),
            kind: st.kind,
            size: st.size,
        })
    }

    /// `node`'s attributes if `who` has every right in `want` on it, else `ACCESS_DENIED`.
    fn check(&mut self, who: &Who, node: Node, want: u16) -> Result<Attr, Status> {
        let a = self.attr(node)?;
        if a.allows(who, want) {
            Ok(a)
        } else {
            Err(denied())
        }
    }

    /// The home `name`: the root of the volume `home/NAME`.
    fn home(&mut self, name: &str) -> Result<Node, Status> {
        self.volume_root(&format!("{HOME_PREFIX}{name}"))
    }

    /// The child `name` of the directory `dir`, which `who` must be able to search.
    fn child(&mut self, dir: Node, name: &str, who: &Who) -> Result<Node, Status> {
        let a = self.attr(dir)?;
        if !a.is_dir() {
            return Err(NOT_DIR);
        }
        if !a.allows(who, want::SEARCH) {
            return Err(denied());
        }
        if dir.historical() || name == ".versions" {
            return self.history_child(dir, name, who);
        }
        let Node::In { vol, obj } = dir else {
            return self.home(name);
        };
        match self.pool.lookup(vol, obj, name.as_bytes()) {
            Ok(Some(obj)) => Ok(Node::In { vol, obj }),
            Ok(None) => Err(NOT_FOUND),
            Err(e) => Err(status(e)),
        }
    }

    /// The node at `path` below `from` (`""`: `from`), walking with `who`'s rights: search on
    /// every directory walked through.
    pub fn lookup(&mut self, from: Node, path: &str, who: &Who) -> Result<Node, Status> {
        self.attr(from)?;
        let mut at = from;
        for name in path::check(path, false).map_err(|_| BAD_PATH)? {
            at = self.child(at, name, who)?;
        }
        Ok(at)
    }

    /// The directory that holds the last name of `path` below `from`, and that name: `path`
    /// must not be `""` (`BAD_PATH`).
    fn parent_of<'p>(
        &mut self,
        from: Node,
        path: &'p str,
        who: &Who,
    ) -> Result<(Node, &'p str), Status> {
        path::check_nonempty(path, false).map_err(|_| BAD_PATH)?;
        let (above, name) = path.rsplit_once('/').unwrap_or(("", path));
        let dir = self.lookup(from, above, who)?;
        if self.attr(dir)?.is_dir() {
            Ok((dir, name))
        } else {
            Err(NOT_DIR)
        }
    }

    /// Makes `name` in `dir` for `who`: write and search on `dir`. Nothing is made in `/home`
    /// itself (`ACCESS_DENIED` for everyone).
    fn make(
        &mut self,
        dir: Node,
        name: &str,
        kind: ObjKind,
        owner: Owner,
        who: &Who,
        now: u64,
    ) -> Result<Node, Status> {
        let (vol, obj) = in_volume(dir, denied())?;
        self.check(who, dir, want::WRITE | want::SEARCH)?;
        let made = self
            .pool
            .create(vol, obj, name.as_bytes(), kind, owner, now)
            .map_err(status)?;
        self.watch_name(dir, w::CREATE, made, name, "");
        Ok(Node::In { vol, obj: made })
    }

    /// Opens `path` below `from` with the `Open` `flags` for `who`, as `sumi_ramfs::Fs::open`:
    /// what it reached and what the connection may do. A file that `CREATE` makes gets `mode`
    /// (its [`dir::CREATE_MODE_BITS`] only); without `CREATE` the mode is not read.
    pub fn open(
        &mut self,
        from: Node,
        path: &str,
        flags: u32,
        mode: u16,
        who: &Who,
        now: u64,
    ) -> Result<Opened, Status> {
        // K5: a sealed volume refuses a change before anything else is looked at, a missing
        // name included. A volume is never entered but through `from` (no name climbs, and
        // the volumes meet only at `/home`, whose children are not sealed).
        if let Node::In { vol, .. } = from
            && flags & (WRITE | CREATE | TRUNCATE | EXCLUSIVE) != 0
        {
            self.not_sealed(vol)?;
        }
        let writes = flags & WRITE != 0;
        if (flags & EXCLUSIVE != 0 && flags & CREATE == 0)
            || (flags & TRUNCATE != 0 && !writes)
            || (flags & CREATE != 0 && flags & DIRECTORY != 0)
            || (flags & CREATE != 0 && path.is_empty())
        {
            return Err(invalid());
        }
        let node = if flags & CREATE != 0 {
            let (dir, name) = self.parent_of(from, path, who)?;
            match self.child(dir, name, who) {
                Ok(_) if flags & EXCLUSIVE != 0 => return Err(EXISTS),
                Ok(node) => node,
                Err(e) if e == NOT_FOUND => {
                    let owner = Owner {
                        uid: who.uid,
                        gid: who.gid(),
                        mode: u32::from(mode & dir::CREATE_MODE_BITS),
                    };
                    self.make(dir, name, ObjKind::File, owner, who, now)?
                }
                Err(e) => return Err(e),
            }
        } else {
            self.lookup(from, path, who)?
        };
        if node.historical() && flags & (WRITE | CREATE | EXCLUSIVE | TRUNCATE) != 0 {
            return Err(denied());
        }
        let a = self.attr(node)?;
        if a.is_dir() {
            if writes {
                return Err(invalid());
            }
            if !a.allows(who, want::READ) && !a.allows(who, want::SEARCH) {
                return Err(denied());
            }
            return Ok(Opened {
                node,
                kind: kind::DIR,
                read: false,
                write: false,
            });
        }
        if flags & DIRECTORY != 0 {
            return Err(NOT_DIR);
        }
        let (read, write) = (
            a.allows(who, want::READ),
            writes && a.allows(who, want::WRITE),
        );
        if (writes && !write) || (!writes && !read) {
            return Err(denied());
        }
        if flags & TRUNCATE != 0 {
            self.set_size(node, 0, now)?;
        }
        Ok(Opened {
            node,
            kind: kind::FILE,
            read,
            write,
        })
    }

    /// Makes the directory `path` below `from` for `who`, with `mode` ([`KEPT_MODE`] of it).
    /// Nothing is made in `/home` itself (`ACCESS_DENIED` for everyone).
    pub fn mkdir(
        &mut self,
        from: Node,
        path: &str,
        mode: u16,
        who: &Who,
        now: u64,
    ) -> Result<Node, Status> {
        let (dir, name) = self.parent_of(from, path, who)?;
        let (vol, _) = in_volume(dir, denied())?;
        self.not_sealed(vol)?;
        match self.child(dir, name, who) {
            Ok(_) => return Err(EXISTS),
            Err(e) if e == NOT_FOUND => {}
            Err(e) => return Err(e),
        }
        let owner = Owner {
            uid: who.uid,
            gid: who.gid(),
            mode: u32::from(mode & KEPT_MODE),
        };
        self.make(dir, name, ObjKind::Dir, owner, who, now)
    }

    /// Whether `who` may remove or rename the entry `entry` of the directory `dir`: write and
    /// search on `dir`, and in a sticky directory, `who` owns the entry or `dir`.
    fn may_change(&mut self, who: &Who, dir: Node, entry: Node) -> Result<(), Status> {
        let d = self.check(who, dir, want::WRITE | want::SEARCH)?;
        let e = self.attr(entry)?;
        if d.mode & STICKY != 0 && who.uid != e.uid && who.uid != d.uid {
            return Err(denied());
        }
        Ok(())
    }

    /// Removes the file or empty directory `path` below `dir` for `who`. Nothing is removed
    /// from `/home` itself (`ACCESS_DENIED` for everyone).
    pub fn unlink(&mut self, dir: Node, path: &str, who: &Who, now: u64) -> Result<(), Status> {
        let (parent, name) = self.parent_of(dir, path, who)?;
        let (vol, obj) = in_volume(parent, denied())?;
        self.not_sealed(vol)?;
        let entry = self.child(parent, name, who)?;
        self.may_change(who, parent, entry)?;
        self.pool
            .unlink(vol, obj, name.as_bytes(), now)
            .map_err(status)?;
        if let Node::In { obj: id, .. } = entry {
            self.watch_name(parent, w::REMOVE, id, name, "");
            self.watch_removed(entry);
        }
        Ok(())
    }

    /// Renames `from` to `to`, both below `dir`, for `who`: what is at `to` is replaced (a
    /// file by a file, an empty directory by a directory), atomically. `CROSS_DEVICE` when the
    /// two names fall in different volumes, or one of them is in `/home` itself.
    pub fn rename(
        &mut self,
        dir: Node,
        from: &str,
        to: &str,
        who: &Who,
        now: u64,
    ) -> Result<(), Status> {
        self.rename_between(dir, from, dir, to, who, now)
    }

    /// [`Fs::rename`] of `src` below `src_from` to `dst` below `dst_from`: the rule for two
    /// names wherever they are (a rename names both below one directory today).
    pub(crate) fn rename_between(
        &mut self,
        src_from: Node,
        src: &str,
        dst_from: Node,
        dst: &str,
        who: &Who,
        now: u64,
    ) -> Result<(), Status> {
        let (src_dir, src_name) = self.parent_of(src_from, src, who)?;
        let (dst_dir, dst_name) = self.parent_of(dst_from, dst, who)?;
        let (vol, from_obj, to_obj) = match (src_dir, dst_dir) {
            (Node::In { vol: a, obj: f }, Node::In { vol: b, obj: t }) if a == b => (a, f, t),
            _ => return Err(CROSS_DEVICE),
        };
        self.not_sealed(vol)?;
        let entry = self.child(src_dir, src_name, who)?;
        self.may_change(who, src_dir, entry)?;
        self.check(who, dst_dir, want::WRITE | want::SEARCH)?;
        let old = match self.child(dst_dir, dst_name, who) {
            Ok(old) => Some(old),
            Err(e) if e == NOT_FOUND => None,
            Err(e) => return Err(e),
        };
        if old == Some(entry) {
            return Ok(());
        }
        if let Some(old) = old {
            self.may_change(who, dst_dir, old)?;
        }
        let (_, id) = in_volume(entry, denied())?;
        let directory = self.attr(entry)?.is_dir();
        self.pool
            .rename(
                vol,
                from_obj,
                src_name.as_bytes(),
                to_obj,
                dst_name.as_bytes(),
                now,
            )
            .map_err(status)?;
        if let Some(target @ Node::In { obj, .. }) = old {
            self.watch_name(dst_dir, w::REMOVE, obj, dst_name, "");
            self.watch_removed(target);
        }
        if src_dir == dst_dir {
            self.watch_name(src_dir, w::RENAME, id, src_name, dst_name);
        } else {
            self.watch_name(src_dir, w::REMOVE, id, src_name, "");
            self.watch_name(dst_dir, w::CREATE, id, dst_name, "");
            if directory {
                self.watch_check(vol);
            }
        }
        Ok(())
    }

    /// Compare and publish during one server turn. The staging name is
    /// chosen by the server, never by the client. A failed operation
    /// cannot remove the prior destination or adopt someone else's file.
    pub fn publish(
        &mut self,
        dir: Node,
        q: dir::publish::Publish<'_>,
        stage: &str,
        who: &Who,
        now: u64,
    ) -> Result<(), Status> {
        q.check()?;
        if stage == q.name || stage.contains('/') || stage.is_empty() {
            return Err(BAD_PATH);
        }
        match (self.lookup(dir, q.name, who), q.prior) {
            (Err(NOT_FOUND), None) => (),
            (Ok(node), Some(prior)) => {
                self.check(who, node, want::READ | want::WRITE)?;
                let s = self.stat(node)?;
                if s.kind != kind::FILE
                    || s.file_id != prior.file
                    || s.service_id != prior.service
                    || s.mtime_ns != prior.mtime_ns
                    || s.size != prior.bytes.len() as u64
                    || self.read(node, 0, prior.bytes.len())? != prior.bytes
                {
                    return Err(sumi_proto::BUSY);
                }
            }
            (Ok(_), None) => return Err(EXISTS),
            (Err(e), _) => return Err(e),
        }
        let tmp = self
            .open(dir, stage, CREATE | EXCLUSIVE | WRITE, 0o600, who, now)?
            .node;
        let result = self.write(tmp, 0, q.bytes, now).and_then(|n| {
            if n != q.bytes.len() {
                return Err(IO);
            }
            self.rename(dir, stage, q.name, who, now)
        });
        if result.is_err() {
            self.unlink(dir, stage, who, now)?;
        }
        result
    }

    /// Sets the mode of `path` below `from` ([`KEPT_MODE`] of `mode`); only its owner may, and
    /// nobody for `/home` itself.
    pub fn set_mode(
        &mut self,
        from: Node,
        path: &str,
        mode: u16,
        who: &Who,
        now: u64,
    ) -> Result<(), Status> {
        let node = self.lookup(from, path, who)?;
        let (vol, obj) = in_volume(node, denied())?;
        self.not_sealed(vol)?;
        if self.attr(node)?.uid != who.uid {
            return Err(denied());
        }
        self.pool
            .set_mode(vol, obj, u32::from(mode & KEPT_MODE), now)
            .map_err(status)?;
        self.watch_change(vol, obj);
        self.watch_check(vol);
        Ok(())
    }

    /// Sets the time of the last change of `node` (`SET_TIMES`) by Linux's rule, as
    /// `sumi_ramfs::Fs::set_mtime`: a given time (`when` is `Some`) only by the owner; "now"
    /// (`None`, the server's `now`) by the owner or on a connection opened for writing. No uid
    /// is special (F1). Nobody for `/home` itself.
    pub fn set_mtime(
        &mut self,
        node: Node,
        who: &Who,
        when: Option<u64>,
        opened_for_write: bool,
        now: u64,
    ) -> Result<(), Status> {
        let (vol, obj) = in_volume(node, denied())?;
        self.not_sealed(vol)?;
        let owner = self.attr(node)?.uid == who.uid;
        let allowed = match when {
            Some(_) => owner,
            None => owner || opened_for_write,
        };
        if !allowed {
            return Err(denied());
        }
        self.pool
            .set_mtime(vol, obj, when.unwrap_or(now), now)
            .map_err(status)?;
        self.watch_change(vol, obj);
        Ok(())
    }

    /// Whether `who` may have a snapshot of the file `node` made (phase 7.8, ruling 78-D4):
    /// the file's size if `who` has execute permission on it by the one rule, else
    /// `ACCESS_DENIED`. No uid is special. A directory is `Invalid`, a node that is gone
    /// `NOT_FOUND`.
    pub fn snapshot_allowed(&mut self, node: Node, who: &Who) -> Result<u64, Status> {
        if node.historical() {
            return Err(UNSUPPORTED);
        }
        let a = self.attr(node)?;
        if a.kind != ObjKind::File {
            return Err(invalid());
        }
        if !a.allows(who, want::EXECUTE) {
            return Err(denied());
        }
        Ok(a.size)
    }

    /// The version of the file `node` that `who` may have for `ask`, and the budget that pays
    /// for it (R88, R89; `versions.rs`):
    /// - [`Ask::Slice`]: a file of the served system ([`Fs::serve_system`], whatever its name;
    ///   KuraFS 6L-2b) that `who` may read by the one rule (no x
    ///   bit: N11), else `ACCESS_DENIED`; any other volume, a directory or `/home` itself is
    ///   `UNSUPPORTED`.
    /// - [`Ask::Snapshot`]: [`Fs::snapshot_allowed`]'s rule and answers, unchanged.
    ///
    /// The key is the volume, the object and its `data_gen` (R87); the budget is
    /// [`Budget::Sys`] on the served system and [`Budget::Shared`] on every other volume (the
    /// volume named `sys` included, when the record selects another).
    pub fn version_of(&mut self, node: Node, who: &Who, ask: Ask) -> Result<Version, Status> {
        if node.historical() {
            return Err(UNSUPPORTED);
        }
        match ask {
            Ask::Slice => {
                let (vol, _) = in_volume(node, UNSUPPORTED)?;
                if !self.volume_kind(vol)?.1 {
                    return Err(UNSUPPORTED);
                }
                let a = self.attr(node)?;
                if a.kind != ObjKind::File {
                    return Err(UNSUPPORTED);
                }
                if !a.allows(who, want::READ) {
                    return Err(denied());
                }
            }
            Ask::Snapshot => {
                self.snapshot_allowed(node, who)?;
            }
        }
        // Both rules have refused `/home` itself and every directory by now.
        let (vol, obj) = in_volume(node, invalid())?;
        let st = self.stat(node)?;
        let budget = if self.volume_kind(vol)?.1 {
            Budget::Sys
        } else {
            Budget::Shared
        };
        Ok(Version {
            key: VersionKey {
                vol,
                obj,
                data_gen: st.data_gen,
            },
            budget,
            size: st.size,
        })
    }

    /// The node's size, kind, owner, mode, time and ids.
    pub fn stat(&mut self, node: Node) -> Result<Stat, Status> {
        let (vol, obj) = match node {
            Node::In { vol, obj } => (vol, obj),
            Node::Saved { point, obj } => (point.volume, obj),
            Node::History { vol, dir } => {
                let mut s = self.stat(Node::In { vol, obj: dir })?;
                s.mode &= 0o555;
                s.service_id ^= 1 << 63;
                return Ok(s);
            }
            Node::Homes => {
                return Ok(Stat {
                    size: 0,
                    kind: kind::DIR,
                    uid: HOMES.uid,
                    gid: HOMES.gid,
                    mode: HOMES.mode,
                    mtime_ns: 0,
                    file_id: ROOT_OBJ.0,
                    service_id: self.service_id(VolId(0)),
                    data_gen: 0,
                });
            }
        };
        let st = self.view_stat(node)?;
        Ok(Stat {
            size: if st.kind == ObjKind::Dir { 0 } else { st.size },
            kind: kind_of(st.kind),
            uid: st.uid,
            gid: st.gid,
            mode: mode_bits(st.mode),
            mtime_ns: st.mtime_ns,
            file_id: obj.0,
            service_id: if let Node::Saved { point, .. } = node {
                sumi_kurafs::history_cookie(point, ROOT_OBJ, 0)
            } else {
                self.service_id(vol)
            },
            data_gen: st.data_gen,
        })
    }

    /// At most `len` bytes of the file `node` from `off` (none past its end). `NO_SPACE` if
    /// the buffer cannot be had.
    pub fn read(&mut self, node: Node, off: u64, len: usize) -> Result<Vec<u8>, Status> {
        self.read_at_time(node, off, len, 0)
    }

    /// As [`read`](Self::read), dating a verification of the whole live file that this read
    /// completes with `utc_ns`: wall time the caller validated against its high-water mark,
    /// or zero when the clock is unknown or ran backward (the evidence then says so). A
    /// saved file's read never credits the live file.
    pub fn read_at_time(
        &mut self,
        node: Node,
        off: u64,
        len: usize,
        utc_ns: u64,
    ) -> Result<Vec<u8>, Status> {
        if matches!(node, Node::Homes | Node::History { .. }) {
            return Err(invalid());
        }
        let size = self.view_stat(node)?.size;
        let n = usize::try_from(size.saturating_sub(off)).map_or(len, |left| left.min(len));
        let mut buf = Vec::new();
        buf.try_reserve_exact(n).map_err(|_| NO_SPACE)?;
        buf.resize(n, 0);
        let got = match node {
            Node::In { vol, obj } => self.pool.read_at_time(vol, obj, off, &mut buf, utc_ns),
            Node::Saved { point, obj } => {
                let r = self.pool.open_snapshot(point).map_err(status)?;
                self.pool.snapshot_read(&r, obj, off, &mut buf)
            }
            _ => return Err(invalid()),
        }
        .map_err(status)?;
        buf.truncate(got);
        Ok(buf)
    }

    /// Writes `data` into the file `node` at `off`, all of it or nothing.
    pub fn write(&mut self, node: Node, off: u64, data: &[u8], now: u64) -> Result<usize, Status> {
        let (vol, obj) = in_volume(node, invalid())?;
        self.not_sealed(vol)?;
        let n = self.pool.write(vol, obj, off, data, now).map_err(status)?;
        if n > 0 {
            self.watch_change(vol, obj);
        }
        Ok(n)
    }

    /// Makes the file `node` `size` bytes long.
    pub fn set_size(&mut self, node: Node, size: u64, now: u64) -> Result<(), Status> {
        let (vol, obj) = in_volume(node, invalid())?;
        self.not_sealed(vol)?;
        self.pool.set_size(vol, obj, size, now).map_err(status)?;
        self.watch_change(vol, obj);
        Ok(())
    }

    /// A page of the directory `node`'s entries from `cursor` (0: the first), as many as fit
    /// in `max_bytes` (each counting its name and [`dir::ENTRY_OVERHEAD`]), and the cursor to
    /// continue from (0: that was the end). `who` needs read on it. In a volume the cursor is
    /// the library's cookie, so a listing neither repeats nor skips a name that stays while it
    /// runs; in `/home` it is the index + 1. A name that is not UTF-8 (only the `kura` tool
    /// could make one) is not listed: no path can name it.
    pub fn read_dir(
        &mut self,
        node: Node,
        who: &Who,
        cursor: u64,
        max_bytes: usize,
    ) -> Result<(Vec<Entry>, u64), Status> {
        let a = self.attr(node)?;
        if !a.is_dir() {
            return Err(NOT_DIR);
        }
        if !a.allows(who, want::READ) {
            return Err(denied());
        }
        match node {
            Node::Homes => self.list_homes(cursor, max_bytes),
            Node::In { vol, obj } => self.list(vol, obj, cursor, max_bytes, None),
            Node::History { vol, dir } => self.list_points(vol, dir, who, cursor, max_bytes),
            Node::Saved { point, obj } => {
                let r = self.pool.open_snapshot(point).map_err(status)?;
                self.list(point.volume, obj, cursor, max_bytes, Some(&r))
            }
        }
    }

    /// `/home`'s listing: the home volumes in name order.
    fn list_homes(&mut self, cursor: u64, max_bytes: usize) -> Result<(Vec<Entry>, u64), Status> {
        let mut homes: Vec<String> = self
            .pool
            .volumes()
            .map_err(status)?
            .into_iter()
            .filter_map(|v| {
                let name = v.name.strip_prefix(HOME_PREFIX)?;
                (!name.contains('/')).then(|| String::from(name))
            })
            .collect();
        homes.sort();
        // A cursor past `usize` is past the end.
        let start = usize::try_from(cursor.saturating_sub(1)).unwrap_or(usize::MAX);
        let mut out = Vec::new();
        let mut bytes = 0;
        for name in homes.iter().skip(start) {
            let size = dir::ENTRY_OVERHEAD + name.len();
            if bytes + size > max_bytes {
                break;
            }
            bytes += size;
            out.push((name.clone(), kind::DIR));
        }
        let listed = start.saturating_add(out.len());
        let next = if listed >= homes.len() {
            0
        } else {
            listed as u64 + 1
        };
        Ok((out, next))
    }

    /// The directory `dir` of volume `vol`, from the cookie `cursor`.
    fn list(
        &mut self,
        vol: VolId,
        dir: ObjId,
        cursor: u64,
        max_bytes: usize,
        saved: Option<&sumi_kurafs::SnapshotReader>,
    ) -> Result<(Vec<Entry>, u64), Status> {
        // The most entries that fit, and one more: where the next page starts.
        let most = (max_bytes / (dir::ENTRY_OVERHEAD + 1) + 1).min(PAGE_ENTRIES);
        let mut out = Vec::new();
        let mut bytes = 0;
        let mut skip = saved.is_some() && cursor != 0;
        let mut start = if skip { 0 } else { cursor };
        loop {
            let page = match saved {
                Some(r) => self.pool.snapshot_read_dir(r, dir, start, most),
                None => self.pool.read_dir(vol, dir, start, most),
            }
            .map_err(status)?;
            for e in page.entries {
                let key = saved.map_or(e.cookie, |r| {
                    sumi_kurafs::history_cookie(r.id(), dir, e.cookie)
                });
                if skip && key != cursor {
                    continue;
                }
                skip = false;
                let Ok(name) = String::from_utf8(e.name) else {
                    continue;
                };
                let size = dir::ENTRY_OVERHEAD + name.len();
                if bytes + size > max_bytes {
                    return Ok((out, key));
                }
                bytes += size;
                out.push((name, kind_of(e.kind)));
            }
            // Each page moves on (the library's `next` is past its last cookie); one that
            // does not would be damage.
            match page.next {
                None if skip => return Err(sumi_proto::BUSY),
                None => return Ok((out, 0)),
                Some(next) if next > start => start = next,
                Some(_) => return Err(IO),
            }
        }
    }
}
