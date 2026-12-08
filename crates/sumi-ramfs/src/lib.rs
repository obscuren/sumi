//! Files in RAM (consoles spec §14.3, §23; plan 7d Task 3): the tree `ramfsd` serves as `/tmp`
//! and `/home`, with Unix owners, groups and modes, and the limits that keep one user from
//! filling it. `no_std` + `alloc`, no system calls: `ramfsd` wires it to its connections, and
//! everything here is host-tested.
//!
//! - **Nodes** ([`Inode`]): directories (names to nodes) and files (a size and the 4 KiB
//!   [`PAGE`]s written so far: a page never written is a hole that reads as zeros and costs
//!   nothing). Each has an owner, a group, a mode ([`KEPT_MODE`]: `rwx` for the owner, the group
//!   and others, and the sticky bit) and the time of its last change. A node is known by its
//!   [`Ino`]; a removed node's number is never used again, so a connection to a node that is
//!   gone gets `NOT_FOUND`, never another node. (Unlike Unix, a file removed while open is gone
//!   at once: its pages come back to its owner at once.)
//! - **Who asks** ([`Who`]): the uid, gid and groups of the trusted stamp `ramfsd` got with an
//!   open (`nobody`, [`NOBODY`], without one).
//! - **The rules** ([`check`], invariant F1): the owner's bits for the owner, else the group's
//!   bits for a member of the node's group, else the others' bits. Root is not special (N10):
//!   no uid is compared with 0 anywhere. Walking a path needs search (`x`) on each directory
//!   walked through; making, removing or renaming a name needs write and search on its
//!   directory, and in a sticky directory (`/tmp`, mode `1777`) only the name's owner or the
//!   directory's owner removes or renames it ([`STICKY`]); only a node's owner sets its mode.
//!   Opening a file needs read (or write, for [`dir::WRITE`]); opening a directory needs read
//!   or search, listing it read.
//! - **Limits** ([`Limits`], invariant F2, spec §23): each owner may hold at most a quarter of
//!   the service's memory cap in pages and [`USER_INODES`] nodes; the whole service stops at
//!   three quarters of its cap (the last quarter is its own bookkeeping), and at twice the
//!   inodes of one user. Past any of them the answer is `NO_SPACE` and nothing changes. A
//!   file's pages count for its owner, whoever writes them; root counts like anyone else.
//!
//! Statuses: `NOT_FOUND`, `NOT_DIR`, `BAD_PATH`, `EXISTS`, `NOT_EMPTY`, `NO_SPACE`, and the
//! kernel's `AccessDenied` and `Invalid` (a request that makes no sense: writing a directory,
//! flags that do not go together, past [`MAX_FILE_SIZE`]).
#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

#[cfg(test)]
mod tests;

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use sumi_abi::{Error, Stamp};
use sumi_proto::dir::{self, CREATE, DIRECTORY, EXCLUSIVE, TRUNCATE, WRITE};
use sumi_proto::{
    BAD_PATH, EXISTS, NO_SPACE, NOT_DIR, NOT_EMPTY, NOT_FOUND, Status, from_error, kind, path,
};

/// The unit files are kept and counted in.
pub const PAGE: usize = 4096;
/// The uid (and gid) a request without a trusted stamp acts as.
pub const NOBODY: u32 = 65_534;
/// The mode of a file an open makes (`dir::CREATE`): `rw-r--r--`.
pub const CREATE_MODE: u16 = 0o644;
/// The sticky bit: in a directory that has it, only a name's owner or the directory's owner
/// removes or renames the name.
pub const STICKY: u16 = 0o1000;
/// The mode bits a node keeps (`rwx` three times and [`STICKY`]); other bits of a request are
/// dropped.
pub const KEPT_MODE: u16 = 0o1777;
/// The largest file, in bytes.
pub const MAX_FILE_SIZE: u64 = 1 << 40;
/// The nodes one owner may hold (spec §23).
pub const USER_INODES: u64 = 65_536;
/// `ramfsd`'s memory cap in 4 KiB frames, as its config gives it (`frames:65536`, 256 MiB; a
/// host test of `sumi-config` checks the configs agree).
pub const CAP_FRAMES: u64 = 65_536;

