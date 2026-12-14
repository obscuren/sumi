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
//! - **Who asks** ([`Who`]): each connection acts as one identity for everything sent on it
//!   ([`Who::for_open`], ruling T3-I1): a connection opened on a node connection (`tmp`,
//!   `home`) as the trusted stamp `nsd` forwarded with the open (`nobody`, [`NOBODY`], without
//!   one); a connection opened on any other directory connection as that connection's own
//!   identity. So a held directory connection is a capability of its opener's, and only a
//!   connection that never had a stamped identity acts as `nobody`.
//! - **The rules** ([`check`], through [`check_mode`], which `kurafsd` asks too; invariant
//!   F1): the owner's bits for the owner, else the group's bits for a member of the node's
//!   group, else the others' bits. Root is not special (N10): no uid is compared with 0
//!   anywhere. Walking a path needs search (`x`) on each directory walked through; making,
//!   removing or renaming a name needs write and search on its directory, and in a sticky
//!   directory (`/tmp`, mode `1777`) only the name's owner or the directory's owner removes or
//!   renames it ([`STICKY`]); only a node's owner sets its mode.
//!   Opening a file needs read (or write, for [`dir::WRITE`]); opening a directory needs read
//!   or search, listing it read.
//! - **Limits** ([`Limits`], invariant F2, spec §23; ruling T3-I2): each owner may hold at most
//!   a quarter of the service's memory cap in bytes and [`USER_INODES`] nodes; the whole service
//!   stops at three quarters of its cap, out of reach of one owner (or of two). The bytes are
//!   everything the tree keeps on the heap for the owner: [`PAGE_COST`] for each page (the page,
//!   its allocator header and its share of the file's page index) and [`NODE_COST`] plus the
//!   name's length for each node (its entry in the node table, its entry and name in its
//!   directory, and its own first index node), so what is counted bounds the heap
//!   (`charged_bytes_bound_the_heap`) and the cap is sized from it ([`RESERVE_FRAMES`],
//!   `the_cap_holds_the_worst_case`). Past any limit the answer is `NO_SPACE` and nothing
//!   changes. A node's bytes count for its owner, whoever made or wrote it; root counts like
//!   anyone else.
//! - **The heap** ([`heap_room`]): before each change that may grow the heap, a
//!   [`HEAP_PROBE`] block is asked for fallibly and given back at once (`std`'s allocator on
//!   Sumi keeps what it got), so the allocations that follow are served without growing it, and
//!   a heap that cannot grow (the cap, or the system's pool) answers `NO_SPACE` instead of
//!   aborting the service and losing every user's files. Requests that allocate nothing but a
//!   small reply are not probed ([`needs_heap_room`]): at the cap, files can still be removed
//!   and shrunk.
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
/// The mode of a file the server makes itself (a home's files; `Open` carries its own mode):
/// `rw-r--r--`.
pub const CREATE_MODE: u16 = 0o644;
/// The sticky bit: in a directory that has it, only a name's owner or the directory's owner
/// removes or renames the name.
pub const STICKY: u16 = 0o1000;
/// The mode bits a node keeps (`rwx` three times and [`STICKY`]); other bits of a request are
/// dropped.
pub const KEPT_MODE: u16 = 0o1777;
/// The mode of a home (phase 7.6: [`Fs::make_home`]): its owner's alone.
pub const HOME_MODE: u16 = 0o700;
/// The mode of the directories [`Fs::make_home`] makes in a home for the skeleton's files.
pub const SKEL_DIR_MODE: u16 = 0o755;
/// The largest file, in bytes.
pub const MAX_FILE_SIZE: u64 = 1 << 40;
/// The nodes one owner may hold (spec §23).
pub const USER_INODES: u64 = 65_536;
/// `ramfsd`'s memory cap in 4 KiB frames, as its config gives it (`frames:65536`, 256 MiB; a
/// host test of `sumi-config` checks the configs agree): the most it runs with. A config may
/// give it less, as `frames:N` and the argument `frames N` both ([`cap_from_args`]; ruling
/// T6-NC1: the login boot's, so that its machine has room left when a user's quarter is full).
pub const CAP_FRAMES: u64 = 65_536;
/// The least cap `ramfsd` runs with (64 MiB): [`START_BYTES`], a [`HEAP_PROBE`] and the heap's
/// slack still fit beside three quarters of it (`the_cap_holds_the_worst_case`).
pub const MIN_CAP_FRAMES: u64 = 16_384;
/// `ramfsd`'s reserve in 4 KiB frames, as its config gives it (`reserve_frames:1024`): what it
/// needs that is not asked for fallibly ([`START_BYTES`] and one [`HEAP_PROBE`];
/// `the_cap_holds_the_worst_case`).
pub const RESERVE_FRAMES: u64 = 1024;
/// What `ramfsd` holds before any user's file, at the most: its program (about 300 KiB), its
/// stacks, `std`'s and the server's buffers, the connection table and the homes' nodes (an
/// estimate with room to spare; its homes are also charged to their owners).
pub const START_BYTES: u64 = 3 << 20;
/// The block [`heap_room`] asks for: more than one request can make the heap hold besides its
/// pages (a read's data and its reply, 32 KiB each; a node, its name and the index nodes a
/// split adds): 128 KiB (task 3 re-review N1; `the_cap_holds_the_worst_case`).
pub const HEAP_PROBE: usize = 128 << 10;
/// What a page costs its owner: the page, `dlmalloc`'s 16 bytes around it, and at most a
/// fifth of an index leaf (a page index's leaf holds 11 entries and never fewer than 5 but in
/// its first leaf, which [`NODE_COST`] pays) and the inner nodes above (host-measured,
/// `costs_cover_the_maps`).
pub const PAGE_COST: u64 = PAGE as u64 + 128;
/// What a node costs its owner besides its name's bytes: its share of the node table (at most a
/// fifth of a leaf, and the inner nodes), a whole leaf of its directory's entries (a node alone
/// in its directory), the 32 bytes `dlmalloc` may add to its name, and its own first leaf (a
/// file's page index; a directory's entries). Host-measured, `costs_cover_the_maps`.
pub const NODE_COST: u64 = 1536;

