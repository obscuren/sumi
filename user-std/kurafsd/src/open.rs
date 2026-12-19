//! The open path of the wire, host-compiled (phase 10 stage 3, item 7): what each connection
//! reaches and as whom ([`Conn`]), and how an open makes one ([`open`]). `conn.rs`, which
//! compiles only for Sumi, calls [`open`] from its `Handler::open`; on the host a test
//! measures the heap one open connection costs `kurafsd` (`connection_cost_is_measured`).
//!
//! **The open allowance** (item 7): `kurafsd` serves [`OPENS_PER_APP`] connections per client
//! app (`ramfsd` keeps `CONNECTIONS_PER_APP`, 64). One connection costs at most
//! [`CONN_COST_MAX`] bytes of heap: its [`Conn`], the server's entry for it, its admission
//! count and the `ALERT` wait it may park (`alert.rs`: one per connection), measured by the
//! test. So 64 apps at the full allowance stay within a quarter of
//! `kurafsd`'s frames cap (`frames:32768` in its configuration; checked below at compile
//! time). The kernel memory of each connection's channel is its creator's, not `kurafsd`'s.

use std::collections::BTreeMap;

use sumi_abi::Stamp;
use sumi_kurafs::Disk;
use sumi_kurafs_serve::{Fs, Node, status};
use sumi_proto::dir::{self, CREATE, NODE, TRUNCATE};
use sumi_proto::{IO, NOT_DIR, NOT_FOUND, Status, kind};
use sumi_ramfs::{Who, heap_room};

mod integrity;

// A confirmed operation also has a separately bounded set of sessions.
// An idle connection never retains a manifest or a caller's conflict list.
#[cfg(any(test, target_os = "sumi"))]
impl Conn {
    pub(crate) fn expire_recovery(&mut self, mono: u64) {
        if self
            .recovery
            .as_ref()
            .is_some_and(|s| mono.saturating_sub(s.touched) >= 300_000_000_000)
        {
            self.recovery = None;
        }
        if self.recovery.is_none()
            || self
                .pending
                .as_ref()
                .is_some_and(|(_, t)| mono.saturating_sub(*t) >= 120_000_000_000)
        {
            self.pending = None;
        }
        if self
            .link
            .is_some_and(|(_, t)| mono.saturating_sub(t) >= 120_000_000_000)
        {
            self.link = None;
        }
    }
}
/// The connections one client app may hold on `kurafsd` (item 7; the owner's floor).
pub const OPENS_PER_APP: usize = 256;
/// The most heap one open connection may cost `kurafsd`, in bytes (the measurement's bound).
pub const CONN_COST_MAX: usize = 2048;

// 64 apps at the full allowance stay within a quarter of `kurafsd`'s frames cap (32768
// frames of 4096 bytes).
const _: () = assert!(OPENS_PER_APP * CONN_COST_MAX * 64 <= 32768 * 4096 / 4);

/// The node the homes connection is opened on (`admin:/admin/homes`).
const ADMIN_NODE: &str = "admin";
/// The node the storage connections are opened on (`storage:/admin/kurafs-storage`, Task 11).
pub(crate) const STORAGE_NODE: &str = "storage";
/// The node `sys`: the root of the system this process serves (`/sys`), the sealed volume the
/// installation record selects (KuraFS 6L-2b, `system.rs`; `Fs::system_root`), never the
/// volume named `sys` by its name.
const SYS_NODE: &str = "sys";
/// The node `bin`: the directory `bin` of the served system (`/bin`, a view of `/sys/bin`).
const BIN_NODE: &str = "bin";
/// The nodes of the tree its supervisor publishes: the served sealed system and its directory
/// `bin` (phase 10 stage 4, Task 7; 6L-2b), `/home` and the volumes `usr`, `applications`
/// (Task 5), `etc` and `var`; each volume at its root.
pub(crate) const TREE_NODES: [&str; 7] =
    ["sys", BIN_NODE, "usr", "applications", "home", "etc", "var"];

/// Where a connection is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum At {
    ControlNode,
    Audit(u64, u64),
    Control,
    Approved,
    Spent,
    /// A node connection of the tree (`sys`, `bin`, `usr`, `applications`, `home`, `etc`,
    /// `var`): only opens, below this node.
    TreeNode(Node),
    /// The `admin` node: only opens of `""`, which are homes connections.
    AdminNode,
    /// A homes connection (phase 7.6): `MAKE_HOME` and `REMOVE_HOME`, no tree behind it.
    Homes,
    /// The `storage` node (Task 11): only opens of `""`, which are storage connections.
    StorageNode,
    /// A storage connection (Task 11): `OPEN_STORAGE` only, no tree behind it. Only `init`'s
    /// view keeps the node (`sumi-config`), and holding it is the authority (N10).
    Storage,
    /// A directory or file of the tree.
    Tree(Node),
}

/// What a connection reaches, and as whom.
pub struct Conn {
    pub at: At,
    /// Descended from the storage capability provisioned for accountd.
    pub permit: Option<Box<sumi_kurafs_serve::Approval>>,
    pub account: bool,
    /// Only the namespace opener can start personal recovery or read integrity evidence.
    pub opener: Option<(u64, u64)>,
    /// The opener's path relative to the volume root (`integrity::hint`): a hint for restore
    /// candidates, never a source of authority or a way to select the file asked about.
    hint: Option<Box<str>>,
    #[cfg(any(test, target_os = "sumi"))]
    pub link: Option<([u8; 16], u64)>,
    #[cfg(any(test, target_os = "sumi"))]
    pub pending: Option<(Box<sumi_kurafs_serve::RestorePlan>, u64)>,
    pub recovery: Option<sumi_kurafs_serve::HistoryPin>,
    pub _pin: Option<sumi_kurafs::SnapshotReader>,
    pub access: dir::Access,
    pub who: Who,
    /// `kind::DIR`, `kind::FILE` or `kind::SERVICE`.
    pub kind: u32,
    /// The opener may read the file, or write it (`Opened`): the tree does not check these
    /// again on each request, so the wire does.
    pub read: bool,
    pub write: bool,
}