/// The rights [`check`] asks for (the `rwx` bits of one class).
pub mod want {
    pub const READ: u16 = 4;
    pub const WRITE: u16 = 2;
    /// Search, for a directory (`x`).
    pub const SEARCH: u16 = 1;
}

/// A node's number.
pub type Ino = u64;

/// Who asks: a uid and every group (the primary one first).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Who {
    pub uid: u32,
    /// The primary group first, then the others.
    pub groups: Vec<u32>,
}

impl Who {
    /// `uid`, with the primary group `gid` and the groups `others`.
    pub fn new(uid: u32, gid: u32, others: &[u32]) -> Who {
        let mut groups = Vec::with_capacity(1 + others.len());
        groups.push(gid);
        groups.extend_from_slice(others);
        Who { uid, groups }
    }

    /// `nobody`: the identity of a request without a trusted stamp.
    pub fn nobody() -> Who {
        Who::new(NOBODY, NOBODY, &[])
    }

    /// The identity of a trusted stamp: its uid, gid and its first `ngroups` groups.
    pub fn from_stamp(stamp: &Stamp) -> Who {
        let n = (stamp.ngroups as usize).min(stamp.groups.len());
        Who::new(stamp.uid, stamp.gid, &stamp.groups[..n])
    }

    /// The primary group.
    pub fn gid(&self) -> u32 {
        self.groups.first().copied().unwrap_or(NOBODY)
    }
}

/// How much of the service a user may hold (spec §23).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Pages per owner.
    pub user_pages: u64,
    /// Nodes per owner.
    pub user_inodes: u64,
    /// Pages in all.
    pub total_pages: u64,
    /// Nodes in all.
    pub total_inodes: u64,
}

impl Limits {
    /// The limits of a service whose memory cap is `cap_frames` 4 KiB frames: a quarter of it
    /// and [`USER_INODES`] nodes per owner; three quarters of it, and two users' nodes, in all.
    pub const fn of_cap(cap_frames: u64) -> Limits {
        Limits {
            user_pages: cap_frames / 4,
            user_inodes: USER_INODES,
            total_pages: cap_frames / 4 * 3,
            total_inodes: 2 * USER_INODES,
        }
    }
}

/// What an owner (or the whole service) holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Usage {
    pub pages: u64,
    pub inodes: u64,
}

/// A node's size, kind, owner, mode and time (the file protocol's `Stat`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stat {
    /// In bytes (0 for a directory).
    pub size: u64,
    /// `kind::FILE` or `kind::DIR`.
    pub kind: u32,
    pub uid: u32,
    pub gid: u32,
    /// Bits of [`KEPT_MODE`].
    pub mode: u16,
    /// Nanoseconds since 1970 (as the caller gave them).
    pub mtime_ns: u64,
}

/// What [`Fs::open`] reached, and what the connection may do with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Opened {
    pub ino: Ino,
    /// `kind::FILE` or `kind::DIR`.
    pub kind: u32,
    /// The opener may read the file (it had read on it when it opened).
    pub read: bool,
    /// The opener may write the file (it asked for [`dir::WRITE`] and had write).
    pub write: bool,
}

/// A node (see the crate docs).
#[derive(Debug)]
pub struct Inode {
    pub uid: u32,
    pub gid: u32,
    /// Bits of [`KEPT_MODE`].
    pub mode: u16,
    pub mtime_ns: u64,
    /// The directory it is in (a root: itself).
    parent: Ino,
    body: Body,
}

#[derive(Debug)]
enum Body {
    /// Names to nodes.
    Dir(BTreeMap<String, Ino>),
    /// The size in bytes, and the pages written so far by index (a missing page reads as
    /// zeros). Every page is [`PAGE`] bytes; none lies wholly past the size.
    File {
        size: u64,
        pages: BTreeMap<u64, alloc::boxed::Box<[u8]>>,
    },
}

