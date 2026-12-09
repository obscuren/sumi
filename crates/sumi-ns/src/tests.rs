//! Host tests: one per rule of spec §11 for the tree ([`Namespace`]) and the per-app counter;
//! `nsd`'s request handler ([`State`](crate::server::State)) in [`handler`] and [`caps`], and
//! the serving helper's open admission in [`admission`].

use std::format;
use std::string::{String, ToString};
use std::vec;
use std::vec::Vec;

use sumi_abi::{Error, KERNEL_BYTES_PER_HANDLE_MAX};
use sumi_proto::dir;
use sumi_proto::{BAD_MESSAGE, BAD_PATH, NOT_FOUND, UNAVAILABLE};
use sumi_proto::{from_error, kind};

use crate::{
    ADMIN_NODE_BYTES, CLIENT_HANDLES, CLIENT_HANDLES_PER_APP, CLIENT_NODE_BYTES,
    CLIENT_NODE_BYTES_PER_APP, CONNECTIONS_PER_APP, ConnId, HANDLE_TABLE, Kind, MountId,
    NSD_CAP_FRAMES, NSD_CAP_KERNEL_BYTES, Namespace, NsError, PerApp, Resolved,
    SCOPE_HANDLES_PER_APP, SCOPE_NODE_BYTES, nsd_reserve,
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
        mount_at(&ns, sys, "/boot/bin/init"),
        Ok((m(1), "bin/init".into()))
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
fn keep_of_a_path_inside_a_mount_is_a_sub_mount() {
    let (mut ns, sys) = Namespace::new();
    ns.bind(sys, "/", c(A), "/boot", m(1)).unwrap();
    // Plan 7e Task 4: a keep inside a mount is a sub-mount of it, not `NotFound`.
    let view = ns.derive(sys, &["/boot/bin"], &[]).unwrap();
    assert_eq!(mount_at(&ns, view, "/boot/bin"), Ok((m(1), "bin".into())));
    assert_eq!(
        mount_at(&ns, view, "/boot/bin/x"),
        Ok((m(1), "bin/x".into()))
    );
    assert_eq!(ns.resolve(view, "/boot/etc"), Err(NsError::NotFound));
    assert_eq!(
        names(&ns, view, "/boot"),
        vec![("bin".to_string(), Kind::Remote)]
    );
    // The mount node itself can be kept, as before.
    let view = ns.derive(sys, &["/boot"], &[]).unwrap();
    assert_eq!(mount_at(&ns, view, "/boot/bin"), Ok((m(1), "bin".into())));
}

/// `/home`'s server, a view keeping `/home/test/src` and `/tmp/a` inside it and `/tmp`'s.
fn sub_mount_fixture() -> (Namespace, crate::ViewId, crate::ViewId) {
    let (mut ns, sys) = Namespace::new();
    ns.bind(sys, "/", c(A), "/home", m(1)).unwrap();
    ns.bind(sys, "/", c(A), "/tmp", m(2)).unwrap();
    let view = ns.derive(sys, &["/home/test/src", "/tmp/a"], &[]).unwrap();
    (ns, sys, view)
}

#[test]
fn keep_inside_mount_forwards_prefixed() {
    let (mut ns, sys, view) = sub_mount_fixture();
    // Each open goes to the enclosing mount's server, with the kept path in front.
    assert_eq!(
        mount_at(&ns, view, "/home/test/src"),
        Ok((m(1), "test/src".into()))
    );
    assert_eq!(
        mount_at(&ns, view, "/home/test/src/a/b"),
        Ok((m(1), "test/src/a/b".into()))
    );
    assert_eq!(mount_at(&ns, view, "/tmp/a/x"), Ok((m(2), "a/x".into())));
    // Above the kept paths: plain directories of the new view.
    assert!(is_dir(&ns, view, "/home/test"));
    assert_eq!(
        names(&ns, view, "/home/test"),
        vec![("src".to_string(), Kind::Remote)]
    );
    // From a connection to a directory of the view, too.
    let Ok(Resolved::Dir(test)) = ns.resolve(view, "/home/test") else {
        panic!("/home/test is not a directory");
    };
    assert_eq!(
        ns.resolve_from(test, "src/q"),
        Ok(Resolved::Mount {
            mount: m(1),
            rest: "test/src/q".into()
        })
    );
    // A rebind of the enclosing mount shows through (the sub-mount follows its node).
    ns.unbind(sys, "/", c(A), "/home").unwrap();
    ns.bind(sys, "/", c(A), "/home", m(3)).unwrap();
    assert_eq!(
        mount_at(&ns, view, "/home/test/src/f"),
        Ok((m(3), "test/src/f".into()))
    );
    // The view's own bytes are counted and freed with it; the system's mounts stay.
    assert_eq!(ns.audit_bytes(), ns.all_bytes());
    let before = ns.node_count();
    assert!(ns.release_view(view).is_empty());
    assert!(ns.node_count() < before);
    assert_eq!(ns.audit_bytes(), ns.all_bytes());
    assert_eq!(mount_at(&ns, sys, "/home"), Ok((m(3), String::new())));
}

/// Review Focus 4: a sub-mount gives exactly what is below its prefix and nothing beside it.
#[test]
fn keep_inside_mount_no_escape() {
    let (ns, _, view) = sub_mount_fixture();
    // `..` and `.` never reach the tree (the wire refuses them; clients normalise first).
    for path in [
        "/home/test/src/..",
        "/home/test/src/../other",
        "/home/test/src/./x",
        "/home/test/src/a/../../x",
        "/tmp/a/..",
        "/tmp/a//x",
        "/tmp/a/x/",
    ] {
        assert_eq!(ns.resolve(view, path), Err(NsError::BadPath), "{path}");
    }
    assert!(sumi_proto::path::check_name("..").is_err());
    // A sibling of the kept path, or anything else of the server's, is not in the view.
    for path in [
        "/home/test/other",
        "/home/test/sr",
        "/home/test/src2",
        "/home/other",
        "/tmp/b",
        "/tmp/b/x",
        "/tmp/ab",
    ] {
        assert_eq!(ns.resolve(view, path), Err(NsError::NotFound), "{path}");
    }
    // Every path that is forwarded starts with the prefix (the prefix itself, or below it),
    // and what follows is the client's own path below the kept one.
    let parts = ["a", "src", "test", "b", "..", ".", "", "home", "tmp", "x y"];
    let mut rng = handler::Rng(0x5eed_0004);
    for _ in 0..10_000 {
        let tail: Vec<&str> = (0..rng.below(6))
            .map(|_| parts[rng.below(parts.len())])
            .collect();
        for (top, mount, prefix) in [("/home/test/src", m(1), "test/src"), ("/tmp/a", m(2), "a")] {
            let path = if tail.is_empty() {
                top.to_string()
            } else {
                format!("{top}/{}", tail.join("/"))
            };
            match ns.resolve(view, &path) {
                Ok(Resolved::Mount { mount: got, rest }) => {
                    assert_eq!(got, mount, "{path}");
                    assert!(
                        rest == prefix || rest.starts_with(&format!("{prefix}/")),
                        "{path} -> {rest}"
                    );
                    assert_eq!(rest[prefix.len()..], path[top.len()..], "{path}");
                }
                other => {
                    assert_eq!(other, Err(NsError::BadPath), "{path}");
                    assert!(sumi_proto::path::check(&path, true).is_err(), "{path}");
                }
            }
        }
    }
    // A prefix and a path that together pass PATH_MAX are refused, never cut: from a
    // connection to /home/test (a directory of the view), `src/…` is forwarded as
    // `test/src/…`, five bytes longer.
    let Ok(Resolved::Dir(test)) = ns.resolve(view, "/home/test") else {
        panic!("/home/test is not a directory");
    };
    let fits = path_of_len("src", sumi_proto::PATH_MAX - "test/".len());
    assert_eq!(
        ns.resolve_from(test, &fits),
        Ok(Resolved::Mount {
            mount: m(1),
            rest: format!("test/{fits}")
        })
    );
    let long = path_of_len("src", sumi_proto::PATH_MAX - "test/".len() + 1);
    assert!(sumi_proto::path::check(&long, false).is_ok());
    assert_eq!(ns.resolve_from(test, &long), Err(NsError::BadPath));
    let long = path_of_len("src", sumi_proto::PATH_MAX);
    assert_eq!(ns.resolve_from(test, &long), Err(NsError::BadPath));
}

/// A valid path of exactly `len` bytes (at least `first`'s) starting with the component
/// `first`.
fn path_of_len(first: &str, len: usize) -> String {
    let mut p = String::from(first);
    while p.len() + 2 <= len {
        p.push_str("/a");
    }
    if p.len() < len {
        p.push('b');
    }
    assert_eq!(p.len(), len);
    p
}

#[test]
fn keep_file_inside_mount() {
    let (mut ns, sys) = Namespace::new();
    ns.bind(sys, "/", c(A), "/tmp", m(1)).unwrap();
    // `nsd` cannot tell a file from a folder inside a mount: a kept file is a sub-mount too,
    // and the server answers for what lies below it (nothing: `NOT_DIR` from the server).
    let view = ns.derive(sys, &["/tmp/b/x"], &[]).unwrap();
    assert_eq!(mount_at(&ns, view, "/tmp/b/x"), Ok((m(1), "b/x".into())));
    assert_eq!(
        mount_at(&ns, view, "/tmp/b/x/y"),
        Ok((m(1), "b/x/y".into()))
    );
    // Nothing beside it.
    assert_eq!(ns.resolve(view, "/tmp/b/y"), Err(NsError::NotFound));
    assert_eq!(ns.resolve(view, "/tmp/c"), Err(NsError::NotFound));
    assert_eq!(
        names(&ns, view, "/tmp/b"),
        vec![("x".to_string(), Kind::Remote)]
    );
}

#[test]
fn keep_inside_dead_mount_is_dead() {
    let (mut ns, sys) = Namespace::new();
    ns.bind(sys, "/", c(A), "/tmp", m(1)).unwrap();
    ns.mount_dead(m(1));
    // Kept like a dead mount is: the view is made, and opens through it are `UNAVAILABLE`.
    let view = ns.derive(sys, &["/tmp/a"], &[]).unwrap();
    assert_eq!(ns.resolve(view, "/tmp/a"), Err(NsError::Unavailable));
    assert_eq!(ns.resolve(view, "/tmp/a/x"), Err(NsError::Unavailable));
    assert_eq!(ns.resolve(view, "/tmp/b"), Err(NsError::NotFound));
    // A bind that revives the node revives the sub-mount.
    ns.bind(sys, "/", c(A), "/tmp", m(2)).unwrap();
    assert_eq!(mount_at(&ns, view, "/tmp/a/x"), Ok((m(2), "a/x".into())));
    // And one that dies later takes the sub-mount with it.
    ns.mount_dead(m(2));
    assert_eq!(ns.resolve(view, "/tmp/a/x"), Err(NsError::Unavailable));
}

#[test]
fn nested_only_composes_prefixes() {
    let (mut ns, sys) = Namespace::new();
    ns.bind(sys, "/", c(A), "/home", m(1)).unwrap();
    let outer = ns.derive(sys, &["/home/test"], &[]).unwrap();
    // A keep inside the sub-mount: the prefixes compose, on the same mount.
    let inner = ns.derive(outer, &["/home/test/src/lib"], &[]).unwrap();
    assert_eq!(
        mount_at(&ns, inner, "/home/test/src/lib/a"),
        Ok((m(1), "test/src/lib/a".into()))
    );
    assert_eq!(
        ns.resolve(inner, "/home/test/src/x"),
        Err(NsError::NotFound)
    );
    assert_eq!(
        ns.resolve(inner, "/home/test/other"),
        Err(NsError::NotFound)
    );
    // The sub-mount itself can be kept, as a mount can; nothing outside the parent's can.
    let same = ns.derive(outer, &["/home/test"], &[]).unwrap();
    assert_eq!(
        mount_at(&ns, same, "/home/test/q"),
        Ok((m(1), "test/q".into()))
    );
    assert_eq!(
        ns.derive(outer, &["/home/other"], &[]),
        Err(NsError::NotFound)
    );
    assert_eq!(ns.derive(outer, &["/tmp"], &[]), Err(NsError::NotFound));
    // A composed prefix is a suffix of the kept path, so it is never longer than it.
    let long_name = "n".repeat(sumi_proto::NAME_MAX);
    let mut deep = String::from("/home/test");
    while deep.len() + 1 + long_name.len() <= sumi_proto::PATH_MAX {
        deep = format!("{deep}/{long_name}");
    }
    let deep_view = ns.derive(outer, &[deep.as_str()], &[]).unwrap();
    assert_eq!(
        mount_at(&ns, deep_view, &deep),
        Ok((m(1), deep["/home/".len()..].to_string()))
    );
    // Releasing the views in any order frees exactly their own nodes.
    for v in [outer, same, deep_view, inner] {
        assert!(ns.release_view(v).is_empty());
        assert_eq!(ns.audit_bytes(), ns.all_bytes());
    }
    assert_eq!(mount_at(&ns, sys, "/home/x"), Ok((m(1), "x".into())));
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
fn per_app_counts_up_to_its_cap() {
    let mut p = PerApp::new(3);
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
    // A removal below zero does nothing, and an emptied app leaves no entry behind.
    p.remove(7);
    assert_eq!(p.count(7), 0);
    p.remove(8);
    assert_eq!(p.apps(), 0);
    assert_eq!(CONNECTIONS_PER_APP, 64);
    assert_eq!(CLIENT_HANDLES, 3072);
    assert_eq!(
        (
            CLIENT_HANDLES_PER_APP,
            SCOPE_HANDLES_PER_APP,
            CLIENT_NODE_BYTES_PER_APP
        ),
        (512, 128, 2 << 20)
    );
}

/// `nsd`'s reserve (hardening §4.3, for Task 7's config) is computed from its own budgets, so
/// the two cannot drift: frames for every node byte its pools allow, times 1.6 for the heap's
/// understatement (trust assumption 9), and kernel bytes for a full handle table at the most
/// one handle may cost; both within `nsd`'s caps.
#[test]
fn nsd_reserve_covers_its_budgets() {
    let (frames, kernel_bytes) = nsd_reserve();
    let node_bytes = (CLIENT_NODE_BYTES + ADMIN_NODE_BYTES + SCOPE_NODE_BYTES) as u64;
    assert!(frames * 4096 >= node_bytes * 8 / 5, "{frames} frames");
    assert!(
        kernel_bytes >= HANDLE_TABLE as u64 * KERNEL_BYTES_PER_HANDLE_MAX,
        "{kernel_bytes} kernel bytes"
    );
    assert!(frames <= NSD_CAP_FRAMES, "{frames} frames");
    assert!(
        kernel_bytes <= NSD_CAP_KERNEL_BYTES,
        "{kernel_bytes} kernel bytes"
    );
    assert_eq!((NSD_CAP_FRAMES, NSD_CAP_KERNEL_BYTES), (8192, 8 << 20));
}

mod admission;
mod caps;
mod handler;
