//! Host tests: one per rule of spec §11 for the tree ([`Namespace`]), the per-pid counter, and
//! `ma`'s request handler ([`State`]), hostile input included (Review Focus 4).

use std::format;
use std::string::{String, ToString};
use std::vec;
use std::vec::Vec;

use sumi_abi::{Error, Handle, MAX_GROUPS, Stamp};
use sumi_proto::dir::{
    self, Bind, BindScope, Derive, NODE, OnOpen, Open, ReadDir, ReadDirReply, Unbind,
};
use sumi_proto::header::{HEADER_LEN, Header};
use sumi_proto::{BAD_MESSAGE, BAD_PATH, NOT_FOUND, OK, Status, UNAVAILABLE, UNSUPPORTED};
use sumi_proto::{from_error, kind};

use crate::server::{DepositId, Deposits, Effect, State};
use crate::{
    CONNECTIONS_PER_PID, ConnId, Kind, MAX_CLIENT_CONNECTIONS, MountId, Namespace, NsError, PerPid,
    Resolved,
};

fn m(n: u64) -> MountId {
    MountId::new(n)
}

fn c(n: u64) -> ConnId {
    ConnId::new(n)
}

const A: u64 = 1;
const B: u64 = 2;

/// The mount `path` resolves to in `view`, and the rest of the path.
fn mount_at(ns: &Namespace, view: crate::ViewId, path: &str) -> Result<(MountId, String), NsError> {
    match ns.resolve(view, path)? {
        Resolved::Mount { mount, rest } => Ok((mount, rest)),
        Resolved::Dir(_) => panic!("{path} is a directory"),
    }
}

fn is_dir(ns: &Namespace, view: crate::ViewId, path: &str) -> bool {
    matches!(ns.resolve(view, path), Ok(Resolved::Dir(_)))
}

/// Every entry of the directory at `path` in `view`, read in one go.
fn names(ns: &Namespace, view: crate::ViewId, path: &str) -> Vec<(String, Kind)> {
    let Ok(Resolved::Dir(node)) = ns.resolve(view, path) else {
        panic!("{path} is not a directory");
    };
    let (entries, next) = ns.read_dir(node, 0, usize::MAX);
    assert_eq!(next, 0);
    entries
}

// ---- The tree ----

#[test]
fn system_view_has_svc_and_dev() {
    let (ns, sys) = Namespace::new();
    assert_eq!(ns.system_view(), sys);
    assert_eq!(
        names(&ns, sys, "/"),
        vec![
            ("dev".to_string(), Kind::Dir),
            ("svc".to_string(), Kind::Dir)
        ]
    );
    assert!(names(&ns, sys, "/svc").is_empty());
}

#[test]
fn open_through_a_synthetic_dir() {
    let (ns, sys) = Namespace::new();
    let root = ns.root(sys).unwrap();
    assert_eq!(ns.resolve(sys, "/").unwrap(), Resolved::Dir(root));
    assert_eq!(ns.resolve(sys, "").unwrap(), Resolved::Dir(root));
    let Resolved::Dir(svc) = ns.resolve(sys, "/svc").unwrap() else {
        panic!()
    };
    assert_ne!(svc, root);
    assert_eq!(ns.resolve(sys, "svc").unwrap(), Resolved::Dir(svc));
    // Relative to a directory: no leading slash.
    assert_eq!(ns.resolve_from(root, "svc").unwrap(), Resolved::Dir(svc));
    assert_eq!(ns.resolve_from(svc, "").unwrap(), Resolved::Dir(svc));
    assert_eq!(ns.resolve_from(root, "/svc"), Err(NsError::BadPath));
    assert_eq!(ns.resolve(sys, "/nothing"), Err(NsError::NotFound));
    assert_eq!(
        ns.resolve(sys, "/svc/nothing/deeper"),
        Err(NsError::NotFound)
    );
}

#[test]
fn bad_paths_are_refused_everywhere() {
    let (mut ns, sys) = Namespace::new();
    for path in [
        "/svc/..",
        "/svc/../dev",
        "..",
        ".",
        "/svc/.",
        "/svc//x",
        "/svc/",
        "//svc",
        "/svc/a\0b",
    ] {
        assert_eq!(ns.resolve(sys, path), Err(NsError::BadPath), "{path:?}");
        assert_eq!(
            ns.bind(sys, "/", c(A), path, m(1)),
            Err(NsError::BadPath),
            "{path:?}"
        );
        assert_eq!(ns.unbind(sys, "/", c(A), path), Err(NsError::BadPath));
        assert_eq!(ns.derive(sys, &[path], &[]), Err(NsError::BadPath));
        assert_eq!(ns.derive(sys, &[], &[(path, m(2))]), Err(NsError::BadPath));
    }
    let long = "a/".repeat(600);
    assert_eq!(
        ns.resolve(sys, &long[..long.len() - 1]),
        Err(NsError::BadPath)
    );
    // Binding the root or nothing names no mount point.
    assert_eq!(ns.bind(sys, "/", c(A), "/", m(1)), Err(NsError::BadPath));
    assert_eq!(ns.bind(sys, "/", c(A), "", m(1)), Err(NsError::BadPath));
}

#[test]
fn resolve_into_a_mount_with_the_rest_of_the_path() {
    let (mut ns, sys) = Namespace::new();
    assert_eq!(ns.bind(sys, "/", c(A), "/boot", m(1)), Ok(None));
    assert_eq!(mount_at(&ns, sys, "/boot"), Ok((m(1), String::new())));
    assert_eq!(
        mount_at(&ns, sys, "/boot/bin/mizu"),
        Ok((m(1), "bin/mizu".into()))
    );
    assert_eq!(
        names(&ns, sys, "/"),
        vec![
            ("boot".to_string(), Kind::Remote),
            ("dev".to_string(), Kind::Dir),
            ("svc".to_string(), Kind::Dir)
        ]
    );
    // Binding below a mount would bind into another server's node.
    assert_eq!(
        ns.bind(sys, "/", c(A), "/boot/x", m(2)),
        Err(NsError::NotDir)
    );
}

#[test]
fn bind_creates_intermediate_dirs() {
    let (mut ns, sys) = Namespace::new();
    assert_eq!(ns.bind(sys, "/", c(A), "/svc/a/b/c", m(1)), Ok(None));
    assert!(is_dir(&ns, sys, "/svc/a"));
    assert!(is_dir(&ns, sys, "/svc/a/b"));
    assert_eq!(
        names(&ns, sys, "/svc/a/b"),
        vec![("c".to_string(), Kind::Remote)]
    );
    assert_eq!(mount_at(&ns, sys, "/svc/a/b/c"), Ok((m(1), String::new())));
    // A second bind shares the directories made by the first.
    assert_eq!(ns.bind(sys, "/", c(A), "/svc/a/d", m(2)), Ok(None));
    assert_eq!(
        names(&ns, sys, "/svc/a"),
        vec![
            ("b".to_string(), Kind::Dir),
            ("d".to_string(), Kind::Remote)
        ]
    );
}

#[test]
fn bind_over_a_directory_is_bad_path() {
    let (mut ns, sys) = Namespace::new();
    assert_eq!(ns.bind(sys, "/", c(A), "/svc", m(1)), Err(NsError::BadPath));
    assert_eq!(ns.bind(sys, "/", c(A), "/svc/a/b", m(1)), Ok(None));
    assert_eq!(
        ns.bind(sys, "/", c(A), "/svc/a", m(2)),
        Err(NsError::BadPath)
    );
}

#[test]
fn rebind_keeps_the_node_so_a_linked_view_sees_the_new_mount() {
    let (mut ns, sys) = Namespace::new();
    assert_eq!(ns.bind(sys, "/dev", c(A), "/dev/kbd0", m(1)), Ok(None));
    let view = ns.derive(sys, &["/dev/kbd0"], &[]).unwrap();
    assert_eq!(mount_at(&ns, view, "/dev/kbd0"), Ok((m(1), String::new())));
    // Replaced in place: the old id comes back to be closed.
    assert_eq!(
        ns.bind(sys, "/dev", c(A), "/dev/kbd0", m(2)),
        Ok(Some(m(1)))
    );
    assert_eq!(mount_at(&ns, view, "/dev/kbd0"), Ok((m(2), String::new())));
    assert_eq!(mount_at(&ns, sys, "/dev/kbd0"), Ok((m(2), String::new())));
}

