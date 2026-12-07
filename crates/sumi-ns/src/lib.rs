//! The namespace tree (design spec §11): views, nodes, bind, derive and resolution, with no
//! system calls. `ma`, the namespace service, keeps one [`Namespace`]; its request handler
//! ([`server`], pre-flight ruling F35) drives it, and `ma` maps the handler's effects to
//! system calls.
//!
//! - **Nodes** are directories (named children, served by `ma`) or mounts (an opaque
//!   [`MountId`] that `ma` maps to a channel, or none: a **dead** mount). A mount belongs to
//!   the connection ([`ConnId`]) that bound it.
//! - **Views** are root directories. The **system view** starts with empty `svc` and `dev`
//!   directories; only it is ever bound into, and only within the binder's scope. Other views
//!   come from [`Namespace::derive`], which links kept nodes **live** (the same node, shared,
//!   so later binds below a kept directory and rebinds of a kept mount show through) and
//!   creates plain directories above them.
//! - Nodes are reference-counted by the directories and views that link them; releasing a
//!   view frees what nothing else links and returns the mounts that went with it.
//!
//! Every path is checked with [`sumi_proto::path`] (no `.`, `..`, empty components or
//! trailing `/`; a leading `/` only on a view root), and every input is accepted: a bad path,
//! an unknown view or a stale id is an error or does nothing, never a panic. Loops are bounded
//! by the path's components (at most 512) or by the nodes that exist.
//!
//! [`PerPid`] is the per-client-pid connection counter both `ma` and `sumi-rt`'s serving
//! helper use (pre-flight ruling F40).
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
use sumi_proto::{Status, dir, from_error, kind, path};

/// The most connections a service accepts from one client pid (spec §10.2); also `ma`'s cap
/// per pid on directory connections and on derived views (spec §11.5).
pub const CONNECTIONS_PER_PID: usize = 64;
/// The handles a process's table holds (spec §11.5).
pub const HANDLE_TABLE: usize = 4096;
/// The most handles `ma` keeps for clients in all (spec §11.5's 3072 "client connections"):
/// their directory connections, their derived views' connections, and the add mounts those
/// views hold.
pub const CLIENT_HANDLES: usize = 3072;
/// The most of [`CLIENT_HANDLES`] one client pid may hold (a ruled limit, review fix round 1:
/// 64 views of 14 adds would be 960, so a handful of pids could fill the pool).
pub const CLIENT_HANDLES_PER_PID: usize = 512;
/// The most handles `ma` keeps for scope holders (init and whoever it gave a scope; spec
/// §11.3): their scope connections, the mounts they bind, and the connections and views they
/// open and derive through a connection with a scope. A pool of their own, so that clients
/// filling theirs cannot stop init from binding, or a supervisor from rebinding a restarted
/// service (a ruled limit, review fix round 1).
pub const SCOPE_HANDLES: usize = 512;
/// What is left of the table for `ma`'s own handles, which no pool covers: `debug_log`,
/// `admin`, the port and the first `/boot` mount (4), a message's handles while `ma` handles
/// it (16), a deposit's quota and memory object (2), and `own_pid`'s channel pair at start
/// (2): 24 of 512, so the table can never fill.
pub const OWN_HANDLES: usize = HANDLE_TABLE - CLIENT_HANDLES - SCOPE_HANDLES;
const _: () = assert!(OWN_HANDLES >= 4 + sumi_abi::MSG_MAX_HANDLES + 2 + 2);
/// The largest derived view, in bytes of [`Namespace::view_size`] (16 pages); a larger one is
/// `NoMemory`. Spec §11.5 is silent on it: a ruled limit (review fix round 1), so that one
/// derive cannot make `ma` allocate much of its heap, which a deposit, charged to the client's
/// job, does not limit.
pub const VIEW_SIZE_MAX: usize = 16 * 4096;
/// The most bytes all derived views paid for from the client pool may hold (a ruled limit,
/// review fix round 1: `ma`'s job has 8192 frames, spec §11.5).
pub const CLIENT_VIEW_BYTES: usize = 12 << 20;
/// The same for views derived by scope holders; with [`CLIENT_VIEW_BYTES`], 16 MiB of `ma`'s
/// heap for views in all.
pub const SCOPE_VIEW_BYTES: usize = 4 << 20;
/// The most `keep` paths of a derive.
pub const MAX_KEEP: usize = dir::MAX_KEEP;
/// The most `add` paths of a derive.
pub const MAX_ADD: usize = dir::MAX_ADD;

