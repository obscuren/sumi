//! Host tests: the Unix mode rules ([`check`], invariant F1), the sticky bit, the per-user and
//! whole-service limits (Review Focus 5, invariant F2), the tree's changes, and random
//! operations that never panic and keep the accounting exact.

use std::collections::BTreeMap;
use std::string::{String, ToString};
use std::vec;
use std::vec::Vec;

use sumi_abi::Error;
use sumi_proto::dir::{CREATE, DIRECTORY, EXCLUSIVE, TRUNCATE, WRITE};
use sumi_proto::{BAD_PATH, EXISTS, NO_SPACE, NOT_DIR, NOT_EMPTY, NOT_FOUND, from_error, kind};

use crate::*;

const DENIED: Status = from_error(Error::AccessDenied);
const INVALID: Status = from_error(Error::Invalid);
const NOW: u64 = 1_700_000_000_000_000_000;

fn test() -> Who {
    Who::new(1000, 1000, &[1000, 10])
}

fn guest() -> Who {
    Who::new(1001, 1001, &[1001])
}

fn root() -> Who {
    Who::new(0, 0, &[0])
}

/// Small limits, so the tests reach them quickly: about 8 pages and 8 nodes a user, at most
/// 16 nodes; three users' worth in all.
const SMALL: Limits = Limits {
    user_bytes: 8 * PAGE_COST + 8 * NODE_COST,
    user_inodes: 16,
    total_bytes: 3 * (8 * PAGE_COST + 8 * NODE_COST),
};

/// `/tmp` (root's, 1777) and `/home` (root's, 0755) with `/home/test` (test's, 0700) and
/// `/home/guest` (guest's, 0700), as `ramfsd` makes them.
struct World {
    fs: Fs,
    tmp: Ino,
    home: Ino,
}

fn world(limits: Limits) -> World {
    let mut fs = Fs::new(limits);
    let tmp = fs.make_root(0, 0, 0o1777, NOW).unwrap();
    let home = fs.make_root(0, 0, 0o755, NOW).unwrap();
    fs.make_dir_as(home, "test", 1000, 1000, 0o700, NOW)
        .unwrap();
    fs.make_dir_as(home, "guest", 1001, 1001, 0o700, NOW)
        .unwrap();
    World { fs, tmp, home }
}

/// Opens (making it) `path` below `from` for writing as `who`, and writes `bytes` at 0.
fn put(fs: &mut Fs, from: Ino, path: &str, who: &Who, bytes: &[u8]) -> Result<Ino, Status> {
    let o = fs.open(from, path, WRITE | CREATE, CREATE_MODE, who, NOW)?;
    fs.write(o.ino, 0, bytes, NOW)?;
    Ok(o.ino)
}

fn read_all(fs: &Fs, ino: Ino) -> Vec<u8> {
    let size = fs.stat(ino).unwrap().size as usize;
    let mut buf = vec![0u8; size + 10];
    let n = fs.read(ino, 0, &mut buf).unwrap();
    buf.truncate(n);
    buf
}

#[test]
fn limits_of_the_cap() {
    // ramfsd's cap (sumi-config pins it to the configs): a quarter per user (spec §23).
    assert_eq!(CAP_FRAMES, 65_536);
    let l = Limits::of_cap(CAP_FRAMES);
    assert_eq!(l.user_bytes, 64 << 20, "64 MiB per user");
    assert_eq!(l.user_inodes, 65_536);
    assert_eq!(l.total_bytes, 192 << 20, "three quarters of the cap in all");
    // Out of reach of one user and `nobody` (ruling T3-I1).
    assert!(l.total_bytes >= 3 * l.user_bytes);
    assert_eq!(PAGE, 4096);
    assert_eq!(NOBODY, 65_534);
}

/// Ruling T6-NC1: `ramfsd [frames N]` runs with a cap of N frames, at most [`CAP_FRAMES`] and
/// at least [`MIN_CAP_FRAMES`]; without the argument, with [`CAP_FRAMES`].
#[test]
fn cap_from_args_parses_and_refuses() {
    assert_eq!(cap_from_args([]), Ok(CAP_FRAMES));
    assert_eq!(cap_from_args(["frames", "62464"]), Ok(62_464));
    assert_eq!(cap_from_args(["frames", "65536"]), Ok(CAP_FRAMES));
    assert_eq!(cap_from_args(["frames", "16384"]), Ok(MIN_CAP_FRAMES));
    let refused = |args: &[&str]| cap_from_args(args.iter().copied()).unwrap_err();
    assert_eq!(
        refused(&["frames", "65537"]),
        "frames 65537 is more than ramfsd's cap of 65536"
    );
    assert_eq!(
        refused(&["frames", "16383"]),
        "frames 16383 is less than the 16384 ramfsd needs"
    );
    assert_eq!(refused(&["frames", "lots"]), "frames lots is not a number");
    for bad in [
        &["frames"][..],
        &["pages", "100"],
        &["frames", "100", "more"],
    ] {
        assert_eq!(refused(bad), "usage: ramfsd [frames N]", "{bad:?}");
    }
}

/// Phase 7.6 Task 9: the room line reads `N KiB`, or `at least N KiB` when the probe was full
/// (the line goes on `... grow {room} more`: never "4096 KiB or more more").
#[test]
fn room_says_at_least() {
    use std::format;
    assert_eq!(format!("{}", Room(ROOM_PROBE_MOST)), "at least 4096 KiB");
    assert_eq!(format!("{}", Room(768 << 10)), "768 KiB");
}

/// Ruling T6-I1: the room probe takes at most [`ROOM_PROBE_MOST`] (4 MiB) in
/// [`ROOM_PROBE_STEP`] objects, gives back every one it made, and says "at least" when full.
#[test]
fn room_probe_is_bounded_and_given_back() {
    use std::cell::RefCell;
    use std::format;
    assert_eq!(ROOM_PROBE_MOST, 4 << 20);
    assert_eq!(ROOM_PROBE_STEP, 256 << 10);
    // The machine never refuses: the probe stops at its most.
    let (made, freed) = (RefCell::new(Vec::new()), RefCell::new(Vec::new()));
    let room = probe_room(
        |size| {
            made.borrow_mut().push(size);
            Some(made.borrow().len())
        },
        |h| freed.borrow_mut().push(h),
    );
    assert_eq!(room, ROOM_PROBE_MOST);
    assert_eq!(made.borrow().len(), 16);
    assert!(made.borrow().iter().all(|&size| size == ROOM_PROBE_STEP));
    let mut freed = freed.into_inner();
    freed.sort();
    assert_eq!(
        freed,
        (1..=16).collect::<Vec<_>>(),
        "every object given back"
    );
    assert_eq!(format!("{}", Room(room)), "at least 4096 KiB");
    // Refused at the fourth: three made, three given back.
    let (made, freed) = (RefCell::new(0), RefCell::new(0));
    let room = probe_room(
        |_| {
            *made.borrow_mut() += 1;
            (*made.borrow() < 4).then_some(())
        },
        |()| *freed.borrow_mut() += 1,
    );
    assert_eq!((room, *made.borrow(), *freed.borrow()), (768 << 10, 4, 3));
    assert_eq!(format!("{}", Room(room)), "768 KiB");
    assert_eq!(format!("{}", Room(0)), "0 KiB");
}

/// Ruling T6-NC1: the quota and the service's total follow the cap it runs with.
#[test]
fn limits_follow_the_cap_run_with() {
    let l = Limits::of_cap(62_464);
    assert_eq!(l.user_bytes, 61 << 20, "a quarter of 244 MiB");
    assert_eq!(l.total_bytes, 183 << 20);
    assert_eq!(l.user_nodes_reachable(), (61 << 20) / (NODE_COST + 1));
    assert_eq!(l.user_inodes, USER_INODES);
}

