//! The namespace tree (design spec §11): views, nodes, bind, derive and resolution, with no
//! system calls. `nsd`, the namespace service, keeps one [`Namespace`]; its request handler
//! ([`server`], pre-flight ruling F35) drives it, and `nsd` maps the handler's effects to
//! system calls.
//!
//! - **Nodes** are directories (named children, served by `nsd`) or mounts (an opaque
//!   [`MountId`] that `nsd` maps to a channel, or none: a **dead** mount). A mount belongs to
//!   the connection ([`ConnId`]) that bound it.
//! - **Views** are root directories. The **system view** starts with empty `svc` and `dev`
//!   directories; only it is ever bound into, and only within the binder's scope. Other views
//!   come from [`Namespace::derive`], which links kept nodes **live** (the same node, shared,
//!   so later binds below a kept directory and rebinds of a kept mount show through) and
//!   creates plain directories above them.
//! - **Sub-mounts** (plan 7e Task 4): a kept path inside a mount (`/home/test/src`, inside
//!   `/home`'s) becomes a node of the new view that stands for that one path of the server's:
//!   an open through it goes to the enclosing mount, live as a kept mount is, with the kept
//!   path's components below the mount (`test/src`, its *prefix*) joined in front. Paths
//!   never hold `..` or `.`, so nothing below a sub-mount can name anything beside it.
//! - Nodes are reference-counted by the directories and views that link them; releasing a
//!   view frees what nothing else links and returns the mounts that went with it.
//!
//! Every path is checked with [`sumi_proto::path`] (no `.`, `..`, empty components or
//! trailing `/`; a leading `/` only on a view root), and every input is accepted: a bad path,
//! an unknown view or a stale id is an error or does nothing, never a panic. Loops are bounded
//! by the path's components (at most 512) or by the nodes that exist.
//!
//! [`PerApp`] is the per-client-app connection counter both `nsd` and `sumi-rt`'s serving
//! helper use (pre-flight ruling F40; hardening spec §4.6): a client's allowances are counted
//! by the app id the kernel stamps on its messages, so a program that starts several processes
//! or sub-jobs inside its app still gets one allowance in all. A pid stays where a process is
//! meant: `nsd` recognising its own forwarded opens, `on_behalf_of`, log lines.
#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

pub mod admission;
pub mod server;
#[cfg(test)]
mod tests;

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use sumi_abi::Error;
use sumi_proto::{PATH_MAX, Status, dir, from_error, kind, path};

/// The most connections a service accepts from one client app (spec §10.2, hardening §4.6);
/// also `nsd`'s cap per app on directory connections and on derived views (spec §11.5).
pub const CONNECTIONS_PER_APP: usize = 64;
/// The handles a process's table holds (spec §11.5).
pub const HANDLE_TABLE: usize = 4096;
/// The most handles `nsd` keeps for clients in all (spec §11.5's 3072 "client connections"):
/// their directory connections, their derived views' connections, and the add mounts those
/// views hold.
pub const CLIENT_HANDLES: usize = 3072;
/// The most of [`CLIENT_HANDLES`] one client app may hold (a ruled limit, review fix round 1:
/// 64 views of 14 adds would be 960, so a handful of apps could fill the pool).
pub const CLIENT_HANDLES_PER_APP: usize = 512;
/// The most handles `nsd` keeps for what init asks for on its admin connection: the scope
/// connections it gives out, the mounts it binds, and the connections and views it opens and
/// derives there. A pool of init's own, so that neither clients nor other scope holders can
/// stop init from binding, giving out scopes or spawning (ruled limits, review fix rounds 1
/// and 2).
pub const ADMIN_HANDLES: usize = 128;
/// The most handles `nsd` keeps for the other scope holders (supervisors, the device manager:
/// whoever init gave a scope; spec §11.3), for what they ask for on a connection with a scope:
/// the mounts they bind, the narrower scopes, connections and views they make there. Clients
/// filling theirs cannot stop a supervisor from rebinding a restarted service.
pub const SCOPE_HANDLES: usize = 384;
/// The most of [`SCOPE_HANDLES`] one scope holder's app may hold: three holders can fill the
/// pool, one cannot (a ruled limit, review fix round 2).
pub const SCOPE_HANDLES_PER_APP: usize = 128;
/// What is left of the table for `nsd`'s own handles, which no pool covers: `debug_log`,
/// `admin`, the port and the first `/boot` mount (4), a message's handles while `nsd` handles
/// it (16), a deposit's quota and memory object (2), and `own_pid`'s channel pair at start
/// (2): 24 of 4096 − 3072 − 128 − 384 = 512, so live handles can never fill the table.
/// A slot the kernel retires (its 47-bit generation run out) stays out of use, but that is a
/// backstop of years: about 4.5 years for a group of 16 slots at a million 16-handle garbage
/// messages a second (hardening spec §2; invariant H3).
pub const OWN_HANDLES: usize = HANDLE_TABLE - CLIENT_HANDLES - ADMIN_HANDLES - SCOPE_HANDLES;
const _: () = assert!(OWN_HANDLES >= 4 + sumi_abi::MSG_MAX_HANDLES + 2 + 2);
/// The largest derived view, in bytes of [`Namespace::view_size`] (16 pages); a larger one is
/// `NoMemory`. Spec §11.5 is silent on it: a ruled limit (review fix round 1), so that one
/// derive cannot make `nsd` allocate much of its heap, which a deposit, charged to the client's
/// job, does not limit.
pub const VIEW_SIZE_MAX: usize = 16 * 4096;
/// The most bytes of live nodes and views that clients' derives may have made (a ruled limit,
/// review fix rounds 1 and 2: `nsd`'s job has 8192 frames, spec §11.5). Counted by
/// [`Account`]: a node's bytes stay counted until the node itself is freed, however many
/// views link it, so deriving from a view and closing it cannot pin bytes the budget no
/// longer sees.
pub const CLIENT_NODE_BYTES: usize = 12 << 20;
/// The most of [`CLIENT_NODE_BYTES`] one client app's nodes and views may hold, so that one
/// app cannot take the clients' budget alone (a ruled limit, review fix round 3).
pub const CLIENT_NODE_BYTES_PER_APP: usize = 2 << 20;
/// The same for what init makes on its admin connection: its derived views and the system
/// view's nodes its binds create (which stay, dead, after an unbind).
pub const ADMIN_NODE_BYTES: usize = 2 << 20;
/// The same for the other scope holders' derived views and binds. With the two above, 16 MiB
/// of `nsd`'s heap for nodes in all, besides the system view's first few.
pub const SCOPE_NODE_BYTES: usize = 2 << 20;
/// `nsd`'s frames cap (spec §11.5; `init`'s `NSD_LIMITS`).
pub const NSD_CAP_FRAMES: u64 = 8192;
/// `nsd`'s kernel-bytes cap (spec §11.5; `init`'s `NSD_LIMITS`).
pub const NSD_CAP_KERNEL_BYTES: u64 = 8 << 20;