impl Inode {
    fn is_dir(&self) -> bool {
        matches!(self.body, Body::Dir(_))
    }

    fn kind(&self) -> u32 {
        if self.is_dir() { kind::DIR } else { kind::FILE }
    }
}

/// Whether `uid`, a member of `groups`, has every right in `want` (bits of [`want`]) on
/// `inode` (invariant F1): the owner's bits if `uid` owns it, else the group's if `groups`
/// holds its group, else the others'. No uid is special.
pub fn check(uid: u32, groups: &[u32], inode: &Inode, want: u16) -> bool {
    let shift = if uid == inode.uid {
        6
    } else if groups.contains(&inode.gid) {
        3
    } else {
        0
    };
    let have = (inode.mode >> shift) & 0o7;
    have & want == want
}

fn denied() -> Status {
    from_error(Error::AccessDenied)
}

fn invalid() -> Status {
    from_error(Error::Invalid)
}

/// The tree, its owners' usage and its limits (see the crate docs).
pub struct Fs {
    nodes: BTreeMap<Ino, Inode>,
    usage: BTreeMap<u32, Usage>,
    total: Usage,
    limits: Limits,
    /// The next node number (never reused).
    next: Ino,
}

impl Fs {
    /// An empty service with `limits`: no roots yet.
    pub fn new(limits: Limits) -> Fs {
        Fs {
            nodes: BTreeMap::new(),
            usage: BTreeMap::new(),
            total: Usage::default(),
            limits,
            next: 1,
        }
    }

    /// The node `ino`, if it is there.
    pub fn node(&self, ino: Ino) -> Option<&Inode> {
        self.nodes.get(&ino)
    }

    /// What `uid` holds.
    pub fn usage(&self, uid: u32) -> Usage {
        self.usage.get(&uid).copied().unwrap_or_default()
    }

    /// What the whole service holds.
    pub fn total(&self) -> Usage {
        self.total
    }

    /// The usage the tree holds, counted node by node: per owner, and the pages and nodes in
    /// all (what [`Fs::usage`] and [`Fs::total`] keep, for the tests).
    pub fn recount(&self) -> (BTreeMap<u32, Usage>, u64, u64) {
        let mut by_owner: BTreeMap<u32, Usage> = BTreeMap::new();
        let (mut pages, mut inodes) = (0, 0);
        for node in self.nodes.values() {
            let u = by_owner.entry(node.uid).or_default();
            u.inodes += 1;
            inodes += 1;
            if let Body::File { pages: p, .. } = &node.body {
                u.pages += p.len() as u64;
                pages += p.len() as u64;
            }
        }
        (by_owner, pages, inodes)
    }

    fn check(&self, who: &Who, ino: Ino, want: u16) -> Result<&Inode, Status> {
        let node = self.nodes.get(&ino).ok_or(NOT_FOUND)?;
        if check(who.uid, &who.groups, node, want) {
            Ok(node)
        } else {
            Err(denied())
        }
    }

    /// Room for one more node of `uid`'s, or `NO_SPACE`.
    fn room_for_node(&self, uid: u32) -> Result<(), Status> {
        if self.usage(uid).inodes >= self.limits.user_inodes
            || self.total.inodes >= self.limits.total_inodes
        {
            return Err(NO_SPACE);
        }
        Ok(())
    }

    /// Adds a node (counted for `uid`) named `name` in the directory `parent` (itself, for a
    /// root). The caller checked the name is free and there is room.
    fn add(&mut self, parent: Option<(Ino, &str)>, inode: Inode) -> Ino {
        let ino = self.next;
        self.next += 1;
        let uid = inode.uid;
        let now = inode.mtime_ns;
        let mut inode = inode;
        if let Some((p, name)) = parent {
            inode.parent = p;
            if let Some(Inode {
                body: Body::Dir(entries),
                mtime_ns,
                ..
            }) = self.nodes.get_mut(&p)
            {
                entries.insert(name.to_string(), ino);
                *mtime_ns = now;
            }
        } else {
            inode.parent = ino;
        }
        self.nodes.insert(ino, inode);
        self.usage.entry(uid).or_default().inodes += 1;
        self.total.inodes += 1;
        ino
    }