#[test]
fn bind_outside_its_scope_is_denied() {
    let (mut ns, sys) = Namespace::new();
    assert_eq!(
        ns.bind(sys, "/svc", c(A), "/dev/x", m(1)),
        Err(NsError::AccessDenied)
    );
    // A scope is a path, not a prefix of bytes.
    assert_eq!(
        ns.bind(sys, "/svc", c(A), "/svcx/y", m(1)),
        Err(NsError::AccessDenied)
    );
    assert_eq!(
        ns.bind(sys, "/svc", c(A), "/x", m(1)),
        Err(NsError::AccessDenied)
    );
    assert_eq!(ns.bind(sys, "/svc", c(A), "/svc/x", m(1)), Ok(None));
    assert_eq!(ns.bind(sys, "svc", c(A), "svc/y", m(2)), Ok(None));
    assert_eq!(
        ns.unbind(sys, "/dev", c(A), "/svc/x"),
        Err(NsError::AccessDenied)
    );
}

#[test]
fn bind_on_a_derived_view_is_denied() {
    let (mut ns, sys) = Namespace::new();
    let view = ns.derive(sys, &["/svc"], &[]).unwrap();
    assert_eq!(
        ns.bind(view, "/", c(A), "/svc/x", m(1)),
        Err(NsError::AccessDenied)
    );
    // Even an exact copy of the system view is another view.
    let copy = ns.derive(sys, &["/"], &[]).unwrap();
    assert_eq!(
        ns.bind(copy, "/", c(A), "/svc/x", m(1)),
        Err(NsError::AccessDenied)
    );
    assert_eq!(
        ns.unbind(copy, "/", c(A), "/svc/x"),
        Err(NsError::AccessDenied)
    );
}

#[test]
fn derive_keep_dev_sees_a_later_bind_under_dev() {
    let (mut ns, sys) = Namespace::new();
    let view = ns.derive(sys, &["/dev"], &[]).unwrap();
    assert_eq!(ns.resolve(view, "/dev/kbd0"), Err(NsError::NotFound));
    assert_eq!(ns.bind(sys, "/dev", c(A), "/dev/kbd0", m(1)), Ok(None));
    assert_eq!(mount_at(&ns, view, "/dev/kbd0"), Ok((m(1), String::new())));
    // It sees nothing else.
    assert_eq!(names(&ns, view, "/"), vec![("dev".to_string(), Kind::Dir)]);
    assert_eq!(ns.resolve(view, "/svc"), Err(NsError::NotFound));
}

#[test]
fn derive_keep_kbd0_does_not_see_mouse0() {
    let (mut ns, sys) = Namespace::new();
    ns.bind(sys, "/dev", c(A), "/dev/kbd0", m(1)).unwrap();
    ns.bind(sys, "/dev", c(A), "/dev/mouse0", m(2)).unwrap();
    let view = ns.derive(sys, &["/dev/kbd0"], &[]).unwrap();
    assert_eq!(mount_at(&ns, view, "/dev/kbd0"), Ok((m(1), String::new())));
    assert_eq!(ns.resolve(view, "/dev/mouse0"), Err(NsError::NotFound));
    assert_eq!(
        names(&ns, view, "/dev"),
        vec![("kbd0".to_string(), Kind::Remote)]
    );
    // The plain directory made above the kept node is the view's own: later binds into the
    // system's /dev do not show in it.
    ns.bind(sys, "/dev", c(A), "/dev/blk0", m(3)).unwrap();
    assert_eq!(ns.resolve(view, "/dev/blk0"), Err(NsError::NotFound));
}

#[test]
fn derive_of_a_missing_path_is_not_found() {
    let (mut ns, sys) = Namespace::new();
    assert_eq!(ns.derive(sys, &["/nothing"], &[]), Err(NsError::NotFound));
    assert_eq!(ns.derive(sys, &["/svc/x"], &[]), Err(NsError::NotFound));
}

#[test]
fn keep_of_a_path_inside_a_mount_is_not_found() {
    let (mut ns, sys) = Namespace::new();
    ns.bind(sys, "/", c(A), "/boot", m(1)).unwrap();
    assert_eq!(ns.derive(sys, &["/boot/bin"], &[]), Err(NsError::NotFound));
    // The mount node itself can be kept.
    let view = ns.derive(sys, &["/boot"], &[]).unwrap();
    assert_eq!(mount_at(&ns, view, "/boot/bin"), Ok((m(1), "bin".into())));
}

#[test]
fn add_inside_a_kept_path_is_bad_path() {
    let (mut ns, sys) = Namespace::new();
    assert_eq!(
        ns.derive(sys, &["/svc"], &[("/svc/x", m(1))]),
        Err(NsError::BadPath)
    );
    assert_eq!(
        ns.derive(sys, &["/svc"], &[("/svc", m(1))]),
        Err(NsError::BadPath)
    );
    // A kept path inside an added one, or two adds inside each other, would mount over a
    // directory.
    ns.bind(sys, "/", c(A), "/svc/x", m(5)).unwrap();
    assert_eq!(
        ns.derive(sys, &["/svc/x"], &[("/svc", m(1))]),
        Err(NsError::BadPath)
    );
    assert_eq!(
        ns.derive(sys, &[], &[("/a", m(1)), ("/a/b", m(2))]),
        Err(NsError::BadPath)
    );
    assert_eq!(
        ns.derive(sys, &[], &[("/a", m(1)), ("/a", m(2))]),
        Err(NsError::BadPath)
    );
    assert_eq!(ns.derive(sys, &[], &[("/", m(1))]), Err(NsError::BadPath));
    // Next to a kept path is fine, and the add is the new view's only.
    let view = ns
        .derive(sys, &["/svc/x"], &[("/svc/y", m(1)), ("/data/z", m(2))])
        .unwrap();
    assert_eq!(mount_at(&ns, view, "/svc/y"), Ok((m(1), String::new())));
    assert_eq!(mount_at(&ns, view, "/data/z/q"), Ok((m(2), "q".into())));
    assert_eq!(ns.resolve(sys, "/svc/y"), Err(NsError::NotFound));
}

#[test]
fn keeps_svc_and_svc_x_together_are_bad_path() {
    let (mut ns, sys) = Namespace::new();
    ns.bind(sys, "/", c(A), "/svc/x", m(1)).unwrap();
    assert_eq!(
        ns.derive(sys, &["/svc", "/svc/x"], &[]),
        Err(NsError::BadPath)
    );
    assert_eq!(
        ns.derive(sys, &["/svc/x", "/svc"], &[]),
        Err(NsError::BadPath)
    );
    assert_eq!(ns.derive(sys, &["/svc", "svc"], &[]), Err(NsError::BadPath));
    assert_eq!(ns.derive(sys, &["/", "/dev"], &[]), Err(NsError::BadPath));
    // Siblings are fine.
    assert!(ns.derive(sys, &["/svc", "/dev"], &[]).is_ok());
}

#[test]
fn keep_root_copies_the_view() {
    let (mut ns, sys) = Namespace::new();
    ns.bind(sys, "/", c(A), "/boot", m(1)).unwrap();
    let copy = ns.derive(sys, &["/"], &[]).unwrap();
    assert_eq!(names(&ns, copy, "/"), names(&ns, sys, "/"));
    assert_eq!(mount_at(&ns, copy, "/boot/x"), Ok((m(1), "x".into())));
    // Linked live: later binds show.
    ns.bind(sys, "/", c(A), "/svc/late", m(2)).unwrap();
    assert_eq!(mount_at(&ns, copy, "/svc/late"), Ok((m(2), String::new())));
    // `""` is the root too.
    let copy2 = ns.derive(sys, &[""], &[]).unwrap();
    assert_eq!(mount_at(&ns, copy2, "/svc/late"), Ok((m(2), String::new())));
}

