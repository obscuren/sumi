//! Invariant F1 on Kura: `sumi-ramfs`'s F1 tests (crates/sumi-ramfs/src/tests.rs) carried
//! scenario by scenario, with the same names and expectations. `/tmp` is the scratch volume
//! `tmp-test` (1777), `/home` the listing of the home volumes. What `sumi-ramfs` counts for its
//! limits (F2) has no meaning on Kura and is left out; one expectation differs, and says why:
//! a rename from one home to another is `CROSS_DEVICE` on Kura (two volumes).

use std::string::ToString;
use std::vec;

use sumi_kurafs::{ObjId, ObjKind, Owner, ROOT_OBJ};
use sumi_proto::dir::{CREATE, DIRECTORY, EXCLUSIVE, TRUNCATE, WRITE};
use sumi_proto::{BAD_PATH, CROSS_DEVICE, EXISTS, NOT_DIR, NOT_EMPTY, NOT_FOUND, kind};
use sumi_ramfs::{CREATE_MODE, Who, check_mode, want};

use super::*;
use crate::Node;

#[test]
fn check_follows_the_unix_rules() {
    let World { mut fs, tmp, .. } = world();
    let Node::In { vol, .. } = tmp else {
        panic!("tmp is a volume");
    };
    let made = |fs: &mut Fs<SimDisk>, name: &str, mode| {
        let o = Owner {
            uid: 1000,
            gid: 50,
            mode,
        };
        let obj = fs
            .pool_mut()
            .create(vol, ROOT_OBJ, name.as_bytes(), ObjKind::Dir, o, NOW)
            .unwrap();
        let st = fs.stat(Node::In { vol, obj }).unwrap();
        (st.uid, st.gid, st.mode)
    };
    let (uid, gid, mode) = made(&mut fs, "root_dir", 0o640);
    let d = made(&mut fs, "d", 0o070);
    let check = |u: u32, groups: &[u32], (o, g, m): (u32, u32, u16), w: u16| {
        check_mode(u, groups, o, g, m, w)
    };
    let node = (uid, gid, mode);
    // The owner: owner bits.
    assert!(check(1000, &[1000], node, want::READ | want::WRITE));
    assert!(!check(1000, &[1000], node, want::SEARCH));
    // The group: group bits.
    assert!(check(7, &[50], node, want::READ));
    assert!(!check(7, &[50], node, want::WRITE));
    // Others: nothing.
    assert!(!check(7, &[8], node, want::READ));
    // The owner's bits decide for the owner even if the group's allow more.
    assert!(!check(1000, &[50], d, want::READ));
    assert!(check(9, &[50], d, want::READ));
    // Root is not special (N10): uid 0 is just another owner.
    assert!(!check(0, &[0], node, want::READ));
    // Wanting nothing is always allowed.
    assert!(check(7, &[8], node, 0));
}

#[test]
fn owner_rw_others_denied_0700() {
    let World { mut fs, home, .. } = world();
    let t = put(&mut fs, home, "test/notes", &test(), b"mine").unwrap();
    assert_eq!(read_all(&mut fs, t), b"mine");
    // Guest cannot pass through /home/test (0700), to read, make or list.
    assert_eq!(
        fs.open(home, "test/notes", 0, CREATE_MODE, &guest(), NOW),
        Err(DENIED)
    );
    assert_eq!(
        fs.open(
            home,
            "test/other",
            WRITE | CREATE,
            CREATE_MODE,
            &guest(),
            NOW
        ),
        Err(DENIED)
    );
    assert_eq!(
        fs.open(home, "test", 0, CREATE_MODE, &guest(), NOW),
        Err(DENIED)
    );
    assert_eq!(
        fs.open(home, "guest", 0, CREATE_MODE, &test(), NOW)
            .map(|o| o.node),
        Err(DENIED)
    );
    // Nobody neither; root neither (N10: root is not special).
    assert_eq!(
        fs.open(home, "test", 0, CREATE_MODE, &Who::nobody(), NOW),
        Err(DENIED)
    );
    assert_eq!(
        fs.open(home, "test/notes", 0, CREATE_MODE, &root(), NOW),
        Err(DENIED)
    );
    // The owner lists and makes.
    let d = fs.open(home, "test", 0, CREATE_MODE, &test(), NOW).unwrap();
    assert_eq!(d.kind, kind::DIR);
    let (names, next) = fs.read_dir(d.node, &test(), 0, 8192).unwrap();
    assert_eq!(next, 0);
    assert_eq!(names, [("notes".to_string(), kind::FILE)]);
    // A file made by test is test's, 0644.
    let st = fs.stat(t).unwrap();
    assert_eq!(
        (st.uid, st.gid, st.mode, st.size),
        (1000, 1000, CREATE_MODE, 4)
    );
    assert_eq!(st.mtime_ns, NOW);
}