#[test]
fn check_follows_the_unix_rules() {
    let mut fs = Fs::new(SMALL);
    let root_dir = fs.make_root(1000, 50, 0o640, NOW).unwrap();
    let d = fs.make_root(1000, 50, 0o070, NOW).unwrap();
    let node = fs.node(root_dir).unwrap();
    // The owner: owner bits.
    assert!(check(1000, &[1000], node, want::READ | want::WRITE));
    assert!(!check(1000, &[1000], node, want::SEARCH));
    // The group: group bits.
    assert!(check(7, &[50], node, want::READ));
    assert!(!check(7, &[50], node, want::WRITE));
    // Others: nothing.
    assert!(!check(7, &[8], node, want::READ));
    // The owner's bits decide for the owner even if the group's allow more.
    assert!(!check(1000, &[50], fs.node(d).unwrap(), want::READ));
    assert!(check(9, &[50], fs.node(d).unwrap(), want::READ));
    // Root is not special (N10): uid 0 is just another owner.
    assert!(!check(0, &[0], node, want::READ));
    // Wanting nothing is always allowed.
    assert!(check(7, &[8], node, 0));
}

#[test]
fn owner_rw_others_denied_0700() {
    let World { mut fs, home, .. } = world(SMALL);
    let t = put(&mut fs, home, "test/notes", &test(), b"mine").unwrap();
    assert_eq!(read_all(&fs, t), b"mine");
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
            .map(|o| o.ino),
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
    let (names, next) = fs.read_dir(d.ino, &test(), 0, 8192).unwrap();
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
    let World { mut fs, tmp, .. } = world(SMALL);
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
    let (names, _) = fs
        .read_dir(
            fs.lookup(tmp, "shared", &in_group).unwrap(),
            &in_group,
            0,
            8192,
        )
        .unwrap();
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
    let World { mut fs, tmp, .. } = world(SMALL);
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

/// The pages `uid` still has room for under `limits`.
fn pages_left(fs: &Fs, limits: &Limits, uid: u32) -> u64 {
    (limits.user_bytes - fs.usage(uid).bytes) / PAGE_COST
}

#[test]
fn per_user_limit_no_space() {
    let World { mut fs, tmp, .. } = world(SMALL);
    let a = fs
        .open(tmp, "a", WRITE | CREATE, CREATE_MODE, &guest(), NOW)
        .unwrap()
        .ino;
    let page = vec![7u8; PAGE];
    let room = pages_left(&fs, &SMALL, 1001);
    assert!(room >= 6, "{room}");
    for i in 0..room {
        fs.write(a, i * PAGE as u64, &page, NOW).unwrap();
    }
    assert_eq!(fs.usage(1001).pages, room);
    // A at its quarter: NO_SPACE, nothing written (the size stays).
    assert_eq!(fs.write(a, room * PAGE as u64, b"x", NOW), Err(NO_SPACE));
    assert_eq!(fs.stat(a).unwrap().size, room * PAGE as u64);
    assert!(fs.usage(1001).bytes <= SMALL.user_bytes);
    // A write into pages it holds still goes.
    assert_eq!(fs.write(a, 0, b"ok", NOW), Ok(2));
    // A second file of its: NO_SPACE as soon as it needs room (for its node, or its page).
    match put(&mut fs, tmp, "a2", &guest(), b"") {
        Ok(a2) => assert_eq!(fs.write(a2, 0, b"y", NOW), Err(NO_SPACE)),
        Err(e) => assert_eq!(e, NO_SPACE),
    }
    // B still writes.
    let b = put(&mut fs, tmp, "b", &test(), &page).unwrap();
    assert_eq!(read_all(&fs, b), page);
    // A write that would cross the limit writes nothing at all.
    let two = vec![1u8; 2 * PAGE];
    let b2 = put(&mut fs, tmp, "b2", &test(), b"").unwrap();
    let mut i = 0;
    while pages_left(&fs, &SMALL, 1000) > 1 {
        fs.write(b2, i * PAGE as u64, &page, NOW).unwrap();
        i += 1;
    }
    let before = fs.usage(1000);
    assert_eq!(fs.write(b2, 100 * PAGE as u64, &two, NOW), Err(NO_SPACE));
    assert_eq!(fs.usage(1000), before);
    // Space comes back when A cuts its file.
    fs.set_size(a, PAGE as u64, NOW).unwrap();
    assert_eq!(fs.usage(1001).pages, 1);
    let a3 = put(&mut fs, tmp, "a3", &guest(), b"").unwrap();
    assert_eq!(fs.write(a3, 0, b"y", NOW), Ok(1));
}

/// The service's own limit: reached here only because these limits make it smaller than one
/// user's (`Limits::of_cap` puts it out of reach of one user and `nobody`:
/// `one_user_cannot_starve_another`).
#[test]
fn whole_service_limit() {
    let big = Limits {
        user_bytes: 1 << 30,
        user_inodes: 100,
        total_bytes: 1 << 30,
    };
    let base = world(big).fs.total().bytes;
    let limits = Limits {
        total_bytes: base + node_cost("a") + 3 * PAGE_COST,
        ..big
    };
    let World { mut fs, tmp, .. } = world(limits);
    let page = vec![1u8; PAGE];
    let a = put(&mut fs, tmp, "a", &guest(), b"").unwrap();
    for i in 0..3 {
        fs.write(a, i * PAGE as u64, &page, NOW).unwrap();
    }
    assert_eq!(fs.total().bytes, limits.total_bytes);
    assert_eq!(fs.write(a, 3 * PAGE as u64, b"x", NOW), Err(NO_SPACE));
    assert_eq!(
        fs.open(tmp, "b", WRITE | CREATE, CREATE_MODE, &test(), NOW),
        Err(NO_SPACE)
    );
    assert_eq!(fs.mkdir(tmp, "e", 0o755, &test(), NOW), Err(NO_SPACE));
    // Room comes back as pages go.
    fs.set_size(a, 0, NOW).unwrap();
    put(&mut fs, tmp, "b", &test(), b"x").unwrap();
}

#[test]
fn inode_limit() {
    let World { mut fs, tmp, .. } = world(SMALL);
    // guest has its home already: 15 more.
    assert_eq!(fs.usage(1001).inodes, 1);
    for i in 0..SMALL.user_inodes - 1 {
        let name = std::format!("f{i}");
        if i % 2 == 0 {
            put(&mut fs, tmp, &name, &guest(), b"").unwrap();
        } else {
            fs.mkdir(tmp, &name, 0o700, &guest(), NOW).unwrap();
        }
    }
    assert_eq!(fs.usage(1001).inodes, SMALL.user_inodes);
    // The inode limit, not the bytes, stops it.
    assert!(fs.usage(1001).bytes + node_cost("more") <= SMALL.user_bytes);
    assert_eq!(
        fs.open(tmp, "more", WRITE | CREATE, CREATE_MODE, &guest(), NOW),
        Err(NO_SPACE)
    );
    assert_eq!(fs.mkdir(tmp, "more", 0o700, &guest(), NOW), Err(NO_SPACE));
    // Opening one it has is no new inode.
    fs.open(tmp, "f0", WRITE | CREATE, CREATE_MODE, &guest(), NOW)
        .unwrap();
    // Others still make files.
    put(&mut fs, tmp, "t", &test(), b"").unwrap();
    // Removing one gives it back.
    fs.unlink(tmp, "f0", &guest(), NOW).unwrap();
    put(&mut fs, tmp, "more", &guest(), b"").unwrap();
}

/// Ruling T3-I2: a node's name counts for its owner, and a rename to a longer name needs room.
#[test]
fn names_count_for_their_owner() {
    let World { mut fs, tmp, .. } = world(SMALL);
    let before = fs.usage(1000).bytes;
    put(&mut fs, tmp, "ab", &test(), b"").unwrap();
    assert_eq!(fs.usage(1000).bytes, before + NODE_COST + 2);
    fs.rename(tmp, "ab", "abcdef", &test(), NOW).unwrap();
    assert_eq!(fs.usage(1000).bytes, before + NODE_COST + 6);
    fs.rename(tmp, "abcdef", "a", &test(), NOW).unwrap();
    assert_eq!(fs.usage(1000).bytes, before + NODE_COST + 1);
    // Renamed by someone else (the sticky bit lets /tmp's owner): still its owner's bytes.
    fs.rename(tmp, "a", "abc", &root(), NOW).unwrap();
    assert_eq!(fs.usage(1000).bytes, before + NODE_COST + 3);
    fs.unlink(tmp, "abc", &test(), NOW).unwrap();
    assert_eq!(fs.usage(1000).bytes, before);
    // 10 bytes from its limit, a rename 11 bytes longer is NO_SPACE and nothing changes.
    let home_only = world(SMALL).fs.usage(1000).bytes;
    let tight = Limits {
        user_bytes: home_only + node_cost("abc") + 10,
        ..SMALL
    };
    let World { mut fs, tmp, .. } = world(tight);
    put(&mut fs, tmp, "abc", &test(), b"").unwrap();
    let full = fs.usage(1000);
    assert_eq!(full.bytes, tight.user_bytes - 10);
    assert_eq!(
        fs.rename(tmp, "abc", "abcdefghijklmn", &test(), NOW),
        Err(NO_SPACE)
    );
    assert_eq!(fs.usage(1000), full);
    assert!(fs.lookup(tmp, "abc", &test()).is_ok());
    fs.rename(tmp, "abc", "abcdefghijklm", &test(), NOW)
        .unwrap();
    assert_eq!(fs.usage(1000).bytes, tight.user_bytes);
}

#[test]
fn root_has_its_own_quarter() {
    let World { mut fs, tmp, .. } = world(SMALL);
    let page = vec![3u8; PAGE];
    let r = put(&mut fs, tmp, "r", &root(), b"").unwrap();
    let room = pages_left(&fs, &SMALL, 0);
    for i in 0..room {
        fs.write(r, i * PAGE as u64, &page, NOW).unwrap();
    }
    // Root is no exception (N10): at its quarter, NO_SPACE.
    assert_eq!(fs.write(r, room * PAGE as u64, &page, NOW), Err(NO_SPACE));
    assert_eq!(fs.usage(0).pages, room);
    // The others still write.
    put(&mut fs, tmp, "t", &test(), &page).unwrap();
    put(&mut fs, tmp, "g", &guest(), &page).unwrap();
}

#[test]
fn rename_over_existing_file() {
    let World { mut fs, tmp, home } = world(SMALL);
    put(&mut fs, home, "test/a", &test(), b"new").unwrap();
    put(&mut fs, home, "test/b", &test(), &vec![9u8; 2 * PAGE]).unwrap();
    assert_eq!(fs.usage(1000).pages, 3);
    fs.rename(home, "test/a", "test/b", &test(), NOW).unwrap();
    assert_eq!(fs.lookup(home, "test/a", &test()), Err(NOT_FOUND));
    let b = fs.lookup(home, "test/b", &test()).unwrap();
    assert_eq!(read_all(&fs, b), b"new");
    // The file it replaced is gone, and its pages and inode given back.
    let u = fs.usage(1000);
    assert_eq!((u.pages, u.inodes), (1, 2));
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
        fs.rename(home, "test/f", "guest/f", &test(), NOW),
        Err(DENIED)
    );
    // A renamed directory's children move with it.
    fs.mkdir(tmp, "m", 0o755, &test(), NOW).unwrap();
    put(&mut fs, tmp, "m/in", &test(), b"in").unwrap();
    fs.rename(tmp, "m", "n", &test(), NOW).unwrap();
    let moved = fs.lookup(tmp, "n/in", &test()).unwrap();
    assert_eq!(read_all(&fs, moved), b"in");
}