#[test]
fn keep_and_add_limits() {
    let (mut ns, sys) = Namespace::new();
    let paths: Vec<String> = (0..65).map(|i| format!("/svc/s{i}")).collect();
    for (i, p) in paths.iter().enumerate() {
        ns.bind(sys, "/", c(A), p, m(i as u64 + 1)).unwrap();
    }
    let keep: Vec<&str> = paths.iter().map(String::as_str).collect();
    assert!(ns.derive(sys, &keep[..64], &[]).is_ok());
    assert_eq!(ns.derive(sys, &keep, &[]), Err(NsError::BadMessage));
    let adds: Vec<String> = (0..15).map(|i| format!("/a{i}")).collect();
    let add: Vec<(&str, MountId)> = adds
        .iter()
        .enumerate()
        .map(|(i, p)| (p.as_str(), m(100 + i as u64)))
        .collect();
    assert!(ns.derive(sys, &[], &add[..14]).is_ok());
    assert_eq!(ns.derive(sys, &[], &add), Err(NsError::BadMessage));
}

#[test]
fn a_derived_view_cannot_reach_what_its_parent_could_not() {
    let (mut ns, sys) = Namespace::new();
    ns.bind(sys, "/", c(A), "/svc/a", m(1)).unwrap();
    ns.bind(sys, "/", c(A), "/dev/kbd0", m(2)).unwrap();
    let parent = ns.derive(sys, &["/svc/a"], &[]).unwrap();
    assert_eq!(ns.derive(parent, &["/dev"], &[]), Err(NsError::NotFound));
    assert_eq!(
        ns.derive(parent, &["/dev/kbd0"], &[]),
        Err(NsError::NotFound)
    );
    let child = ns.derive(parent, &["/"], &[]).unwrap();
    assert_eq!(mount_at(&ns, child, "/svc/a"), Ok((m(1), String::new())));
    assert_eq!(ns.resolve(child, "/dev"), Err(NsError::NotFound));
    assert_eq!(names(&ns, child, "/"), vec![("svc".to_string(), Kind::Dir)]);
    // What the parent added, the child can keep.
    let with_add = ns.derive(sys, &[], &[("/x", m(3))]).unwrap();
    let grandchild = ns.derive(with_add, &["/x"], &[]).unwrap();
    assert_eq!(mount_at(&ns, grandchild, "/x"), Ok((m(3), String::new())));
}

#[test]
fn release_view_returns_exactly_the_unreferenced_mounts() {
    let (mut ns, sys) = Namespace::new();
    ns.bind(sys, "/", c(A), "/svc/x", m(1)).unwrap();
    let view = ns
        .derive(sys, &["/svc/x"], &[("/extra", m(2)), ("/more/y", m(3))])
        .unwrap();
    // A second view links one of the first's adds.
    let second = ns.derive(view, &["/extra"], &[]).unwrap();
    let mut freed = ns.release_view(view);
    freed.sort();
    assert_eq!(freed, vec![m(3)]);
    assert_eq!(mount_at(&ns, second, "/extra"), Ok((m(2), String::new())));
    assert_eq!(ns.release_view(second), vec![m(2)]);
    // The system's own mount stays.
    assert_eq!(mount_at(&ns, sys, "/svc/x"), Ok((m(1), String::new())));
    // A released view is gone; releasing it again (or the system view) frees nothing.
    assert_eq!(ns.resolve(view, "/"), Err(NsError::NotFound));
    assert!(ns.release_view(view).is_empty());
    assert!(ns.release_view(sys).is_empty());
    assert!(is_dir(&ns, sys, "/svc"));
    // A dead add is not returned: it has nothing to close.
    let dead = ns.derive(sys, &[], &[("/d", m(4))]).unwrap();
    ns.mount_dead(m(4));
    assert!(ns.release_view(dead).is_empty());
}

#[test]
fn release_view_frees_its_nodes() {
    let (mut ns, sys) = Namespace::new();
    ns.bind(sys, "/", c(A), "/svc/x", m(1)).unwrap();
    let before = ns.node_count();
    for round in 0..100 {
        let view = ns
            .derive(sys, &["/svc/x", "/dev"], &[("/a/b/c", m(10 + round))])
            .unwrap();
        assert_eq!(ns.release_view(view), vec![m(10 + round)]);
    }
    assert_eq!(ns.node_count(), before);
}

#[test]
fn read_dir_pages_with_a_cursor() {
    let (mut ns, sys) = Namespace::new();
    let mut expect: Vec<String> = (0..100)
        .map(|i| format!("{i:03}-{}", "n".repeat(60)))
        .collect();
    for (i, name) in expect.iter().enumerate() {
        ns.bind(sys, "/", c(A), &format!("/svc/{name}"), m(i as u64 + 1))
            .unwrap();
    }
    expect.sort();
    let Ok(Resolved::Dir(svc)) = ns.resolve(sys, "/svc") else {
        panic!()
    };
    let (mut cursor, mut seen, mut pages) = (0, Vec::new(), 0);
    loop {
        let (entries, next) = ns.read_dir(svc, cursor, 1000);
        let bytes: usize = entries
            .iter()
            .map(|(n, _)| n.len() + dir::ENTRY_OVERHEAD)
            .sum();
        assert!(bytes <= 1000);
        assert!(!entries.is_empty());
        assert!(entries.iter().all(|(_, k)| *k == Kind::Remote));
        seen.extend(entries.into_iter().map(|(n, _)| n));
        pages += 1;
        if next == 0 {
            break;
        }
        cursor = next;
    }
    assert_eq!(seen, expect);
    assert!(pages > 1);
    // A cursor past the end is the end.
    assert_eq!(ns.read_dir(svc, 5000, 1000), (Vec::new(), 0));
    assert_eq!(Kind::Remote.wire(), kind::REMOTE);
    assert_eq!(Kind::Dir.wire(), kind::DIR);
}

#[test]
fn unbind_leaves_a_dead_node_that_a_later_bind_revives() {
    let (mut ns, sys) = Namespace::new();
    ns.bind(sys, "/svc", c(A), "/svc/x", m(1)).unwrap();
    let view = ns.derive(sys, &["/svc"], &[]).unwrap();
    let kept = ns.derive(sys, &["/svc/x"], &[]).unwrap();
    assert_eq!(ns.unbind(sys, "/svc", c(A), "/svc/x"), Ok(m(1)));
    for v in [sys, view, kept] {
        assert_eq!(ns.resolve(v, "/svc/x"), Err(NsError::Unavailable));
        assert_eq!(ns.resolve(v, "/svc/x/deeper"), Err(NsError::Unavailable));
    }
    assert_eq!(
        names(&ns, sys, "/svc"),
        vec![("x".to_string(), Kind::Remote)]
    );
    assert_eq!(
        ns.unbind(sys, "/svc", c(A), "/svc/x"),
        Err(NsError::Unavailable)
    );
    // Revived: the same node, seen through both derived views.
    assert_eq!(ns.bind(sys, "/svc", c(A), "/svc/x", m(2)), Ok(None));
    for v in [sys, view, kept] {
        assert_eq!(mount_at(&ns, v, "/svc/x"), Ok((m(2), String::new())));
    }
    assert_eq!(ns.unbind(sys, "/svc", c(A), "/svc"), Err(NsError::BadPath));
    assert_eq!(
        ns.unbind(sys, "/svc", c(A), "/svc/none"),
        Err(NsError::NotFound)
    );
}

#[test]
fn a_mount_whose_server_closed_is_dead_until_rebound() {
    let (mut ns, sys) = Namespace::new();
    ns.bind(sys, "/", c(A), "/svc/x", m(1)).unwrap();
    ns.mount_dead(m(1));
    assert_eq!(ns.resolve(sys, "/svc/x"), Err(NsError::Unavailable));
    // Its owner may bind it again; nothing is returned to close.
    assert_eq!(ns.bind(sys, "/", c(A), "/svc/x", m(2)), Ok(None));
    assert_eq!(mount_at(&ns, sys, "/svc/x"), Ok((m(2), String::new())));
    // An unknown or repeated id does nothing.
    ns.mount_dead(m(1));
    ns.mount_dead(m(99));
    assert_eq!(mount_at(&ns, sys, "/svc/x"), Ok((m(2), String::new())));
}

