//! File notices name the file to its owner, under the owner's rights, and
//! always validate, so the queue never wedges.
use super::*;
use alloc::{format, string::String};
use sumi_proto::kura::{
    Notice,
    notice::{DETAIL_MAX, FILE_DAMAGED, FILE_REPAIRED},
};

/// The detail as the client decodes it, with the panel's line.
fn shown(kind: u8, detail: &str) -> (Notice, String) {
    let n = Notice {
        id: 9,
        kind,
        number: 0,
        utc: NOW,
        detail: detail.into(),
    };
    let mut buf = [0; 256];
    let len = n.encode(&mut buf).expect("the detail validates");
    let back = Notice::decode(&buf[..len]).unwrap();
    assert_eq!(back, n);
    let text = back.text().unwrap();
    (back, text)
}

#[test]
fn a_clean_path_is_kept_and_unresolvable_files_get_fixed_text() {
    assert_eq!(
        notice_detail(Some("/home/test/a b.txt")),
        "/home/test/a b.txt"
    );
    for p in [None, Some(""), Some("/"), Some("relative/name")] {
        assert_eq!(notice_detail(p), UNREACHABLE, "{p:?}");
    }
    let (_, text) = shown(FILE_DAMAGED, UNREACHABLE);
    assert_eq!(text, "File damaged");
    let (_, text) = shown(FILE_REPAIRED, &notice_detail(Some("/home/test/a b.txt")));
    assert_eq!(text, "a b.txt repaired");
}

#[test]
fn control_bidi_and_separator_characters_are_escaped() {
    for c in [
        '\n', '\u{1b}', '\u{7f}', '\u{202e}', '\u{2066}', '\u{200b}', '\u{feff}', '\u{2028}',
        '\u{61c}',
    ] {
        let d = notice_detail(Some(&format!("/home/test/a{c}b")));
        assert_eq!(d, format!("/home/test/a\\u{{{:x}}}b", c as u32));
        assert!(d.is_ascii() && !d.chars().any(char::is_control), "{d:?}");
        shown(FILE_DAMAGED, &d);
    }
    // A backslash is escaped too, so an escape in the text is never ambiguous.
    assert_eq!(
        notice_detail(Some("/home/test/a\\u{1b}b")),
        "/home/test/a\\\\u{1b}b"
    );
    let d = notice_detail(Some("/home/test/a · b"));
    assert_eq!(d, "/home/test/a . b");
    assert!(!shown(FILE_REPAIRED, &d).1.contains(" · "));
}

#[test]
fn a_long_path_keeps_its_head_and_the_name_around_an_ellipsis() {
    let deep = format!("/home/test/{}/report.txt", ["directory"; 30].join("/"));
    let d = notice_detail(Some(&deep));
    assert!(d.len() <= DETAIL_MAX, "{}", d.len());
    assert!(
        d.starts_with("/home/test/directory/") && d.ends_with("/…/report.txt"),
        "{d}"
    );
    assert_eq!(shown(FILE_DAMAGED, &d).1, "report.txt damaged");
    // A multi-byte path never splits a character.
    let wide = format!("/home/test/{}/名前.txt", ["ディレクトリ"; 20].join("/"));
    let d = notice_detail(Some(&wide));
    assert!(d.len() <= DETAIL_MAX && d.ends_with("/…/名前.txt"), "{d}");
    shown(FILE_REPAIRED, &d);
    // A name too long alone keeps its start and its extension.
    let name = format!("{}.tar.gz", "n".repeat(300));
    let d = notice_detail(Some(&format!("/home/test/{name}")));
    assert!(
        d.len() <= DETAIL_MAX && d.starts_with("/…/nnn") && d.ends_with("n.tar.gz"),
        "{d}"
    );
    let (_, text) = shown(FILE_DAMAGED, &d);
    assert!(
        text.ends_with(" damaged") && text.chars().count() <= 26,
        "{text}"
    );
}

