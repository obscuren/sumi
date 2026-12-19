//! `INTEGRITY` on a file connection (stage 6, 6I-4; design Q9). The tree checks that the
//! evidence is the caller's own (owner ruling 2026-12-18) and refuses service storage; the
//! wire checks the connection on every page: opened for read, by this very sender through
//! the namespace, normal access, and not account storage.
use sumi_kurafs::integrity::HINT_BYTES;
use sumi_kurafs_serve::{Node, Opened};
use sumi_proto::{dir, kind};
#[cfg(any(test, target_os = "sumi"))]
use {
    super::{At, Conn},
    sumi_abi::Stamp,
    sumi_kurafs::Disk,
    sumi_kurafs_serve::Fs,
    sumi_proto::Status,
    sumi_proto::kura::integrity::{Page, Request},
    sumi_ramfs::Who,
};

use super::OpenArgs;

#[cfg(any(test, target_os = "sumi"))]
impl Conn {
    /// A page of this connection's file evidence for `sender`. A transferred connection keeps
    /// its ordinary file rights, but private status needs the original opener, every page.
    pub(crate) fn integrity<D: Disk>(
        &self,
        fs: &mut Fs<D>,
        sender: &Stamp,
        q: &Request,
    ) -> Result<Page, Status> {
        let denied = sumi_proto::from_error(sumi_abi::Error::AccessDenied);
        let At::Tree(node) = self.at else {
            return Err(denied);
        };
        if self.access != dir::Access::Normal
            || self.kind != kind::FILE
            || !self.read
            || self.account
            || sender.pid == 0
            || self.opener != Some((sender.pid, sender.app))
            || Who::from_stamp(sender) != self.who
        {
            return Err(denied);
        }
        fs.integrity(node, &self.who, self.hint.as_deref(), q)
    }
}