#[test]
fn a_rebind_by_another_owner_is_denied_until_the_owner_closes() {
    let (mut ns, sys) = Namespace::new();
    ns.bind(sys, "/svc", c(A), "/svc/x", m(1)).unwrap();
    assert_eq!(
        ns.bind(sys, "/svc", c(B), "/svc/x", m(2)),
        Err(NsError::AccessDenied)
    );
    assert_eq!(
        ns.unbind(sys, "/svc", c(B), "/svc/x"),
        Err(NsError::AccessDenied)
    );
    // Dead but still owned: still denied.
    ns.mount_dead(m(1));
    assert_eq!(
        ns.bind(sys, "/svc", c(B), "/svc/x", m(2)),
        Err(NsError::AccessDenied)
    );
    ns.bind(sys, "/svc", c(A), "/svc/x", m(3)).unwrap();
    ns.bind(sys, "/svc", c(A), "/svc/y", m(4)).unwrap();
    let mut closed = ns.owner_closed(c(A));
    closed.sort();
    assert_eq!(closed, vec![m(3), m(4)]);
    assert_eq!(ns.resolve(sys, "/svc/x"), Err(NsError::Unavailable));
    assert!(ns.owner_closed(c(A)).is_empty());
    assert_eq!(ns.bind(sys, "/svc", c(B), "/svc/x", m(5)), Ok(None));
    assert_eq!(mount_at(&ns, sys, "/svc/x"), Ok((m(5), String::new())));
    assert_eq!(
        ns.bind(sys, "/svc", c(A), "/svc/x", m(6)),
        Err(NsError::AccessDenied)
    );
}

#[test]
fn view_size_counts_the_views_own_nodes() {
    let (mut ns, sys) = Namespace::new();
    ns.bind(sys, "/", c(A), "/svc/x", m(1)).unwrap();
    let small = ns.derive(sys, &["/svc/x"], &[]).unwrap();
    let copy = ns.derive(sys, &["/"], &[]).unwrap();
    let deep: String = (0..200).map(|i| format!("/d{i}")).collect();
    let big = ns.derive(sys, &[], &[(&deep, m(2))]).unwrap();
    assert!(ns.view_size(copy) > 0);
    assert!(ns.view_size(small) > ns.view_size(copy));
    assert!(ns.view_size(small) < 4096);
    assert!(ns.view_size(big) > 4096 * 3, "{}", ns.view_size(big));
}

#[test]
fn errors_map_to_protocol_statuses() {
    assert_eq!(NsError::NotFound.status(), NOT_FOUND);
    assert_eq!(NsError::NotDir.status(), sumi_proto::NOT_DIR);
    assert_eq!(NsError::BadPath.status(), BAD_PATH);
    assert_eq!(
        NsError::AccessDenied.status(),
        from_error(Error::AccessDenied)
    );
    assert_eq!(NsError::Unavailable.status(), UNAVAILABLE);
    assert_eq!(NsError::BadMessage.status(), BAD_MESSAGE);
}

#[test]
fn per_pid_counts_up_to_its_cap() {
    let mut p = PerPid::new(3);
    assert!(p.try_add(7) && p.try_add(7) && p.try_add(7));
    assert!(!p.try_add(7));
    assert!(p.try_add(8));
    assert_eq!(p.count(7), 3);
    p.remove(7);
    assert!(p.try_add(7));
    for _ in 0..3 {
        p.remove(7);
    }
    assert_eq!(p.count(7), 0);
    // A removal below zero does nothing, and an emptied pid leaves no entry behind.
    p.remove(7);
    assert_eq!(p.count(7), 0);
    p.remove(8);
    assert_eq!(p.pids(), 0);
    assert_eq!(CONNECTIONS_PER_PID, 64);
    assert_eq!(MAX_CLIENT_CONNECTIONS, 3072);
}

// ---- `ma`'s request handler ----

const MA: u64 = 10;
const CLIENT: u64 = 20;

fn stamp(pid: u64) -> Stamp {
    Stamp {
        pid,
        uid: 0,
        gid: 0,
        ngroups: 0,
        groups: [0; MAX_GROUPS],
    }
}

/// Deposits that succeed while `pages` are left, recording what was taken and freed.
struct FakeDeposits {
    pages: u64,
    next: u64,
    taken: Vec<(DepositId, u64)>,
    quotas: Vec<Handle>,
}

impl FakeDeposits {
    fn new(pages: u64) -> FakeDeposits {
        FakeDeposits {
            pages,
            next: 1,
            taken: Vec::new(),
            quotas: Vec::new(),
        }
    }
}

impl Deposits for FakeDeposits {
    fn take(&mut self, quota: Handle, pages: u64) -> Result<DepositId, Status> {
        self.quotas.push(quota);
        if pages > self.pages {
            return Err(from_error(Error::NoMemory));
        }
        self.pages -= pages;
        let id = DepositId::new(self.next);
        self.next += 1;
        self.taken.push((id, pages));
        Ok(id)
    }
}

/// Handles carried by test messages: fresh, distinct values.
struct Handles(u32);

impl Handles {
    fn take(&mut self, n: usize) -> Vec<Handle> {
        (0..n)
            .map(|_| {
                self.0 += 1;
                Handle(self.0)
            })
            .collect()
    }
}

/// A state with `/boot` mounted (mount from `boot`), the admin connection, and a plain
/// connection to the system root opened by `CLIENT`.
struct Fixture {
    st: State,
    admin: ConnId,
    plain: ConnId,
    boot: MountId,
    hs: Handles,
    deposits: FakeDeposits,
}

fn fixture() -> Fixture {
    let mut st = State::new(MA);
    let admin = st.admin();
    let mut hs = Handles(1000);
    let boot_h = hs.take(1)[0];
    let effects = st.mount_boot(admin, boot_h);
    let boot = match effects.as_slice() {
        [Effect::Mount { mount, node }] if *node == boot_h => *mount,
        other => panic!("{other:?}"),
    };
    let mut f = Fixture {
        st,
        admin,
        plain: c(0),
        boot,
        hs,
        deposits: FakeDeposits::new(1 << 20),
    };
    let (plain, _) = f.open_dir(admin, "", CLIENT);
    f.plain = plain;
    f
}

impl Fixture {
    fn send(&mut self, conn: ConnId, msg: &[u8], pid: u64, handles: &[Handle]) -> Vec<Effect> {
        self.st
            .handle(conn, msg, &stamp(pid), handles, &mut self.deposits)
    }

    /// Opens `path` on `conn` as `pid`, expecting a directory of `ma`: the new connection.
    fn open_dir(&mut self, conn: ConnId, path: &str, pid: u64) -> (ConnId, Handle) {
        let end = self.hs.take(1)[0];
        let effects = self.send(conn, &open_msg(0, path, None), pid, &[end]);
        match effects.as_slice() {
            [
                Effect::Accept {
                    conn,
                    end: e,
                    kind: Some(k),
                },
            ] if *e == end && *k == kind::DIR => (*conn, end),
            other => panic!("open {path:?}: {other:?}"),
        }
    }

    /// A request with a status reply (txid 7): its status, and the other effects.
    fn status_call(
        &mut self,
        conn: ConnId,
        msg: &[u8],
        pid: u64,
        handles: &[Handle],
    ) -> (Status, Vec<Effect>) {
        let mut msg = msg.to_vec();
        msg[..4].copy_from_slice(&7u32.to_le_bytes());
        let mut effects = self.send(conn, &msg, pid, handles);
        let i = effects
            .iter()
            .position(|e| matches!(e, Effect::Send { conn: to, .. } if *to == conn))
            .unwrap_or_else(|| panic!("no reply: {effects:?}"));
        let Effect::Send { bytes, .. } = effects.remove(i) else {
            unreachable!()
        };
        assert_eq!(bytes.len(), HEADER_LEN);
        let h = Header::decode(&bytes).unwrap();
        assert_eq!(h.txid, 7);
        assert_eq!(h.ordinal, Header::decode(&msg).unwrap().ordinal);
        (h.status, effects)
    }
}