#[test]
fn group_read_0750() {
    let World { mut fs, tmp, .. } = world();
    // test makes /tmp/shared (0750, group `admin` = 10 is not its gid: its own group 1000).
    fs.mkdir(tmp, "shared", 0o750, &test(), NOW).unwrap();
    put(&mut fs, tmp, "shared/f", &test(), b"x").unwrap();
    fs.set_mode(tmp, "shared/f", 0o640, &test(), NOW).unwrap();
    let in_group = Who::new(1002, 1002, &[1002, 1000]);
    // A member of group 1000 searches the directory and reads the file, but cannot write.
    let o = fs
        .open(tmp, "shared/f", 0, CREATE_MODE, &in_group, NOW)
        .unwrap();
    assert!(o.read && !o.write);
    assert_eq!(
        fs.open(tmp, "shared/f", WRITE, CREATE_MODE, &in_group, NOW),
        Err(DENIED)
    );
    assert_eq!(
        fs.mkdir(tmp, "shared/sub", 0o755, &in_group, NOW),
        Err(DENIED)
    );
    let shared = fs.lookup(tmp, "shared", &in_group).unwrap();
    let (names, _) = fs.read_dir(shared, &in_group, 0, 8192).unwrap();
    assert_eq!(names.len(), 1);
    // Others: nothing below it.
    assert_eq!(
        fs.open(tmp, "shared/f", 0, CREATE_MODE, &guest(), NOW),
        Err(DENIED)
    );
    assert_eq!(fs.lookup(tmp, "shared/f", &guest()), Err(DENIED));
}

#[test]
fn sticky_tmp_only_owner_removes() {
    let World { mut fs, tmp, .. } = world();
    put(&mut fs, tmp, "g", &guest(), b"guest's").unwrap();
    // The file is world-writable, /tmp too, but its owner alone removes or renames it.
    fs.set_mode(tmp, "g", 0o666, &guest(), NOW).unwrap();
    assert_eq!(fs.unlink(tmp, "g", &test(), NOW), Err(DENIED));
    assert_eq!(fs.rename(tmp, "g", "t", &test(), NOW), Err(DENIED));
    // Nor can test rename its own file over guest's.
    put(&mut fs, tmp, "t", &test(), b"test's").unwrap();
    assert_eq!(fs.rename(tmp, "t", "g", &test(), NOW), Err(DENIED));
    // test may still write into it (its mode says so).
    let o = fs.open(tmp, "g", WRITE, CREATE_MODE, &test(), NOW).unwrap();
    assert!(o.write);
    // The owner may.
    fs.rename(tmp, "g", "g2", &guest(), NOW).unwrap();
    fs.unlink(tmp, "g2", &guest(), NOW).unwrap();
    // /tmp's owner (root) may too, as on Unix: an owner, not a uid-0 rule.
    put(&mut fs, tmp, "h", &guest(), b"h").unwrap();
    fs.unlink(tmp, "h", &root(), NOW).unwrap();
    // Without the sticky bit, anyone with write on the directory may.
    fs.mkdir(tmp, "open", 0o777, &test(), NOW).unwrap();
    put(&mut fs, tmp, "open/x", &test(), b"x").unwrap();
    fs.unlink(tmp, "open/x", &guest(), NOW).unwrap();
}