/// What a view's own record costs `ma`, in bytes, for [`Namespace::view_size`] (the view, and
/// the handler's bookkeeping for it).
const VIEW_BYTES: usize = 128;
/// What a node costs `ma` besides its name, in bytes: its slot, its entry in its parent's
/// child list (with the list's growth slack) and the allocator's overhead. Generous, so the
/// deposit covers at least what `ma` holds (spec §7.2).
const NODE_BYTES: usize = 160;

/// A view, as [`Namespace`] hands it out. Stale ids (of released views) name nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ViewId(SlotId);

/// A node, as [`Namespace`] hands it out. A node lives while a view links it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(SlotId);

/// A mount: an id its user (`ma`) picks and maps to a channel.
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

/// A connection that binds: the owner of the mounts it made. Its user (`ma`) picks it.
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
    /// Nothing at that path (or not in `ma`'s own tree, for a keep path); `NOT_FOUND`.
    NotFound,
    /// The path walks through a mount where a directory of `ma` is needed; `NOT_DIR`.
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
    /// A directory `ma` serves.
    Dir(NodeId),
    /// A live mount, and the rest of the path below it (components joined by `/`, no leading
    /// slash; empty for the mount itself).
    Mount { mount: MountId, rest: String },
}

/// A directory entry's kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A directory of `ma`.
    Dir,
    /// A mount, live or dead (`ma` has not looked into it).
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
}

struct Node {
    kind: NodeKind,
    /// The directories and views that link it.
    refs: u32,
}

struct View {
    root: NodeId,
    /// What `ma` holds for it, in bytes (its own nodes; linked nodes are their makers').
    size: usize,
}

/// The namespace tree: every view and node (see the crate docs).
pub struct Namespace {
    nodes: Slab<Node>,
    views: Slab<View>,
    system: ViewId,
    /// The node each live mount sits in.
    mounts: BTreeMap<MountId, NodeId>,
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
        let mut dir = || {
            NodeId(nodes.insert(Node {
                kind: NodeKind::Dir(Vec::new()),
                refs: 1,
            }))
        };
        let (dev, svc) = (dir(), dir());
        let root = NodeId(nodes.insert(Node {
            kind: NodeKind::Dir(vec![("dev".into(), dev), ("svc".into(), svc)]),
            refs: 1,
        }));
        let mut views = Slab::new();
        let size = VIEW_BYTES + 3 * NODE_BYTES + 6;
        let system = ViewId(views.insert(View { root, size }));
        let ns = Namespace {
            nodes,
            views,
            system,
            mounts: BTreeMap::new(),
        };
        (ns, system)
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
            NodeKind::Mount { .. } => None,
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

    /// Links `child` into the directory `dir` as `name` (which it does not have yet).
    fn link(&mut self, dir: NodeId, name: &str, child: NodeId) {
        if let Some(Node {
            kind: NodeKind::Dir(children),
            ..
        }) = self.nodes.get_mut(dir.0)
            && let Err(i) = children.binary_search_by(|(n, _)| n.as_str().cmp(name))
        {
            children.insert(i, (name.into(), child));
        }
    }

    /// A new node of `kind` linked into `dir` as `name`; adds its cost to `size`.
    fn create(&mut self, dir: NodeId, name: &str, kind: NodeKind, size: &mut usize) -> NodeId {
        let id = NodeId(self.nodes.insert(Node { kind, refs: 1 }));
        self.link(dir, name, id);
        *size += NODE_BYTES + name.len();
        id
    }