#[test]
fn unlink_non_empty_dir_refused() {
    let World { mut fs, home, .. } = world(SMALL);
    fs.mkdir(home, "test/d", 0o755, &test(), NOW).unwrap();
    put(&mut fs, home, "test/d/f", &test(), b"f").unwrap();
    assert_eq!(fs.unlink(home, "test/d", &test(), NOW), Err(NOT_EMPTY));
    fs.unlink(home, "test/d/f", &test(), NOW).unwrap();
    fs.unlink(home, "test/d", &test(), NOW).unwrap();
    assert_eq!(fs.lookup(home, "test/d", &test()), Err(NOT_FOUND));
    assert_eq!(fs.unlink(home, "test/d", &test(), NOW), Err(NOT_FOUND));
    // The connection's own directory is no name to remove.
    assert_eq!(fs.unlink(home, "", &root(), NOW), Err(BAD_PATH));
    // A removed node's id is never used again: a stale one is NOT_FOUND.
    let f = put(&mut fs, home, "test/gone", &test(), b"x").unwrap();
    fs.unlink(home, "test/gone", &test(), NOW).unwrap();
    assert_eq!(fs.stat(f), Err(NOT_FOUND));
    assert_eq!(fs.write(f, 0, b"x", NOW), Err(NOT_FOUND));
    let again = put(&mut fs, home, "test/gone", &test(), b"x").unwrap();
    assert_ne!(again, f);
}