impl Conn {
    /// A connection that reaches no file: a node or a homes connection.
    fn bare(at: At, kind: u32) -> Conn {
        Conn {
            at,
            permit: None,
            opener: None,
            hint: None,
            #[cfg(any(test, target_os = "sumi"))]
            link: None,
            #[cfg(any(test, target_os = "sumi"))]
            pending: None,
            recovery: None,
            account: false,
            _pin: None,
            access: dir::Access::Normal,
            who: Who::nobody(),
            kind,
            read: false,
            write: false,
        }
    }
}

#[cfg(test)]
impl Conn {
    /// A connection at `at` as `who` with normal access, for other modules' tests.
    pub(crate) fn for_test(at: At, kind: u32, who: Who) -> Conn {
        Conn {
            who,
            ..Conn::bare(at, kind)
        }
    }
}

/// What `kurafsd` serves a storage end as once its server adopted it (`Server::adopt_node`,
/// Task 11): a tree node connection on the volume's root `node`, as the published `home`,
/// `etc` and `var` are, so the opens on it act as the stamp `nsd` forwarded with each.
pub fn storage_node(node: Node) -> Conn {
    Conn::bare(At::TreeNode(node), kind::DIR)
}

/// An open the server admitted (`sumi_rt::serve::OpenRequest`'s fields; that type compiles
/// only for Sumi).
pub struct OpenArgs<'a> {
    /// The connection it arrived on, or `None` for `outgoing`.
    pub from: Option<u64>,
    /// The key the new connection gets if it is accepted.
    pub conn: u64,
    pub path: &'a str,
    pub flags: u32,
    pub mode: u16,
    /// The client the namespace service forwarded it for (trusted).
    pub on_behalf_of: Option<&'a Stamp>,
}

/// The node a tree node connection's name reaches (`NOT_FOUND` for any other name). `sys` and
/// `bin` follow the served system (6L-2b): `NOT_FOUND` when this process serves none (a pool
/// with no default, a pointer to nothing usable), so their publish is refused and the mounts
/// are dead.
fn tree_node<D: Disk>(fs: &mut Fs<D>, name: &str) -> Result<Node, Status> {
    match name {
        "home" => Ok(Node::Homes),
        SYS_NODE => fs.system_root(),
        BIN_NODE => sys_bin(fs),
        _ if TREE_NODES.contains(&name) => fs.volume_root(name),
        _ => Err(NOT_FOUND),
    }
}

/// The directory `bin` of the served system: one object under both names, so `/bin/x` and
/// `/sys/bin/x` are one file (P8). Looked up once, at the publish open, as the supervisor's
/// own (no rule: the volume is sealed, so the object never changes while `kurafsd` runs).
/// `NOT_FOUND` without one (no system served, or one that is empty): the open is refused and
/// `kurafsd` serves on (P3); `NOT_DIR` if `bin` is not a directory.
fn sys_bin<D: Disk>(fs: &mut Fs<D>) -> Result<Node, Status> {
    let Node::In { vol, obj } = fs.system_root()? else {
        return Err(NOT_FOUND);
    };
    let bin = fs
        .pool_mut()
        .lookup(vol, obj, BIN_NODE.as_bytes())
        .map_err(status)?
        .ok_or(NOT_FOUND)?;
    let node = Node::In { vol, obj: bin };
    if fs.stat(node)?.kind != kind::DIR {
        return Err(NOT_DIR);
    }
    Ok(node)
}

/// The open of the no-pool state (R96; see the crate docs): the supervisor's publish opens
/// (`NODE` on `outgoing`, on its own behalf, of a node `kurafsd` publishes) are accepted as
/// with a pool, so its start succeeds and the mounts stay bound; every other open on a node is
/// `IO`, at once. The server keeps the connections; nothing of them is kept here.
pub fn no_pool_open(open: &OpenArgs<'_>) -> Result<u32, Status> {
    match open.from {
        None if open.flags != NODE || open.on_behalf_of.is_some() => Err(NOT_FOUND),
        None => match open.path {
            "control" | ADMIN_NODE | STORAGE_NODE => Ok(kind::SERVICE),
            name if TREE_NODES.contains(&name) => Ok(kind::DIR),
            _ => Err(NOT_FOUND),
        },
        Some(_) => Err(IO),
    }
}

