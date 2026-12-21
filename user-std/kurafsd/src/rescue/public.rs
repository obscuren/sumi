//! Public rescue tree (K-R2, K-R4 and K-R5). The ordinary F1 walk answers
//! for one opener. The console also needs a proof of public reachability.
//! Keep that proof in the set of connections we admit. No path strings,
//! identity substitution or second directory tree are needed.

use std::collections::BTreeMap;

use sumi_kurafs::{Disk, Mode, ROOT_OBJ};
use sumi_kurafs_serve::export::PublicAccess;
use sumi_kurafs_serve::{Entry, Fs, Node, status};
use sumi_proto::{NOT_FOUND, Status, dir, kind, path};
use sumi_ramfs::{Who, heap_room};

use super::denied;
use crate::open::{At, Conn, OpenArgs};

/// Every `At::Tree` here came through the checked walk below on this same
/// read-only mount. A child thus inherits its parent's checked ancestry.
/// A rescan or a change of mount must discard the whole set (K-R2).
#[derive(Default)]
pub(super) struct Connections(BTreeMap<u64, Conn>);

impl Connections {
    pub(super) fn get(&self, id: u64) -> Option<&Conn> {
        self.0.get(&id)
    }

    /// Retire the client's tree endpoints before requesting a writer.
    /// The one that must receive the outcome no longer has a filesystem.
    #[cfg(target_os = "sumi")]
    pub(super) fn readers(&self, except: u64) -> Vec<u64> {
        self.0
            .iter()
            .filter_map(|(&id, c)| (id != except && matches!(c.at, At::Tree(_))).then_some(id))
            .collect()
    }

    pub(super) fn close(&mut self, id: u64) {
        self.0.remove(&id);
    }

    /// Keep publication and storage opens on the normal path. For a tree
    /// client, check each component *before* probing the next one. Otherwise
    /// a failed open could still reveal what exists below a private directory.
    pub(super) fn open<D: Disk>(
        &mut self,
        fs: &mut Fs<D>,
        open: &OpenArgs<'_>,
    ) -> Result<u32, Status> {
        let mut checked = None;
        if let Some(base) = open.from.and_then(|id| self.get(id))
            && let At::TreeNode(node) | At::Tree(node) = base.at
        {
            base.access.child(open.flags)?;
            heap_room()?;
            let published = matches!(base.at, At::TreeNode(_));
            let who = Who::for_open(&base.who, published, open.on_behalf_of);
            if published {
                check_root(fs, node, &who)?;
            }
            checked = Some((resolve(fs, node, open.path, &who)?, who));
        }
        let kind = crate::open::open(fs, &mut self.0, open, || 0)?;
        let conn = self.0.get_mut(&open.conn).ok_or(NOT_FOUND)?;
        // A new route in the shared opener must never silently admit an
        // unchecked node. No request can interleave with this open.
        if let At::Tree(node) = conn.at
            && !matches!(checked, Some((target, who)) if target == node && who == conn.who)
        {
            self.close(open.conn);
            return Err(denied());
        }
        conn.access = dir::Access::ReadOnly;
        Ok(kind)
    }
}

/// The published roots and the synthetic /home are the only starting
/// points. /bin is an alias of /sys/bin, so it must also prove search on
/// /sys, even though the supervisor's publication bypasses that lookup.
pub(super) fn check_root<D: Disk>(fs: &mut Fs<D>, node: Node, who: &Who) -> Result<(), Status> {
    if fs.pool().mode() != Mode::ReadOnly {
        return Err(denied());
    }
    if node == Node::Homes {
        return Ok(());
    }
    let Node::In { vol, obj } = node else {
        return Err(NOT_FOUND);
    };
    if !PublicAccess::volume(fs.pool_mut(), vol).map_err(status)? {
        return Err(NOT_FOUND);
    }
    if obj != ROOT_OBJ {
        let root = fs.system_root()?;
        if !PublicAccess::new(who).search(&inode(fs, root)?) || fs.lookup(root, "bin", who)? != node
        {
            return Err(NOT_FOUND);
        }
    }
    Ok(())
}