fn open_msg(flags: u32, path: &str, on_behalf_of: Option<Stamp>) -> Vec<u8> {
    let mut buf = vec![0u8; 2048];
    let n = Open {
        flags,
        path,
        on_behalf_of,
    }
    .encode(&mut buf)
    .unwrap();
    buf.truncate(n);
    buf
}

fn encode(f: impl FnOnce(&mut [u8]) -> Result<usize, Status>) -> Vec<u8> {
    let mut buf = vec![0u8; 1 << 17];
    let n = f(&mut buf).unwrap();
    buf.truncate(n);
    buf
}

fn bind_msg(path: &str) -> Vec<u8> {
    encode(|b| Bind { path }.encode(b))
}

fn unbind_msg(path: &str) -> Vec<u8> {
    encode(|b| Unbind { path }.encode(b))
}

fn scope_msg(scope: &str) -> Vec<u8> {
    encode(|b| BindScope { scope }.encode(b))
}

fn derive_msg(keep: &[&str], add: &[&str]) -> Vec<u8> {
    encode(|b| {
        Derive {
            keep: keep.to_vec(),
            add: add.to_vec(),
        }
        .encode(b)
    })
}

fn read_dir_msg(cursor: u32) -> Vec<u8> {
    encode(|b| ReadDir { cursor }.encode(b))
}

#[test]
fn open_serves_a_directory_or_forwards_into_a_mount() {
    let mut f = fixture();
    let (svc, _) = f.open_dir(f.plain, "/svc", CLIENT);
    // Relative to a subdirectory there is no leading slash.
    let end = f.hs.take(1)[0];
    let effects = f.send(svc, &open_msg(0, "/x", None), CLIENT, &[end]);
    assert_eq!(
        effects,
        vec![Effect::OnOpen {
            end,
            status: BAD_PATH,
            kind: 0
        }]
    );
    // A forward carries the client's stamp and the rest of the path; whatever on_behalf_of
    // the client wrote is replaced.
    let end = f.hs.take(1)[0];
    let lie = Some(stamp(1));
    let effects = f.send(f.plain, &open_msg(NODE, "/boot/bin/x", lie), CLIENT, &[end]);
    let [
        Effect::Forward {
            mount,
            bytes,
            end: e,
        },
    ] = effects.as_slice()
    else {
        panic!("{effects:?}")
    };
    assert_eq!((*mount, *e), (f.boot, end));
    let fwd = Open::decode(bytes).unwrap();
    assert_eq!(fwd.path, "bin/x");
    assert_eq!(fwd.flags, NODE);
    assert_eq!(fwd.on_behalf_of.unwrap().pid, CLIENT);
    // Missing: NOT_FOUND on the server end.
    let end = f.hs.take(1)[0];
    let effects = f.send(f.plain, &open_msg(0, "/svc/none", None), CLIENT, &[end]);
    assert_eq!(
        effects,
        vec![Effect::OnOpen {
            end,
            status: NOT_FOUND,
            kind: 0
        }]
    );
}

#[test]
fn an_open_forwarded_to_ma_itself_counts_for_its_on_behalf_of() {
    let mut f = fixture();
    // An open stamped with ma's own pid came through a mount: its on_behalf_of is trusted,
    // and passed on.
    let end = f.hs.take(1)[0];
    let effects = f.send(
        f.plain,
        &open_msg(0, "/boot/a", Some(stamp(33))),
        MA,
        &[end],
    );
    let [Effect::Forward { bytes, .. }] = effects.as_slice() else {
        panic!("{effects:?}")
    };
    assert_eq!(Open::decode(bytes).unwrap().on_behalf_of.unwrap().pid, 33);
    // And it is pid 33's connection that counts.
    for _ in 0..CONNECTIONS_PER_PID {
        f.open_dir(f.plain, "/svc", 33);
    }
    let end = f.hs.take(1)[0];
    let effects = f.send(f.plain, &open_msg(0, "/svc", Some(stamp(33))), MA, &[end]);
    assert_eq!(
        effects,
        vec![Effect::OnOpen {
            end,
            status: from_error(Error::NoMemory),
            kind: 0
        }]
    );
    // Anyone else may still open.
    f.open_dir(f.plain, "/svc", 34);
}

#[test]
fn directory_connections_per_pid_are_capped() {
    let mut f = fixture();
    // The fixture's plain connection is CLIENT's first.
    let mut conns = Vec::new();
    for _ in 1..CONNECTIONS_PER_PID {
        conns.push(f.open_dir(f.plain, "", CLIENT).0);
    }
    let end = f.hs.take(1)[0];
    let effects = f.send(f.plain, &open_msg(0, "", None), CLIENT, &[end]);
    assert_eq!(
        effects,
        vec![Effect::OnOpen {
            end,
            status: from_error(Error::NoMemory),
            kind: 0
        }]
    );
    // A bind scope connection counts too.
    let end = f.hs.take(1)[0];
    let (status, rest) = f.status_call(f.admin, &scope_msg("/svc"), CLIENT, &[end]);
    assert_eq!(status, from_error(Error::NoMemory));
    assert_eq!(rest, vec![Effect::Close(end)]);
    // Closing one makes room.
    assert!(f.st.conn_closed(conns[0]).is_empty());
    f.open_dir(f.plain, "", CLIENT);
}

#[test]
fn client_connections_are_capped_in_all() {
    let mut f = fixture();
    let mut pid = 1000;
    let mut opened = 1; // the fixture's plain connection
    while opened < MAX_CLIENT_CONNECTIONS {
        for _ in 0..CONNECTIONS_PER_PID.min(MAX_CLIENT_CONNECTIONS - opened) {
            f.open_dir(f.plain, "", pid);
            opened += 1;
        }
        pid += 1;
    }
    let end = f.hs.take(1)[0];
    let effects = f.send(f.plain, &open_msg(0, "", None), pid + 1, &[end]);
    assert_eq!(
        effects,
        vec![Effect::OnOpen {
            end,
            status: from_error(Error::NoMemory),
            kind: 0
        }]
    );
}

#[test]
fn read_dir_replies_with_entries() {
    let mut f = fixture();
    let mut msg = read_dir_msg(0);
    msg[..4].copy_from_slice(&9u32.to_le_bytes());
    let effects = f.send(f.plain, &msg, CLIENT, &[]);
    let [Effect::Send { conn, bytes }] = effects.as_slice() else {
        panic!("{effects:?}")
    };
    assert_eq!(*conn, f.plain);
    let h = Header::decode(bytes).unwrap();
    assert_eq!((h.txid, h.ordinal, h.status), (9, dir::READ_DIR, OK));
    let reply = ReadDirReply::decode(bytes).unwrap();
    assert_eq!(reply.next_cursor, 0);
    let names: Vec<(&str, u32)> = reply.entries.iter().map(|e| (e.name, e.kind)).collect();
    assert_eq!(
        names,
        vec![
            ("boot", kind::REMOTE),
            ("dev", kind::DIR),
            ("svc", kind::DIR)
        ]
    );
}