/// The handler's open (see the crate docs): `Ok(kind)` and the new connection in `conns`
/// under `open.conn`, or why not. `now` gives the time a file it makes or cuts gets.
pub fn open<D: Disk>(
    fs: &mut Fs<D>,
    conns: &mut BTreeMap<u64, Conn>,
    open: &OpenArgs<'_>,
    now: impl FnOnce() -> u64,
) -> Result<u32, Status> {
    let (from, who, access) = match open.from {
        // Only the supervisor's `NODE` opens come on `outgoing`, on their own behalf.
        None => {
            if open.flags != NODE || open.on_behalf_of.is_some() {
                return Err(NOT_FOUND);
            }
            let conn = match open.path {
                "control" => Conn::bare(At::ControlNode, kind::SERVICE),
                ADMIN_NODE => Conn::bare(At::AdminNode, kind::SERVICE),
                STORAGE_NODE => Conn::bare(At::StorageNode, kind::SERVICE),
                name => Conn::bare(At::TreeNode(tree_node(fs, name)?), kind::DIR),
            };
            heap_room()?;
            let kind = conn.kind;
            conns.insert(open.conn, conn);
            return Ok(kind);
        }
        // `NODE` never gets here (`Admission` refuses it on an accepted connection).
        Some(from) => {
            let base = conns.get(&from).ok_or(NOT_FOUND)?;
            match base.at {
                // The homes node and the storage node: only an open of `""` on each, a homes
                // or a storage connection; the write flags a service that writes no file
                // ignores are refused.
                // The private control view has its own root. Never intercept
                // this name on the public /var volume or a user tree.
                At::ControlNode if open.path == "var/state/kurafsd/events" && open.flags == 0 => {
                    heap_room()?;
                    let (first, size) = fs.pool().event_range();
                    conns.insert(open.conn, Conn::bare(At::Audit(first, size), kind::FILE));
                    return Ok(kind::FILE);
                }
                node @ (At::AdminNode | At::StorageNode | At::ControlNode) => {
                    if !open.path.is_empty() {
                        return Err(NOT_FOUND);
                    }
                    if let Some(status) = dir::open_refused(open.flags, 0) {
                        return Err(status);
                    }
                    heap_room()?;
                    let at = if node == At::ControlNode {
                        At::Control
                    } else if node == At::AdminNode {
                        At::Homes
                    } else {
                        At::Storage
                    };
                    conns.insert(open.conn, Conn::bare(at, kind::SERVICE));
                    return Ok(kind::SERVICE);
                }
                At::Audit(..)
                | At::Control
                | At::Approved
                | At::Spent
                | At::Homes
                | At::Storage => {
                    return Err(NOT_FOUND);
                }
                _ if base.kind != kind::DIR => return Err(NOT_DIR),
                At::TreeNode(node) => (
                    node,
                    Who::for_open(&base.who, true, open.on_behalf_of),
                    base.access.child(open.flags)?,
                ),
                At::Tree(node) => (
                    node,
                    Who::for_open(&base.who, false, open.on_behalf_of),
                    base.access.child(open.flags)?,
                ),
            }
        }
    };
    // The connection's entry (here and in the server) comes from a block given back.
    heap_room()?;
    let t = now();
    let (path, flags, mode) = (open.path, open.flags, open.mode);
    // An open that may make or cut a file is a change (items 55 and 58).
    let account = open
        .from
        .and_then(|id| conns.get(&id))
        .is_some_and(|c| c.account)
        && access == dir::Access::Normal;
    if account && let Node::In { vol, .. } = from {
        fs.pool_mut().storage_scope(Some(vol)).map_err(status)?;
    }
    let opened = if flags & (CREATE | TRUNCATE) != 0 {
        fs.with_room(t, |fs| fs.open(from, path, flags, mode, &who, t))
    } else {
        fs.open(from, path, flags, mode, &who, t)
    };
    fs.pool_mut().storage_scope(None).map_err(status)?;
    let opened = opened?;
    let hint = integrity::hint(open, from, &opened, access, account);
    conns.insert(
        open.conn,
        Conn {
            at: At::Tree(opened.node),
            permit: None,
            opener: open.on_behalf_of.map(|s| (s.pid, s.app)),
            hint,
            #[cfg(any(test, target_os = "sumi"))]
            link: None,
            #[cfg(any(test, target_os = "sumi"))]
            pending: None,
            recovery: None,
            _pin: fs.pin(opened.node)?,
            account,
            access,
            who,
            kind: opened.kind,
            read: opened.read,
            write: opened.write,
        },
    );
    Ok(opened.kind)
}

#[cfg(test)]
mod tests {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;
    use std::collections::BTreeMap;

    use sumi_abi::{Error, Handle, MAX_GROUPS, Stamp};
    use sumi_kurafs::sim::SimDisk;
    use sumi_kurafs::{FormatOptions, ObjKind, Owner, Pool, ROOT_OBJ, VolumeKind};
    use sumi_kurafs_serve::health::{Alerts, Audience, Instances, Waited};
    use sumi_kurafs_serve::{Fs, Node};
    use sumi_ns::admission::Admission;
    use sumi_proto::dir::{self, CREATE, NODE, WRITE};
    use sumi_proto::{from_error, kind};
    use sumi_ramfs::Who;

    use super::*;

    /// A global allocator that counts, on the threads that ask it to, the bytes held: what is
    /// allocated less what is freed (other tests run on other threads at the same time).
    struct Counting;

    thread_local! {
        static COUNTING: Cell<bool> = const { Cell::new(false) };
        static HELD: Cell<isize> = const { Cell::new(0) };
    }

    fn count(delta: isize) {
        let _ = COUNTING.try_with(|on| {
            if on.get() {
                let _ = HELD.try_with(|held| held.set(held.get() + delta));
            }
        });
    }