#[test]
fn rename_over_existing_file() {
    let World { mut fs, tmp, home } = world();
    put(&mut fs, home, "test/a", &test(), b"new").unwrap();
    let old = put(&mut fs, home, "test/b", &test(), &vec![9u8; 2 * 4096]).unwrap();
    fs.rename(home, "test/a", "test/b", &test(), NOW).unwrap();
    assert_eq!(fs.lookup(home, "test/a", &test()), Err(NOT_FOUND));
    let b = fs.lookup(home, "test/b", &test()).unwrap();
    assert_eq!(read_all(&mut fs, b), b"new");
    // The file it replaced is gone (on Kura: its object, and its data at the next commit).
    assert_eq!(fs.stat(old), Err(NOT_FOUND));
    // Into a subdirectory, and onto itself.
    fs.mkdir(home, "test/d", 0o755, &test(), NOW).unwrap();
    fs.rename(home, "test/b", "test/d/b", &test(), NOW).unwrap();
    fs.rename(home, "test/d/b", "test/d/b", &test(), NOW)
        .unwrap();
    assert!(fs.lookup(home, "test/d/b", &test()).is_ok());
    // A file over a directory, a directory over a file, a directory into itself: refused.
    put(&mut fs, home, "test/f", &test(), b"").unwrap();
    assert_eq!(
        fs.rename(home, "test/f", "test/d", &test(), NOW),
        Err(INVALID)
    );
    assert_eq!(
        fs.rename(home, "test/d", "test/f", &test(), NOW),
        Err(NOT_DIR)
    );
    assert_eq!(
        fs.rename(home, "test/d", "test/d/e", &test(), NOW),
        Err(INVALID)
    );
    // A directory over an empty directory; not over a full one.
    fs.mkdir(home, "test/empty", 0o755, &test(), NOW).unwrap();
    fs.rename(home, "test/d", "test/empty", &test(), NOW)
        .unwrap();
    assert!(fs.lookup(home, "test/empty/b", &test()).is_ok());
    fs.mkdir(home, "test/x", 0o755, &test(), NOW).unwrap();
    assert_eq!(
        fs.rename(home, "test/x", "test/empty", &test(), NOW),
        Err(NOT_EMPTY)
    );
    // Nothing to rename, a path of nothing, another user's home.
    assert_eq!(
        fs.rename(home, "test/none", "test/y", &test(), NOW),
        Err(NOT_FOUND)
    );
    assert_eq!(fs.rename(home, "", "test/y", &test(), NOW), Err(BAD_PATH));
    assert_eq!(
        fs.rename(home, "guest/f", "guest/g", &test(), NOW),
        Err(DENIED)
    );
    // On Kura another user's home is another volume: a rename into it crosses volumes
    // (`sumi-ramfs` answers DENIED: one tree, and no search on /home/guest).
    assert_eq!(
        fs.rename(home, "test/f", "guest/f", &test(), NOW),
        Err(CROSS_DEVICE)
    );
    // Within one volume, the destination directory needs write too: test may search guest's
    // 0755 directory but not move its own file into it, nor into its own 0555 directory.
    fs.mkdir(tmp, "gd", 0o755, &guest(), NOW).unwrap();
    fs.mkdir(tmp, "ro", 0o555, &test(), NOW).unwrap();
    put(&mut fs, tmp, "t", &test(), b"t").unwrap();
    for dst in ["gd/t", "ro/t"] {
        assert_eq!(fs.rename(tmp, "t", dst, &test(), NOW), Err(DENIED), "{dst}");
        assert!(fs.lookup(tmp, "t", &test()).is_ok(), "{dst}");
        let dir = fs.lookup(tmp, &dst[..2], &test()).unwrap();
        assert_eq!(fs.read_dir(dir, &test(), 0, 8192), Ok((vec![], 0)), "{dst}");
    }
    // A renamed directory's children move with it.
    fs.mkdir(tmp, "m", 0o755, &test(), NOW).unwrap();
    put(&mut fs, tmp, "m/in", &test(), b"in").unwrap();
    fs.rename(tmp, "m", "n", &test(), NOW).unwrap();
    let moved = fs.lookup(tmp, "n/in", &test()).unwrap();
    assert_eq!(read_all(&mut fs, moved), b"in");
}