#[test]
fn derive_takes_a_deposit_and_frees_it_with_the_view() {
    let mut f = fixture();
    let [end, quota, add] = f.hs.take(3)[..] else {
        unreachable!()
    };
    let (status, effects) = f.status_call(
        f.admin,
        &derive_msg(&["/svc"], &["/extra"]),
        CLIENT,
        &[end, quota, add],
    );
    assert_eq!(status, OK);
    assert_eq!(f.deposits.quotas, vec![quota]);
    assert_eq!(f.deposits.taken.len(), 1);
    assert_eq!(f.deposits.taken[0].1, 1);
    let deposit = f.deposits.taken[0].0;
    let [
        Effect::Mount { mount, node },
        Effect::Accept {
            conn: view,
            end: e,
            kind: None,
        },
    ] = effects.as_slice()
    else {
        panic!("{effects:?}")
    };
    assert_eq!((*node, *e), (add, end));
    let (view, add_mount) = (*view, *mount);
    // The view sees /svc and /extra, not /boot.
    let probe = f.hs.take(1)[0];
    let effects = f.send(view, &open_msg(0, "/boot", None), CLIENT, &[probe]);
    assert_eq!(
        effects,
        vec![Effect::OnOpen {
            end: probe,
            status: NOT_FOUND,
            kind: 0
        }]
    );
    let (sub, _) = f.open_dir(view, "/svc", CLIENT);
    // The view lives while any of its connections does.
    assert!(f.st.conn_closed(view).is_empty());
    let mut effects = f.st.conn_closed(sub);
    effects.sort_by_key(|e| format!("{e:?}"));
    assert_eq!(
        effects,
        vec![Effect::FreeDeposit(deposit), Effect::Unmount(add_mount)]
    );
}

#[test]
fn derive_pays_for_the_views_size() {
    let mut f = fixture();
    let deep: String = (0..200).map(|i| format!("/d{i}")).collect();
    let [end, quota, add] = f.hs.take(3)[..] else {
        unreachable!()
    };
    let (status, _) = f.status_call(
        f.admin,
        &derive_msg(&[], &[&deep]),
        CLIENT,
        &[end, quota, add],
    );
    assert_eq!(status, OK);
    assert!(f.deposits.taken[0].1 > 1, "{:?}", f.deposits.taken);
}

#[test]
fn a_failed_derive_closes_the_new_end_and_the_adds() {
    let mut f = fixture();
    f.deposits.pages = 0;
    let [end, quota, add] = f.hs.take(3)[..] else {
        unreachable!()
    };
    let (status, mut effects) = f.status_call(
        f.admin,
        &derive_msg(&["/svc"], &["/extra"]),
        CLIENT,
        &[end, quota, add],
    );
    assert_eq!(status, from_error(Error::NoMemory));
    effects.sort_by_key(|e| format!("{e:?}"));
    assert_eq!(effects, vec![Effect::Close(end), Effect::Close(add)]);
    assert_eq!(f.deposits.quotas, vec![quota]);
    // A derive that fails in the tree closes the quota as well.
    let [end, quota] = f.hs.take(2)[..] else {
        unreachable!()
    };
    let (status, mut effects) =
        f.status_call(f.admin, &derive_msg(&["/none"], &[]), CLIENT, &[end, quota]);
    assert_eq!(status, NOT_FOUND);
    effects.sort_by_key(|e| format!("{e:?}"));
    assert_eq!(effects, vec![Effect::Close(end), Effect::Close(quota)]);
    // Only on a view root.
    let (svc, _) = f.open_dir(f.admin, "/svc", CLIENT);
    let [end, quota] = f.hs.take(2)[..] else {
        unreachable!()
    };
    let (status, _) = f.status_call(svc, &derive_msg(&[], &[]), CLIENT, &[end, quota]);
    assert_eq!(status, UNSUPPORTED);
}

#[test]
fn views_per_pid_are_capped() {
    let mut f = fixture();
    for _ in 0..CONNECTIONS_PER_PID {
        let h = f.hs.take(2);
        let (status, _) = f.status_call(f.admin, &derive_msg(&["/svc"], &[]), CLIENT, &h);
        assert_eq!(status, OK);
    }
    let h = f.hs.take(2);
    let (status, mut effects) = f.status_call(f.admin, &derive_msg(&["/svc"], &[]), CLIENT, &h);
    assert_eq!(status, from_error(Error::NoMemory));
    effects.sort_by_key(|e| format!("{e:?}"));
    assert_eq!(effects, vec![Effect::Close(h[0]), Effect::Close(h[1])]);
    assert_eq!(f.deposits.taken.len(), CONNECTIONS_PER_PID);
}

#[test]
fn bind_unbind_and_scopes() {
    let mut f = fixture();
    let node = f.hs.take(1)[0];
    let (status, effects) = f.status_call(f.admin, &bind_msg("/svc/x"), CLIENT, &[node]);
    assert_eq!(status, OK);
    let [
        Effect::Mount {
            mount: first,
            node: n,
        },
    ] = effects.as_slice()
    else {
        panic!("{effects:?}")
    };
    assert_eq!(*n, node);
    let first = *first;
    // A /svc scope connection, then a bind outside it.
    let end = f.hs.take(1)[0];
    let (status, effects) = f.status_call(f.admin, &scope_msg("/svc"), CLIENT, &[end]);
    assert_eq!(status, OK);
    let [
        Effect::Accept {
            conn: scoped,
            kind: None,
            ..
        },
    ] = effects.as_slice()
    else {
        panic!("{effects:?}")
    };
    let scoped = *scoped;
    let node = f.hs.take(1)[0];
    let (status, effects) = f.status_call(scoped, &bind_msg("/dev/y"), CLIENT, &[node]);
    assert_eq!(status, from_error(Error::AccessDenied));
    assert_eq!(effects, vec![Effect::Close(node)]);
    // /svc/x belongs to the admin connection.
    let node = f.hs.take(1)[0];
    let (status, _) = f.status_call(scoped, &bind_msg("/svc/x"), CLIENT, &[node]);
    assert_eq!(status, from_error(Error::AccessDenied));
    // A scope can only narrow.
    let end = f.hs.take(1)[0];
    let (status, effects) = f.status_call(scoped, &scope_msg("/dev"), CLIENT, &[end]);
    assert_eq!(status, from_error(Error::AccessDenied));
    assert_eq!(effects, vec![Effect::Close(end)]);
    let end = f.hs.take(1)[0];
    let (status, _) = f.status_call(scoped, &scope_msg("/svc/deeper"), CLIENT, &[end]);
    assert_eq!(status, OK);
    // The owner rebinds in place; unbinds.
    let node = f.hs.take(1)[0];
    let (status, effects) = f.status_call(f.admin, &bind_msg("/svc/x"), CLIENT, &[node]);
    assert_eq!(status, OK);
    let [Effect::Mount { mount: second, .. }, Effect::Unmount(old)] = effects.as_slice() else {
        panic!("{effects:?}")
    };
    assert_eq!(*old, first);
    let second = *second;
    let (status, effects) = f.status_call(f.admin, &unbind_msg("/svc/x"), CLIENT, &[]);
    assert_eq!(status, OK);
    assert_eq!(effects, vec![Effect::Unmount(second)]);
    // The scoped connection binds its own; when it closes, its mounts die.
    let node = f.hs.take(1)[0];
    let (status, effects) = f.status_call(scoped, &bind_msg("/svc/z"), CLIENT, &[node]);
    assert_eq!(status, OK);
    let [Effect::Mount { mount: z, .. }] = effects.as_slice() else {
        panic!("{effects:?}")
    };
    let z = *z;
    assert_eq!(f.st.conn_closed(scoped), vec![Effect::Unmount(z)]);
    let probe = f.hs.take(1)[0];
    let effects = f.send(f.plain, &open_msg(0, "/svc/z", None), CLIENT, &[probe]);
    assert_eq!(
        effects,
        vec![Effect::OnOpen {
            end: probe,
            status: UNAVAILABLE,
            kind: 0
        }]
    );
}

#[test]
fn a_mount_whose_server_closed_answers_unavailable() {
    let mut f = fixture();
    let effects = f.st.mount_closed(f.boot);
    assert_eq!(effects, vec![Effect::Unmount(f.boot)]);
    let end = f.hs.take(1)[0];
    let effects = f.send(f.plain, &open_msg(0, "/boot/hello", None), CLIENT, &[end]);
    assert_eq!(
        effects,
        vec![Effect::OnOpen {
            end,
            status: UNAVAILABLE,
            kind: 0
        }]
    );
    // A second report changes nothing.
    assert!(f.st.mount_closed(f.boot).is_empty());
}