#[test]
fn create_carries_its_mode() {
    let World { mut fs, tmp, home } = world(SMALL);
    let o = fs
        .open(tmp, "k", WRITE | CREATE, 0o600, &test(), NOW)
        .unwrap();
    assert_eq!(fs.stat(o.ino).unwrap().mode, 0o600);
    // Only the permission bits are kept: sticky, set-id and the rest are not.
    let o = fs
        .open(tmp, "k2", WRITE | CREATE, 0o7777, &test(), NOW)
        .unwrap();
    assert_eq!(fs.stat(o.ino).unwrap().mode, 0o777);
    // The mode is read only with CREATE: an open of what is there leaves its mode.
    fs.open(tmp, "k", WRITE | CREATE, 0o666, &test(), NOW)
        .unwrap();
    let again = fs.open(tmp, "k", 0, 0, &test(), NOW).unwrap().ino;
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
    let World { mut fs, tmp, .. } = world(SMALL);
    // CREATE makes; again it opens what is there; EXCLUSIVE refuses it.
    let a = fs
        .open(tmp, "a", WRITE | CREATE, CREATE_MODE, &test(), NOW)
        .unwrap();
    assert_eq!((a.kind, a.read, a.write), (kind::FILE, true, true));
    assert_eq!(
        fs.open(tmp, "a", WRITE | CREATE, CREATE_MODE, &test(), NOW)
            .map(|o| o.ino),
        Ok(a.ino)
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
    fs.write(a.ino, 0, b"hello", NOW).unwrap();
    fs.open(tmp, "a", WRITE | TRUNCATE, CREATE_MODE, &test(), NOW)
        .unwrap();
    assert_eq!(fs.stat(a.ino).unwrap().size, 0);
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
            .map(|o| o.ino),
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
fn reads_writes_holes_and_sizes() {
    let World { mut fs, tmp, .. } = world(SMALL);
    let f = put(&mut fs, tmp, "f", &test(), b"").unwrap();
    // A write past the end leaves a hole that reads as zeros and holds no page.
    assert_eq!(fs.write(f, 3 * PAGE as u64 + 10, b"end", NOW), Ok(3));
    assert_eq!(fs.usage(1000).pages, 1);
    let data = read_all(&fs, f);
    assert_eq!(data.len(), 3 * PAGE + 13);
    assert!(data[..3 * PAGE + 10].iter().all(|&b| b == 0));
    assert_eq!(&data[3 * PAGE + 10..], b"end");
    // A write across a page boundary.
    fs.write(f, PAGE as u64 - 2, b"abcd", NOW).unwrap();
    let mut four = [0u8; 4];
    assert_eq!(fs.read(f, PAGE as u64 - 2, &mut four), Ok(4));
    assert_eq!(&four, b"abcd");
    assert_eq!(fs.usage(1000).pages, 3);
    // A read past the end reads nothing.
    assert_eq!(fs.read(f, 1 << 30, &mut four), Ok(0));
    // Cut inside a page: the rest of that page reads as zeros when it grows again.
    fs.set_size(f, PAGE as u64 - 1, NOW).unwrap();
    assert_eq!(fs.usage(1000).pages, 1);
    fs.set_size(f, PAGE as u64 + 5, NOW).unwrap();
    assert_eq!(fs.usage(1000).pages, 1, "growing holds no page");
    let data = read_all(&fs, f);
    assert_eq!(data.len(), PAGE + 5);
    assert_eq!(data[PAGE - 2], b'a');
    assert!(data[PAGE - 1..].iter().all(|&b| b == 0));
    // Past the largest file.
    assert_eq!(fs.write(f, MAX_FILE_SIZE, b"x", NOW), Err(INVALID));
    assert_eq!(fs.write(f, u64::MAX, b"x", NOW), Err(INVALID));
    assert_eq!(fs.set_size(f, MAX_FILE_SIZE + 1, NOW), Err(INVALID));
    // Directories are not files.
    assert_eq!(fs.write(tmp, 0, b"x", NOW), Err(INVALID));
    let mut buf = [0u8; 4];
    assert_eq!(fs.read(tmp, 0, &mut buf), Err(INVALID));
    let st = fs.stat(tmp).unwrap();
    assert_eq!((st.kind, st.mode, st.uid), (kind::DIR, 0o1777, 0));
}

#[test]
fn mkdir_set_mode_and_search() {
    let World { mut fs, tmp, home } = world(SMALL);
    fs.mkdir(home, "test/d", 0o7755, &test(), NOW).unwrap();
    // The bits a node keeps: no set-id bits.
    assert_eq!(
        fs.stat(fs.lookup(home, "test/d", &test()).unwrap())
            .unwrap()
            .mode,
        0o1755
    );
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
    assert_eq!(fs.read_dir(s.ino, &test(), 0, 8192).unwrap().0.len(), 1);
    // A directory without read: reached (search), not listed.
    fs.set_mode(tmp, "s", 0o100, &test(), NOW).unwrap();
    let s = fs.open(tmp, "s", 0, CREATE_MODE, &test(), NOW).unwrap();
    assert_eq!(fs.read_dir(s.ino, &test(), 0, 8192), Err(DENIED));
    // Neither: not opened.
    fs.set_mode(tmp, "s", 0o000, &test(), NOW).unwrap();
    assert_eq!(fs.open(tmp, "s", 0, CREATE_MODE, &test(), NOW), Err(DENIED));
}

#[test]
fn read_dir_pages() {
    let World { mut fs, tmp, .. } = world(Limits::of_cap(CAP_FRAMES));
    let mut want = Vec::new();
    for i in 0..300 {
        let name = std::format!("{i:0>200}");
        put(&mut fs, tmp, &name, &test(), b"").unwrap();
        want.push(name);
    }
    want.sort();
    let mut got = Vec::new();
    let mut cursor = 0;
    for _ in 0..100 {
        let (page, next) = fs.read_dir(tmp, &test(), cursor, 8192).unwrap();
        let bytes: usize = page.iter().map(|(n, _)| n.len() + 2).sum();
        assert!(bytes <= 8192);
        got.extend(page.into_iter().map(|(n, _)| n));
        if next == 0 {
            break;
        }
        cursor = next;
    }
    assert_eq!(got, want);
}

/// Random operations by three users never panic, and the usage the service keeps is always
/// what the tree holds (pages and inodes per owner, and in all).
#[test]
fn random_operations_keep_the_accounting() {
    let mut rng = 0x5EED_u64;
    let mut next = move || {
        rng ^= rng >> 12;
        rng ^= rng << 25;
        rng ^= rng >> 27;
        rng.wrapping_mul(0x2545_F491_4F6C_DD1D)
    };
    let users = [test(), guest(), root()];
    let names = ["a", "b", "c", "d/e", "d", "a/x", "d/f", ""];
    let limits = Limits {
        user_bytes: 12 * PAGE_COST + 6 * NODE_COST,
        user_inodes: 10,
        total_bytes: 30 * PAGE_COST + 12 * NODE_COST,
    };
    let World { mut fs, tmp, home } = world(limits);
    let mut open: Vec<Ino> = Vec::new();
    for _ in 0..20_000 {
        let who = &users[(next() % 3) as usize];
        let at = if next() % 2 == 0 { tmp } else { home };
        let p = names[(next() % names.len() as u64) as usize];
        let q = names[(next() % names.len() as u64) as usize];
        let off = next() % (6 * PAGE as u64);
        let len = (next() % (3 * PAGE as u64)) as usize;
        match next() % 9 {
            0 => {
                let flags = (next() % 64) as u32 & !sumi_proto::dir::NODE;
                if let Ok(o) = fs.open(at, p, flags, CREATE_MODE, who, NOW) {
                    open.push(o.ino);
                }
            }
            1 => {
                let _ = fs.mkdir(at, p, (next() % 0o10000) as u16, who, NOW);
            }
            2 => {
                let _ = fs.unlink(at, p, who, NOW);
            }
            3 => {
                let _ = fs.rename(at, p, q, who, NOW);
            }
            4 => {
                let _ = fs.set_mode(at, p, (next() % 0o10000) as u16, who, NOW);
            }
            5 | 6 => {
                if let Some(&ino) = open.get((next() % (open.len() as u64 + 1)) as usize) {
                    let _ = fs.write(ino, off, &vec![1u8; len], NOW);
                }
            }
            7 => {
                if let Some(&ino) = open.get((next() % (open.len() as u64 + 1)) as usize) {
                    let _ = fs.set_size(ino, off, NOW);
                }
            }
            _ => {
                if let Some(&ino) = open.get((next() % (open.len() as u64 + 1)) as usize) {
                    let mut buf = vec![0u8; len];
                    let _ = fs.read(ino, off, &mut buf);
                    let _ = fs.read_dir(ino, who, 0, 8192);
                    let _ = fs.stat(ino);
                }
            }
        }
        let (by_owner, total) = fs.recount();
        for (uid, usage) in &by_owner {
            assert_eq!(fs.usage(*uid), *usage, "uid {uid}");
        }
        for uid in [0, 1000, 1001] {
            assert_eq!(
                fs.usage(uid),
                by_owner.get(&uid).copied().unwrap_or_default()
            );
            let u = fs.usage(uid);
            assert!(u.bytes <= limits.user_bytes && u.inodes <= limits.user_inodes);
        }
        assert_eq!(fs.total(), total);
        assert!(total.bytes <= limits.total_bytes);
    }
    let _: BTreeMap<u32, Usage> = fs.recount().0;
    let _ = String::new();
}

/// Ruling T3-I1 (Review Focus 5): one user at its own limits, as itself and as `nobody` (an
/// open with no trusted stamp), cannot make another user's create, mkdir or write fail: the
/// service's totals are out of reach of one uid, and of one uid and `nobody`.
#[test]
fn one_user_cannot_starve_another() {
    let World { mut fs, tmp, .. } = world(Limits::of_cap(CAP_FRAMES));
    for who in [guest(), Who::nobody()] {
        let mut i = 0u64;
        loop {
            let name = std::format!("{}-{i}", who.uid);
            match fs.open(tmp, &name, WRITE | CREATE, CREATE_MODE, &who, NOW) {
                Ok(_) => i += 1,
                Err(e) => {
                    assert_eq!(e, NO_SPACE, "uid {} after {i}", who.uid);
                    break;
                }
            }
        }
        assert!(i > 1000, "uid {} made only {i}", who.uid);
    }
    // `test` is under its own limits: it still makes a file, a directory and a page.
    let t = put(&mut fs, tmp, "mine", &test(), &[5u8; PAGE]).unwrap();
    assert_eq!(read_all(&fs, t), [5u8; PAGE]);
    fs.mkdir(tmp, "mine.d", 0o755, &test(), NOW).unwrap();
    // `guest` is still refused: the limit is its own.
    assert_eq!(
        fs.open(tmp, "more", WRITE | CREATE, CREATE_MODE, &guest(), NOW),
        Err(NO_SPACE)
    );
}

/// Ruling T3-I1: an open on a node connection acts as the trusted stamp `nsd` forwarded (as
/// `nobody` without one); an open on any other directory connection acts as the identity that
/// connection was opened with, whatever stamp comes with it.
#[test]
fn opens_act_as_the_held_identity() {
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
}

/// Ruling T3-I2: what the service counts (`Usage::bytes`) bounds what its tree holds on the
/// heap, measured as `dlmalloc` sizes its chunks, in the worst shapes: every file alone in its
/// own directory with a longest name and one page, names in rising and falling order, and
/// half of them removed again.
#[test]
fn charged_bytes_bound_the_heap() {
    let limits = Limits::of_cap(CAP_FRAMES);
    counting::start();
    let World { mut fs, tmp, .. } = world(limits);
    let base = counting::live();
    let base_charged = fs.total().bytes;
    let long = |c: char, i: usize| -> String {
        let mut s = std::format!("{i:06}");
        while s.len() < sumi_proto::NAME_MAX {
            s.push(c);
        }
        s
    };
    let check = |fs: &Fs, what: &str| {
        let held = counting::live() - base;
        let charged = fs.total().bytes - base_charged;
        assert!(
            held <= charged as i64,
            "{what}: the tree holds {held} bytes, {charged} were charged"
        );
    };
    // Directories holding one file each, a page in each file.
    for i in 0..600 {
        let d = long('d', i);
        fs.mkdir(tmp, &d, 0o755, &test(), NOW).unwrap();
        let f = std::format!("{d}/{}", long('f', i));
        let o = fs
            .open(tmp, &f, WRITE | CREATE, CREATE_MODE, &test(), NOW)
            .unwrap();
        fs.write(o.ino, 0, b"x", NOW).unwrap();
    }
    check(&fs, "one file a directory");
    // Many names in one directory, falling order, empty files.
    fs.mkdir(tmp, "many", 0o755, &guest(), NOW).unwrap();
    for i in (0..2000).rev() {
        let f = std::format!("many/{}", long('m', i));
        fs.open(tmp, &f, WRITE | CREATE, CREATE_MODE, &guest(), NOW)
            .unwrap();
    }
    check(&fs, "falling names");
    // Every other removed: the maps keep their nodes half full.
    for i in (0..2000).step_by(2) {
        fs.unlink(tmp, &std::format!("many/{}", long('m', i)), &guest(), NOW)
            .unwrap();
    }
    check(&fs, "half removed");
    // Files with scattered pages.
    for i in 0..50 {
        let o = fs
            .open(
                tmp,
                &std::format!("p{i}"),
                WRITE | CREATE,
                CREATE_MODE,
                &root(),
                NOW,
            )
            .unwrap();
        for k in 0..20u64 {
            fs.write(o.ino, k * 7 * PAGE as u64, b"y", NOW).unwrap();
        }
    }
    check(&fs, "scattered pages");
    counting::stop();
}

/// A global allocator that counts, for the thread that asked ([`counting::start`]), the bytes
/// live on the heap as `dlmalloc` (`std`'s allocator on Sumi) sizes chunks: the request plus
/// its 8-byte header, rounded up to 16, at least 32.
mod counting {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    std::thread_local! {
        static ON: Cell<bool> = const { Cell::new(false) };
        static LIVE: Cell<i64> = const { Cell::new(0) };
    }

    fn chunk(size: usize) -> i64 {
        (size.saturating_add(8).next_multiple_of(16)).max(32) as i64
    }

    fn add(n: i64) {
        let _ = ON.try_with(|on| {
            if on.get() {
                let _ = LIVE.try_with(|l| l.set(l.get() + n));
            }
        });
    }

    pub fn start() {
        LIVE.with(|l| l.set(0));
        ON.with(|o| o.set(true));
    }

    pub fn stop() {
        ON.with(|o| o.set(false));
    }

    pub fn live() -> i64 {
        LIVE.with(Cell::get)
    }

    struct Counting;

    // SAFETY: every call goes to `System` unchanged; only the counts are kept beside.
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            add(chunk(layout.size()));
            // SAFETY: the caller's contract, passed on.
            unsafe { System.alloc(layout) }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            add(-chunk(layout.size()));
            // SAFETY: the caller's contract, passed on.
            unsafe { System.dealloc(ptr, layout) }
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            add(chunk(layout.size()));
            // SAFETY: the caller's contract, passed on.
            unsafe { System.alloc_zeroed(layout) }
        }

        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new: usize) -> *mut u8 {
            add(chunk(new) - chunk(layout.size()));
            // SAFETY: the caller's contract, passed on.
            unsafe { System.realloc(ptr, layout, new) }
        }
    }

    #[global_allocator]
    static COUNTING: Counting = Counting;
}