/// The rights [`check`] asks for (the `rwx` bits of one class).
pub mod want {
    pub const READ: u16 = 4;
    pub const WRITE: u16 = 2;
    /// Search, for a directory (`x`).
    pub const SEARCH: u16 = 1;
    /// Execute, for a file (`x`, the same bit as [`SEARCH`]; phase 7.8): the file may become
    /// code, through a snapshot ([`Fs::snapshot_allowed`](crate::Fs::snapshot_allowed)).
    pub const EXECUTE: u16 = 1;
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

    /// The identity a connection opened on the connection `held` acts as (ruling T3-I1): on a
    /// node connection (`on_node`), the trusted `stamp` `nsd` forwarded with the open, else
    /// `nobody`; on any other directory connection, `held`'s own identity, whatever `stamp`
    /// says (none comes there: the serving helper trusts no stamp on it).
    pub fn for_open(held: &Who, on_node: bool, stamp: Option<&Stamp>) -> Who {
        if on_node {
            stamp.map_or_else(Who::nobody, Who::from_stamp)
        } else {
            held.clone()
        }
    }

    /// The primary group.
    pub fn gid(&self) -> u32 {
        self.groups.first().copied().unwrap_or(NOBODY)
    }
}

/// The cap `ramfsd` runs with, from its arguments (after its name): none for [`CAP_FRAMES`], or
/// `frames N` for N frames, from [`MIN_CAP_FRAMES`] to [`CAP_FRAMES`] (ruling T6-NC1). Anything
/// else is refused with the reason, which `ramfsd` logs before it ends: it never starts with a
/// cap it was not meant to have.
pub fn cap_from_args<'a>(args: impl IntoIterator<Item = &'a str>) -> Result<u64, String> {
    let mut args = args.into_iter();
    let (word, value) = match (args.next(), args.next(), args.next()) {
        (None, _, _) => return Ok(CAP_FRAMES),
        (Some(word), Some(value), None) => (word, value),
        _ => return Err("usage: ramfsd [frames N]".to_string()),
    };
    if word != "frames" {
        return Err("usage: ramfsd [frames N]".to_string());
    }
    let Ok(frames) = value.parse::<u64>() else {
        return Err(alloc::format!("frames {value} is not a number"));
    };
    if frames > CAP_FRAMES {
        return Err(alloc::format!(
            "frames {frames} is more than ramfsd's cap of {CAP_FRAMES}"
        ));
    }
    if frames < MIN_CAP_FRAMES {
        return Err(alloc::format!(
            "frames {frames} is less than the {MIN_CAP_FRAMES} ramfsd needs"
        ));
    }
    Ok(frames)
}