/// `nsd`'s reserve (hardening spec §4.3), computed from its budgets above so the two cannot
/// drift: `(frames, kernel bytes)`.
/// - Frames: every node byte its pools allow ([`CLIENT_NODE_BYTES`], [`ADMIN_NODE_BYTES`],
///   [`SCOPE_NODE_BYTES`]), times 1.6 because the heap's real use runs above the bytes counted
///   (trust assumption 9), in pages, plus 512 for its image, stack and the heap's base.
/// - Kernel bytes: a full handle table ([`HANDLE_TABLE`]) at the most one handle may cost its
///   job ([`KERNEL_BYTES_PER_HANDLE_MAX`](sumi_abi::KERNEL_BYTES_PER_HANDLE_MAX), in heap
///   blocks), plus 1 MiB for its process, thread, address space and messages in flight, the
///   page per size of object the kernel charges whole, and the headroom a call in progress
///   holds (a few pages: `job_usage` counts whole heap pages).
///
/// A host test checks both against [`NSD_CAP_FRAMES`] and [`NSD_CAP_KERNEL_BYTES`].
pub const fn nsd_reserve() -> (u64, u64) {
    let node_bytes = (CLIENT_NODE_BYTES + ADMIN_NODE_BYTES + SCOPE_NODE_BYTES) as u64;
    let frames = (node_bytes * 8 / 5).div_ceil(4096) + 512;
    let kernel_bytes = HANDLE_TABLE as u64 * sumi_abi::KERNEL_BYTES_PER_HANDLE_MAX + (1 << 20);
    (frames, kernel_bytes)
}

/// The most `keep` paths of a derive.
pub const MAX_KEEP: usize = dir::MAX_KEEP;
/// The most `add` paths of a derive.
pub const MAX_ADD: usize = dir::MAX_ADD;

/// What a view's own record costs `nsd`, in bytes, for [`Namespace::view_size`] (the view, and
/// the handler's bookkeeping for it).
const VIEW_BYTES: usize = 128;
/// What a node costs `nsd` besides its name, in bytes: its slot, its entry in its parent's
/// child list (with the list's growth slack) and the allocator's overhead. Generous, so the
/// deposit covers at least what `nsd` holds (spec §7.2).
const NODE_BYTES: usize = 160;

/// Whom the bytes of a node or a view count for: an index below [`ACCOUNTS`] (larger ones
/// count as the last). [`Namespace::bytes`] gives what each account holds live; a node's
/// bytes leave its account only when the node is freed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Account(pub u8);

/// How many [`Account`]s a namespace counts.
pub const ACCOUNTS: usize = 4;

impl Account {
    /// `nsd`'s own: the system view's first nodes, `/boot`, and whatever is made through the
    /// plain [`Namespace::bind`] and [`Namespace::derive`].
    pub const OWN: Account = Account(0);
    /// What init makes on its admin connection.
    pub const ADMIN: Account = Account(1);
    /// What the other scope holders make.
    pub const SCOPE: Account = Account(2);
    /// What clients make.
    pub const CLIENT: Account = Account(3);

    fn index(self) -> usize {
        (self.0 as usize).min(ACCOUNTS - 1)
    }
}

/// Whom a node's or a view's bytes count for: an [`Account`], and the app within it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Owner {
    pub class: Account,
    pub app: u64,
}

impl Owner {
    const OWN: Owner = Owner {
        class: Account::OWN,
        app: 0,
    };
}

/// What a derive or a bind may take: whom its bytes count for, and the most its account
/// (`limit`) and its app within the account (`per_app`) may then hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    pub account: Account,
    pub app: u64,
    pub limit: usize,
    pub per_app: usize,
}

impl Budget {
    /// No limit, for `account` (app 0).
    pub const fn unlimited(account: Account) -> Budget {
        Budget {
            account,
            app: 0,
            limit: usize::MAX,
            per_app: usize::MAX,
        }
    }

    fn owner(self) -> Owner {
        Owner {
            class: self.account,
            app: self.app,
        }
    }
}

/// A view, as [`Namespace`] hands it out. Stale ids (of released views) name nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ViewId(SlotId);

/// A node, as [`Namespace`] hands it out. A node lives while a view links it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(SlotId);

/// A mount: an id its user (`nsd`) picks and maps to a channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MountId(u64);