/// `dlmalloc`'s chunk for a request of `n` bytes (64-bit): the request and an 8-byte header,
/// rounded up to 16, at least 32.
fn dl_chunk(n: usize) -> u64 {
    (n + 8).next_multiple_of(16).max(32) as u64
}

/// What a `BTreeMap<K, V>`'s leaf and inner node take on the heap (11 entries; an inner node
/// adds 12 edges), as `dlmalloc` sizes them.
fn map_nodes<K, V>() -> (u64, u64) {
    // A leaf: its parent pointer, its index in it and its length, then the keys and values.
    let leaf = (8 + 2 + 2 + 11 * (size_of::<K>() + size_of::<V>())).next_multiple_of(8);
    (dl_chunk(leaf), dl_chunk(leaf + 12 * 8))
}

/// Ruling T3-I2: [`NODE_COST`] and [`PAGE_COST`] cover what a node and a page cost on the
/// heap in the worst shape, worked out from the maps' layout: a map's nodes but its root hold
/// at least 5 of 11 entries (a leaf's share at most a fifth, the inner nodes above at most a
/// fifth of a fifth with the levels above them), and a node alone in its directory pays a whole
/// leaf of the entries. `charged_bytes_bound_the_heap` measures the same in practice.
#[test]
fn costs_cover_the_maps() {
    let (nodes_leaf, nodes_inner) = map_nodes::<Ino, Inode>();
    let (entries_leaf, entries_inner) = map_nodes::<String, Ino>();
    let (pages_leaf, pages_inner) = map_nodes::<u64, std::boxed::Box<[u8]>>();
    let share = |leaf: u64, inner: u64| leaf.div_ceil(5) + inner.div_ceil(20);
    let name_header = 31; // `dl_chunk(n) - n` at most, for a name of 1 to 255 bytes.
    let node = share(nodes_leaf, nodes_inner)
        + entries_leaf
        + share(entries_leaf, entries_inner)
        + name_header
        + pages_leaf.max(entries_leaf);
    assert!(node <= NODE_COST, "a node takes up to {node} bytes");
    let page = dl_chunk(PAGE) + share(pages_leaf, pages_inner);
    assert!(page <= PAGE_COST, "a page takes up to {page} bytes");
    for n in 1..=sumi_proto::NAME_MAX {
        assert!(dl_chunk(n) - n as u64 <= name_header);
    }
}