    /// The directory `name` in `dir`, created if missing (the caller knows it is not a mount).
    fn dir_in(&mut self, dir: NodeId, name: &str, size: &mut usize) -> NodeId {
        match self.child(dir, name) {
            Some(id) => id,
            None => self.create(dir, name, NodeKind::Dir(Vec::new()), size),
        }
    }

    /// Walks `comps` from `start`. A mount ends the walk: its id and the components left, or
    /// [`NsError::Unavailable`] if it is dead.
    fn walk(&self, start: NodeId, comps: &[&str]) -> Result<Resolved, NsError> {
        let mut node = start;
        // One step per component.
        for (i, name) in comps.iter().enumerate() {
            match &self.node(node).ok_or(NsError::NotFound)?.kind {
                NodeKind::Dir(_) => node = self.child(node, name).ok_or(NsError::NotFound)?,
                NodeKind::Mount { mount, .. } => return mount_rest(*mount, &comps[i..]),
            }
        }
        match &self.node(node).ok_or(NsError::NotFound)?.kind {
            NodeKind::Dir(_) => Ok(Resolved::Dir(node)),
            NodeKind::Mount { mount, .. } => mount_rest(*mount, &[]),
        }
    }

    /// Where `path` leads in `view` (a leading `/` is allowed): a directory of `ma`, or a live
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
                // The view's size is not tracked: the system view is `ma`'s own.
                let mut size = 0;
                let (last, above) = comps[have..].split_last().ok_or(NsError::BadPath)?;
                for name in above {
                    dir = self.create(dir, name, NodeKind::Dir(Vec::new()), &mut size);
                }
                let kind = NodeKind::Mount {
                    mount: Some(mount),
                    owner: Some(owner),
                };
                let node = self.create(dir, last, kind, &mut size);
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
    /// - A keep path must name a node of the caller's view through its directories alone: a
    ///   missing path, or one inside a mount, is `NotFound`. A kept mount may be dead.
    ///
    /// Nothing changes on an error.
    pub fn derive(
        &mut self,
        from: ViewId,
        keep: &[&str],
        add: &[(&str, MountId)],
    ) -> Result<ViewId, NsError> {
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
            let mut node = from_root;
            for name in comps {
                // A mount (or anything but a directory) before the end: not `ma`'s to link.
                node = self.child(node, name).ok_or(NsError::NotFound)?;
            }
            targets.push(node);
        }

        let expected = derived_size(&keeps, &adds);
        if expected > VIEW_SIZE_MAX {
            return Err(NsError::NoMemory);
        }
        if keeps.first().is_some_and(|k| k.is_empty()) {
            // `/`: the same root, linked.
            self.retain(from_root);
            let view = self.views.insert(View {
                root: from_root,
                size: VIEW_BYTES,
            });
            return Ok(ViewId(view));
        }
        let mut size = VIEW_BYTES + NODE_BYTES;
        let root = NodeId(self.nodes.insert(Node {
            kind: NodeKind::Dir(Vec::new()),
            refs: 1,
        }));
        for (comps, target) in keeps.iter().zip(targets) {
            // Never the root here: a root keep goes alone (it overlaps everything).
            let Some((last, above)) = comps.split_last() else {
                continue;
            };
            let dir = above
                .iter()
                .fold(root, |dir, name| self.dir_in(dir, name, &mut size));
            self.retain(target);
            self.link(dir, last, target);
            size += last.len();
        }
        for (comps, &(_, mount)) in adds.iter().zip(add) {
            // Never empty: checked above.
            let Some((last, above)) = comps.split_last() else {
                continue;
            };
            let dir = above
                .iter()
                .fold(root, |dir, name| self.dir_in(dir, name, &mut size));
            let kind = NodeKind::Mount {
                mount: Some(mount),
                owner: None,
            };
            let node = self.create(dir, last, kind, &mut size);
            self.mounts.insert(mount, node);
        }
        // What was measured before is what was made.
        #[cfg(test)]
        assert_eq!(size, expected);
        Ok(ViewId(self.views.insert(View { root, size })))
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
        cursor: u32,
        max_bytes: usize,
    ) -> (Vec<(String, Kind)>, u32) {
        let Some(children) = self.children(node) else {
            return (Vec::new(), 0);
        };
        let start = cursor as usize;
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
        // Fewer than 2^32 children: `end` fits.
        let next = if end < children.len() { end as u32 } else { 0 };
        (entries, next)
    }

    /// What `ma` holds for `view`, in bytes, to cover with a deposit (0 for no such view).
    pub fn view_size(&self, view: ViewId) -> usize {
        self.views.get(view.0).map_or(0, |v| v.size)
    }

    /// Releases `view` (not the system view, which lives as long as the namespace): its nodes
    /// that nothing else links are freed. Returns the live mounts freed with them, to close.
    pub fn release_view(&mut self, view: ViewId) -> Vec<MountId> {
        if view == self.system {
            return Vec::new();
        }
        let Some(View { root, .. }) = self.views.remove(view.0) else {
            return Vec::new();
        };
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
            match self.nodes.remove(id.0).map(|n| n.kind) {
                Some(NodeKind::Dir(children)) => stack.extend(children.into_iter().map(|(_, c)| c)),
                Some(NodeKind::Mount {
                    mount: Some(mount), ..
                }) => {
                    self.mounts.remove(&mount);
                    freed.push(mount);
                }
                _ => {}
            }
        }
        freed
    }
}