#[test]
fn create_carries_its_mode() {
    let World { mut fs, tmp, home } = world();
    let o = fs
        .open(tmp, "k", WRITE | CREATE, 0o600, &test(), NOW)
        .unwrap();
    assert_eq!(fs.stat(o.node).unwrap().mode, 0o600);
    // Only the permission bits are kept: sticky, set-id and the rest are not.
    let o = fs
        .open(tmp, "k2", WRITE | CREATE, 0o7777, &test(), NOW)
        .unwrap();
    assert_eq!(fs.stat(o.node).unwrap().mode, 0o777);
    // The mode is read only with CREATE: an open of what is there leaves its mode.
    fs.open(tmp, "k", WRITE | CREATE, 0o666, &test(), NOW)
        .unwrap();
    let again = fs.open(tmp, "k", 0, 0, &test(), NOW).unwrap().node;
    assert_eq!(fs.stat(again).unwrap().mode, 0o600);
    // A user who may not make the file is refused at once: nothing is made, however it is
    // opened (no window in which a file exists with the wrong mode).
    assert_eq!(
        fs.open(home, "test/other", WRITE | CREATE, 0o600, &guest(), NOW),
        Err(DENIED)
    );
    assert_eq!(
        fs.open(home, "test/other", 0, 0, &test(), NOW),
        Err(NOT_FOUND)
    );
}

#[test]
fn open_flags() {
    let World { mut fs, tmp, .. } = world();
    // CREATE makes; again it opens what is there; EXCLUSIVE refuses it.
    let a = fs
        .open(tmp, "a", WRITE | CREATE, CREATE_MODE, &test(), NOW)
        .unwrap();
    assert_eq!((a.kind, a.read, a.write), (kind::FILE, true, true));
    assert_eq!(
        fs.open(tmp, "a", WRITE | CREATE, CREATE_MODE, &test(), NOW)
            .map(|o| o.node),
        Ok(a.node)
    );
    assert_eq!(
        fs.open(
            tmp,
            "a",
            WRITE | CREATE | EXCLUSIVE,
            CREATE_MODE,
            &test(),
            NOW
        ),
        Err(EXISTS)
    );
    // No CREATE: not there is NOT_FOUND.
    assert_eq!(
        fs.open(tmp, "b", WRITE, CREATE_MODE, &test(), NOW),
        Err(NOT_FOUND)
    );
    // TRUNCATE cuts.
    fs.write(a.node, 0, b"hello", NOW).unwrap();
    fs.open(tmp, "a", WRITE | TRUNCATE, CREATE_MODE, &test(), NOW)
        .unwrap();
    assert_eq!(fs.stat(a.node).unwrap().size, 0);
    // Flags that do not go together.
    assert_eq!(
        fs.open(tmp, "a", TRUNCATE, CREATE_MODE, &test(), NOW),
        Err(INVALID)
    );
    assert_eq!(
        fs.open(tmp, "a", EXCLUSIVE, CREATE_MODE, &test(), NOW),
        Err(INVALID)
    );
    assert_eq!(
        fs.open(tmp, "z", CREATE | DIRECTORY, CREATE_MODE, &test(), NOW),
        Err(INVALID)
    );
    // DIRECTORY: only a directory.
    assert_eq!(
        fs.open(tmp, "a", DIRECTORY, CREATE_MODE, &test(), NOW),
        Err(NOT_DIR)
    );
    assert_eq!(
        fs.open(tmp, "", DIRECTORY, CREATE_MODE, &test(), NOW)
            .map(|o| o.node),
        Ok(tmp)
    );
    // A directory is not opened for writing.
    assert_eq!(
        fs.open(tmp, "", WRITE, CREATE_MODE, &test(), NOW),
        Err(INVALID)
    );
    // Write without read: a write-only connection.
    fs.set_mode(tmp, "a", 0o200, &test(), NOW).unwrap();
    let w = fs.open(tmp, "a", WRITE, CREATE_MODE, &test(), NOW).unwrap();
    assert!(w.write && !w.read);
    assert_eq!(fs.open(tmp, "a", 0, CREATE_MODE, &test(), NOW), Err(DENIED));
    // Read-only file: no WRITE.
    fs.set_mode(tmp, "a", 0o444, &test(), NOW).unwrap();
    assert_eq!(
        fs.open(tmp, "a", WRITE, CREATE_MODE, &test(), NOW),
        Err(DENIED)
    );
    // Walking through a file.
    assert_eq!(
        fs.open(tmp, "a/b", 0, CREATE_MODE, &test(), NOW),
        Err(NOT_DIR)
    );
    assert_eq!(
        fs.open(tmp, "a/b", WRITE | CREATE, CREATE_MODE, &test(), NOW),
        Err(NOT_DIR)
    );
    // A path the rules refuse.
    assert_eq!(
        fs.open(tmp, "../a", 0, CREATE_MODE, &test(), NOW),
        Err(BAD_PATH)
    );
    assert_eq!(
        fs.open(tmp, "", CREATE | WRITE, CREATE_MODE, &test(), NOW),
        Err(INVALID)
    );
}