/// Ruling T3-I2, in the style of `consoled`'s `fits.rs`: `ramfsd`'s cap holds everything its
/// users may be charged (three quarters of it), what it holds before any of them
/// ([`START_BYTES`]), one [`HEAP_PROBE`], and a quarter of the charged bytes again for the
/// heap's slack (`dlmalloc` keeps freed chunks for reuse; a heap that grows past the cap all the
/// same answers `NO_SPACE`, never aborts: [`heap_room`]). Its reserve holds what it does not ask
/// for fallibly: [`START_BYTES`] and one probe (file pages and the probe ask fallibly, so a pool
/// drawn down elsewhere gives `NO_SPACE` too).
#[test]
fn the_cap_holds_the_worst_case() {
    // At every cap `ramfsd` may run with (ruling T6-NC1): the ends of the range checked.
    for frames in [MIN_CAP_FRAMES, CAP_FRAMES] {
        let l = Limits::of_cap(frames);
        let cap = frames * PAGE as u64;
        let slack = l.total_bytes / 4;
        let need = l.total_bytes + START_BYTES + HEAP_PROBE as u64 + slack;
        assert!(need <= cap, "{need} bytes needed, a cap of {cap}");
    }
    let l = Limits::of_cap(CAP_FRAMES);
    let reserve = RESERVE_FRAMES * PAGE as u64;
    assert!(
        START_BYTES + HEAP_PROBE as u64 <= reserve,
        "a reserve of {reserve} bytes"
    );
    // Each user's quarter holds its files at the spec's sizes: 64 MiB less what a page costs
    // beyond its 4 KiB.
    assert!(l.user_bytes / PAGE_COST * PAGE as u64 >= 62 << 20);
    // Task 3 re-review N3: spec §23's 65 536 nodes are a ceiling never reached: at most 43 662
    // (one-byte names, no pages) fit in a quarter.
    assert_eq!(l.user_nodes_reachable(), 43_662);
    assert!(l.user_nodes_reachable() < l.user_inodes);
    // Task 3 re-review N1: the probe covers the largest a request holds besides its pages,
    // a read: its data and its reply (each with `dlmalloc`'s 16 bytes, rounded up to 16), and
    // a node with its longest name.
    let chunk = |n: usize| (n + 16).div_ceil(16) * 16;
    let read = chunk(sumi_proto::file::READ_MAX)
        + chunk(sumi_proto::header::HEADER_LEN + 4 + sumi_proto::file::READ_MAX);
    assert!(read + (NODE_COST as usize + sumi_proto::NAME_MAX) <= HEAP_PROBE);
}

/// Task 3 re-review N2: only the requests that can grow the heap, or need a large reply, are
/// probed first; at the cap, a user can still unlink, shrink, change modes, sync and stat
/// (and so give room back).
#[test]
fn only_growth_is_probed() {
    use sumi_proto::{dir, file};
    for ordinal in [dir::READ_DIR, dir::MKDIR, dir::RENAME] {
        assert!(needs_heap_room(kind::DIR, ordinal), "{ordinal:#x}");
    }
    for ordinal in [dir::UNLINK, dir::SET_MODE, file::STAT] {
        assert!(!needs_heap_room(kind::DIR, ordinal), "{ordinal:#x}");
    }
    for ordinal in [file::READ, file::WRITE] {
        assert!(needs_heap_room(kind::FILE, ordinal), "{ordinal:#x}");
    }
    for ordinal in [file::SET_SIZE, file::SYNC, file::STAT] {
        assert!(!needs_heap_room(kind::FILE, ordinal), "{ordinal:#x}");
    }
}

/// Phase 7.7 Task 3 (stat's ids): a node's `file_id` is its number. Two opens of one file
/// give one id, by whatever path; two nodes never share one, the two roots among them; a
/// rename keeps it; and a removed node's is never given again, were a new file made at its
/// name. Never 0.
#[test]
fn stat_names_the_file() {
    let World { mut fs, tmp, home } = world(SMALL);
    let id = |fs: &Fs, ino: Ino| fs.stat(ino).unwrap().file_id;
    let a = put(&mut fs, tmp, "a", &test(), b"one").unwrap();
    let b = put(&mut fs, tmp, "b", &test(), b"one").unwrap();
    fs.mkdir(tmp, "d", 0o755, &test(), NOW).unwrap();
    let d = fs.lookup(tmp, "d", &test()).unwrap();
    let c = put(&mut fs, d, "c", &test(), b"").unwrap();
    // One file, however it is reached and however often it is opened.
    let again = fs.open(tmp, "a", 0, CREATE_MODE, &test(), NOW).unwrap().ino;
    assert_eq!(id(&fs, again), id(&fs, a));
    assert_eq!(id(&fs, fs.lookup(tmp, "d/c", &test()).unwrap()), id(&fs, c));
    assert_eq!(id(&fs, fs.lookup(d, "c", &test()).unwrap()), id(&fs, c));
    // No two nodes share one: files of the same bytes, an empty file, directories, the roots.
    let all = [tmp, home, a, b, d, c];
    for (i, x) in all.iter().enumerate() {
        assert_ne!(id(&fs, *x), 0);
        for y in &all[i + 1..] {
            assert_ne!(id(&fs, *x), id(&fs, *y));
        }
    }
    // A rename keeps the file, so its id.
    let before = id(&fs, a);
    fs.rename(tmp, "a", "d/moved", &test(), NOW).unwrap();
    assert_eq!(id(&fs, fs.lookup(tmp, "d/moved", &test()).unwrap()), before);
    // A new file at a removed one's name is another file.
    let gone = id(&fs, b);
    fs.unlink(tmp, "b", &test(), NOW).unwrap();
    let new = put(&mut fs, tmp, "b", &test(), b"one").unwrap();
    assert_ne!(id(&fs, new), gone);
    assert!(all.iter().all(|x| *x == b || id(&fs, *x) != id(&fs, new)));
}

/// Phase 7.8 Task 5 (invariant F1, ruling 78-D4): a snapshot, the one way a file of `ramfsd`
/// becomes code, needs execute permission by `check`'s one rule: the owner's bits for the
/// owner (even when others' allow more), else the group's for a member, else the others'.
/// The answer is the file's size; a directory is no file to run.
#[test]
fn snapshot_needs_the_execute_bit() {
    let World { mut fs, tmp, .. } = world(SMALL);
    let f = put(&mut fs, tmp, "prog", &test(), b"twenty bytes of code").unwrap();
    let member = Who::new(1002, 1002, &[1000]);
    let mode = |fs: &mut Fs, mode: u16| fs.set_mode(tmp, "prog", mode, &test(), NOW).unwrap();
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
    // A directory, whatever its bits (`x` is search there).
    let d = fs.mkdir(tmp, "d", 0o777, &test(), NOW).unwrap();
    assert_eq!(fs.snapshot_allowed(d, &test()), Err(INVALID));
    assert_eq!(fs.snapshot_allowed(tmp, &test()), Err(INVALID));
    // A node that is gone.
    fs.unlink(tmp, "prog", &test(), NOW).unwrap();
    assert_eq!(fs.snapshot_allowed(f, &test()), Err(NOT_FOUND));
}