/// How much of the service a user may hold (spec §23, ruling T3-I2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Bytes per owner ([`PAGE_COST`] a page, [`NODE_COST`] and the name a node).
    pub user_bytes: u64,
    /// Nodes per owner.
    pub user_inodes: u64,
    /// Bytes in all.
    pub total_bytes: u64,
}

impl Limits {
    /// The limits of a service whose memory cap is `cap_frames` 4 KiB frames: a quarter of it
    /// and [`USER_INODES`] nodes per owner; three quarters of it in all (the last quarter is
    /// the service's own: [`START_BYTES`] and the heap's slack).
    pub const fn of_cap(cap_frames: u64) -> Limits {
        Limits {
            user_bytes: cap_frames / 4 * PAGE as u64,
            user_inodes: USER_INODES,
            total_bytes: cap_frames / 4 * 3 * PAGE as u64,
        }
    }

    /// The most nodes one owner can hold within its bytes (each at least [`NODE_COST`] and a
    /// one-byte name), and [`Limits::user_inodes`]: the number a user can really reach.
    pub const fn user_nodes_reachable(&self) -> u64 {
        let by_bytes = self.user_bytes / (NODE_COST + 1);
        if by_bytes < self.user_inodes {
            by_bytes
        } else {
            self.user_inodes
        }
    }
}

/// What an owner (or the whole service) holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Usage {
    pub pages: u64,
    pub inodes: u64,
    /// What it costs (see [`Limits`]).
    pub bytes: u64,
}

/// What a node named `name` costs its owner, besides its pages.
pub const fn node_cost(name: &str) -> u64 {
    NODE_COST + name.len() as u64
}

/// Whether a request of `ordinal` on a connection of kind `kind` must find heap room first
/// ([`heap_room`]): those that can grow the heap or need a large reply (a directory's
/// `ReadDir`, `Mkdir` and `Rename`; a file's `Read` and `Write`, and `GetSnapshot`, which reads
/// the file into a buffer piece by piece, phase 7.8). `Unlink`, `SetSize` (which
/// only frees pages, or changes a number), `SetMode`, `Sync` and `Stat` allocate nothing but
/// their small reply, so a user at the cap can still give room back (task 3 re-review N2).
pub fn needs_heap_room(kind: u32, ordinal: u32) -> bool {
    if kind == sumi_proto::kind::DIR {
        matches!(ordinal, dir::READ_DIR | dir::MKDIR | dir::RENAME)
    } else {
        matches!(
            ordinal,
            sumi_proto::file::READ | sumi_proto::file::WRITE | sumi_proto::file::GET_SNAPSHOT
        )
    }
}

/// The most `ramfsd`'s room probe ([`probe_room`]) takes, 4 MiB: enough for the login boot's
/// checks (it fails under 1 MiB of room and warns under 2), and little enough that it can
/// empty the machine's pool only when that is within 4 MiB of empty already (ruling T6-I1).
pub const ROOM_PROBE_MOST: u64 = 4 << 20;
/// The memory objects [`probe_room`] makes.
pub const ROOM_PROBE_STEP: u64 = 256 << 10;
const ROOM_PROBE_SLOTS: usize = (ROOM_PROBE_MOST / ROOM_PROBE_STEP) as usize;