/// What [`Namespace::derive`] will add up for a view made of `keeps` and `adds` (checked:
/// no path lies inside another, and only a `/` keep is empty), before it makes anything: the
/// view, its root, a directory per distinct component above a path's last, and a node per add
/// (kept nodes are linked, so only their names count). At most 78 paths, sorted once.
fn derived_size(keeps: &[Vec<&str>], adds: &[Vec<&str>]) -> usize {
    if keeps.first().is_some_and(|k| k.is_empty()) {
        return VIEW_BYTES;
    }
    let mut paths: Vec<(&[&str], bool)> = keeps
        .iter()
        .map(|k| (k.as_slice(), false))
        .chain(adds.iter().map(|a| (a.as_slice(), true)))
        .collect();
    paths.sort_unstable();
    let mut size = VIEW_BYTES + NODE_BYTES;
    let mut previous: &[&str] = &[];
    for (comps, add) in paths {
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
        size += last.len() + if add { NODE_BYTES } else { 0 };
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

/// Counts connections per client pid, up to a cap (spec §10.2, §11.5; pre-flight ruling
/// F40). `ma` and `sumi-rt`'s serving helper both use it.
#[derive(Debug)]
pub struct PerPid {
    cap: usize,
    counts: BTreeMap<u64, usize>,
}

impl PerPid {
    /// A counter allowing `cap` per pid.
    pub const fn new(cap: usize) -> PerPid {
        PerPid {
            cap,
            counts: BTreeMap::new(),
        }
    }

    /// Counts one more for `pid`, unless it is at the cap (`false`).
    pub fn try_add(&mut self, pid: u64) -> bool {
        self.try_add_n(pid, 1)
    }

    /// Counts `n` more for `pid`, unless that passes the cap (`false`, nothing counted).
    pub fn try_add_n(&mut self, pid: u64, n: usize) -> bool {
        if n == 0 {
            return true;
        }
        if n > self.cap - self.count(pid).min(self.cap) {
            return false;
        }
        *self.counts.entry(pid).or_insert(0) += n;
        true
    }

    /// Counts one less for `pid` (nothing if it has none).
    pub fn remove(&mut self, pid: u64) {
        self.remove_n(pid, 1);
    }

    /// Counts `n` less for `pid` (down to none).
    pub fn remove_n(&mut self, pid: u64, n: usize) {
        if let Some(count) = self.counts.get_mut(&pid) {
            *count = count.saturating_sub(n);
            if *count == 0 {
                self.counts.remove(&pid);
            }
        }
    }

    /// How many `pid` has.
    pub fn count(&self, pid: u64) -> usize {
        self.counts.get(&pid).copied().unwrap_or(0)
    }

    /// How many pids have any.
    pub fn pids(&self) -> usize {
        self.counts.len()
    }
}