/// Phase 7.8 Task 5 (N10): root is not special for the execute bit either. Root that does not
/// own a `0o700` file is an other, and has none; root owning a `0o644` file has none.
#[test]
fn snapshot_has_no_root_exception() {
    let World { mut fs, tmp, .. } = world(SMALL);
    let f = put(&mut fs, tmp, "prog", &test(), b"code").unwrap();
    fs.set_mode(tmp, "prog", 0o700, &test(), NOW).unwrap();
    assert_eq!(fs.snapshot_allowed(f, &test()), Ok(4));
    assert_eq!(fs.snapshot_allowed(f, &root()), Err(DENIED));
    let r = put(&mut fs, tmp, "root's", &root(), b"code").unwrap();
    assert_eq!(fs.node(r).unwrap().mode, 0o644);
    assert_eq!(fs.snapshot_allowed(r, &root()), Err(DENIED));
    fs.set_mode(tmp, "root's", 0o744, &root(), NOW).unwrap();
    assert_eq!(fs.snapshot_allowed(r, &root()), Ok(4));
    assert_eq!(fs.snapshot_allowed(r, &test()), Err(DENIED));
}

/// Phase 7.8 Task 5: a `GetSnapshot` reads the whole file into a buffer of `ramfsd`'s heap
/// piece by piece, so it probes the heap first, as a `Read` does; on a directory it is no
/// request at all.
#[test]
fn snapshot_asks_for_heap_room() {
    use sumi_proto::file;
    assert!(needs_heap_room(kind::FILE, file::GET_SNAPSHOT));
    assert!(!needs_heap_room(kind::DIR, file::GET_SNAPSHOT));
    assert!(!needs_heap_room(kind::FILE, file::GET_VMO));
    assert!(!needs_heap_room(kind::FILE, file::GET_SLICE));
    assert_eq!(want::EXECUTE, want::SEARCH);
    assert_eq!(want::EXECUTE, 1);
}

/// The skeleton the home tests use, as `ramfsd` reads it from `/boot/share/skel`.
const SKEL: &[(&str, &[u8])] = &[(
    ".config/fude/init",
    b"# Fude's start file\nalias ll='ls -l'\n",
)];

/// Phase 7.6 (ruling 76-C8 I6): `MAKE_HOME` refuses a uid that owns any node, anywhere (a
/// file left in `/tmp` by an earlier holder of the uid), so it is never handed to a new user;
/// `again` (privd's rollback) makes it anyway.
#[test]
fn make_home_refuses_a_uid_that_owns_nodes() {
    let World { mut fs, tmp, home } = world(Limits::of_cap(CAP_FRAMES));
    let old = Who::new(1003, 1003, &[1003]);
    put(&mut fs, tmp, "left", &old, b"from an earlier 1003").unwrap();
    assert!(fs.owns_any(1003));
    assert!(!fs.owns_any(1004));
    let before = fs.recount();
    assert_eq!(
        fs.make_home(home, "bob", 1003, 1003, SKEL, false, NOW),
        Err(EXISTS)
    );
    assert_eq!(fs.recount(), before, "nothing made");
    assert_eq!(fs.lookup(home, "bob", &root()), Err(NOT_FOUND));
    let bob = fs
        .make_home(home, "bob", 1003, 1003, SKEL, true, NOW)
        .unwrap();
    assert_eq!(fs.lookup(home, "bob", &root()), Ok(bob));
    // A name that is there is `EXISTS`, `again` or not.
    for again in [false, true] {
        assert_eq!(
            fs.make_home(home, "test", 1005, 1005, SKEL, again, NOW),
            Err(EXISTS)
        );
    }
    // A fresh uid needs no `again`.
    fs.make_home(home, "carol", 1004, 1004, SKEL, false, NOW)
        .unwrap();
}

/// Phase 7.6 (spec §5.2, F2): a new home and its skeleton are the new uid's, mode 0700, and
/// count for its quarter alone; `/home`'s owner pays nothing for them.
#[test]
fn make_home_charges_the_new_uid() {
    let World { mut fs, home, .. } = world(Limits::of_cap(CAP_FRAMES));
    let root_before = fs.usage(0);
    assert_eq!(fs.usage(1003), Usage::default());
    let bob = fs
        .make_home(home, "bob", 1003, 1003, SKEL, false, NOW)
        .unwrap();
    let st = fs.stat(bob).unwrap();
    assert_eq!(
        (st.uid, st.gid, st.mode, st.kind),
        (1003, 1003, HOME_MODE, kind::DIR)
    );
    let me = Who::new(1003, 1003, &[1003]);
    let init = fs.lookup(bob, ".config/fude/init", &me).unwrap();
    assert_eq!(read_all(&fs, init), SKEL[0].1);
    let fude = fs.lookup(bob, ".config/fude", &me).unwrap();
    assert_eq!(fs.stat(fude).unwrap().mode, SKEL_DIR_MODE);
    assert_eq!(fs.stat(init).unwrap().uid, 1003);
    let u = fs.usage(1003);
    assert_eq!((u.inodes, u.pages), (4, 1), "the home, .config, fude, init");
    assert_eq!(fs.usage(0), root_before);
    let (by_owner, total) = fs.recount();
    assert_eq!(by_owner[&1003], u);
    assert_eq!(total, fs.total());
    // Out of room: nothing is left behind.
    let mut small = world(SMALL);
    let big = vec![7u8; 12 * PAGE];
    let skel: &[(&str, &[u8])] = &[(".config/fude/init", &big)];
    assert_eq!(
        small
            .fs
            .make_home(small.home, "bob", 1003, 1003, skel, false, NOW),
        Err(NO_SPACE)
    );
    assert_eq!(small.fs.usage(1003), Usage::default());
    assert_eq!(small.fs.lookup(small.home, "bob", &root()), Err(NOT_FOUND));
}

/// Phase 7.6 (ruling 76-C8 I5): a home that holds only the skeleton, byte for byte, counts
/// as empty; one byte changed, or one more file, empty or not, does not.
#[test]
fn skeleton_only_home_is_empty() {
    let World { mut fs, home, .. } = world(Limits::of_cap(CAP_FRAMES));
    let bob = fs
        .make_home(home, "bob", 1003, 1003, SKEL, false, NOW)
        .unwrap();
    let me = Who::new(1003, 1003, &[1003]);
    assert!(fs.is_skeleton_only(bob, SKEL));
    // One byte of the start file changed, then put back.
    let init = fs.lookup(bob, ".config/fude/init", &me).unwrap();
    fs.write(init, 3, b"X", NOW).unwrap();
    assert!(!fs.is_skeleton_only(bob, SKEL));
    fs.write(init, 3, &SKEL[0].1[3..4], NOW).unwrap();
    assert!(fs.is_skeleton_only(bob, SKEL));
    // Longer by a byte.
    fs.write(init, SKEL[0].1.len() as u64, b"\n", NOW).unwrap();
    assert!(!fs.is_skeleton_only(bob, SKEL));
    fs.set_size(init, SKEL[0].1.len() as u64, NOW).unwrap();
    assert!(fs.is_skeleton_only(bob, SKEL));
    // One extra empty file, at the top or beside the start file.
    for extra in ["notes", ".config/fude/history"] {
        put(&mut fs, bob, extra, &me, b"").unwrap();
        assert!(!fs.is_skeleton_only(bob, SKEL), "{extra}");
        fs.unlink(bob, extra, &me, NOW).unwrap();
        assert!(fs.is_skeleton_only(bob, SKEL));
    }
    // An extra directory, even empty (Fude's history folder: pre-flight A5).
    fs.mkdir(bob, ".local", 0o755, &me, NOW).unwrap();
    assert!(!fs.is_skeleton_only(bob, SKEL));
    fs.unlink(bob, ".local", &me, NOW).unwrap();
    // The start file removed: what is left is still only the skeleton's.
    fs.unlink(bob, ".config/fude/init", &me, NOW).unwrap();
    assert!(fs.is_skeleton_only(bob, SKEL));
    // A file is no home; with no skeleton, only an empty directory is.
    assert!(!fs.is_skeleton_only(init, SKEL));
    assert!(!fs.is_skeleton_only(bob, &[]));
    let empty = fs
        .make_home(home, "dan", 1005, 1005, &[], false, NOW)
        .unwrap();
    assert!(fs.is_skeleton_only(empty, &[]));
}