/// How much more the heap could get now, up to [`ROOM_PROBE_MOST`] (ruling T6-NC1, T6-I1):
/// `make` is asked for objects of [`ROOM_PROBE_STEP`] bytes until it refuses (`None`) or the
/// most is held, then each is given to `release` at once. It allocates nothing itself (the
/// objects are kept on the stack): it runs when the heap may be unable to grow. `ramfsd` makes
/// memory objects in its own job, as its heap grows.
pub fn probe_room<H: Copy>(
    mut make: impl FnMut(u64) -> Option<H>,
    mut release: impl FnMut(H),
) -> u64 {
    let mut held: [Option<H>; ROOM_PROBE_SLOTS] = [None; ROOM_PROBE_SLOTS];
    let mut count = 0;
    while count < ROOM_PROBE_SLOTS {
        let Some(h) = make(ROOM_PROBE_STEP) else {
            break;
        };
        held[count] = Some(h);
        count += 1;
    }
    for h in held.into_iter().flatten() {
        release(h);
    }
    count as u64 * ROOM_PROBE_STEP
}

/// [`probe_room`]'s bytes as the log says them: `768 KiB`, or at the probe's most `at least 4096
/// KiB` (so the log's line reads `the heap can grow at least 4096 KiB more`; xtask's
/// `number_after` skips the `at least `, for the login boot's `ExpectAtLeast`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Room(pub u64);

impl core::fmt::Display for Room {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        if self.0 >= ROOM_PROBE_MOST {
            f.write_str("at least ")?;
        }
        write!(f, "{} KiB", self.0 >> 10)
    }
}