#[test]
fn mkdir_set_mode_and_search() {
    let World { mut fs, tmp, home } = world();
    let d = fs.mkdir(home, "test/d", 0o7755, &test(), NOW).unwrap();
    // The bits a node keeps: no set-id bits.
    assert_eq!(fs.lookup(home, "test/d", &test()), Ok(d));
    assert_eq!(fs.stat(d).unwrap().mode, 0o1755);
    assert_eq!(fs.mkdir(home, "test/d", 0o755, &test(), NOW), Err(EXISTS));
    assert_eq!(
        fs.mkdir(home, "test/none/d", 0o755, &test(), NOW),
        Err(NOT_FOUND)
    );
    assert_eq!(fs.mkdir(home, "", 0o755, &test(), NOW), Err(BAD_PATH));
    // /home is root's 0755: nobody else makes a home there.
    assert_eq!(fs.mkdir(home, "mallory", 0o755, &test(), NOW), Err(DENIED));
    // Only the owner sets the mode; root is not the owner of test's files.
    put(&mut fs, tmp, "f", &test(), b"").unwrap();
    assert_eq!(fs.set_mode(tmp, "f", 0o777, &guest(), NOW), Err(DENIED));
    assert_eq!(fs.set_mode(tmp, "f", 0o777, &root(), NOW), Err(DENIED));
    fs.set_mode(tmp, "f", 0o600, &test(), NOW).unwrap();
    assert_eq!(
        fs.set_mode(tmp, "none", 0o600, &test(), NOW),
        Err(NOT_FOUND)
    );
    // A directory without search: its owner can list it but not reach below it.
    fs.mkdir(tmp, "s", 0o755, &test(), NOW).unwrap();
    put(&mut fs, tmp, "s/in", &test(), b"").unwrap();
    fs.set_mode(tmp, "s", 0o600, &test(), NOW).unwrap();
    assert_eq!(fs.lookup(tmp, "s/in", &test()), Err(DENIED));
    let s = fs.open(tmp, "s", 0, CREATE_MODE, &test(), NOW).unwrap();
    assert_eq!(fs.read_dir(s.node, &test(), 0, 8192).unwrap().0.len(), 1);
    // A directory without read: reached (search), not listed.
    fs.set_mode(tmp, "s", 0o100, &test(), NOW).unwrap();
    let s = fs.open(tmp, "s", 0, CREATE_MODE, &test(), NOW).unwrap();
    assert_eq!(fs.read_dir(s.node, &test(), 0, 8192), Err(DENIED));
    // Neither: not opened.
    fs.set_mode(tmp, "s", 0o000, &test(), NOW).unwrap();
    assert_eq!(fs.open(tmp, "s", 0, CREATE_MODE, &test(), NOW), Err(DENIED));
}