    fn new_node(uid: u32, gid: u32, mode: u16, now: u64, body: Body) -> Inode {
        Inode {
            uid,
            gid,
            mode: mode & KEPT_MODE,
            mtime_ns: now,
            parent: 0,
            body,
        }
    }

    /// A new root directory (`/tmp`, `/home`), owned by `uid` and `gid`, with `mode`.
    pub fn make_root(&mut self, uid: u32, gid: u32, mode: u16, now: u64) -> Result<Ino, Status> {
        self.room_for_node(uid)?;
        let node = Fs::new_node(uid, gid, mode, now, Body::Dir(BTreeMap::new()));
        Ok(self.add(None, node))
    }

    /// Makes the directory `name` in `parent` for `uid` and `gid` with `mode`, without asking
    /// whether anyone may (the service's own setup: the homes). `EXISTS` if the name is taken.
    pub fn make_dir_as(
        &mut self,
        parent: Ino,
        name: &str,
        uid: u32,
        gid: u32,
        mode: u16,
        now: u64,
    ) -> Result<Ino, Status> {
        self.make_as(
            parent,
            name,
            uid,
            gid,
            mode,
            now,
            Body::Dir(BTreeMap::new()),
        )
    }

    /// Makes the empty file `name` in `parent` for `uid` and `gid` with `mode`, without asking
    /// whether anyone may (the service's own setup). `EXISTS` if the name is taken.
    pub fn make_file_as(
        &mut self,
        parent: Ino,
        name: &str,
        uid: u32,
        gid: u32,
        mode: u16,
        now: u64,
    ) -> Result<Ino, Status> {
        let body = Body::File {
            size: 0,
            pages: BTreeMap::new(),
        };
        self.make_as(parent, name, uid, gid, mode, now, body)
    }

    #[allow(clippy::too_many_arguments)]
    fn make_as(
        &mut self,
        parent: Ino,
        name: &str,
        uid: u32,
        gid: u32,
        mode: u16,
        now: u64,
        body: Body,
    ) -> Result<Ino, Status> {
        path::check_name(name).map_err(|_| BAD_PATH)?;
        match self.nodes.get(&parent).map(|n| &n.body) {
            Some(Body::Dir(entries)) if entries.contains_key(name) => return Err(EXISTS),
            Some(Body::Dir(_)) => {}
            Some(Body::File { .. }) => return Err(NOT_DIR),
            None => return Err(NOT_FOUND),
        }
        self.room_for_node(uid)?;
        Ok(self.add(
            Some((parent, name)),
            Fs::new_node(uid, gid, mode, now, body),
        ))
    }

    /// The child `name` of the directory `dir`, which `who` must be able to search.
    fn child(&self, dir: Ino, name: &str, who: &Who) -> Result<Ino, Status> {
        let node = self.nodes.get(&dir).ok_or(NOT_FOUND)?;
        let Body::Dir(entries) = &node.body else {
            return Err(NOT_DIR);
        };
        if !check(who.uid, &who.groups, node, want::SEARCH) {
            return Err(denied());
        }
        entries.get(name).copied().ok_or(NOT_FOUND)
    }

    /// The node at `path` below `from` (`""`: `from`), walking with `who`'s rights: search on
    /// every directory walked through.
    pub fn lookup(&self, from: Ino, path: &str, who: &Who) -> Result<Ino, Status> {
        let mut at = from;
        if !self.nodes.contains_key(&at) {
            return Err(NOT_FOUND);
        }
        for name in path::check(path, false).map_err(|_| BAD_PATH)? {
            at = self.child(at, name, who)?;
        }
        Ok(at)
    }