/// Whether the heap has room to grow by [`HEAP_PROBE`] (asked for and given back at once), else
/// `NO_SPACE`: called before each change that may grow it, so the small allocations that follow
/// (which cannot fail softly) are served from the block just given back.
pub fn heap_room() -> Result<(), Status> {
    let mut probe: Vec<u8> = Vec::new();
    probe.try_reserve_exact(HEAP_PROBE).map_err(|_| NO_SPACE)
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
    /// Which file it is (phase 7.7): the node's number. Never 0, never another live node's,
    /// and never given again once the node is removed; a rename keeps it.
    pub file_id: Ino,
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
/// `inode` (invariant F1): [`check_mode`] on its owner, group and mode.
pub fn check(uid: u32, groups: &[u32], inode: &Inode, want: u16) -> bool {
    check_mode(uid, groups, inode.uid, inode.gid, inode.mode, want)
}

/// Whether `uid`, a member of `groups`, has every right in `want` (bits of [`want`]) on a
/// node owned by `owner` and `group` with `mode` (invariant F1): the owner's bits if `uid` is
/// `owner`, else the group's if `groups` holds `group`, else the others'. No uid is special.
/// The one rule: `ramfsd` ([`check`]) and `kurafsd` (`sumi-kurafs-serve`) both ask it.
pub fn check_mode(uid: u32, groups: &[u32], owner: u32, group: u32, mode: u16, want: u16) -> bool {
    let shift = if uid == owner {
        6
    } else if groups.contains(&group) {
        3
    } else {
        0
    };
    let have = (mode >> shift) & 0o7;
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

    /// The usage the tree holds, counted node by node: per owner, and in all (what
    /// [`Fs::usage`] and [`Fs::total`] keep, for the tests).
    pub fn recount(&self) -> (BTreeMap<u32, Usage>, Usage) {
        let mut by_owner: BTreeMap<u32, Usage> = BTreeMap::new();
        let mut total = Usage::default();
        let mut add = |uid: u32, pages: u64, inodes: u64, bytes: u64| {
            for u in [by_owner.entry(uid).or_default(), &mut total] {
                u.pages += pages;
                u.inodes += inodes;
                u.bytes += bytes;
            }
        };
        for node in self.nodes.values() {
            match &node.body {
                Body::File { pages, .. } => {
                    let n = pages.len() as u64;
                    add(node.uid, n, 1, NODE_COST + n * PAGE_COST);
                }
                Body::Dir(entries) => {
                    add(node.uid, 0, 1, NODE_COST);
                    for (name, child) in entries {
                        if let Some(c) = self.nodes.get(child) {
                            add(c.uid, 0, 0, name.len() as u64);
                        }
                    }
                }
            }
        }
        (by_owner, total)
    }

    fn check(&self, who: &Who, ino: Ino, want: u16) -> Result<&Inode, Status> {
        let node = self.nodes.get(&ino).ok_or(NOT_FOUND)?;
        if check(who.uid, &who.groups, node, want) {
            Ok(node)
        } else {
            Err(denied())
        }
    }

    /// Room for `uid` to hold `bytes` and `inodes` more (and for the heap to grow), or
    /// `NO_SPACE`.
    fn room(&self, uid: u32, bytes: u64, inodes: u64) -> Result<(), Status> {
        let u = self.usage(uid);
        if u.bytes.saturating_add(bytes) > self.limits.user_bytes
            || u.inodes.saturating_add(inodes) > self.limits.user_inodes
            || self.total.bytes.saturating_add(bytes) > self.limits.total_bytes
        {
            return Err(NO_SPACE);
        }
        heap_room()
    }

    /// Counts `pages`, `inodes` and `bytes` more (`add`) or fewer for `uid` and in all.
    fn charge(&mut self, uid: u32, pages: u64, inodes: u64, bytes: u64, add: bool) {
        // What is given back was counted when it was taken: no underflow (the tests recount).
        let total = &mut self.total;
        let u = self.usage.entry(uid).or_default();
        for c in [u, total] {
            if add {
                c.pages += pages;
                c.inodes += inodes;
                c.bytes += bytes;
            } else {
                c.pages = c.pages.saturating_sub(pages);
                c.inodes = c.inodes.saturating_sub(inodes);
                c.bytes = c.bytes.saturating_sub(bytes);
            }
        }
    }

    /// Room for one more node of `uid`'s named `name`, or `NO_SPACE`.
    fn room_for_node(&self, uid: u32, name: &str) -> Result<(), Status> {
        self.room(uid, node_cost(name), 1)
    }

    /// Adds a node (counted for `uid`) named `name` in the directory `parent` (itself, for a
    /// root). The caller checked the name is free and there is room.
    fn add(&mut self, parent: Option<(Ino, &str)>, inode: Inode) -> Ino {
        let name = parent.map_or("", |(_, name)| name);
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
        self.charge(uid, 0, 1, node_cost(name), true);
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
        self.room_for_node(uid, "")?;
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
        self.room_for_node(uid, name)?;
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
    /// `sumi_proto::dir`'s flags): what it reached and what the connection may do. A file that
    /// `CREATE` makes gets `mode` (its [`dir::CREATE_MODE_BITS`] only); without `CREATE` the
    /// mode is not read.
    pub fn open(
        &mut self,
        from: Ino,
        path: &str,
        flags: u32,
        mode: u16,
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
                    self.room_for_node(who.uid, name)?;
                    let node =
                        Fs::new_node(who.uid, who.gid(), mode & dir::CREATE_MODE_BITS, now, body);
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
        self.room_for_node(who.uid, name)?;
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
        self.free(ino, name);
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

    /// Drops the node `ino` (an empty directory or a file, no longer named; it was `name`) and
    /// gives its pages, its node and its name back to its owner.
    fn free(&mut self, ino: Ino, name: &str) {
        let Some(node) = self.nodes.remove(&ino) else {
            return;
        };
        let pages = match &node.body {
            Body::File { pages, .. } => pages.len() as u64,
            Body::Dir(_) => 0,
        };
        self.charge(
            node.uid,
            pages,
            1,
            node_cost(name) + pages * PAGE_COST,
            false,
        );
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
        }
        // The node's name is its owner's: a longer one needs room (checked before anything
        // changes, the replaced node not yet given back), a shorter one gives some back.
        let owner = self.nodes.get(&ino).map_or(who.uid, |n| n.uid);
        let longer = dst_name.len().saturating_sub(src_name.len()) as u64;
        let shorter = src_name.len().saturating_sub(dst_name.len()) as u64;
        self.room(owner, longer, 0)?;
        if let Some(old) = old {
            self.detach(dst_dir, dst_name, now);
            self.free(old, dst_name);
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
        self.charge(owner, 0, 0, longer, true);
        self.charge(owner, 0, 0, shorter, false);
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

    /// Sets the time of the last change of `ino` (`SET_TIMES`, phase 7.6), by Linux's rule: a
    /// given time (`when` is `Some`) only by the node's owner; "now" (`None`, the server's
    /// own `now`) by its owner or on a connection opened for writing (`opened_for_write`: the
    /// open's permission check gave it). Anything else is `ACCESS_DENIED`. No uid is special
    /// (invariant F1): root is no owner.
    pub fn set_mtime(
        &mut self,
        ino: Ino,
        who: &Who,
        when: Option<u64>,
        opened_for_write: bool,
        now: u64,
    ) -> Result<(), Status> {
        let node = self.nodes.get_mut(&ino).ok_or(NOT_FOUND)?;
        let owner = node.uid == who.uid;
        let allowed = match when {
            Some(_) => owner,
            None => owner || opened_for_write,
        };
        if !allowed {
            return Err(denied());
        }
        node.mtime_ns = when.unwrap_or(now);
        Ok(())
    }

    /// Whether `who` may have a snapshot of the file `ino` made (phase 7.8, ruling 78-D4): the
    /// file's size if `who` has execute permission on it by [`check`]'s one rule (the owner's
    /// bits for its owner, else the group's for a member, else the others'), else
    /// `ACCESS_DENIED`. No uid is special (N10): root without the bit has none. A directory is
    /// `Invalid` (its `x` is search), a node that is gone `NOT_FOUND`.
    pub fn snapshot_allowed(&self, ino: Ino, who: &Who) -> Result<u64, Status> {
        let node = self.nodes.get(&ino).ok_or(NOT_FOUND)?;
        let Body::File { size, .. } = &node.body else {
            return Err(invalid());
        };
        if !check(who.uid, &who.groups, node, want::EXECUTE) {
            return Err(denied());
        }
        Ok(*size)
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
            file_id: ino,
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
        self.room(owner, more * PAGE_COST, 0)?;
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
        // The index's nodes, from a block given back after the pages took theirs.
        heap_room()?;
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
        self.charge(owner, more, 0, more * PAGE_COST, true);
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
        // Page by page from the end: a removal never allocates (a `split_off` would make a
        // new tree), so a shrink works with a heap that cannot grow (task 3 re-review N2).
        let mut gone = 0;
        while pages.last_key_value().is_some_and(|(&at, _)| at >= keep) {
            pages.pop_last();
            gone += 1;
        }
        let within = (new % PAGE as u64) as usize;
        if within != 0
            && let Some(page) = pages.get_mut(&(new / PAGE as u64))
        {
            page[within..].fill(0);
        }
        *size = new;
        *mtime_ns = now;
        let owner = *uid;
        self.charge(owner, gone, 0, gone * PAGE_COST, false);
        Ok(())
    }

    /// A page of the directory `ino`'s entries from `cursor` (entries already listed), as
    /// many as fit in `max_bytes` (each counting its name and [`dir::ENTRY_OVERHEAD`]), and
    /// the cursor to continue from (0: that was the end). `who` needs read on it.
    pub fn read_dir(
        &self,
        ino: Ino,
        who: &Who,
        cursor: u64,
        max_bytes: usize,
    ) -> Result<(Vec<(String, u32)>, u64), Status> {
        let node = self.nodes.get(&ino).ok_or(NOT_FOUND)?;
        let Body::Dir(entries) = &node.body else {
            return Err(NOT_DIR);
        };
        if !check(who.uid, &who.groups, node, want::READ) {
            return Err(denied());
        }
        let mut out = Vec::new();
        let mut bytes = 0;
        // A cursor past `usize` is past the end.
        let start = usize::try_from(cursor).unwrap_or(usize::MAX);
        for (name, child) in entries.iter().skip(start) {
            let size = dir::ENTRY_OVERHEAD + name.len();
            if bytes + size > max_bytes {
                break;
            }
            bytes += size;
            let k = self.nodes.get(child).map_or(kind::FILE, Inode::kind);
            out.push((name.clone(), k));
        }
        let listed = start.saturating_add(out.len());
        let next = if listed >= entries.len() {
            0
        } else {
            listed as u64
        };
        Ok((out, next))
    }

    /// Whether `uid` owns any node (phase 7.6, ruling 76-C8 I6): what F2 counts for it,
    /// exactly (the tests recount it node by node).
    pub fn owns_any(&self, uid: u32) -> bool {
        self.usage(uid).inodes > 0
    }

    /// The entry `name` of the directory `dir`, without asking whether anyone may.
    fn entry(&self, dir: Ino, name: &str) -> Result<Option<Ino>, Status> {
        match self.nodes.get(&dir).map(|n| &n.body) {
            Some(Body::Dir(entries)) => Ok(entries.get(name).copied()),
            Some(Body::File { .. }) => Err(NOT_DIR),
            None => Err(NOT_FOUND),
        }
    }

    /// Makes `name`'s home in `home` (the root `/home`) for `uid` and `gid` (phase 7.6 spec
    /// §5.2, `MAKE_HOME`; at start, every account's): the directory, mode [`HOME_MODE`], and
    /// the skeleton's files `skel` (`(path below the home, bytes)`), in directories of mode
    /// [`SKEL_DIR_MODE`], every node the new owner's, so its quarter pays for them (F2).
    ///
    /// `EXISTS` if the name is taken, and also, unless `again`, if `uid` owns any node already
    /// ([`Fs::owns_any`]; ruling 76-C8 I6: files left by an earlier holder of the uid are never
    /// handed to a new user; `again` is for `privd`'s rollback, and for `ramfsd`'s own start,
    /// where root owns the roots). A home that cannot be finished (`NO_SPACE`) is taken away
    /// again: all or nothing.
    #[allow(clippy::too_many_arguments)]
    pub fn make_home(
        &mut self,
        home: Ino,
        name: &str,
        uid: u32,
        gid: u32,
        skel: &[(&str, &[u8])],
        again: bool,
        now: u64,
    ) -> Result<Ino, Status> {
        path::check_name(name).map_err(|_| BAD_PATH)?;
        if self.entry(home, name)?.is_some() || (!again && self.owns_any(uid)) {
            return Err(EXISTS);
        }
        let dir = self.make_dir_as(home, name, uid, gid, HOME_MODE, now)?;
        if let Err(s) = self.fill_home(dir, uid, gid, skel, now) {
            let _ = self.remove_tree(dir);
            return Err(s);
        }
        Ok(dir)
    }

    /// The skeleton's files in the new home `dir` ([`Fs::make_home`]).
    fn fill_home(
        &mut self,
        dir: Ino,
        uid: u32,
        gid: u32,
        skel: &[(&str, &[u8])],
        now: u64,
    ) -> Result<(), Status> {
        for &(rel, bytes) in skel {
            let mut at = dir;
            let mut parts = rel.split('/').peekable();
            while let Some(part) = parts.next() {
                if parts.peek().is_some() {
                    at = match self.entry(at, part)? {
                        Some(ino) => ino,
                        None => self.make_dir_as(at, part, uid, gid, SKEL_DIR_MODE, now)?,
                    };
                } else {
                    let file = self.make_file_as(at, part, uid, gid, CREATE_MODE, now)?;
                    self.write(file, 0, bytes, now)?;
                }
            }
        }
        Ok(())
    }

    /// Removes `name`'s home from `home` (the root `/home`) in one step (phase 7.6 spec §5.2,
    /// `REMOVE_HOME`; rulings 76-C2, 76-C8 I5), its nodes' charges given back: `NOT_FOUND` if
    /// there is no such entry, `ACCESS_DENIED` if its owner is not `uid`, `NOT_DIR` for a file;
    /// without `recursive`, `NOT_EMPTY` unless it holds only the skeleton
    /// ([`Fs::is_skeleton_only`]). A refusal changes nothing.
    pub fn remove_home(
        &mut self,
        home: Ino,
        name: &str,
        uid: u32,
        recursive: bool,
        skel: &[(&str, &[u8])],
        now: u64,
    ) -> Result<(), Status> {
        path::check_name(name).map_err(|_| BAD_PATH)?;
        let ino = self.entry(home, name)?.ok_or(NOT_FOUND)?;
        let node = self.nodes.get(&ino).ok_or(NOT_FOUND)?;
        if node.uid != uid {
            return Err(denied());
        }
        if !node.is_dir() {
            return Err(NOT_DIR);
        }
        if !recursive && !self.is_skeleton_only(ino, skel) {
            return Err(NOT_EMPTY);
        }
        self.remove_tree(ino)?;
        if let Some(h) = self.nodes.get_mut(&home) {
            h.mtime_ns = now;
        }
        Ok(())
    }

    /// Whether the directory `ino` holds only the skeleton `skel` (`(path below it, bytes)`):
    /// every directory in it is one of the skeleton's paths' directories, every file one of
    /// its files, byte for byte (phase 7.6 spec §5.2, ruling 76-C8 I5: what a user who never
    /// changed anything has, so a plain `userdel` removes it). Some of the skeleton may be
    /// gone. A file is `false`. The walk uses a stack of its own, never recursion, and goes
    /// only into the skeleton's directories, so its depth is the skeleton's.
    pub fn is_skeleton_only(&self, ino: Ino, skel: &[(&str, &[u8])]) -> bool {
        let is_dir_of_skel = |rel: &str| {
            skel.iter().any(|(path, _)| {
                path.strip_prefix(rel)
                    .is_some_and(|rest| rest.starts_with('/'))
            })
        };
        let mut stack: Vec<(Ino, String)> = Vec::new();
        stack.push((ino, String::new()));
        while let Some((dir, rel)) = stack.pop() {
            let Some(Body::Dir(entries)) = self.nodes.get(&dir).map(|n| &n.body) else {
                return false;
            };
            for (name, &child) in entries {
                let path = if rel.is_empty() {
                    name.clone()
                } else {
                    alloc::format!("{rel}/{name}")
                };
                match self.nodes.get(&child).map(|n| &n.body) {
                    Some(Body::Dir(_)) if is_dir_of_skel(&path) => stack.push((child, path)),
                    Some(Body::File { .. }) => {
                        let same = skel
                            .iter()
                            .find(|(p, _)| *p == path)
                            .is_some_and(|(_, bytes)| self.file_is(child, bytes));
                        if !same {
                            return false;
                        }
                    }
                    _ => return false,
                }
            }
        }
        true
    }

    /// Whether the file `ino` holds exactly `bytes`.
    fn file_is(&self, ino: Ino, bytes: &[u8]) -> bool {
        if self.stat(ino).map(|s| s.size) != Ok(bytes.len() as u64) {
            return false;
        }
        let mut page = [0u8; PAGE];
        bytes.chunks(PAGE).enumerate().all(|(i, want)| {
            let at = (i * PAGE) as u64;
            self.read(ino, at, &mut page[..want.len()]) == Ok(want.len())
                && &page[..want.len()] == want
        })
    }

    /// Removes the node `ino` and everything below it, each node's pages, node and name given
    /// back to its owner (phase 7.6 spec §5.2, ruling 76-C8 I5): with a stack of its own, never
    /// recursion, so a deep tree cannot fault the service. Its directory's time is left as it
    /// was. `NOT_FOUND` if it is gone; a root is `Invalid`.
    pub fn remove_tree(&mut self, ino: Ino) -> Result<(), Status> {
        let parent = self.nodes.get(&ino).ok_or(NOT_FOUND)?.parent;
        if parent == ino {
            return Err(invalid());
        }
        let name = match self.nodes.get_mut(&parent).map(|n| &mut n.body) {
            Some(Body::Dir(entries)) => {
                let name = entries
                    .iter()
                    .find(|&(_, &child)| child == ino)
                    .map(|(name, _)| name.clone());
                if let Some(name) = &name {
                    entries.remove(name);
                }
                name.unwrap_or_default()
            }
            _ => String::new(),
        };
        let mut stack: Vec<(Ino, String)> = Vec::new();
        stack.push((ino, name));
        while let Some((at, name)) = stack.pop() {
            if let Some(Inode {
                body: Body::Dir(entries),
                ..
            }) = self.nodes.get_mut(&at)
            {
                let below = core::mem::take(entries);
                stack.extend(below.into_iter().map(|(name, child)| (child, name)));
            }
            self.free(at, &name);
        }
        Ok(())
    }
}