/// Resolve one checked relative path. A known child of a search-only
/// directory remains reachable by name. Listing that directory needs
/// additional rights. Use the same absence reply for hidden and missing
/// names, including private homes.
pub(super) fn resolve<D: Disk>(
    fs: &mut Fs<D>,
    mut node: Node,
    path: &str,
    who: &Who,
) -> Result<Node, Status> {
    let access = PublicAccess::new(who);
    for name in path::check(path, false)? {
        if node != Node::Homes && !access.search(&inode(fs, node)?) {
            return Err(NOT_FOUND);
        }
        node = child(fs, node, name, who)?;
    }
    if node != Node::Homes {
        let stat = inode(fs, node)?;
        if !access.search(&stat) && !access.read(&stat) {
            return Err(NOT_FOUND);
        }
    }
    Ok(node)
}

/// One component under a publicly searchable parent. A history lookup
/// jumps to a different root whose ancestors the live proof cannot cover.
/// The synthetic /home is the only public route across a volume boundary.
fn child<D: Disk>(fs: &mut Fs<D>, parent: Node, name: &str, who: &Who) -> Result<Node, Status> {
    if name == ".versions" || path::check_name(name).is_err() {
        return Err(NOT_FOUND);
    }
    let node = fs.lookup(parent, name, who)?;
    if parent == Node::Homes {
        check_root(fs, node, who)?;
    }
    Ok(node)
}

fn inode<D: Disk>(fs: &mut Fs<D>, node: Node) -> Result<sumi_kurafs::Stat, Status> {
    let Node::In { vol, obj } = node else {
        return Err(NOT_FOUND);
    };
    fs.pool_mut().stat(vol, obj).map_err(status)
}

/// A rescue cursor counts visible entries already returned. Engine cookies
/// can identify private names, and a raw /home index counts private homes.
/// Neither crosses the wire in either direction.
///
/// The immutable mount (K-R2) lets us rescan in the same order, retaining
/// only the current input page and one reply. Even an arbitrary cursor past
/// the end costs at most one directory scan and returns an empty last page.
pub(super) fn read_dir<D: Disk>(
    fs: &mut Fs<D>,
    node: Node,
    who: &Who,
    cursor: u64,
) -> Result<(Vec<Entry>, u64), Status> {
    let access = PublicAccess::new(who);
    if node != Node::Homes && !access.list(&inode(fs, node)?) {
        return Err(denied());
    }
    let mut raw = 0;
    let mut ordinal = 0u64;
    let mut bytes = 0;
    let mut visible = Vec::new();
    loop {
        let (entries, next) = fs.read_dir(node, who, raw, dir::READ_DIR_MAX)?;
        for (name, _) in entries {
            let child = match child(fs, node, &name, who) {
                Ok(child) => child,
                Err(NOT_FOUND) => continue,
                Err(s) => return Err(s),
            };
            let stat = inode(fs, child)?;
            let kind = if access.list(&stat) {
                kind::DIR
            } else if access.read(&stat) {
                kind::FILE
            } else {
                continue;
            };
            if ordinal >= cursor {
                // Look ahead through private entries. Only a *visible* name
                // that does not fit proves that another page exists.
                let size = dir::ENTRY_OVERHEAD + name.len();
                if bytes + size > dir::READ_DIR_MAX {
                    return Ok((visible, ordinal));
                }
                bytes += size;
                visible.push((name, kind));
            }
            ordinal = ordinal.checked_add(1).ok_or(sumi_proto::IO)?;
        }
        if next == 0 {
            return Ok((visible, 0));
        }
        if next <= raw {
            return Err(sumi_proto::IO);
        }
        raw = next;
    }
}