impl MountId {
    pub const fn new(raw: u64) -> MountId {
        MountId(raw)
    }

    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// A connection that binds: the owner of the mounts it made. Its user (`nsd`) picks it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ConnId(u64);

impl ConnId {
    pub const fn new(raw: u64) -> ConnId {
        ConnId(raw)
    }

    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Why a namespace operation failed; one-to-one with a protocol status ([`NsError::status`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NsError {
    /// Nothing at that path (or not in `nsd`'s own tree, for a keep path); `NOT_FOUND`.
    NotFound,
    /// The path walks through a mount where a directory of `nsd` is needed; `NOT_DIR`.
    NotDir,
    /// A path that breaks the rules, names a directory where a mount is needed, or overlaps
    /// another path of the same derive; `BAD_PATH`.
    BadPath,
    /// Outside the binder's scope, on a view other than the system view, or over another
    /// live connection's mount; `AccessDenied`.
    AccessDenied,
    /// Through a dead mount; `UNAVAILABLE`.
    Unavailable,
    /// More keep or add paths than a derive may carry; `BAD_MESSAGE` (the wire refuses them
    /// too).
    BadMessage,
    /// A derived view larger than [`VIEW_SIZE_MAX`]; `NoMemory`.
    NoMemory,
}

impl NsError {
    /// The protocol status that reports it.
    pub const fn status(self) -> Status {
        match self {
            NsError::NotFound => sumi_proto::NOT_FOUND,
            NsError::NotDir => sumi_proto::NOT_DIR,
            NsError::BadPath => sumi_proto::BAD_PATH,
            NsError::AccessDenied => from_error(Error::AccessDenied),
            NsError::Unavailable => sumi_proto::UNAVAILABLE,
            NsError::BadMessage => sumi_proto::BAD_MESSAGE,
            NsError::NoMemory => from_error(Error::NoMemory),
        }
    }
}

/// Where a path leads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resolved {
    /// A directory `nsd` serves.
    Dir(NodeId),
    /// A live mount, and the rest of the path below it (components joined by `/`, no leading
    /// slash; empty for the mount itself).
    Mount { mount: MountId, rest: String },
}

/// A directory entry's kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A directory of `nsd`.
    Dir,
    /// A mount, live or dead (`nsd` has not looked into it).
    Remote,
}

impl Kind {
    /// The protocol's [`kind`] for it.
    pub const fn wire(self) -> u32 {
        match self {
            Kind::Dir => kind::DIR,
            Kind::Remote => kind::REMOTE,
        }
    }
}

/// A slot index and its generation: a released slot's old ids never name its next value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct SlotId {
    index: u32,
    generation: u32,
}

struct Slot<T> {
    generation: u32,
    value: Option<T>,
}

/// Values in reusable slots.
struct Slab<T> {
    slots: Vec<Slot<T>>,
    free: Vec<u32>,
    live: usize,
}

impl<T> Slab<T> {
    const fn new() -> Slab<T> {
        Slab {
            slots: Vec::new(),
            free: Vec::new(),
            live: 0,
        }
    }

    fn insert(&mut self, value: T) -> SlotId {
        self.live += 1;
        if let Some(index) = self.free.pop() {
            let slot = &mut self.slots[index as usize];
            slot.value = Some(value);
            return SlotId {
                index,
                generation: slot.generation,
            };
        }
        // A namespace never holds 2^32 nodes: memory runs out long before.
        let index = self.slots.len() as u32;
        self.slots.push(Slot {
            generation: 0,
            value: Some(value),
        });
        SlotId {
            index,
            generation: 0,
        }
    }

    fn get(&self, id: SlotId) -> Option<&T> {
        let slot = self.slots.get(id.index as usize)?;
        (slot.generation == id.generation)
            .then_some(slot.value.as_ref())
            .flatten()
    }

    fn get_mut(&mut self, id: SlotId) -> Option<&mut T> {
        let slot = self.slots.get_mut(id.index as usize)?;
        if slot.generation != id.generation {
            return None;
        }
        slot.value.as_mut()
    }

    fn remove(&mut self, id: SlotId) -> Option<T> {
        let slot = self.slots.get_mut(id.index as usize)?;
        if slot.generation != id.generation {
            return None;
        }
        let value = slot.value.take()?;
        slot.generation = slot.generation.wrapping_add(1);
        self.free.push(id.index);
        self.live -= 1;
        Some(value)
    }

    fn values_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.slots.iter_mut().filter_map(|s| s.value.as_mut())
    }
}

enum NodeKind {
    /// Children sorted by name.
    Dir(Vec<(String, NodeId)>),
    /// A mount: `None` once dead; owned by the connection that bound it (none for a derive's
    /// adds, and once the owner has closed).
    Mount {
        mount: Option<MountId>,
        owner: Option<ConnId>,
    },
    /// A sub-mount: the path `prefix` (components joined by `/`, never empty) below the mount
    /// node `base`, which it links (counted in `base`'s `refs`). `base` is always a mount
    /// node, never another sub-mount: a keep inside a sub-mount composes the prefixes.
    Sub { base: NodeId, prefix: String },
}

struct Node {
    kind: NodeKind,
    /// The directories and views that link it.
    refs: u32,
    /// Whom its bytes count for.
    account: Owner,
    /// Its bytes: [`NODE_BYTES`], its name, and the names of the nodes linked into it that
    /// it did not create (a derive's kept nodes).
    bytes: usize,
}

struct View {
    root: NodeId,
    /// What `nsd` holds for it, in bytes (its own nodes; linked nodes are their makers').
    size: usize,
    /// Whom its own record counts for ([`VIEW_BYTES`]; none for the system view).
    account: Owner,
}

/// The namespace tree: every view and node (see the crate docs).
pub struct Namespace {
    nodes: Slab<Node>,
    views: Slab<View>,
    system: ViewId,
    /// The node each live mount sits in.
    mounts: BTreeMap<MountId, NodeId>,
    /// The live bytes of each [`Account`].
    bytes: [usize; ACCOUNTS],
    /// The live bytes of each app within an account (none at 0).
    app_bytes: BTreeMap<Owner, usize>,
}

/// The components of a path that [`path::check`] accepts (`leading`: a leading `/` is
/// allowed), or [`NsError::BadPath`].
fn components(p: &str, leading: bool) -> Result<Vec<&str>, NsError> {
    Ok(path::check(p, leading)
        .map_err(|_| NsError::BadPath)?
        .collect())
}

/// [`components`] of a path that must name something below the root.
fn components_nonempty(p: &str, leading: bool) -> Result<Vec<&str>, NsError> {
    let comps = components(p, leading)?;
    if comps.is_empty() {
        return Err(NsError::BadPath);
    }
    Ok(comps)
}

/// Whether the path `a` is `b` or lies above it.
fn is_prefix(a: &[&str], b: &[&str]) -> bool {
    a.len() <= b.len() && a == &b[..a.len()]
}