    /// The directory that holds the last name of `path` below `from`, and that name: `path`
    /// must not be `""` (`BAD_PATH`).
    fn parent_of<'p>(&self, from: Ino, path: &'p str, who: &Who) -> Result<(Ino, &'p str), Status> {
        path::check_nonempty(path, false).map_err(|_| BAD_PATH)?;
        let (above, name) = match path.rfind('/') {
            Some(i) => (&path[..i], &path[i + 1..]),
            None => ("", path),
        };
        let dir = self.lookup(from, above, who)?;
        match self.nodes.get(&dir).map(Inode::is_dir) {
            Some(true) => Ok((dir, name)),
            Some(false) => Err(NOT_DIR),
            None => Err(NOT_FOUND),
        }
    }

    /// Opens `path` below `from` with the `Open` `flags` for `who` (see the crate docs and
    /// `sumi_proto::dir`'s flags): what it reached and what the connection may do.
    pub fn open(
        &mut self,
        from: Ino,
        path: &str,
        flags: u32,
        who: &Who,
        now: u64,
    ) -> Result<Opened, Status> {
        let writes = flags & WRITE != 0;
        if (flags & EXCLUSIVE != 0 && flags & CREATE == 0)
            || (flags & TRUNCATE != 0 && !writes)
            || (flags & CREATE != 0 && flags & DIRECTORY != 0)
            || (flags & CREATE != 0 && path.is_empty())
        {
            return Err(invalid());
        }
        let ino = if flags & CREATE != 0 {
            let (dir, name) = self.parent_of(from, path, who)?;
            match self.child(dir, name, who) {
                Ok(_) if flags & EXCLUSIVE != 0 => return Err(EXISTS),
                Ok(ino) => ino,
                Err(e) if e == NOT_FOUND => {
                    self.check(who, dir, want::WRITE | want::SEARCH)?;
                    let body = Body::File {
                        size: 0,
                        pages: BTreeMap::new(),
                    };
                    self.room_for_node(who.uid)?;
                    let node = Fs::new_node(who.uid, who.gid(), CREATE_MODE, now, body);
                    self.add(Some((dir, name)), node)
                }
                Err(e) => return Err(e),
            }
        } else {
            self.lookup(from, path, who)?
        };
        let node = self.nodes.get(&ino).ok_or(NOT_FOUND)?;
        let may = |w| check(who.uid, &who.groups, node, w);
        if node.is_dir() {
            if writes {
                return Err(invalid());
            }
            if !may(want::READ) && !may(want::SEARCH) {
                return Err(denied());
            }
            return Ok(Opened {
                ino,
                kind: kind::DIR,
                read: false,
                write: false,
            });
        }
        if flags & DIRECTORY != 0 {
            return Err(NOT_DIR);
        }
        let (read, write) = (may(want::READ), writes && may(want::WRITE));
        if (writes && !write) || (!writes && !read) {
            return Err(denied());
        }
        if flags & TRUNCATE != 0 {
            self.set_size(ino, 0, now)?;
        }
        Ok(Opened {
            ino,
            kind: kind::FILE,
            read,
            write,
        })
    }

    /// Makes the directory `path` below `from` for `who`, with `mode` ([`KEPT_MODE`] of it).
    pub fn mkdir(
        &mut self,
        from: Ino,
        path: &str,
        mode: u16,
        who: &Who,
        now: u64,
    ) -> Result<Ino, Status> {
        let (dir, name) = self.parent_of(from, path, who)?;
        match self.child(dir, name, who) {
            Ok(_) => return Err(EXISTS),
            Err(e) if e == NOT_FOUND => {}
            Err(e) => return Err(e),
        }
        self.check(who, dir, want::WRITE | want::SEARCH)?;
        self.room_for_node(who.uid)?;
        let node = Fs::new_node(who.uid, who.gid(), mode, now, Body::Dir(BTreeMap::new()));
        Ok(self.add(Some((dir, name)), node))
    }

    /// Whether `who` may remove or rename the entry `ino` of the directory `dir`: write and
    /// search on `dir`, and in a sticky directory, `who` owns the entry or `dir`.
    fn may_change(&self, who: &Who, dir: Ino, ino: Ino) -> Result<(), Status> {
        let d = self.check(who, dir, want::WRITE | want::SEARCH)?;
        let entry = self.nodes.get(&ino).ok_or(NOT_FOUND)?;
        if d.mode & STICKY != 0 && who.uid != entry.uid && who.uid != d.uid {
            return Err(denied());
        }
        Ok(())
    }

    /// Removes the file or empty directory `path` below `from` for `who`.
    pub fn unlink(&mut self, from: Ino, path: &str, who: &Who, now: u64) -> Result<(), Status> {
        let (dir, name) = self.parent_of(from, path, who)?;
        let ino = self.child(dir, name, who)?;
        self.may_change(who, dir, ino)?;
        if let Some(Body::Dir(entries)) = self.nodes.get(&ino).map(|n| &n.body)
            && !entries.is_empty()
        {
            return Err(NOT_EMPTY);
        }
        self.detach(dir, name, now);
        self.free(ino);
        Ok(())
    }

    /// Takes `name` out of the directory `dir`.
    fn detach(&mut self, dir: Ino, name: &str, now: u64) {
        if let Some(Inode {
            body: Body::Dir(entries),
            mtime_ns,
            ..
        }) = self.nodes.get_mut(&dir)
        {
            entries.remove(name);
            *mtime_ns = now;
        }
    }

    /// Drops the node `ino` (an empty directory or a file, no longer named) and gives its
    /// pages and its node back to its owner.
    fn free(&mut self, ino: Ino) {
        let Some(node) = self.nodes.remove(&ino) else {
            return;
        };
        let pages = match &node.body {
            Body::File { pages, .. } => pages.len() as u64,
            Body::Dir(_) => 0,
        };
        // Counted when it was made and as its pages were: no underflow (the tests recount).
        let u = self.usage.entry(node.uid).or_default();
        u.pages = u.pages.saturating_sub(pages);
        u.inodes = u.inodes.saturating_sub(1);
        self.total.pages = self.total.pages.saturating_sub(pages);
        self.total.inodes = self.total.inodes.saturating_sub(1);
    }

    /// Whether `ino` is `ancestor` or below it.
    fn is_within(&self, mut ino: Ino, ancestor: Ino) -> bool {
        // Each step goes one directory up; a root is its own parent. The depth is bounded by
        // the number of nodes.
        for _ in 0..=self.nodes.len() {
            if ino == ancestor {
                return true;
            }
            match self.nodes.get(&ino) {
                Some(n) if n.parent != ino => ino = n.parent,
                _ => return false,
            }
        }
        false
    }

    /// Renames `src` to `dst`, both below `from`, for `who`: what is at `dst` is replaced (a
    /// file by a file, an empty directory by a directory).
    pub fn rename(
        &mut self,
        from: Ino,
        src: &str,
        dst: &str,
        who: &Who,
        now: u64,
    ) -> Result<(), Status> {
        let (src_dir, src_name) = self.parent_of(from, src, who)?;
        let (dst_dir, dst_name) = self.parent_of(from, dst, who)?;
        let ino = self.child(src_dir, src_name, who)?;
        self.may_change(who, src_dir, ino)?;
        self.check(who, dst_dir, want::WRITE | want::SEARCH)?;
        let old = match self.child(dst_dir, dst_name, who) {
            Ok(old) => Some(old),
            Err(e) if e == NOT_FOUND => None,
            Err(e) => return Err(e),
        };
        if old == Some(ino) {
            return Ok(());
        }
        let is_dir = self.nodes.get(&ino).is_some_and(Inode::is_dir);
        if is_dir && self.is_within(dst_dir, ino) {
            return Err(invalid());
        }
        if let Some(old) = old {
            self.may_change(who, dst_dir, old)?;
            match (is_dir, self.nodes.get(&old).map(|n| &n.body)) {
                (true, Some(Body::Dir(entries))) if !entries.is_empty() => return Err(NOT_EMPTY),
                (true, Some(Body::File { .. })) => return Err(NOT_DIR),
                (false, Some(Body::Dir(_))) => return Err(invalid()),
                _ => {}
            }
            self.detach(dst_dir, dst_name, now);
            self.free(old);
        }
        self.detach(src_dir, src_name, now);
        if let Some(Inode {
            body: Body::Dir(entries),
            mtime_ns,
            ..
        }) = self.nodes.get_mut(&dst_dir)
        {
            entries.insert(dst_name.to_string(), ino);
            *mtime_ns = now;
        }
        if let Some(node) = self.nodes.get_mut(&ino) {
            node.parent = dst_dir;
        }
        Ok(())
    }

    /// Sets the mode of `path` below `from` ([`KEPT_MODE`] of `mode`); only its owner may.
    pub fn set_mode(
        &mut self,
        from: Ino,
        path: &str,
        mode: u16,
        who: &Who,
        now: u64,
    ) -> Result<(), Status> {
        let ino = self.lookup(from, path, who)?;
        let node = self.nodes.get_mut(&ino).ok_or(NOT_FOUND)?;
        if node.uid != who.uid {
            return Err(denied());
        }
        node.mode = mode & KEPT_MODE;
        node.mtime_ns = now;
        Ok(())
    }

    /// The node's size, kind, owner, mode and time.
    pub fn stat(&self, ino: Ino) -> Result<Stat, Status> {
        let node = self.nodes.get(&ino).ok_or(NOT_FOUND)?;
        let size = match &node.body {
            Body::File { size, .. } => *size,
            Body::Dir(_) => 0,
        };
        Ok(Stat {
            size,
            kind: node.kind(),
            uid: node.uid,
            gid: node.gid,
            mode: node.mode,
            mtime_ns: node.mtime_ns,
        })
    }

    /// Reads the file `ino` at `offset` into `buf`: how many bytes there were (0 past the end).
    pub fn read(&self, ino: Ino, offset: u64, buf: &mut [u8]) -> Result<usize, Status> {
        let node = self.nodes.get(&ino).ok_or(NOT_FOUND)?;
        let Body::File { size, pages } = &node.body else {
            return Err(invalid());
        };
        if offset >= *size {
            return Ok(0);
        }
        // At most the buffer, and what is left of the file (which fits: it is below `len`).
        let n = (*size - offset).min(buf.len() as u64) as usize;
        let mut done = 0;
        while done < n {
            let at = offset + done as u64;
            let (index, within) = (at / PAGE as u64, (at % PAGE as u64) as usize);
            let take = (PAGE - within).min(n - done);
            let out = &mut buf[done..done + take];
            match pages.get(&index) {
                Some(page) => out.copy_from_slice(&page[within..within + take]),
                None => out.fill(0),
            }
            done += take;
        }
        Ok(n)
    }

    /// Writes `bytes` into the file `ino` at `offset` (growing it): all of them, or nothing and
    /// `NO_SPACE` if its owner or the service has no room for the pages it needs.
    pub fn write(
        &mut self,
        ino: Ino,
        offset: u64,
        bytes: &[u8],
        now: u64,
    ) -> Result<usize, Status> {
        let end = offset
            .checked_add(bytes.len() as u64)
            .filter(|&end| end <= MAX_FILE_SIZE)
            .ok_or_else(invalid)?;
        let node = self.nodes.get(&ino).ok_or(NOT_FOUND)?;
        let Body::File { pages, .. } = &node.body else {
            return Err(invalid());
        };
        if bytes.is_empty() {
            return Ok(0);
        }
        let owner = node.uid;
        // The pages it needs that are not there yet.
        let first = offset / PAGE as u64;
        let last = end.div_ceil(PAGE as u64);
        let needed: Vec<u64> = (first..last).filter(|i| !pages.contains_key(i)).collect();
        let more = needed.len() as u64;
        if self.usage(owner).pages + more > self.limits.user_pages
            || self.total.pages + more > self.limits.total_pages
        {
            return Err(NO_SPACE);
        }
        // Made first, so running out of memory changes nothing.
        let mut fresh = Vec::new();
        if fresh.try_reserve_exact(needed.len()).is_err() {
            return Err(NO_SPACE);
        }
        for &i in &needed {
            let mut page = Vec::new();
            if page.try_reserve_exact(PAGE).is_err() {
                return Err(NO_SPACE);
            }
            page.resize(PAGE, 0u8);
            fresh.push((i, page.into_boxed_slice()));
        }
        let Some(Inode {
            body: Body::File { size, pages },
            mtime_ns,
            ..
        }) = self.nodes.get_mut(&ino)
        else {
            return Err(NOT_FOUND);
        };
        pages.extend(fresh);
        let mut done = 0;
        while done < bytes.len() {
            let at = offset + done as u64;
            let (index, within) = (at / PAGE as u64, (at % PAGE as u64) as usize);
            let take = (PAGE - within).min(bytes.len() - done);
            if let Some(page) = pages.get_mut(&index) {
                page[within..within + take].copy_from_slice(&bytes[done..done + take]);
            }
            done += take;
        }
        *size = (*size).max(end);
        *mtime_ns = now;
        let u = self.usage.entry(owner).or_default();
        u.pages += more;
        self.total.pages += more;
        Ok(bytes.len())
    }

    /// Makes the file `ino` `size` bytes long: pages wholly past it are given back, and the
    /// rest of the last one is zeroed (so growing again reads zeros); growing holds no page.
    pub fn set_size(&mut self, ino: Ino, new: u64, now: u64) -> Result<(), Status> {
        if new > MAX_FILE_SIZE {
            return Err(invalid());
        }
        let Some(Inode {
            uid,
            body: Body::File { size, pages },
            mtime_ns,
            ..
        }) = self.nodes.get_mut(&ino)
        else {
            return match self.nodes.get(&ino) {
                Some(_) => Err(invalid()),
                None => Err(NOT_FOUND),
            };
        };
        let keep = new.div_ceil(PAGE as u64);
        let gone = pages.split_off(&keep).len() as u64;
        let within = (new % PAGE as u64) as usize;
        if within != 0
            && let Some(page) = pages.get_mut(&(new / PAGE as u64))
        {
            page[within..].fill(0);
        }
        *size = new;
        *mtime_ns = now;
        let owner = *uid;
        let u = self.usage.entry(owner).or_default();
        u.pages = u.pages.saturating_sub(gone);
        self.total.pages = self.total.pages.saturating_sub(gone);
        Ok(())
    }

    /// A page of the directory `ino`'s entries from `cursor` (entries already listed), as
    /// many as fit in `max_bytes` (each counting its name and [`dir::ENTRY_OVERHEAD`]), and
    /// the cursor to continue from (0: that was the end). `who` needs read on it.
    pub fn read_dir(
        &self,
        ino: Ino,
        who: &Who,
        cursor: u32,
        max_bytes: usize,
    ) -> Result<(Vec<(String, u32)>, u32), Status> {
        let node = self.nodes.get(&ino).ok_or(NOT_FOUND)?;
        let Body::Dir(entries) = &node.body else {
            return Err(NOT_DIR);
        };
        if !check(who.uid, &who.groups, node, want::READ) {
            return Err(denied());
        }
        let mut out = Vec::new();
        let mut bytes = 0;
        for (name, child) in entries.iter().skip(cursor as usize) {
            let size = dir::ENTRY_OVERHEAD + name.len();
            if bytes + size > max_bytes {
                break;
            }
            bytes += size;
            let k = self.nodes.get(child).map_or(kind::FILE, Inode::kind);
            out.push((name.clone(), k));
        }
        let listed = (cursor as usize).saturating_add(out.len());
        let next = if listed >= entries.len() {
            0
        } else {
            u32::try_from(listed).unwrap_or(0)
        };
        Ok((out, next))
    }
}