/// Phase 7.6 (spec §5.2, rulings 76-C2, 76-C8 I5): `REMOVE_HOME` removes only a home its uid
/// owns, only an empty one (the skeleton) without `recursive`, and the whole tree with it,
/// every charge given back; a refusal changes nothing.
#[test]
fn remove_home_needs_the_owner() {
    let World { mut fs, home, .. } = world(Limits::of_cap(CAP_FRAMES));
    fs.make_home(home, "bob", 1003, 1003, SKEL, false, NOW)
        .unwrap();
    let before = fs.recount();
    assert_eq!(
        fs.remove_home(home, "nobody", 1003, true, SKEL, NOW),
        Err(NOT_FOUND)
    );
    for uid in [0, 1000, 1004] {
        assert_eq!(
            fs.remove_home(home, "bob", uid, true, SKEL, NOW),
            Err(DENIED),
            "uid {uid}"
        );
    }
    assert_eq!(fs.recount(), before);
    // A file the user wrote: plain removal refuses, nothing changes.
    let me = Who::new(1003, 1003, &[1003]);
    let bob = fs.lookup(home, "bob", &me).unwrap();
    fs.mkdir(bob, "src", 0o755, &me, NOW).unwrap();
    put(
        &mut fs,
        bob,
        "src/main.c",
        &me,
        b"int main(void) { return 0; }\n",
    )
    .unwrap();
    let written = fs.recount();
    assert_eq!(
        fs.remove_home(home, "bob", 1003, false, SKEL, NOW),
        Err(NOT_EMPTY)
    );
    assert_eq!(fs.recount(), written);
    // With `recursive`: all of it, given back.
    fs.remove_home(home, "bob", 1003, true, SKEL, NOW).unwrap();
    assert_eq!(fs.lookup(home, "bob", &root()), Err(NOT_FOUND));
    assert_eq!(fs.usage(1003), Usage::default());
    assert!(!fs.owns_any(1003));
    let (by_owner, total) = fs.recount();
    assert_eq!(total, fs.total());
    assert_eq!(
        by_owner.get(&1003).copied().unwrap_or_default(),
        Usage::default()
    );
    // A skeleton-only home goes without `recursive`.
    fs.make_home(home, "carol", 1004, 1004, SKEL, false, NOW)
        .unwrap();
    fs.remove_home(home, "carol", 1004, false, SKEL, NOW)
        .unwrap();
    assert!(!fs.owns_any(1004));
    // A file named like a home is no home.
    let mut other = world(Limits::of_cap(CAP_FRAMES));
    other
        .fs
        .make_file_as(other.home, "eve", 1006, 1006, 0o600, NOW)
        .unwrap();
    assert_eq!(
        other
            .fs
            .remove_home(other.home, "eve", 1006, true, SKEL, NOW),
        Err(NOT_DIR)
    );
}

/// Phase 7.6 (ruling 76-C8 I5): a tree 1000 directories deep goes in one `remove_tree`, with
/// no recursion (the walk keeps its own stack), and every charge comes back.
#[test]
fn remove_tree_of_a_deep_tree() {
    let World { mut fs, home, .. } = world(Limits::of_cap(CAP_FRAMES));
    let top = fs
        .make_dir_as(home, "deep", 1003, 1003, 0o700, NOW)
        .unwrap();
    let mut at = top;
    for i in 0..1000 {
        at = fs.make_dir_as(at, "d", 1003, 1003, 0o700, NOW).unwrap();
        if i % 100 == 0 {
            let f = fs.make_file_as(at, "f", 1003, 1003, 0o600, NOW).unwrap();
            fs.write(f, 0, &[1u8; 2 * PAGE], NOW).unwrap();
        }
    }
    assert_eq!(fs.usage(1003).inodes, 1011);
    // Run on a thread with a small stack: a recursive walk 1000 deep would overflow it.
    let fs = std::thread::Builder::new()
        .stack_size(64 << 10)
        .spawn(move || {
            fs.remove_tree(top).unwrap();
            fs
        })
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(fs.usage(1003), Usage::default());
    assert_eq!(fs.lookup(home, "deep", &root()), Err(NOT_FOUND));
    let (by_owner, total) = fs.recount();
    assert_eq!(total, fs.total());
    assert_eq!(
        by_owner.get(&1003).copied().unwrap_or_default(),
        Usage::default()
    );
    let mut fs = fs;
    assert_eq!(fs.remove_tree(top), Err(NOT_FOUND));
    assert_eq!(fs.remove_tree(home), Err(INVALID), "a root stays");
}

/// Phase 7.6 Task 6 (invariant F1): `SET_TIMES`' rule is Linux's. The owner sets any time; a
/// user who is not the owner may ask for "now" only, and only on a connection opened for
/// writing (which the open's own permission check already gave them); without that, or for a
/// given time, `ACCESS_DENIED`. Root has no exception.
#[test]
fn set_mtime_rules() {
    let mut w = world(Limits::of_cap(CAP_FRAMES));
    let tmp = w.tmp;
    let f = put(&mut w.fs, tmp, "f", &test(), b"x").unwrap();
    let then = 1_000_000_000_000_000_000u64;
    let later = NOW + 5;
    // The owner: any time, with or without a write connection; "now" is the server's.
    w.fs.set_mtime(f, &test(), Some(then), false, later)
        .unwrap();
    assert_eq!(w.fs.stat(f).unwrap().mtime_ns, then);
    w.fs.set_mtime(f, &test(), None, false, later).unwrap();
    assert_eq!(w.fs.stat(f).unwrap().mtime_ns, later);
    // Another user (guest, who may write the file: mode 0666): "now" on a write connection.
    w.fs.set_mode(tmp, "f", 0o666, &test(), NOW).unwrap();
    w.fs.set_mtime(f, &guest(), None, true, NOW + 9).unwrap();
    assert_eq!(w.fs.stat(f).unwrap().mtime_ns, NOW + 9);
    // ... but not on a connection that cannot write, and never a given time.
    assert_eq!(
        w.fs.set_mtime(f, &guest(), None, false, NOW + 20),
        Err(DENIED)
    );
    assert_eq!(
        w.fs.set_mtime(f, &guest(), Some(then), true, NOW + 20),
        Err(DENIED)
    );
    assert_eq!(w.fs.stat(f).unwrap().mtime_ns, NOW + 9);
    // Root is no owner: no exception (F1).
    assert_eq!(
        w.fs.set_mtime(f, &root(), Some(then), true, NOW),
        Err(DENIED)
    );
    w.fs.set_mtime(f, &root(), None, true, NOW + 30).unwrap();
    // A node that is gone.
    assert_eq!(
        w.fs.set_mtime(9999, &test(), None, true, NOW),
        Err(NOT_FOUND)
    );
}