/// Whether the path `path` lies at or below the path `scope` (both checked as for a view
/// root: a leading `/` is allowed). A bad path is never within anything.
pub fn within(scope: &str, path: &str) -> bool {
    match (components(scope, true), components(path, true)) {
        (Ok(s), Ok(p)) => is_prefix(&s, &p),
        _ => false,
    }
}

impl Namespace {
    /// A namespace holding only the system view, with empty `svc` and `dev` directories.
    pub fn new() -> (Namespace, ViewId) {
        let mut nodes = Slab::new();
        let mut dir = |name: &str| {
            NodeId(nodes.insert(Node {
                kind: NodeKind::Dir(Vec::new()),
                refs: 1,
                account: Owner::OWN,
                bytes: NODE_BYTES + name.len(),
            }))
        };
        let (dev, svc) = (dir("dev"), dir("svc"));
        let root = NodeId(nodes.insert(Node {
            kind: NodeKind::Dir(vec![("dev".into(), dev), ("svc".into(), svc)]),
            refs: 1,
            account: Owner::OWN,
            bytes: NODE_BYTES,
        }));
        let mut views = Slab::new();
        let size = VIEW_BYTES + 3 * NODE_BYTES + 6;
        let system = ViewId(views.insert(View {
            root,
            size,
            account: Owner::OWN,
        }));
        let mut bytes = [0; ACCOUNTS];
        bytes[Account::OWN.index()] = size;
        let ns = Namespace {
            nodes,
            views,
            system,
            mounts: BTreeMap::new(),
            bytes,
            app_bytes: BTreeMap::new(),
        };
        (ns, system)
    }

    /// The live bytes of `account`: its nodes and its views' records.
    pub fn bytes(&self, account: Account) -> usize {
        self.bytes[account.index()]
    }

    /// The live bytes of `app` within `account`.
    pub fn app_bytes(&self, account: Account, app: u64) -> usize {
        let owner = Owner {
            class: account,
            app,
        };
        self.app_bytes.get(&owner).copied().unwrap_or(0)
    }

    /// The live bytes of every account.
    pub fn all_bytes(&self) -> [usize; ACCOUNTS] {
        self.bytes
    }

    /// How many live mounts the tree holds (every view's).
    pub fn mount_count(&self) -> usize {
        self.mounts.len()
    }

    /// The live bytes of every account, recounted from the nodes and views (tests check it
    /// against [`Namespace::all_bytes`]).
    #[cfg(test)]
    pub fn audit_bytes(&self) -> [usize; ACCOUNTS] {
        let mut bytes = [0; ACCOUNTS];
        for node in self.nodes.slots.iter().filter_map(|s| s.value.as_ref()) {
            bytes[node.account.class.index()] += node.bytes;
        }
        for view in self.views.slots.iter().filter_map(|s| s.value.as_ref()) {
            bytes[view.account.class.index()] += VIEW_BYTES;
        }
        bytes
    }

    fn charge(&mut self, owner: Owner, bytes: usize) {
        self.bytes[owner.class.index()] += bytes;
        if bytes > 0 {
            *self.app_bytes.entry(owner).or_insert(0) += bytes;
        }
    }

    fn uncharge(&mut self, owner: Owner, bytes: usize) {
        let held = &mut self.bytes[owner.class.index()];
        debug_assert!(*held >= bytes, "uncharging more than was charged");
        *held = held.saturating_sub(bytes);
        if let Some(held) = self.app_bytes.get_mut(&owner) {
            *held = held.saturating_sub(bytes);
            if *held == 0 {
                self.app_bytes.remove(&owner);
            }
        }
    }

    /// Whether `budget` has room for `bytes` more: in its account and for its app.
    fn room(&self, budget: Budget, bytes: usize) -> bool {
        let fits = |held: usize, max: usize| held.checked_add(bytes).is_some_and(|t| t <= max);
        fits(self.bytes(budget.account), budget.limit)
            && fits(self.app_bytes(budget.account, budget.app), budget.per_app)
    }

    /// The system view.
    pub fn system_view(&self) -> ViewId {
        self.system
    }

    /// The root directory of `view`, if it exists.
    pub fn root(&self, view: ViewId) -> Option<NodeId> {
        self.views.get(view.0).map(|v| v.root)
    }

    /// How many nodes exist (every view's).
    pub fn node_count(&self) -> usize {
        self.nodes.live
    }

    fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(id.0)
    }

    fn children(&self, id: NodeId) -> Option<&Vec<(String, NodeId)>> {
        match &self.node(id)?.kind {
            NodeKind::Dir(children) => Some(children),
            NodeKind::Mount { .. } | NodeKind::Sub { .. } => None,
        }
    }

    /// The child `name` of the directory `dir`.
    fn child(&self, dir: NodeId, name: &str) -> Option<NodeId> {
        let children = self.children(dir)?;
        let i = children
            .binary_search_by(|(n, _)| n.as_str().cmp(name))
            .ok()?;
        Some(children[i].1)
    }

    fn is_dir(&self, id: NodeId) -> bool {
        self.children(id).is_some()
    }

    /// Links `child` into the directory `dir` as `name` (which it does not have yet); the
    /// name's bytes are `dir`'s if `charged`.
    fn link(&mut self, dir: NodeId, name: &str, child: NodeId, charged: bool) {
        let mut charge = None;
        if let Some(Node {
            kind: NodeKind::Dir(children),
            account,
            bytes,
            ..
        }) = self.nodes.get_mut(dir.0)
            && let Err(i) = children.binary_search_by(|(n, _)| n.as_str().cmp(name))
        {
            children.insert(i, (name.into(), child));
            if charged {
                *bytes += name.len();
                charge = Some(*account);
            }
        }
        if let Some(account) = charge {
            self.charge(account, name.len());
        }
    }

    /// A new node of `kind`, counted for `account`, linked into `dir` as `name`; adds its cost
    /// to `size`. A sub-mount's prefix counts too.
    fn create(
        &mut self,
        dir: NodeId,
        name: &str,
        kind: NodeKind,
        account: Owner,
        size: &mut usize,
    ) -> NodeId {
        let prefix = match &kind {
            NodeKind::Sub { prefix, .. } => prefix.len(),
            _ => 0,
        };
        let bytes = NODE_BYTES + name.len() + prefix;
        let id = NodeId(self.nodes.insert(Node {
            kind,
            refs: 1,
            account,
            bytes,
        }));
        self.link(dir, name, id, false);
        self.charge(account, bytes);
        *size += bytes;
        id
    }

    /// The directory `name` in `dir`, created for `account` if missing (the caller knows it
    /// is not a mount).
    fn dir_in(&mut self, dir: NodeId, name: &str, account: Owner, size: &mut usize) -> NodeId {
        match self.child(dir, name) {
            Some(id) => id,
            None => self.create(dir, name, NodeKind::Dir(Vec::new()), account, size),
        }
    }

    /// Walks `comps` from `start`. A mount ends the walk: its id and the components left, or
    /// [`NsError::Unavailable`] if it is dead. So does a sub-mount: its mount's, with its
    /// prefix in front of the components left ([`NsError::BadPath`] past [`PATH_MAX`]).
    fn walk(&self, start: NodeId, comps: &[&str]) -> Result<Resolved, NsError> {
        let mut node = start;
        // One step per component.
        for (i, name) in comps.iter().enumerate() {
            match &self.node(node).ok_or(NsError::NotFound)?.kind {
                NodeKind::Dir(_) => node = self.child(node, name).ok_or(NsError::NotFound)?,
                NodeKind::Mount { mount, .. } => return mount_rest(*mount, &comps[i..]),
                NodeKind::Sub { base, prefix } => return self.sub_rest(*base, prefix, &comps[i..]),
            }
        }
        match &self.node(node).ok_or(NsError::NotFound)?.kind {
            NodeKind::Dir(_) => Ok(Resolved::Dir(node)),
            NodeKind::Mount { mount, .. } => mount_rest(*mount, &[]),
            NodeKind::Sub { base, prefix } => self.sub_rest(*base, prefix, &[]),
        }
    }

    /// Where a walk that reached the sub-mount of `base` with `prefix` leads: `base`'s mount
    /// and `prefix` joined with the components `rest` left ([`NsError::BadPath`] if that
    /// passes [`PATH_MAX`]: refused, never cut), or `Unavailable` if the mount is dead.
    fn sub_rest(&self, base: NodeId, prefix: &str, rest: &[&str]) -> Result<Resolved, NsError> {
        let mount = match self.node(base).map(|n| &n.kind) {
            Some(NodeKind::Mount { mount, .. }) => *mount,
            // A sub-mount always links its base, which is a mount node: never reached.
            _ => None,
        };
        let mount = mount.ok_or(NsError::Unavailable)?;
        let len = prefix.len() + rest.iter().map(|c| 1 + c.len()).sum::<usize>();
        if len > PATH_MAX {
            return Err(NsError::BadPath);
        }
        let mut joined = String::with_capacity(len);
        joined.push_str(prefix);
        for c in rest {
            joined.push('/');
            joined.push_str(c);
        }
        Ok(Resolved::Mount {
            mount,
            rest: joined,
        })
    }

    /// Where `path` leads in `view` (a leading `/` is allowed): a directory of `nsd`, or a live
    /// mount and the rest of the path. `BadPath`, `NotFound` (nothing there, or no such view),
    /// `Unavailable` (through a dead mount).
    pub fn resolve(&self, view: ViewId, path: &str) -> Result<Resolved, NsError> {
        let comps = components(path, true)?;
        let root = self.root(view).ok_or(NsError::NotFound)?;
        self.walk(root, &comps)
    }

    /// [`Namespace::resolve`] relative to the directory `node` (no leading `/`).
    pub fn resolve_from(&self, node: NodeId, path: &str) -> Result<Resolved, NsError> {
        let comps = components(path, false)?;
        self.walk(node, &comps)
    }

    /// The mount node at `comps` in the system view, for [`Namespace::bind`] and
    /// [`Namespace::unbind`], after their checks of `view` and `scope`: `Ok(Some(node))` if
    /// it exists, `Ok(None)` with the deepest existing directory and how many components it
    /// covers if not.
    fn find_mount(&self, comps: &[&str]) -> Result<Result<NodeId, (NodeId, usize)>, NsError> {
        let mut node = self.root(self.system).ok_or(NsError::NotFound)?;
        for (i, name) in comps.iter().enumerate() {
            if !self.is_dir(node) {
                return Err(NsError::NotDir);
            }
            match self.child(node, name) {
                Some(next) => node = next,
                None => return Ok(Err((node, i))),
            }
        }
        if self.is_dir(node) {
            return Err(NsError::BadPath);
        }
        Ok(Ok(node))
    }

    /// The checks every bind and unbind makes: `path`'s components, below the root, in the
    /// system view, within `scope`.
    fn bind_checks<'p>(
        &self,
        view: ViewId,
        scope: &str,
        path: &'p str,
    ) -> Result<Vec<&'p str>, NsError> {
        let comps = components_nonempty(path, true)?;
        let scope = components(scope, true)?;
        if view != self.system || !is_prefix(&scope, &comps) {
            return Err(NsError::AccessDenied);
        }
        Ok(comps)
    }

    /// Mounts `mount` at `path` in `view` for the connection `owner`, whose bind scope is
    /// `scope`, creating the directories above it. Only the system view, and only within
    /// `scope` (`AccessDenied`); a bind over a directory (or the root) is `BadPath`, one
    /// through a mount `NotDir`.
    ///
    /// At an existing mount node it replaces the mount in place (every view that linked the
    /// node sees the new one) and returns the old id to close, or revives a dead one
    /// (`Ok(None)`); `AccessDenied` if another live connection owns it.
    pub fn bind(
        &mut self,
        view: ViewId,
        scope: &str,
        owner: ConnId,
        path: &str,
        mount: MountId,
    ) -> Result<Option<MountId>, NsError> {
        self.bind_for(
            view,
            scope,
            owner,
            path,
            mount,
            Budget::unlimited(Account::OWN),
        )
    }

    /// [`Namespace::bind`], counting the nodes it creates (the directories above the mount
    /// and the mount node) for `budget`'s account and app: `NoMemory`, with nothing made, if
    /// they would take either past its limit. A rebind in place creates nothing.
    pub fn bind_for(
        &mut self,
        view: ViewId,
        scope: &str,
        owner: ConnId,
        path: &str,
        mount: MountId,
        budget: Budget,
    ) -> Result<Option<MountId>, NsError> {
        let account = budget.owner();
        let comps = self.bind_checks(view, scope, path)?;
        match self.find_mount(&comps)? {
            Ok(node) => {
                let Some(Node {
                    kind:
                        NodeKind::Mount {
                            mount: slot,
                            owner: by,
                        },
                    ..
                }) = self.nodes.get_mut(node.0)
                else {
                    return Err(NsError::BadPath);
                };
                if by.is_some_and(|o| o != owner) {
                    return Err(NsError::AccessDenied);
                }
                *by = Some(owner);
                let old = slot.replace(mount);
                if let Some(old) = old {
                    self.mounts.remove(&old);
                }
                self.mounts.insert(mount, node);
                Ok(old)
            }
            Err((mut dir, have)) => {
                let new = &comps[have..];
                let (last, above) = new.split_last().ok_or(NsError::BadPath)?;
                let cost = new.iter().map(|name| NODE_BYTES + name.len()).sum();
                if !self.room(budget, cost) {
                    return Err(NsError::NoMemory);
                }
                // The view's size is not tracked: the system view is `nsd`'s own.
                let mut size = 0;
                for name in above {
                    dir = self.create(dir, name, NodeKind::Dir(Vec::new()), account, &mut size);
                }
                let kind = NodeKind::Mount {
                    mount: Some(mount),
                    owner: Some(owner),
                };
                let node = self.create(dir, last, kind, account, &mut size);
                self.mounts.insert(mount, node);
                Ok(None)
            }
        }
    }

    /// Closes the mount at `path` for `owner` (checks as for [`Namespace::bind`]): the node
    /// stays, dead; returns the id to close. `NotFound` if nothing is there, `BadPath` for a
    /// directory, `AccessDenied` if another live connection owns it, `Unavailable` if it is
    /// dead already.
    pub fn unbind(
        &mut self,
        view: ViewId,
        scope: &str,
        owner: ConnId,
        path: &str,
    ) -> Result<MountId, NsError> {
        let comps = self.bind_checks(view, scope, path)?;
        let node = self.find_mount(&comps)?.map_err(|_| NsError::NotFound)?;
        let Some(Node {
            kind: NodeKind::Mount { mount, owner: by },
            ..
        }) = self.nodes.get_mut(node.0)
        else {
            return Err(NsError::BadPath);
        };
        if by.is_some_and(|o| o != owner) {
            return Err(NsError::AccessDenied);
        }
        let old = mount.take().ok_or(NsError::Unavailable)?;
        self.mounts.remove(&old);
        Ok(old)
    }

    /// The server of `mount` closed its end: its node stays, dead. Nothing for an unknown id.
    pub fn mount_dead(&mut self, mount: MountId) {
        if let Some(node) = self.mounts.remove(&mount)
            && let Some(Node {
                kind: NodeKind::Mount { mount: slot, .. },
                ..
            }) = self.nodes.get_mut(node.0)
        {
            *slot = None;
        }
    }

    /// Whether `mount` is live in some node.
    pub fn is_mounted(&self, mount: MountId) -> bool {
        self.mounts.contains_key(&mount)
    }

    /// The connection `owner` closed: its mounts become dead and ownerless (any connection
    /// whose scope covers them may bind them again). Returns the ids to close.
    pub fn owner_closed(&mut self, owner: ConnId) -> Vec<MountId> {
        let mut closed = Vec::new();
        for node in self.nodes.values_mut() {
            if let NodeKind::Mount { mount, owner: by } = &mut node.kind
                && *by == Some(owner)
            {
                *by = None;
                closed.extend(mount.take());
            }
        }
        for m in &closed {
            self.mounts.remove(m);
        }
        closed
    }

    /// A new view from `from` (spec §11.4): each `keep` path's node linked live, with plain
    /// directories above it; each `add` path mounted to its id in the new view only.
    ///
    /// - At most [`MAX_KEEP`] keep and [`MAX_ADD`] add paths (`BadMessage`).
    /// - Paths are checked (`BadPath`); an add names something below the root (`BadPath`).
    /// - Two keep paths of which one lies at or inside the other, an add at, inside or above a
    ///   kept path, and two such adds, are `BadPath`. `/` keeps the whole view (and so goes
    ///   with nothing else).
    /// - A keep path must name a node of the caller's view through its directories, or lie
    ///   inside a mount (or a sub-mount) of it: a missing directory on the way is `NotFound`.
    ///   A path inside a mount is kept as a sub-mount of it (plan 7e Task 4; see the crate
    ///   docs), whether or not the server has anything there (`nsd` never looks); one inside
    ///   a sub-mount is a sub-mount of the same mount with the prefixes composed. A kept
    ///   mount may be dead, and so may a sub-mount's.
    ///
    /// Nothing changes on an error.
    pub fn derive(
        &mut self,
        from: ViewId,
        keep: &[&str],
        add: &[(&str, MountId)],
    ) -> Result<ViewId, NsError> {
        self.derive_for(from, keep, add, Budget::unlimited(Account::OWN))
    }

    /// [`Namespace::derive`], counting the view and the nodes it creates for `budget`'s
    /// account and app: `NoMemory`, with nothing made, if they would take either past its
    /// limit. Kept nodes stay their makers'; so do this view's nodes after it is released,
    /// for as long as another view links them.
    pub fn derive_for(
        &mut self,
        from: ViewId,
        keep: &[&str],
        add: &[(&str, MountId)],
        budget: Budget,
    ) -> Result<ViewId, NsError> {
        let account = budget.owner();
        if keep.len() > MAX_KEEP || add.len() > MAX_ADD {
            return Err(NsError::BadMessage);
        }
        let keeps = keep
            .iter()
            .map(|p| components(p, true))
            .collect::<Result<Vec<_>, _>>()?;
        let adds = add
            .iter()
            .map(|(p, _)| components_nonempty(p, true))
            .collect::<Result<Vec<_>, _>>()?;
        let overlap = |a: &[&str], b: &[&str]| is_prefix(a, b) || is_prefix(b, a);
        // At most 64 × 63 / 2 + 14 × 64 + 14 × 13 / 2 comparisons.
        for (i, a) in keeps.iter().enumerate() {
            if keeps[i + 1..].iter().any(|b| overlap(a, b)) {
                return Err(NsError::BadPath);
            }
        }
        for (i, a) in adds.iter().enumerate() {
            if keeps.iter().any(|k| overlap(a, k)) || adds[i + 1..].iter().any(|b| overlap(a, b)) {
                return Err(NsError::BadPath);
            }
        }
        let from_root = self.root(from).ok_or(NsError::NotFound)?;
        let mut targets = Vec::with_capacity(keeps.len());
        for comps in &keeps {
            targets.push(self.keep_target(from_root, comps)?);
        }
        let subs: Vec<usize> = targets
            .iter()
            .map(|t| match t {
                Target::Link(_) => 0,
                Target::Sub { prefix, .. } => NODE_BYTES + prefix.len(),
            })
            .collect();

        let expected = derived_size(&keeps, &subs, &adds);
        if expected > VIEW_SIZE_MAX || !self.room(budget, expected) {
            return Err(NsError::NoMemory);
        }
        #[cfg(test)]
        let before = self.bytes(account.class);
        self.charge(account, VIEW_BYTES);
        if keeps.first().is_some_and(|k| k.is_empty()) {
            // `/`: the same root, linked.
            self.retain(from_root);
            let view = self.views.insert(View {
                root: from_root,
                size: VIEW_BYTES,
                account,
            });
            return Ok(ViewId(view));
        }
        let mut size = VIEW_BYTES + NODE_BYTES;
        let root = NodeId(self.nodes.insert(Node {
            kind: NodeKind::Dir(Vec::new()),
            refs: 1,
            account,
            bytes: NODE_BYTES,
        }));
        self.charge(account, NODE_BYTES);
        for (comps, target) in keeps.iter().zip(targets) {
            // Never the root here: a root keep goes alone (it overlaps everything).
            let Some((last, above)) = comps.split_last() else {
                continue;
            };
            let dir = above
                .iter()
                .fold(root, |dir, name| self.dir_in(dir, name, account, &mut size));
            match target {
                Target::Link(target) => {
                    self.retain(target);
                    self.link(dir, last, target, true);
                    size += last.len();
                }
                Target::Sub { base, prefix } => {
                    self.retain(base);
                    self.create(
                        dir,
                        last,
                        NodeKind::Sub { base, prefix },
                        account,
                        &mut size,
                    );
                }
            }
        }
        for (comps, &(_, mount)) in adds.iter().zip(add) {
            // Never empty: checked above.
            let Some((last, above)) = comps.split_last() else {
                continue;
            };
            let dir = above
                .iter()
                .fold(root, |dir, name| self.dir_in(dir, name, account, &mut size));
            let kind = NodeKind::Mount {
                mount: Some(mount),
                owner: None,
            };
            let node = self.create(dir, last, kind, account, &mut size);
            self.mounts.insert(mount, node);
        }
        // What was measured before is what was made, and charged.
        #[cfg(test)]
        assert_eq!(
            (size, self.bytes(account.class) - before),
            (expected, expected)
        );
        Ok(ViewId(self.views.insert(View {
            root,
            size,
            account,
        })))
    }

    /// What a derive from the root `from_root` keeps for the path `comps`: the node it names
    /// through directories, linked; or, for a path inside a mount or a sub-mount, a new
    /// sub-mount of that mount with the components below it (composed with the sub-mount's
    /// prefix). `NotFound` if a directory on the way lacks the next name.
    fn keep_target(&self, from_root: NodeId, comps: &[&str]) -> Result<Target, NsError> {
        let mut node = from_root;
        // One step per component.
        for (i, name) in comps.iter().enumerate() {
            let below = &comps[i..];
            match &self.node(node).ok_or(NsError::NotFound)?.kind {
                NodeKind::Dir(_) => node = self.child(node, name).ok_or(NsError::NotFound)?,
                NodeKind::Mount { .. } => {
                    return Ok(Target::Sub {
                        base: node,
                        prefix: below.join("/"),
                    });
                }
                NodeKind::Sub { base, prefix } => {
                    let mut composed = prefix.clone();
                    for c in below {
                        composed.push('/');
                        composed.push_str(c);
                    }
                    return Ok(Target::Sub {
                        base: *base,
                        prefix: composed,
                    });
                }
            }
        }
        Ok(Target::Link(node))
    }

    fn retain(&mut self, node: NodeId) {
        if let Some(n) = self.nodes.get_mut(node.0) {
            n.refs += 1;
        }
    }

    /// Up to `max_bytes` of the entries of the directory `node` from `cursor` (an index; 0 is
    /// the start), sorted by name, each counting [`dir::ENTRY_OVERHEAD`] plus its name; and
    /// the cursor to continue from (0: that was the end). `max_bytes` of at least
    /// `ENTRY_OVERHEAD + NAME_MAX` always makes progress. Nothing for a mount or a stale id.
    pub fn read_dir(
        &self,
        node: NodeId,
        cursor: u64,
        max_bytes: usize,
    ) -> (Vec<(String, Kind)>, u64) {
        let Some(children) = self.children(node) else {
            return (Vec::new(), 0);
        };
        // A cursor past `usize` is past the end.
        let start = usize::try_from(cursor).unwrap_or(usize::MAX);
        let mut total = 0usize;
        let mut entries = Vec::new();
        for (name, id) in children.iter().skip(start) {
            let cost = dir::ENTRY_OVERHEAD + name.len();
            if total + cost > max_bytes {
                break;
            }
            total += cost;
            let kind = if self.is_dir(*id) {
                Kind::Dir
            } else {
                Kind::Remote
            };
            entries.push((name.clone(), kind));
        }
        let end = start + entries.len();
        let next = if end < children.len() { end as u64 } else { 0 };
        (entries, next)
    }

    /// What `nsd` holds for `view`, in bytes, to cover with a deposit (0 for no such view).
    pub fn view_size(&self, view: ViewId) -> usize {
        self.views.get(view.0).map_or(0, |v| v.size)
    }

    /// Releases `view` (not the system view, which lives as long as the namespace): its nodes
    /// that nothing else links are freed. Returns the live mounts freed with them, to close.
    pub fn release_view(&mut self, view: ViewId) -> Vec<MountId> {
        if view == self.system {
            return Vec::new();
        }
        let Some(View { root, account, .. }) = self.views.remove(view.0) else {
            return Vec::new();
        };
        self.uncharge(account, VIEW_BYTES);
        let mut freed = Vec::new();
        let mut stack = vec![root];
        // Each step drops one link; there are finitely many.
        while let Some(id) = stack.pop() {
            let Some(node) = self.nodes.get_mut(id.0) else {
                continue;
            };
            node.refs -= 1;
            if node.refs > 0 {
                continue;
            }
            let Some(node) = self.nodes.remove(id.0) else {
                continue;
            };
            // Its bytes leave its account only now, whoever made it.
            self.uncharge(node.account, node.bytes);
            match node.kind {
                NodeKind::Dir(children) => stack.extend(children.into_iter().map(|(_, c)| c)),
                // It linked its mount node: one link less.
                NodeKind::Sub { base, .. } => stack.push(base),
                NodeKind::Mount {
                    mount: Some(mount), ..
                } => {
                    self.mounts.remove(&mount);
                    freed.push(mount);
                }
                NodeKind::Mount { mount: None, .. } => {}
            }
        }
        freed
    }
}