// ---- Review Focus 4: hostile requests ----

/// Makes a well-formed message and the number of handles it should carry.
type Generator = fn(&mut Rng) -> (Vec<u8>, usize);

/// Hostile messages generated per seed.
const HOSTILE_INPUTS: usize = 10_000;

/// xorshift64*: deterministic, so a failure reproduces.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.next() as u8).collect()
    }

    /// A valid path of a few components.
    fn path(&mut self) -> String {
        let parts = ["svc", "dev", "boot", "x", "kbd0", "a", "b"];
        let n = 1 + self.below(4);
        (0..n)
            .map(|_| format!("/{}", parts[self.below(parts.len())]))
            .collect()
    }

    /// A path with at least one bad component.
    fn bad_path(&mut self) -> String {
        let bad = ["..", ".", "", "a\0b"];
        let mut p = self.path();
        match self.below(4) {
            0 => p.push('/'),
            1 => p = format!("//{p}"),
            2 => p.push_str(&format!("/{}", "n".repeat(256))),
            _ => p.push_str(&format!("/{}", bad[self.below(bad.len())])),
        }
        if self.below(2) == 0 {
            p.push_str(&self.path());
        }
        p
    }
}

/// Whether an effect does something on the client's behalf (rather than refuse).
fn succeeds(e: &Effect) -> bool {
    matches!(
        e,
        Effect::Accept { .. } | Effect::Forward { .. } | Effect::Mount { .. }
    )
}

/// The handles an effect disposes of.
fn disposed(e: &Effect) -> Option<Handle> {
    match e {
        Effect::Close(h) => Some(*h),
        Effect::OnOpen { end, .. } | Effect::Accept { end, .. } | Effect::Forward { end, .. } => {
            Some(*end)
        }
        Effect::Mount { node, .. } => Some(*node),
        _ => None,
    }
}

/// The status of an error effect: a reply on `conn` that is not OK, or an `OnOpen` refusal.
fn error_status(e: &Effect, conn: ConnId) -> Option<Status> {
    match e {
        Effect::Send { conn: to, bytes } if *to == conn => {
            let h = Header::decode(bytes).ok()?;
            (h.status != OK && bytes.len() == HEADER_LEN).then_some(h.status)
        }
        Effect::OnOpen { status, .. } if *status != OK => Some(*status),
        _ => None,
    }
}

/// Feeds `msg` with `handles` to `conn`. Checks: nothing succeeds, every handle is disposed
/// of exactly once (closed, or answered on and closed), and — unless it is an `Open` without
/// a server end, which spec §11.5 answers with nothing — there is exactly one error. Returns
/// the error.
fn hostile(f: &mut Fixture, conn: ConnId, msg: &[u8], handles: &[Handle]) -> Option<Status> {
    let effects = f.send(conn, msg, CLIENT, handles);
    let what = || format!("message {msg:02x?} with {handles:?}: {effects:?}");
    assert!(!effects.iter().any(succeeds), "{}", what());
    let mut gone: Vec<Handle> = effects.iter().filter_map(disposed).collect();
    gone.sort_by_key(|h| h.0);
    let mut want = handles.to_vec();
    want.sort_by_key(|h| h.0);
    assert_eq!(gone, want, "{}", what());
    let errors: Vec<Status> = effects
        .iter()
        .filter_map(|e| error_status(e, conn))
        .collect();
    let open_without_end =
        handles.is_empty() && Header::decode(msg).is_ok_and(|h| h.ordinal == dir::OPEN);
    if open_without_end {
        assert!(effects.is_empty(), "{}", what());
        return None;
    }
    assert_eq!(errors.len(), 1, "{}", what());
    // Nothing else is said: no reply on another connection, no stray effect.
    assert!(
        effects
            .iter()
            .all(|e| matches!(e, Effect::Close(_)) || error_status(e, conn).is_some()),
        "{}",
        what()
    );
    Some(errors[0])
}

/// A raw header with `ordinal` and `flags`, then `body`.
fn raw(ordinal: u32, flags: u32, body: &[u8]) -> Vec<u8> {
    let mut m = Vec::new();
    m.extend_from_slice(&5u32.to_le_bytes());
    m.extend_from_slice(&ordinal.to_le_bytes());
    m.extend_from_slice(&0i32.to_le_bytes());
    m.extend_from_slice(&flags.to_le_bytes());
    m.extend_from_slice(body);
    m
}

/// After the abuse, the state still serves: an open of `/svc` works on the plain
/// connection, a forward into `/boot` works, and a read of the root lists it.
fn still_serves(f: &mut Fixture) {
    let (svc, _) = f.open_dir(f.plain, "/svc", CLIENT + 1);
    assert!(f.st.conn_closed(svc).is_empty());
    let end = f.hs.take(1)[0];
    let effects = f.send(f.plain, &open_msg(0, "/boot/hello", None), CLIENT, &[end]);
    assert!(matches!(effects.as_slice(), [Effect::Forward { mount, .. }] if *mount == f.boot));
    let effects = f.send(f.plain, &read_dir_msg(0), CLIENT, &[]);
    let [Effect::Send { bytes, .. }] = effects.as_slice() else {
        panic!("{effects:?}")
    };
    let reply = ReadDirReply::decode(bytes).unwrap();
    for name in ["boot", "dev", "svc"] {
        assert!(reply.entries.iter().any(|e| e.name == name), "{reply:?}");
    }
}