#[test]
fn opens_act_as_the_held_identity() {
    // The identity a connection acts as is `sumi-ramfs`'s rule (`Who::for_open`), used as is.
    let mut groups = [0; sumi_abi::MAX_GROUPS];
    groups[..2].copy_from_slice(&[1000, 10]);
    let stamp = sumi_abi::Stamp {
        uid: 1000,
        gid: 1000,
        ngroups: 2,
        groups,
        ..Default::default()
    };
    let node = Who::nobody();
    assert_eq!(Who::for_open(&node, true, Some(&stamp)), test());
    assert_eq!(Who::for_open(&node, true, None), Who::nobody());
    let held = guest();
    assert_eq!(Who::for_open(&held, false, None), guest());
    assert_eq!(Who::for_open(&held, false, Some(&stamp)), guest());
    let unstamped = Who::nobody();
    assert_eq!(Who::for_open(&unstamped, false, None), Who::nobody());
    // And what it opens on Kura is checked as that identity: the stamped test reaches its
    // home, nobody does not.
    let World { mut fs, home, .. } = world();
    let as_test = Who::for_open(&node, true, Some(&stamp));
    assert!(fs.open(home, "test", 0, CREATE_MODE, &as_test, NOW).is_ok());
    let as_nobody = Who::for_open(&node, true, None);
    assert_eq!(
        fs.open(home, "test", 0, CREATE_MODE, &as_nobody, NOW),
        Err(DENIED)
    );
}

#[test]
fn snapshot_needs_the_execute_bit() {
    let World { mut fs, tmp, .. } = world();
    let f = put(&mut fs, tmp, "prog", &test(), b"twenty bytes of code").unwrap();
    let member = Who::new(1002, 1002, &[1000]);
    let mode =
        |fs: &mut Fs<SimDisk>, mode: u16| fs.set_mode(tmp, "prog", mode, &test(), NOW).unwrap();
    // A new file has no execute bit at all.
    assert_eq!(fs.snapshot_allowed(f, &test()), Err(DENIED));
    // The owner.
    for (bits, allowed) in [(0o644, false), (0o744, true), (0o077, false), (0o100, true)] {
        mode(&mut fs, bits);
        let want = if allowed { Ok(20) } else { Err(DENIED) };
        assert_eq!(fs.snapshot_allowed(f, &test()), want, "owner, {bits:o}");
    }
    // A member of the file's group.
    for (bits, allowed) in [(0o610, true), (0o601, false), (0o710, true)] {
        mode(&mut fs, bits);
        let want = if allowed { Ok(20) } else { Err(DENIED) };
        assert_eq!(fs.snapshot_allowed(f, &member), want, "group, {bits:o}");
    }
    // Anyone else.
    for (bits, allowed) in [(0o601, true), (0o610, false), (0o770, false)] {
        mode(&mut fs, bits);
        let want = if allowed { Ok(20) } else { Err(DENIED) };
        assert_eq!(fs.snapshot_allowed(f, &guest()), want, "others, {bits:o}");
    }
    // An empty file with the bit: allowed, of size 0 (the server sends no object).
    let e = put(&mut fs, tmp, "empty", &test(), b"").unwrap();
    fs.set_mode(tmp, "empty", 0o755, &test(), NOW).unwrap();
    assert_eq!(fs.snapshot_allowed(e, &test()), Ok(0));
    // A directory, whatever its bits (`x` is search there); /home itself too.
    let d = fs.mkdir(tmp, "d", 0o777, &test(), NOW).unwrap();
    assert_eq!(fs.snapshot_allowed(d, &test()), Err(INVALID));
    assert_eq!(fs.snapshot_allowed(tmp, &test()), Err(INVALID));
    assert_eq!(fs.snapshot_allowed(Node::Homes, &test()), Err(INVALID));
    // A node that is gone.
    fs.unlink(tmp, "prog", &test(), NOW).unwrap();
    assert_eq!(fs.snapshot_allowed(f, &test()), Err(NOT_FOUND));
}