/// What a derive keeps for a path ([`Namespace::keep_target`]).
enum Target {
    /// The node itself, linked.
    Link(NodeId),
    /// A new sub-mount of the mount node `base`.
    Sub { base: NodeId, prefix: String },
}

/// What [`Namespace::derive`] will add up for a view made of `keeps` and `adds` (checked:
/// no path lies inside another, and only a `/` keep is empty), before it makes anything: the
/// view, its root, a directory per distinct component above a path's last, and a node per add
/// (kept nodes are linked, so only their names count, but for the sub-mounts it makes:
/// `subs[i]` more bytes for `keeps[i]`). At most 78 paths, sorted once.
fn derived_size(keeps: &[Vec<&str>], subs: &[usize], adds: &[Vec<&str>]) -> usize {
    if keeps.first().is_some_and(|k| k.is_empty()) {
        return VIEW_BYTES;
    }
    let mut paths: Vec<(&[&str], usize)> = keeps
        .iter()
        .zip(subs)
        .map(|(k, &sub)| (k.as_slice(), sub))
        .chain(adds.iter().map(|a| (a.as_slice(), NODE_BYTES)))
        .collect();
    paths.sort_unstable();
    let mut size = VIEW_BYTES + NODE_BYTES;
    let mut previous: &[&str] = &[];
    for (comps, made) in paths {
        let Some((last, above)) = comps.split_last() else {
            continue;
        };
        // In sorted order, the directories a path shares with any earlier one are those it
        // shares with the one just before (no path lies inside another, so they are the
        // components the two have in common).
        let shared = above
            .iter()
            .zip(previous)
            .take_while(|(a, b)| a == b)
            .count();
        size += above[shared..]
            .iter()
            .map(|name| NODE_BYTES + name.len())
            .sum::<usize>();
        size += last.len() + made;
        previous = above;
    }
    size
}