/// The path a namespace open of a readable live file took, relative to its volume's root, at
/// most [`HINT_BYTES`]: kept only to look for restore candidates. It is never a source of
/// authority, and never selects the file a request is about.
#[cfg_attr(not(any(test, target_os = "sumi")), allow(dead_code))]
pub(super) fn hint(
    open: &OpenArgs<'_>,
    from: Node,
    opened: &Opened,
    access: dir::Access,
    account: bool,
) -> Option<Box<str>> {
    if open.on_behalf_of.is_none()
        || !opened.read
        || access != dir::Access::Normal
        || account
        || !matches!(opened.node, Node::In { .. })
        || opened.kind != kind::FILE
    {
        return None;
    }
    match from {
        Node::Homes => open.path.split_once('/').map(|(_, relative)| relative),
        Node::In {
            obj: sumi_kurafs::ROOT_OBJ,
            ..
        } => Some(open.path),
        _ => None,
    }
    .filter(|s| s.len() <= HINT_BYTES)
    .map(Box::from)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use sumi_abi::Error;
    use sumi_proto::from_error;
    use sumi_proto::kura::integrity::{RESTART, State};

    use super::super::tests::{CLIENT, NOW, fs, open_on, stamp};
    use super::*;

    #[test]
    fn private_integrity_needs_read_and_the_exact_namespace_opener() {
        let mut fs = fs();
        let mut c = BTreeMap::new();
        let st = stamp(CLIENT, 0, 1);
        open_on(&mut fs, &mut c, None, 1, "home", dir::NODE, None).unwrap();
        open_on(&mut fs, &mut c, Some(1), 2, "root/note", 0, Some(&st)).unwrap();
        let q = Request::default();
        let denied = Err(from_error(Error::AccessDenied));
        assert_eq!(c[&1].integrity(&mut fs, &st, &q), denied);
        let file = c.get_mut(&2).unwrap();
        assert_eq!(file.hint.as_deref(), Some("note"));
        let page = file.integrity(&mut fs, &st, &q).unwrap();
        assert_eq!(page.state, State::NeverVerified);
        for other in [
            Stamp { pid: 0, ..st },
            Stamp {
                pid: CLIENT + 1,
                ..st
            },
            Stamp {
                app: CLIENT + 1,
                ..st
            },
            Stamp { uid: 7, ..st },
            Stamp { gid: 7, ..st },
            Stamp { ngroups: 0, ..st },
        ] {
            assert_eq!(file.integrity(&mut fs, &other, &q), denied);
        }
        file.read = false;
        assert_eq!(file.integrity(&mut fs, &st, &q), denied);
        file.read = true;
        file.account = true;
        assert_eq!(file.integrity(&mut fs, &st, &q), denied);
        file.account = false;
        for access in [dir::Access::Data, dir::Access::ReadOnly] {
            file.access = access;
            assert_eq!(file.integrity(&mut fs, &st, &q), denied);
        }
        file.access = dir::Access::Normal;
        file.opener = None;
        assert_eq!(file.integrity(&mut fs, &st, &q), denied);
    }

    #[test]
    fn a_changed_binding_restarts_the_opener() {
        let mut fs = fs();
        let mut c = BTreeMap::new();
        let st = stamp(CLIENT, 0, 1);
        open_on(&mut fs, &mut c, None, 1, "home", dir::NODE, None).unwrap();
        open_on(&mut fs, &mut c, Some(1), 2, "root/note", 0, Some(&st)).unwrap();
        let first = c[&2].integrity(&mut fs, &st, &Request::default()).unwrap();
        let stale = Request {
            cursor: 16,
            binding: Some(first.binding),
        };
        let At::Tree(node) = c[&2].at else {
            unreachable!()
        };
        fs.write(node, 0, b"new", NOW).unwrap();
        assert_eq!(c[&2].integrity(&mut fs, &st, &stale), Err(RESTART));
        let again = c[&2].integrity(&mut fs, &st, &Request::default()).unwrap();
        assert_ne!(again.binding, first.binding);
    }

    /// Review M5: a real continuation (binding and cursor from page 1) is checked as
    /// strictly as the first page.
    #[test]
    fn a_continuation_is_authorized_again() {
        use sumi_kurafs::{SnapshotKind, SnapshotRequest};
        let mut fs = fs();
        let mut c = BTreeMap::new();
        let st = stamp(CLIENT, 0, 1);
        open_on(&mut fs, &mut c, None, 1, "home", dir::NODE, None).unwrap();
        open_on(&mut fs, &mut c, Some(1), 2, "root/note", 0, Some(&st)).unwrap();
        let At::Tree(sumi_kurafs_serve::Node::In { vol, .. }) = c[&2].at else {
            unreachable!()
        };
        // More restore candidates than one page holds.
        for n in 21..=40u8 {
            let request = SnapshotRequest {
                principal: 0,
                set: [n; 16],
                members: &[vol],
                label: b"",
                kind: SnapshotKind::Manual,
                utc_ns: None,
                bucket: 0,
            };
            fs.pool_mut()
                .create_snapshot_set(request, NOW, || Ok([n + 100; 16]))
                .unwrap();
        }
        let first = c[&2].integrity(&mut fs, &st, &Request::default()).unwrap();
        let more = first.next(&Request::default()).unwrap().unwrap();
        assert!(more.cursor > 0 && more.binding == Some(first.binding));
        assert!(c[&2].integrity(&mut fs, &st, &more).is_ok());
        let denied = Err(from_error(Error::AccessDenied));
        for other in [
            Stamp {
                pid: CLIENT + 1,
                ..st
            },
            Stamp {
                app: CLIENT + 1,
                ..st
            },
            Stamp { uid: 7, ..st },
        ] {
            assert_eq!(c[&2].integrity(&mut fs, &other, &more), denied);
        }
        let file = c.get_mut(&2).unwrap();
        file.read = false;
        assert_eq!(file.integrity(&mut fs, &st, &more), denied);
        file.read = true;
        file.account = true;
        assert_eq!(file.integrity(&mut fs, &st, &more), denied);
        file.account = false;
        file.access = dir::Access::ReadOnly;
        assert_eq!(file.integrity(&mut fs, &st, &more), denied);
        file.access = dir::Access::Normal;
        file.opener = None;
        assert_eq!(file.integrity(&mut fs, &st, &more), denied);
        file.opener = Some((st.pid, st.app));
        assert!(file.integrity(&mut fs, &st, &more).is_ok());
    }

    #[test]
    fn only_namespace_opens_of_readable_live_files_keep_a_bounded_path() {
        let mut fs = fs();
        let root = fs.volume_root("home/root").unwrap();
        let Node::In { vol, .. } = root else {
            unreachable!()
        };
        let file = fs.lookup(root, "note", &Who::new(0, 0, &[])).unwrap();
        let st = stamp(CLIENT, 0, 1);
        let args = |path| OpenArgs {
            from: Some(1),
            conn: 2,
            path,
            flags: 0,
            mode: 0,
            on_behalf_of: Some(&st),
        };
        let opened = Opened {
            node: file,
            kind: kind::FILE,
            read: true,
            write: false,
        };
        let normal = dir::Access::Normal;
        let keep = |path, from| hint(&args(path), from, &opened, normal, false);
        assert_eq!(keep("root/note", Node::Homes).as_deref(), Some("note"));
        assert_eq!(keep("note", root).as_deref(), Some("note"));
        // Below a directory other than a volume's root, or no relative part: no path.
        let inner = Node::In {
            vol,
            obj: file_obj(file),
        };
        assert_eq!(keep("note", inner), None);
        assert_eq!(keep("root", Node::Homes), None);
        let longest = "d/".repeat(HINT_BYTES / 2 - 1) + "nn";
        assert_eq!(longest.len(), HINT_BYTES);
        assert_eq!(keep(&longest, root).as_deref(), Some(longest.as_str()));
        let over = longest.clone() + "n";
        assert_eq!(keep(&over, root), None);
        let forwarded = args("note");
        let direct = OpenArgs {
            on_behalf_of: None,
            ..args("note")
        };
        assert_eq!(hint(&direct, root, &opened, normal, false), None);
        for access in [dir::Access::Data, dir::Access::ReadOnly] {
            assert_eq!(hint(&forwarded, root, &opened, access, false), None);
        }
        assert_eq!(hint(&forwarded, root, &opened, normal, true), None);
        for other in [
            Opened {
                read: false,
                ..opened
            },
            Opened {
                kind: kind::DIR,
                ..opened
            },
            Opened {
                node: Node::Homes,
                ..opened
            },
        ] {
            assert_eq!(hint(&forwarded, root, &other, normal, false), None);
        }
    }

    fn file_obj(node: Node) -> sumi_kurafs::ObjId {
        let Node::In { obj, .. } = node else {
            unreachable!()
        };
        obj
    }
}