#[test]
fn ns_hostile_requests() {
    let mut f = fixture();
    let (plain, admin) = (f.plain, f.admin);
    let mut h = Handles(5000);

    // The fixed list.
    // A truncated header.
    assert_eq!(hostile(&mut f, plain, &[1, 0, 0], &[]), Some(BAD_MESSAGE));
    let one = h.take(1);
    assert_eq!(
        hostile(&mut f, plain, &[1, 0, 0, 0, 1], &one),
        Some(BAD_MESSAGE)
    );
    // An unknown ordinal.
    assert_eq!(
        hostile(&mut f, plain, &raw(9999, 0, &[1, 2, 3]), &[]),
        Some(UNSUPPORTED)
    );
    let two = h.take(2);
    assert_eq!(
        hostile(&mut f, admin, &raw(dir::ON_OPEN, 0, &[0; 4]), &two),
        Some(UNSUPPORTED)
    );
    // Flags in the header.
    assert_eq!(
        hostile(&mut f, plain, &raw(dir::READ_DIR, 1, &[0; 4]), &[]),
        Some(BAD_MESSAGE)
    );
    // A path length past the end of the buffer: Bind, Open.
    let mut body = Vec::new();
    body.extend_from_slice(&200u16.to_le_bytes());
    body.extend_from_slice(b"/svc/x");
    let one = h.take(1);
    assert_eq!(
        hostile(&mut f, admin, &raw(dir::BIND, 0, &body), &one),
        Some(BAD_MESSAGE)
    );
    let mut open = open_msg(0, "/svc", None);
    let len = open.len();
    open[len - 6..len - 4].copy_from_slice(&900u16.to_le_bytes());
    let one = h.take(1);
    assert_eq!(hostile(&mut f, plain, &open, &one), Some(BAD_MESSAGE));
    // `..` and other bad paths, in every request that takes a path.
    for (conn, msg, n) in [
        (plain, open_msg(0, "/svc/../boot", None), 1),
        (plain, open_msg(0, "/svc/./x", None), 1),
        (admin, bind_msg("/svc/../dev/x"), 1),
        (admin, unbind_msg("/svc/.."), 0),
        (admin, scope_msg("/svc/.."), 1),
        (admin, derive_msg(&["/svc/.."], &[]), 2),
        (admin, derive_msg(&["/svc"], &["/a//b"]), 3),
    ] {
        let hs = h.take(n);
        assert_eq!(
            hostile(&mut f, conn, &msg, &hs),
            Some(BAD_PATH),
            "{msg:02x?}"
        );
    }
    // An Open with no handle: nothing to answer on.
    assert_eq!(
        hostile(&mut f, plain, &open_msg(0, "/svc", None), &[]),
        None
    );
    // An Open with two handles: BAD_MESSAGE on its first, the other closed.
    let two = h.take(2);
    assert_eq!(
        hostile(&mut f, plain, &open_msg(0, "/svc", None), &two),
        Some(BAD_MESSAGE)
    );
    // An Open with an unknown flag.
    let mut open = open_msg(0, "/svc", None);
    open[16] = 0x80;
    let one = h.take(1);
    assert_eq!(hostile(&mut f, plain, &open, &one), Some(BAD_MESSAGE));
    // A Bind with two handles; with none.
    let two = h.take(2);
    assert_eq!(
        hostile(&mut f, admin, &bind_msg("/svc/q"), &two),
        Some(BAD_MESSAGE)
    );
    assert_eq!(
        hostile(&mut f, admin, &bind_msg("/svc/q"), &[]),
        Some(BAD_MESSAGE)
    );
    // A ReadDir or Unbind with a handle.
    let one = h.take(1);
    assert_eq!(
        hostile(&mut f, plain, &read_dir_msg(0), &one),
        Some(BAD_MESSAGE)
    );
    let one = h.take(1);
    assert_eq!(
        hostile(&mut f, admin, &unbind_msg("/svc/q"), &one),
        Some(BAD_MESSAGE)
    );
    // A Derive with 70 paths (the encoder refuses it: built by hand), and with too few
    // handles.
    let mut body = vec![70u8, 0];
    for _ in 0..70 {
        body.extend_from_slice(&4u16.to_le_bytes());
        body.extend_from_slice(b"/svc");
    }
    let two = h.take(2);
    assert_eq!(
        hostile(&mut f, admin, &raw(dir::DERIVE, 0, &body), &two),
        Some(BAD_MESSAGE)
    );
    let one = h.take(1);
    assert_eq!(
        hostile(&mut f, admin, &derive_msg(&["/svc"], &["/a"]), &one),
        Some(BAD_MESSAGE)
    );
    // Bind, Unbind and BindScope on a connection without a scope.
    let one = h.take(1);
    assert_eq!(
        hostile(&mut f, plain, &bind_msg("/svc/q"), &one),
        Some(from_error(Error::AccessDenied))
    );
    assert_eq!(
        hostile(&mut f, plain, &unbind_msg("/svc/q"), &[]),
        Some(from_error(Error::AccessDenied))
    );
    let one = h.take(1);
    assert_eq!(
        hostile(&mut f, plain, &scope_msg("/svc"), &one),
        Some(from_error(Error::AccessDenied))
    );
    // Trailing bytes.
    let mut msg = read_dir_msg(0);
    msg.push(0);
    assert_eq!(hostile(&mut f, plain, &msg, &[]), Some(BAD_MESSAGE));
    // A message from a connection the state does not know is dropped, handles closed.
    let one = h.take(1);
    let effects = f.send(c(999_999), &read_dir_msg(0), CLIENT, &one);
    assert_eq!(effects, vec![Effect::Close(one[0])]);
    still_serves(&mut f);

    // Seeded hostile messages, each malformed by construction.
    let mut rng = Rng(0x5EED_00A1);
    let goods: [Generator; 6] = [
        |r| (open_msg(r.below(2) as u32, &r.path(), None), 1),
        |r| (read_dir_msg(r.next() as u32), 0),
        |r| (bind_msg(&r.path()), 1),
        |r| (unbind_msg(&r.path()), 0),
        |r| (scope_msg(&r.path()), 1),
        |r| {
            let keep = r.path();
            (derive_msg(&[&keep], &[]), 2)
        },
    ];
    for i in 0..HOSTILE_INPUTS {
        let conn = if rng.below(2) == 0 { plain } else { admin };
        let (msg, handles): (Vec<u8>, Vec<Handle>) = match rng.below(7) {
            // Shorter than a header.
            0 => {
                let n = rng.below(HEADER_LEN);
                (rng.bytes(n), h.take(rng.below(3)))
            }
            // An unknown ordinal.
            1 => {
                let mut ordinal = rng.next() as u32;
                if (1..=6).contains(&ordinal) || ordinal == dir::OPEN {
                    ordinal = 9999;
                }
                let n = rng.below(64);
                (raw(ordinal, 0, &rng.bytes(n)), h.take(rng.below(3)))
            }
            // Flags set.
            2 => {
                let (msg, n) = goods[rng.below(goods.len())](&mut rng);
                let mut msg = msg;
                let flags = (rng.next() as u32) | 1;
                msg[12..16].copy_from_slice(&flags.to_le_bytes());
                (msg, h.take(n))
            }
            // Cut short, or a byte too long.
            3 => {
                let (mut msg, n) = goods[rng.below(goods.len())](&mut rng);
                if rng.below(2) == 0 {
                    let cut = HEADER_LEN + rng.below(msg.len() - HEADER_LEN);
                    msg.truncate(cut);
                } else {
                    msg.push(rng.next() as u8);
                }
                (msg, h.take(n))
            }
            // The wrong number of handles.
            4 => {
                let (msg, n) = goods[rng.below(goods.len())](&mut rng);
                let mut wrong = rng.below(4);
                if wrong == n {
                    wrong = n + 1;
                }
                (msg, h.take(wrong))
            }
            // A bad path.
            5 => {
                let p = rng.bad_path();
                match rng.below(5) {
                    0 => (open_msg(0, &p, None), h.take(1)),
                    1 => (bind_msg(&p), h.take(1)),
                    2 => (unbind_msg(&p), h.take(0)),
                    3 => (scope_msg(&p), h.take(1)),
                    _ => (derive_msg(&["/svc"], &[&p]), h.take(3)),
                }
            }
            // A scope request on a connection without one.
            _ => {
                let p = rng.path();
                let (msg, n) = match rng.below(3) {
                    0 => (bind_msg(&p), 1),
                    1 => (unbind_msg(&p), 0),
                    _ => (scope_msg(&p), 1),
                };
                let hs = h.take(n);
                let status = hostile(&mut f, plain, &msg, &hs);
                assert_eq!(status, Some(from_error(Error::AccessDenied)), "input {i}");
                continue;
            }
        };
        let status = hostile(&mut f, conn, &msg, &handles);
        assert!(
            status.is_some() || handles.is_empty(),
            "input {i}: {msg:02x?}"
        );
    }
    still_serves(&mut f);

    // Pure random bytes: whatever they decode to, nothing panics and every handle is
    // disposed of exactly once.
    let mut rng = Rng(0x5EED_00A2);
    for _ in 0..HOSTILE_INPUTS {
        let n = rng.below(96);
        let mut msg = rng.bytes(n);
        if msg.len() >= 8 && rng.below(2) == 0 {
            let ordinal = 1 + rng.below(6) as u32;
            msg[4..8].copy_from_slice(&ordinal.to_le_bytes());
            if msg.len() >= 16 {
                msg[12..16].fill(0);
            }
        }
        let handles = h.take(rng.below(4));
        let conn = if rng.below(2) == 0 { plain } else { admin };
        let effects = f.send(conn, &msg, CLIENT, &handles);
        let mut gone: Vec<Handle> = effects.iter().filter_map(disposed).collect();
        gone.sort_by_key(|h| h.0);
        assert_eq!(gone, handles, "{msg:02x?}: {effects:?}");
        // Whatever succeeded by chance is undone, so the caps never fill.
        for e in effects {
            match e {
                Effect::Accept { conn, .. } => {
                    f.st.conn_closed(conn);
                }
                Effect::Mount { mount, .. } => {
                    f.st.mount_closed(mount);
                }
                _ => {}
            }
        }
    }
    still_serves(&mut f);
}

#[test]
fn on_open_and_header_helpers_round_trip() {
    // The handler's replies decode as the protocol says (a sanity check of the test helpers).
    let mut buf = [0u8; 32];
    let n = OnOpen {
        status: NOT_FOUND,
        kind: 0,
    }
    .encode(&mut buf)
    .unwrap();
    assert_eq!(OnOpen::decode(&buf[..n]).unwrap().status, NOT_FOUND);
}