/// What a walk that reached a mount returns: the mount and the components after it, or
/// `Unavailable` if it is dead.
fn mount_rest(mount: Option<MountId>, rest: &[&str]) -> Result<Resolved, NsError> {
    let mount = mount.ok_or(NsError::Unavailable)?;
    Ok(Resolved::Mount {
        mount,
        rest: rest.join("/"),
    })
}

/// Counts connections (or handles) per client app, up to a cap (spec §10.2, §11.5; pre-flight
/// ruling F40; hardening §4.6). `nsd` and `sumi-rt`'s serving helper both use it.
#[derive(Debug)]
pub struct PerApp {
    cap: usize,
    counts: BTreeMap<u64, usize>,
}

impl PerApp {
    /// A counter allowing `cap` per app.
    pub const fn new(cap: usize) -> PerApp {
        PerApp {
            cap,
            counts: BTreeMap::new(),
        }
    }

    /// Counts one more for `app`, unless it is at the cap (`false`).
    pub fn try_add(&mut self, app: u64) -> bool {
        self.try_add_n(app, 1)
    }

    /// Counts `n` more for `app`, unless that passes the cap (`false`, nothing counted).
    pub fn try_add_n(&mut self, app: u64, n: usize) -> bool {
        if n == 0 {
            return true;
        }
        if n > self.cap - self.count(app).min(self.cap) {
            return false;
        }
        *self.counts.entry(app).or_insert(0) += n;
        true
    }

    /// Counts one less for `app` (nothing if it has none).
    pub fn remove(&mut self, app: u64) {
        self.remove_n(app, 1);
    }

    /// Counts `n` less for `app` (down to none).
    pub fn remove_n(&mut self, app: u64, n: usize) {
        if let Some(count) = self.counts.get_mut(&app) {
            *count = count.saturating_sub(n);
            if *count == 0 {
                self.counts.remove(&app);
            }
        }
    }

    /// How many `app` has.
    pub fn count(&self, app: u64) -> usize {
        self.counts.get(&app).copied().unwrap_or(0)
    }

    /// How many apps have any.
    pub fn apps(&self) -> usize {
        self.counts.len()
    }
}