    // SAFETY: every call is passed to `System` unchanged; counting allocates nothing.
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            // SAFETY: the caller's contract, passed on.
            let p = unsafe { System.alloc(layout) };
            if !p.is_null() {
                count(layout.size() as isize);
            }
            p
        }

        unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
            // SAFETY: the caller's contract, passed on.
            unsafe { System.dealloc(p, layout) };
            count(-(layout.size() as isize));
        }

        unsafe fn realloc(&self, p: *mut u8, layout: Layout, size: usize) -> *mut u8 {
            // SAFETY: the caller's contract, passed on.
            let q = unsafe { System.realloc(p, layout, size) };
            if !q.is_null() {
                count(size as isize - layout.size() as isize);
            }
            q
        }
    }

    #[global_allocator]
    static ALLOCATOR: Counting = Counting;

    /// What `sumi_rt::serve::Server` keeps for each connection it serves (its private `Conn`
    /// in `user/sumi-rt/src/serve.rs`: the server end and the app it counts for), in a
    /// `BTreeMap` by key as there. The server compiles only for Sumi, so this stands in for it.
    #[allow(dead_code)]
    struct ServerEntry {
        end: Handle,
        app: u64,
    }

    pub(super) const NOW: u64 = 1_700_000_000_000_000_000;
    /// The supervisor's app, `nsd`'s and the client's.
    const SUPERVISOR: u64 = 3;
    const NSD: u64 = 4;
    pub(super) const CLIENT: u64 = 33;

    pub(super) fn stamp(app: u64, uid: u32, ngroups: u32) -> Stamp {
        Stamp {
            pid: app,
            app,
            uid,
            gid: uid,
            ngroups,
            groups: [7; MAX_GROUPS],
        }
    }

    fn open_msg(flags: u32, path: &str, on_behalf_of: Option<Stamp>) -> Vec<u8> {
        let open = dir::Open {
            flags,
            mode: 0,
            path,
            on_behalf_of,
        };
        let mut bytes = vec![0u8; open.encoded_len()];
        let n = open.encode(&mut bytes).unwrap();
        bytes.truncate(n);
        bytes
    }

    /// A fresh pool with root's home, `home/root` (root's, 0700), holding the file `note`.
    pub(super) fn fs() -> Fs<SimDisk> {
        let opts = FormatOptions {
            pool_uuid: [1; 16],
            device_uuid: [2; 16],
            install_uuid: [0x49; 16],
            now_ns: NOW,
        };
        let mut pool = Pool::format(SimDisk::new(64 << 20), &opts).unwrap();
        let owner = Owner {
            uid: 0,
            gid: 0,
            mode: 0o700,
        };
        pool.create_volume("home/root", [3; 16], VolumeKind::File, owner, NOW)
            .unwrap();
        pool.commit(NOW).unwrap();
        let mut fs = Fs::new(pool, [1; 16], || Ok([4; 16]));
        let root = Who::new(0, 0, &[]);
        fs.open(Node::Homes, "root/note", WRITE | CREATE, 0o644, &root, NOW)
            .unwrap();
        fs.pool_mut().commit(NOW).unwrap();
        fs
    }

    #[test]
    fn clone_needs_both_connections_and_rechecks_authority() {
        use crate::cloning::{Copies, Request};
        use sumi_proto::{BAD_MESSAGE, UNSUPPORTED, dir::cloning::*, header::set_txid};
        let mut fs = fs();
        let sender = stamp(CLIENT, 0, 0);
        let root = Who::from_stamp(&sender);
        let dir = fs.volume_root("home/root").unwrap();
        let src = fs.lookup(dir, "note", &root).unwrap();
        for i in 0..21 {
            fs.write(src, 8192 * i, &[7; 4096], NOW).unwrap();
        }
        fs.commit(NOW).unwrap();
        let conn = |at, kind| Conn {
            at: At::Tree(at),
            permit: None,
            opener: None,
            hint: None,
            #[cfg(any(test, target_os = "sumi"))]
            link: None,
            #[cfg(any(test, target_os = "sumi"))]
            pending: None,
            recovery: None,
            account: false,
            _pin: None,
            access: Default::default(),
            who: root.clone(),
            kind,
            read: kind == kind::FILE,
            write: false,
        };
        let mut conns = BTreeMap::from([(1, conn(src, kind::FILE)), (2, conn(dir, kind::DIR))]);
        let mut copies = Copies::default();
        let to = CloneTo {
            token: 42,
            mode: 0o640,
            name: "dup",
        };
        let packet = |file: bool, name: &str| {
            let mut b = vec![0; 128];
            let n = if file {
                Source { token: 42 }.encode(&mut b)
            } else {
                CloneTo { name, ..to }.encode(&mut b)
            }
            .unwrap();
            b.truncate(n);
            set_txid(&mut b, 7).unwrap();
            b
        };
        let request = packet(true, "");
        let dest = packet(false, to.name);
        let denied = Err(from_error(sumi_abi::Error::AccessDenied));
        macro_rules! send {
            ($id:expr,$msg:expr,$stamp:expr,$handles:expr,$enabled:expr) => {{
                let r = Request {
                    conn: $id,
                    current: &conns[&$id],
                    others: &conns,
                    sender: &$stamp,
                    monotonic: NOW,
                    bytes: $msg,
                    handles: $handles,
                };
                copies.request(&mut fs, r, NOW, $enabled)
            }};
            ($id:expr,$msg:expr) => {
                send!($id, $msg, sender, 0, true)
            };
        }
        assert_eq!(send!(1, &request, sender, 0, false), Err(UNSUPPORTED));
        assert_eq!(send!(1, &request, sender, 1, true), Err(BAD_MESSAGE));
        assert_eq!(send!(2, &dest), denied);
        conns.get_mut(&1).unwrap().read = false;
        assert_eq!(send!(1, &request), denied);
        conns.get_mut(&1).unwrap().read = true;
        send!(1, &request).unwrap();
        assert_eq!(send!(2, &dest, stamp(CLIENT + 1, 0, 0), 0, true), denied);
        assert_eq!(send!(2, &dest, stamp(CLIENT, 1, 0), 0, true), denied);
        assert_eq!(send!(2, &dest), Err(MORE));
        assert_eq!(send!(2, &packet(false, "other")), denied);
        assert_eq!(fs.lookup(dir, to.name, &root), Err(sumi_proto::NOT_FOUND));
        copies.closed(1);
        assert!(fs.next_commit_at().is_some());
        assert_eq!(send!(2, &dest), denied);
        fs.commit(NOW).unwrap();
        send!(1, &request).unwrap();
        assert_eq!(send!(2, &dest), Err(MORE));
        let expiry = copies.deadline().unwrap();
        copies.expire(expiry - 1);
        assert_eq!(copies.deadline(), Some(expiry));
        copies.expire(expiry);
        assert_eq!(copies.deadline(), None);
        assert!(fs.next_commit_at().is_some());
        assert_eq!(send!(2, &dest), denied);
        fs.commit(NOW).unwrap();
        send!(1, &request).unwrap();
        assert_eq!(send!(2, &dest), Err(MORE));
        conns.get_mut(&1).unwrap().access = dir::Access::ReadOnly;
        assert_eq!(send!(2, &dest), denied);
        conns.get_mut(&1).unwrap().access = dir::Access::Normal;
        fs.commit(NOW).unwrap();
        send!(1, &request).unwrap();
        fs.set_mode(dir, "note", 0o200, &root, NOW).unwrap();
        assert_eq!(send!(2, &dest), denied);
        fs.set_mode(dir, "note", 0o600, &root, NOW).unwrap();
        send!(1, &request).unwrap();
        assert_eq!(send!(2, &dest), Err(MORE));
        fs.set_mode(Node::Homes, "root", 0o500, &root, NOW).unwrap();
        assert_eq!(send!(2, &dest), denied);
        fs.set_mode(Node::Homes, "root", 0o700, &root, NOW).unwrap();
        fs.commit(NOW).unwrap();
        send!(1, &request).unwrap();
        assert_eq!(send!(2, &dest), Err(MORE));
        send!(2, &dest).unwrap();
        assert_eq!(send!(2, &dest), denied);
        let target = fs.lookup(dir, to.name, &root).unwrap();
        assert_ne!(target, src);
        assert_eq!(fs.stat(target).unwrap().mode, 0o640);
        assert_eq!(fs.read(target, 8192 * 20, 4).unwrap(), [7; 4]);
    }

    /// An open on `conns`' connection `from` (`None`: `outgoing`).
    pub(super) fn open_on(
        fs: &mut Fs<SimDisk>,
        conns: &mut BTreeMap<u64, Conn>,
        from: Option<u64>,
        conn: u64,
        path: &str,
        flags: u32,
        on_behalf_of: Option<&Stamp>,
    ) -> Result<u32, Status> {
        let args = OpenArgs {
            from,
            conn,
            path,
            flags,
            mode: 0o600,
            on_behalf_of,
        };
        open(fs, conns, &args, || NOW)
    }

    #[test]
    fn events_are_only_in_the_private_view() {
        let mut fs = fs();
        let mut c = BTreeMap::new();
        let uid = stamp(10, 0, 1);
        let path = "var/state/kurafsd/events";
        open_on(&mut fs, &mut c, None, 1, "control", NODE, None).unwrap();
        open_on(&mut fs, &mut c, None, 2, "home", NODE, None).unwrap();
        assert_eq!(
            open_on(&mut fs, &mut c, Some(1), 3, path, 0, Some(&uid)),
            Ok(kind::FILE)
        );
        assert!(matches!(c[&3].at, At::Audit(..)));
        for (from, flags) in [(1, WRITE), (2, 0), (3, 0)] {
            assert!(open_on(&mut fs, &mut c, Some(from), 4, path, flags, Some(&uid)).is_err());
        }
    }

    #[test]
    fn delegated_root_cannot_be_reopened_with_more_rights() {
        let mut fs = fs();
        let mut conns = BTreeMap::new();
        open_on(&mut fs, &mut conns, None, 1, "home", NODE, None).unwrap();
        open_on(
            &mut fs,
            &mut conns,
            Some(1),
            2,
            "root",
            0,
            Some(&stamp(CLIENT, 0, 0)),
        )
        .unwrap();
        conns.get_mut(&2).unwrap().access = dir::Access::ReadOnly;
        open_on(&mut fs, &mut conns, Some(2), 3, "", 0, None).unwrap();
        assert_eq!(conns[&3].access, dir::Access::ReadOnly);
        for flags in [WRITE, CREATE, WRITE | dir::TRUNCATE] {
            assert!(open_on(&mut fs, &mut conns, Some(3), 4, "note", flags, None).is_err());
        }
        open_on(&mut fs, &mut conns, Some(3), 4, "note", 0, None).unwrap();
        assert_eq!(conns[&4].access, dir::Access::ReadOnly);
        assert_eq!(conns[&1].access, dir::Access::Normal);
    }

    /// Task 11: the node `storage` (a `NODE` open on `outgoing`) takes only opens of `""`
    /// without write flags, each a storage connection, on which nothing opens. A storage end
    /// served as [`storage_node`] is a tree node connection on the volume's root: an open on it
    /// acts as the stamp `nsd` forwarded (root may make a file in the root's `0700` volume),
    /// and as `nobody` without one (refused).
    #[test]
    fn idle_recovery_loses_approvals_before_the_pin_and_disconnect_releases_it() {
        use sumi_kurafs_serve::RecoveryScope;
        use sumi_proto::kura::recovery::*;
        let mut fs = fs();
        let v = fs.pool_mut().volume("home/root").unwrap().unwrap();
        let point = fs
            .pool_mut()
            .create_snapshot_set(
                sumi_kurafs::SnapshotRequest {
                    principal: 7,
                    set: [15; 16],
                    members: &[v],
                    label: b"",
                    kind: sumi_kurafs::SnapshotKind::Manual,
                    utc_ns: None,
                    bucket: 0,
                },
                NOW,
                || Ok([16; 16]),
            )
            .unwrap()
            .members[0];
        let anchor = fs.volume_root("home/root").unwrap();
        let mut c = Conn::bare(At::Tree(anchor), kind::DIR);
        let mut q = Browse::history("note");
        q.action = SELECT;
        q.id = point.guid;
        let who = Who::new(0, 0, &[]);
        fs.browse(anchor, &who, &q, &mut c.recovery).unwrap();
        let scope = RecoveryScope {
            pin: c.recovery.as_ref().unwrap(),
            home: false,
            destination: None,
        };
        let plan = fs
            .review_restore(
                &scope,
                &Transaction {
                    action: PLAN,
                    id: point.guid,
                    path: "note".into(),
                    mode: AS_COPY,
                    ..Default::default()
                },
                [10; 16],
                NOW,
            )
            .unwrap();
        c.pending = Some((Box::new(plan), 1));
        c.link = Some(([9; 16], 1));
        c.recovery.as_mut().unwrap().touched = 1;
        c.expire_recovery(120_000_000_000);
        assert!(c.link.is_some() && c.pending.is_some());
        c.expire_recovery(120_000_000_001);
        assert!(c.link.is_none() && c.pending.is_none());
        c.expire_recovery(300_000_000_000);
        assert!(
            fs.pool_mut()
                .remove_snapshot(point, 7, [17; 16], NOW)
                .is_err()
        );
        c.expire_recovery(300_000_000_001);
        assert!(c.recovery.is_none());
        fs.browse(anchor, &who, &q, &mut c.recovery).unwrap();
        drop(c);
        fs.pool_mut()
            .remove_snapshot(point, 7, [17; 16], NOW)
            .unwrap();
    }

    #[test]
    fn history_children_pin_and_control_cannot_be_reopened() {
        let mut fs = fs();
        let mut c = BTreeMap::new();
        let st = stamp(CLIENT, 0, 0);
        let v = fs.pool_mut().volume("home/root").unwrap().unwrap();
        let point = fs
            .pool_mut()
            .create_snapshot_set(
                sumi_kurafs::SnapshotRequest {
                    principal: 7,
                    set: [15; 16],
                    members: &[v],
                    label: b"",
                    kind: sumi_kurafs::SnapshotKind::Manual,
                    utc_ns: None,
                    bucket: 0,
                },
                NOW,
                || Ok([16; 16]),
            )
            .unwrap()
            .members[0];
        open_on(&mut fs, &mut c, None, 1, "home", NODE, None).unwrap();
        open_on(
            &mut fs,
            &mut c,
            Some(1),
            2,
            "root/.versions/id-1",
            0,
            Some(&st),
        )
        .unwrap();
        open_on(&mut fs, &mut c, Some(2), 3, "note", 0, None).unwrap();
        assert_eq!(c[&2].opener, Some((st.pid, st.app)));
        assert!(c[&2].recovery.is_none());
        assert_eq!(c[&3].opener, None);
        c.remove(&2);
        assert!(
            fs.pool_mut()
                .remove_snapshot(point, 7, [17; 16], NOW)
                .is_err()
        );
        c.remove(&3);
        fs.pool_mut()
            .remove_snapshot(point, 7, [17; 16], NOW)
            .unwrap();
        open_on(&mut fs, &mut c, None, 4, "control", NODE, None).unwrap();
        open_on(&mut fs, &mut c, Some(4), 5, "", 0, Some(&st)).unwrap();
        for at in [At::Control, At::Approved, At::Spent] {
            let conn = c.get_mut(&5).unwrap();
            assert!(conn.permit.is_none());
            conn.at = at;
            assert_eq!(
                open_on(&mut fs, &mut c, Some(5), 6, "", 0, None),
                Err(NOT_FOUND)
            );
        }
    }

    #[test]
    fn storage_node_opens() {
        let mut fs = fs();
        let mut conns = BTreeMap::new();
        let root = stamp(CLIENT, 0, 0);
        let got = open_on(&mut fs, &mut conns, None, 1, "storage", NODE, None);
        assert_eq!(got, Ok(kind::SERVICE));
        assert_eq!(conns[&1].at, At::StorageNode);
        let got = open_on(&mut fs, &mut conns, Some(1), 2, "", 0, Some(&root));
        assert_eq!(got, Ok(kind::SERVICE));
        assert_eq!(conns[&2].at, At::Storage);
        for (path, flags) in [("x", 0), ("", WRITE)] {
            let got = open_on(&mut fs, &mut conns, Some(1), 3, path, flags, Some(&root));
            assert!(got.is_err(), "{path:?} {flags:#x}");
        }
        let got = open_on(&mut fs, &mut conns, Some(2), 3, "", 0, Some(&root));
        assert_eq!(got, Err(NOT_FOUND));
        assert!(!conns.contains_key(&3));
        let node = fs.open_storage("svc", NOW).unwrap();
        conns.insert(4, storage_node(node));
        assert_eq!(
            (conns[&4].at, conns[&4].kind),
            (At::TreeNode(node), kind::DIR)
        );
        let got = open_on(
            &mut fs,
            &mut conns,
            Some(4),
            5,
            "x",
            WRITE | CREATE,
            Some(&root),
        );
        assert_eq!(got, Ok(kind::FILE));
        assert_eq!(conns[&5].who.uid, 0);
        let got = open_on(&mut fs, &mut conns, Some(4), 6, "y", WRITE | CREATE, None);
        assert_eq!(got, Err(from_error(Error::AccessDenied)));
        let got = open_on(&mut fs, &mut conns, Some(4), 6, "", 0, Some(&root));
        assert_eq!(got, Ok(kind::DIR));
    }

    /// Task 7 (P3, P8): the nodes `sys` and `bin`. Without a served system both are refused
    /// with `NOT_FOUND`, a volume named `sys` or not (6L-2b); with an empty served system
    /// `sys` opens and `bin` is `NOT_FOUND`, nothing kept; `bin` as a file is `NOT_DIR`. With
    /// `sys/bin/ls`, `bin` is that directory: `ls` opened on it and `bin/ls` opened on `sys`
    /// reach one node, one `file_id`.
    #[test]
    fn sys_and_bin_nodes() {
        let sys_owner = Owner {
            uid: 0,
            gid: 0,
            mode: 0o755,
        };
        let anyone = stamp(CLIENT, 1000, 0);
        // No volume `sys`.
        let mut fs = fs();
        let mut conns = BTreeMap::new();
        for (key, name) in [(1, "sys"), (2, "bin")] {
            let got = open_on(&mut fs, &mut conns, None, key, name, NODE, None);
            assert_eq!(got, Err(NOT_FOUND), "{name}");
        }
        assert!(conns.is_empty());
        // An empty `sys`, sealed.
        let pool = fs.pool_mut();
        let vol = pool
            .create_volume(
                sumi_kurafs_serve::SYS_VOLUME,
                [4; 16],
                VolumeKind::Sealed,
                sys_owner,
                NOW,
            )
            .unwrap();
        pool.commit(NOW).unwrap();
        // Named `sys`, but not served: refused (a pool with no default, 6L-2b).
        for (key, name) in [(1, "sys"), (2, "bin")] {
            let got = open_on(&mut fs, &mut conns, None, key, name, NODE, None);
            assert_eq!(got, Err(NOT_FOUND), "{name}");
        }
        fs.serve_system(vol).unwrap();
        let got = open_on(&mut fs, &mut conns, None, 1, "sys", NODE, None);
        assert_eq!(got, Ok(kind::DIR));
        let got = open_on(&mut fs, &mut conns, None, 2, "bin", NODE, None);
        assert_eq!(got, Err(NOT_FOUND));
        assert!(!conns.contains_key(&2));
        // `bin` a file.
        fs.pool_mut()
            .create(vol, ROOT_OBJ, b"bin", ObjKind::File, sys_owner, NOW)
            .unwrap();
        let got = open_on(&mut fs, &mut conns, None, 2, "bin", NODE, None);
        assert_eq!(got, Err(NOT_DIR));
        assert!(!conns.contains_key(&2));
        // `sys/bin/ls`.
        let pool = fs.pool_mut();
        pool.unlink(vol, ROOT_OBJ, b"bin", NOW).unwrap();
        let bin = pool
            .create(vol, ROOT_OBJ, b"bin", ObjKind::Dir, sys_owner, NOW)
            .unwrap();
        pool.create(vol, bin, b"ls", ObjKind::File, sys_owner, NOW)
            .unwrap();
        pool.commit(NOW).unwrap();
        let got = open_on(&mut fs, &mut conns, None, 2, "bin", NODE, None);
        assert_eq!(got, Ok(kind::DIR));
        assert_eq!(conns[&2].at, At::TreeNode(Node::In { vol, obj: bin }));
        let got = open_on(&mut fs, &mut conns, Some(2), 3, "ls", 0, Some(&anyone));
        assert_eq!(got, Ok(kind::FILE));
        let got = open_on(&mut fs, &mut conns, Some(1), 4, "bin/ls", 0, Some(&anyone));
        assert_eq!(got, Ok(kind::FILE));
        let (At::Tree(a), At::Tree(b)) = (conns[&3].at, conns[&4].at) else {
            panic!("not files of the tree");
        };
        assert_eq!(a, b);
        assert_eq!(fs.stat(a).unwrap().file_id, fs.stat(b).unwrap().file_id);
    }

    /// KuraFS 6L-2b: the nodes `sys` and `bin` follow the system the record selects, here a
    /// staged `system/…` beside a volume named `sys`: `/sys/bin/tool` and `/bin/tool` are the
    /// staged system's, and the volume named `sys` is reached by neither.
    #[test]
    fn sys_and_bin_follow_the_served_system_not_the_name() {
        let sys_owner = Owner {
            uid: 0,
            gid: 0,
            mode: 0o755,
        };
        let anyone = stamp(CLIENT, 1000, 0);
        let mut fs = fs();
        let mut conns = BTreeMap::new();
        let pool = fs.pool_mut();
        let mut made = Vec::new();
        for (name, uuid) in [
            (String::from("sys"), [4; 16]),
            (sumi_kurafs::staged_system_name(&[5; 16]), [5; 16]),
        ] {
            let vol = pool
                .create_volume(&name, uuid, VolumeKind::Sealed, sys_owner, NOW)
                .unwrap();
            let bin = pool
                .create(vol, ROOT_OBJ, b"bin", ObjKind::Dir, sys_owner, NOW)
                .unwrap();
            pool.create(vol, bin, b"tool", ObjKind::File, sys_owner, NOW)
                .unwrap();
            made.push((vol, bin));
        }
        pool.commit(NOW).unwrap();
        let [(_, _), (staged, staged_bin)] = made[..] else {
            panic!("two systems");
        };
        fs.serve_system(staged).unwrap();
        assert_eq!(
            open_on(&mut fs, &mut conns, None, 1, "sys", NODE, None),
            Ok(kind::DIR)
        );
        assert_eq!(
            open_on(&mut fs, &mut conns, None, 2, "bin", NODE, None),
            Ok(kind::DIR)
        );
        assert_eq!(
            conns[&1].at,
            At::TreeNode(Node::In {
                vol: staged,
                obj: ROOT_OBJ
            })
        );
        assert_eq!(
            conns[&2].at,
            At::TreeNode(Node::In {
                vol: staged,
                obj: staged_bin
            })
        );
        let via_sys = open_on(
            &mut fs,
            &mut conns,
            Some(1),
            3,
            "bin/tool",
            0,
            Some(&anyone),
        );
        let via_bin = open_on(&mut fs, &mut conns, Some(2), 4, "tool", 0, Some(&anyone));
        assert_eq!((via_sys, via_bin), (Ok(kind::FILE), Ok(kind::FILE)));
        for key in [3, 4] {
            let At::Tree(Node::In { vol, .. }) = conns[&key].at else {
                panic!("not a file of the tree");
            };
            assert_eq!(vol, staged);
        }
    }

    /// Owner ruling 2026-12-19 (K-L2 ruling 10) through the start's choice: a pool with no
    /// default serves no system even with a sealed `sys` holding `bin/tool`, so the `sys` and
    /// `bin` publish opens are refused. `kurafsd` stops such a pool before its open
    /// (`decide::before_open`, `Stopped(NoDefaultSystem)`), so this is what the choice and the
    /// tree answer should one reach them anyway: never the volume named `sys`.
    #[test]
    fn a_pool_with_no_default_refuses_sys_and_bin_whatever_sys_holds() {
        let sys_owner = Owner {
            uid: 0,
            gid: 0,
            mode: 0o755,
        };
        let mut fs = fs();
        let mut conns = BTreeMap::new();
        let pool = fs.pool_mut();
        let vol = pool
            .create_volume("sys", [4; 16], VolumeKind::Sealed, sys_owner, NOW)
            .unwrap();
        let bin = pool
            .create(vol, ROOT_OBJ, b"bin", ObjKind::Dir, sys_owner, NOW)
            .unwrap();
        pool.create(vol, bin, b"tool", ObjKind::File, sys_owner, NOW)
            .unwrap();
        pool.commit(NOW).unwrap();
        assert_eq!(fs.pool().install_record().unwrap().default_system, None);
        let (record, lines) =
            crate::system::start_system(&mut fs, Some(sumi_proto::storage::latch::Latch::Empty));
        assert_eq!(record, None);
        assert_eq!(fs.served_system(), None);
        assert!(lines[0].contains("must be recreated"), "{lines:?}");
        assert_eq!(
            open_on(&mut fs, &mut conns, None, 1, "sys", NODE, None),
            Err(NOT_FOUND)
        );
        assert_eq!(
            open_on(&mut fs, &mut conns, None, 2, "bin", NODE, None),
            Err(NOT_FOUND)
        );
        assert_eq!(
            open_on(&mut fs, &mut conns, None, 3, "home", NODE, None),
            Ok(kind::DIR)
        );
    }

    /// Item 7: the heap one open connection costs `kurafsd`, measured with a counting
    /// allocator. [`OPENS_PER_APP`] opens of root's `note` as `kurafstest` makes them (`nsd`
    /// forwards each on the `home` node connection, for a client with every group a stamp
    /// carries), each through the admission and the handler's own [`open`], and the server's
    /// entry for it, and an `ALERT` wait parked on each (one per connection, 6I-11b). The
    /// growth over those opens, per open, is at most [`CONN_COST_MAX`]; the next open is
    /// refused by the allowance.
    #[test]
    fn connection_cost_is_measured() {
        let mut fs = fs();
        let mut conns = BTreeMap::new();
        let mut admission = Admission::with_cap(OPENS_PER_APP);
        let mut server = BTreeMap::new();
        // The supervisor's `NODE` open of `home` on `outgoing`, before the count.
        let node = open_msg(NODE, "home", None);
        let supervisor = stamp(SUPERVISOR, 0, 0);
        let (home, home_kind) = admission
            .open(&node, 1, true, true, &supervisor, |a| {
                let args = OpenArgs {
                    from: None,
                    conn: 1,
                    path: a.path,
                    flags: a.flags,
                    mode: a.mode,
                    on_behalf_of: a.on_behalf_of.as_ref(),
                };
                open(&mut fs, &mut conns, &args, || NOW)
            })
            .unwrap();
        assert_eq!(home_kind, kind::DIR);
        server.insert(
            1u64,
            ServerEntry {
                end: Handle(1),
                app: home.app,
            },
        );
        let msg = open_msg(0, "root/note", Some(stamp(CLIENT, 0, MAX_GROUPS as u32)));
        let nsd = stamp(NSD, 0, 0);
        let mut admit = |key: u64, fs: &mut Fs<SimDisk>, conns: &mut BTreeMap<u64, Conn>| {
            admission.open(&msg, 1, false, true, &nsd, |a| {
                let args = OpenArgs {
                    from: Some(1),
                    conn: key,
                    path: a.path,
                    flags: a.flags,
                    mode: a.mode,
                    on_behalf_of: a.on_behalf_of.as_ref(),
                };
                open(fs, conns, &args, || NOW)
            })
        };

        // Each connection's own uid, so the per-uid cap does not refuse the measurement.
        let mut parked = crate::alert::parked();
        let alerts = Alerts::new(Instances::new(1, 2));
        let wait = sumi_proto::kura::Wait {
            instance: 1,
            ..Default::default()
        };
        let header = sumi_proto::header::Header::new(sumi_proto::kura::ALERT);
        COUNTING.with(|on| on.set(true));
        for i in 0..OPENS_PER_APP as u64 {
            let key = 2 + i;
            let (opened, opened_kind) = admit(key, &mut fs, &mut conns).unwrap();
            assert_eq!((opened.app, opened_kind), (CLIENT, kind::FILE));
            server.insert(
                key,
                ServerEntry {
                    end: Handle(key),
                    app: opened.app,
                },
            );
            let waited = parked.wait(&alerts, Audience::Everyone, key, key as u32, wait, header);
            assert_eq!(waited, Waited::Parked);
        }
        COUNTING.with(|on| on.set(false));
        let held = HELD.with(Cell::get);

        let refused = admit(9999, &mut fs, &mut conns).map(|_| ());
        assert_eq!(refused, Err(from_error(Error::NoMemory)));
        assert_eq!(conns.len(), 1 + OPENS_PER_APP);
        assert_eq!(parked.len(), OPENS_PER_APP);
        let c = &conns[&2];
        assert!(matches!(c.at, At::Tree(_)) && c.read && !c.write);
        // The client's identity, every group of its stamp with it.
        assert_eq!(c.who.groups.len(), 1 + MAX_GROUPS);
        assert_eq!(c.kind, kind::FILE);
        assert_eq!(c.hint.as_deref(), Some("note"));
        let per_conn = held / OPENS_PER_APP as isize;
        println!(
            "kurafsd: {held} bytes of heap for {OPENS_PER_APP} open connections: {per_conn} each"
        );
        assert!(held > 0, "nothing was counted");
        // Charge every connection the longest path it could keep for `INTEGRITY`, though
        // this one keeps four bytes.
        let charged = per_conn as usize + sumi_kurafs::integrity::HINT_BYTES;
        assert!(
            charged <= CONN_COST_MAX,
            "{per_conn} bytes per connection and a full path: more than {CONN_COST_MAX}"
        );
    }

    /// R96: with no Kura pool, the supervisor's publish opens (`NODE` on `outgoing`, on its own
    /// behalf) are still accepted, so `kurafsd`'s start succeeds and every mount stays bound;
    /// any other open answers `IO`, at once, so nothing waits on a pool that is not there.
    #[test]
    fn no_pool_opens() {
        let args = |from: Option<u64>, path: &'static str, flags: u32| OpenArgs {
            from,
            conn: 9,
            path,
            flags,
            mode: 0,
            on_behalf_of: None,
        };
        for name in TREE_NODES {
            assert_eq!(
                no_pool_open(&args(None, name, NODE)),
                Ok(kind::DIR),
                "{name}"
            );
        }
        assert_eq!(no_pool_open(&args(None, "admin", NODE)), Ok(kind::SERVICE));
        assert_eq!(
            no_pool_open(&args(None, "storage", NODE)),
            Ok(kind::SERVICE)
        );
        // Not a node it publishes, or not a `NODE` open: refused as with a pool.
        assert_eq!(no_pool_open(&args(None, "boot", NODE)), Err(NOT_FOUND));
        assert_eq!(no_pool_open(&args(None, "sys", 0)), Err(NOT_FOUND));
        let behalf = stamp(CLIENT, 1000, 0);
        let forwarded = OpenArgs {
            on_behalf_of: Some(&behalf),
            ..args(None, "sys", NODE)
        };
        assert_eq!(no_pool_open(&forwarded), Err(NOT_FOUND));
        // Below any node: `IO`, the pool's absence (`init`'s wait for `/sys` ends on it).
        for (path, flags) in [("etc/services.conf", 0), ("", 0), ("x", CREATE | WRITE)] {
            assert_eq!(no_pool_open(&args(Some(5), path, flags)), Err(IO), "{path}");
        }
    }
}
