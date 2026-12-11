//! `usermod` (phase 7.6 Task 2c): the list of groups worked out, the 17th group refused, and
//! the command line checked before anything is asked of `privd`.

mod common;
use common::{Dir, run};
use tools::system::{PERSISTENCE, current_groups, groups_after, too_many_groups};

const USERMOD: &str = env!("CARGO_BIN_EXE_usermod");

#[test]
fn usermod_help_and_usage() {
    common::help_and_usage(USERMOD, "usermod");
    let d = Dir::new();
    let help = common::ok(USERMOD, &d, &["--help"], "");
    assert!(help.contains(PERSISTENCE), "{help}");
}

/// `-aG` adds to the supplementary groups (the primary one is not among them: the caller
/// leaves it out), `-G` replaces them, `-G ''` leaves none; no group twice.
#[test]
fn usermod_works_out_the_list() {
    assert_eq!(
        groups_after(&["admin"], &["video"], true),
        ["admin", "video"]
    );
    assert_eq!(
        groups_after(&["admin"], &["admin", "video"], true),
        ["admin", "video"]
    );
    assert_eq!(
        groups_after(&["admin"], &["video", "video"], true),
        ["admin", "video"]
    );
    assert_eq!(
        groups_after(&["admin", "audio"], &["video"], false),
        ["video"]
    );
    assert_eq!(groups_after(&["admin"], &[], false), Vec::<String>::new());
    assert_eq!(groups_after(&["admin"], &[], true), ["admin"]);
    assert_eq!(groups_after(&[], &["b", "a", "b"], false), ["b", "a"]);
    // `bob`'s groups are `[bob, admin]` with primary `bob`: the caller passes `[admin]`
    // (pre-flight A6), so `-aG video` is `admin,video` and not `bob,admin,video`.
    assert_eq!(
        groups_after(&["admin"], &["video"], true).join(","),
        "admin,video"
    );
}

#[test]
fn usermod_says_seventeen() {
    assert_eq!(too_many_groups("bob", 15), None);
    assert_eq!(
        too_many_groups("bob", 16).as_deref(),
        Some("usermod: bob would be in 17 groups; at most 16, the primary group included")
    );
    assert!(too_many_groups("bob", 17).unwrap().contains("18 groups"));
}

#[test]
fn usermod_refuses_before_the_box() {
    let d = Dir::new();
    for args in [
        &["bob"][..],
        &["-a", "bob"],
        &["-G", "admin"],
        &["-G", "Admin", "bob"],
        &["-G", "a,,b", "bob"],
        &["-G", "admin", "Bob!"],
        &["-aG", "a b", "bob"],
    ] {
        let r = run(USERMOD, &d, args, "");
        assert_eq!(r.code, 2, "{args:?}: {r:?}");
        assert!(r.stderr.starts_with("usermod: "), "{args:?}: {r:?}");
    }
    for args in [
        &["-G", "", "bob"][..],
        &["-aG", "admin,video", "bob"],
        &["-G", "-", "bob"],
    ] {
        let r = run(USERMOD, &d, args, "");
        assert_eq!(
            r.code,
            if args[1] == "-" { 2 } else { 3 },
            "{args:?}: {r:?}"
        );
    }
}

/// Review I1: a look-up that gets no answer (`GROUPS_OF`, the primary group's name, or the
/// name of any other group) leaves no list at all, never a short one.
#[test]
fn usermod_current_groups_need_every_answer() {
    let name = |gid: u32| match gid {
        1003 => Some("bob".to_owned()),
        10 => Some("admin".to_owned()),
        1000 => Some("test".to_owned()),
        _ => None,
    };
    assert_eq!(
        current_groups(1003, Some(&[1003, 10, 1000]), name),
        Some((
            "bob".to_owned(),
            vec!["admin".to_owned(), "test".to_owned()]
        ))
    );
    assert_eq!(current_groups(1003, None, name), None);
    assert_eq!(current_groups(1003, Some(&[1003, 10, 77]), name), None);
    assert_eq!(current_groups(55, Some(&[55, 10]), name), None);
}