/// Phase 7.8 Task 5 (N10): root is not special for the execute bit either. Root that does not
/// own a `0o700` file is an other, and has none; root owning a `0o644` file has none.
#[test]
fn snapshot_has_no_root_exception() {
    let World { mut fs, tmp, .. } = world();
    let f = put(&mut fs, tmp, "prog", &test(), b"code").unwrap();
    fs.set_mode(tmp, "prog", 0o700, &test(), NOW).unwrap();
    assert_eq!(fs.snapshot_allowed(f, &test()), Ok(4));
    assert_eq!(fs.snapshot_allowed(f, &root()), Err(DENIED));
    let r = put(&mut fs, tmp, "root's", &root(), b"code").unwrap();
    assert_eq!(fs.stat(r).unwrap().mode, 0o644);
    assert_eq!(fs.snapshot_allowed(r, &root()), Err(DENIED));
    fs.set_mode(tmp, "root's", 0o744, &root(), NOW).unwrap();
    assert_eq!(fs.snapshot_allowed(r, &root()), Ok(4));
    assert_eq!(fs.snapshot_allowed(r, &test()), Err(DENIED));
}

#[test]
fn set_mtime_rules() {
    let World { mut fs, tmp, .. } = world();
    let f = put(&mut fs, tmp, "f", &test(), b"x").unwrap();
    let then = 1_000_000_000_000_000_000u64;
    let later = NOW + 5;
    // The owner: any time, with or without a write connection; "now" is the server's.
    fs.set_mtime(f, &test(), Some(then), false, later).unwrap();
    assert_eq!(fs.stat(f).unwrap().mtime_ns, then);
    fs.set_mtime(f, &test(), None, false, later).unwrap();
    assert_eq!(fs.stat(f).unwrap().mtime_ns, later);
    // Another user (guest, who may write the file: mode 0666): "now" on a write connection.
    fs.set_mode(tmp, "f", 0o666, &test(), NOW).unwrap();
    fs.set_mtime(f, &guest(), None, true, NOW + 9).unwrap();
    assert_eq!(fs.stat(f).unwrap().mtime_ns, NOW + 9);
    // ... but not on a connection that cannot write, and never a given time.
    assert_eq!(
        fs.set_mtime(f, &guest(), None, false, NOW + 20),
        Err(DENIED)
    );
    assert_eq!(
        fs.set_mtime(f, &guest(), Some(then), true, NOW + 20),
        Err(DENIED)
    );
    assert_eq!(fs.stat(f).unwrap().mtime_ns, NOW + 9);
    // Root is no owner: no exception (F1).
    assert_eq!(fs.set_mtime(f, &root(), Some(then), true, NOW), Err(DENIED));
    fs.set_mtime(f, &root(), None, true, NOW + 30).unwrap();
    // A node that is gone.
    let Node::In { vol, .. } = tmp else {
        panic!("tmp is a volume");
    };
    let gone = Node::In {
        vol,
        obj: ObjId(9999),
    };
    assert_eq!(fs.set_mtime(gone, &test(), None, true, NOW), Err(NOT_FOUND));
}