#[test]
fn the_path_is_resolved_under_the_owners_current_rights() {
    let (mut fs, v, f) = fresh();
    let p = fs.pool_mut();
    let docs = p
        .create(v, ROOT_OBJ, b"docs", ObjKind::Dir, OWNER, NOW)
        .unwrap();
    let deep = file(p, v, docs, b"deep.txt");
    let other = Owner {
        uid: 8,
        gid: 8,
        mode: 0o700,
    };
    let closed = p
        .create(v, ROOT_OBJ, b"closed", ObjKind::Dir, other, NOW)
        .unwrap();
    let hidden = file(p, v, closed, b"mine.txt");
    let svc = p.volume("service/db").unwrap().unwrap();
    let stored = file(p, svc, ROOT_OBJ, b"row");
    p.commit(NOW).unwrap();
    let id = |volume: VolId, uuid: [u8; 16], object| NoticeFile {
        volume,
        uuid,
        object,
        data_generation: 1,
    };
    let me = who();
    assert_eq!(
        fs.notice_path(id(v, [3; 16], f), &me).as_deref(),
        Some("/home/test/private-name")
    );
    assert_eq!(
        fs.notice_path(id(v, [3; 16], deep), &me).as_deref(),
        Some("/home/test/docs/deep.txt")
    );
    // A directory the owner cannot list hides the file.
    assert_eq!(fs.notice_path(id(v, [3; 16], hidden), &me), None);
    // Group rights count, as for every F1 check.
    let shared = Owner {
        uid: 8,
        gid: 7,
        mode: 0o750,
    };
    let p = fs.pool_mut();
    let team = p
        .create(v, ROOT_OBJ, b"team", ObjKind::Dir, shared, NOW)
        .unwrap();
    let joint = file(p, v, team, b"joint");
    p.commit(NOW).unwrap();
    assert_eq!(
        fs.notice_path(id(v, [3; 16], joint), &me).as_deref(),
        Some("/home/test/team/joint")
    );
    let outsider = Who {
        uid: 7,
        groups: vec![9],
    };
    assert_eq!(fs.notice_path(id(v, [3; 16], joint), &outsider), None);
    // A file of another user in a directory the owner may list.
    let p = fs.pool_mut();
    let theirs = p
        .create(v, ROOT_OBJ, b"theirs", ObjKind::File, other, NOW)
        .unwrap();
    let usr = p
        .create_volume("usr", [5; 16], VolumeKind::Sealed, OWNER, NOW)
        .unwrap();
    let system = file(p, usr, ROOT_OBJ, b"tool");
    p.commit(NOW).unwrap();
    assert_eq!(fs.notice_path(id(v, [3; 16], theirs), &me), None);
    // Only file volumes: never a sealed system volume, even one the owner could list.
    assert_eq!(fs.notice_path(id(usr, [5; 16], system), &me), None);
    // Another user, a replaced volume, service storage, a missing object.
    assert_eq!(
        fs.notice_path(
            id(v, [3; 16], f),
            &Who {
                uid: 8,
                groups: vec![8]
            }
        ),
        None
    );
    assert_eq!(fs.notice_path(id(v, [9; 16], f), &me), None);
    assert_eq!(fs.notice_path(id(svc, [4; 16], stored), &me), None);
    assert_eq!(fs.notice_path(id(v, [3; 16], ObjId(9999)), &me), None);
    // Moved: the current path. Removed: nothing.
    fs.pool_mut()
        .rename(v, docs, b"deep.txt", ROOT_OBJ, b"moved.txt", NOW)
        .unwrap();
    assert_eq!(
        fs.notice_path(id(v, [3; 16], deep), &me).as_deref(),
        Some("/home/test/moved.txt")
    );
    fs.pool_mut()
        .unlink(v, ROOT_OBJ, b"moved.txt", NOW)
        .unwrap();
    assert_eq!(fs.notice_path(id(v, [3; 16], deep), &me), None);
}

#[test]
fn the_walk_is_bounded_by_directories_and_entries() {
    let (mut fs, v, _) = fresh();
    let p = fs.pool_mut();
    let mut dirs = Vec::new();
    for n in 0..4 {
        let name = format!("d{n}");
        dirs.push(
            p.create(v, ROOT_OBJ, name.as_bytes(), ObjKind::Dir, OWNER, NOW)
                .unwrap(),
        );
    }
    // Below every top-level directory in breadth-first order.
    let sub = p
        .create(v, dirs[3], b"sub", ObjKind::Dir, OWNER, NOW)
        .unwrap();
    let far = file(p, v, sub, b"far");
    p.commit(NOW).unwrap();
    let id = NoticeFile {
        volume: v,
        uuid: [3; 16],
        object: far,
        data_generation: 1,
    };
    // The root, four directories, then `sub`: six. Entries: five at the root, one in d3, one in sub.
    assert_eq!(
        fs.walk(id, &who(), (6, 7)).as_deref(),
        Some("/home/test/d3/sub/far")
    );
    assert_eq!(fs.walk(id, &who(), (5, 7)), None);
    assert_eq!(fs.walk(id, &who(), (6, 6)), None);
    // The queue never holds more directories than the walk may still visit.
    let queued = || super::super::notice::QUEUED.with(core::cell::Cell::take);
    queued();
    assert_eq!(fs.walk(id, &who(), (3, 7)), None);
    assert!(queued() <= 2, "the root used one of three visits");
    fs.walk(id, &who(), (6, 7)).unwrap();
    assert_eq!(queued(), 4, "all four top-level directories fit");
    assert_eq!(
        fs.notice_path(id, &who()).as_deref(),
        Some("/home/test/d3/sub/far")
    );
}

#[test]
fn a_queued_file_notice_is_delivered_named_and_acknowledged_even_when_gone() {
    let (mut fs, v, f) = fresh();
    let mut h = Health::new(fs.pool(), IDS);
    let r = range(&mut fs, v, f);
    h.note(Signal::Repair(
        RepairSubject::File(r),
        RepairProgress::NoSource,
    ));
    drain(&mut h, &mut fs, 0, 4);
    let clocks = (NOW, NOW, 0);
    let n = fs.notice_reply(&mut h, &who(), 0, clocks, false).unwrap();
    assert_eq!(
        (n.kind, n.number, n.detail.as_str()),
        (FILE_DAMAGED, 0, "/home/test/private-name")
    );
    assert_eq!(shown(n.kind, &n.detail).1, "private-name damaged");
    // Another user sees nothing of it.
    let stranger = Who {
        uid: 8,
        groups: vec![8],
    };
    assert_eq!(
        fs.notice_reply(&mut h, &stranger, 0, clocks, false)
            .unwrap(),
        Notice::default()
    );
    fs.pool_mut()
        .unlink(v, ROOT_OBJ, b"private-name", NOW)
        .unwrap();
    let again = fs.notice_reply(&mut h, &who(), 0, clocks, false).unwrap();
    assert_eq!((again.id, again.detail.as_str()), (n.id, UNREACHABLE));
    shown(again.kind, &again.detail);
    fs.notice_reply(&mut h, &who(), n.id, clocks, false)
        .unwrap();
    assert_eq!(
        fs.notice_reply(&mut h, &who(), 0, clocks, false).unwrap(),
        Notice::default()
    );
}
