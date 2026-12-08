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

/// Small limits, so the tests reach them quickly.
const SMALL: Limits = Limits {
    user_pages: 8,
    user_inodes: 16,
    total_pages: 20,
    total_inodes: 40,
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
    let o = fs.open(from, path, WRITE | CREATE, who, NOW)?;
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
    assert_eq!(l.user_pages, 16_384, "64 MiB per user");
    assert_eq!(l.user_inodes, 65_536);
    assert_eq!(l.total_pages, 49_152, "three quarters of the cap in all");
    assert_eq!(l.total_inodes, 131_072);
    assert_eq!(PAGE, 4096);
    assert_eq!(NOBODY, 65_534);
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
    assert_eq!(fs.open(home, "test/notes", 0, &guest(), NOW), Err(DENIED));
    assert_eq!(
        fs.open(home, "test/other", WRITE | CREATE, &guest(), NOW),
        Err(DENIED)
    );
    assert_eq!(fs.open(home, "test", 0, &guest(), NOW), Err(DENIED));
    assert_eq!(
        fs.open(home, "guest", 0, &test(), NOW).map(|o| o.ino),
        Err(DENIED)
    );
    // Nobody neither; root neither (N10: root is not special).
    assert_eq!(fs.open(home, "test", 0, &Who::nobody(), NOW), Err(DENIED));
    assert_eq!(fs.open(home, "test/notes", 0, &root(), NOW), Err(DENIED));
    // The owner lists and makes.
    let d = fs.open(home, "test", 0, &test(), NOW).unwrap();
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
    let o = fs.open(tmp, "shared/f", 0, &in_group, NOW).unwrap();
    assert!(o.read && !o.write);
    assert_eq!(fs.open(tmp, "shared/f", WRITE, &in_group, NOW), Err(DENIED));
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
    assert_eq!(fs.open(tmp, "shared/f", 0, &guest(), NOW), Err(DENIED));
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
    let o = fs.open(tmp, "g", WRITE, &test(), NOW).unwrap();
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
fn per_user_limit_no_space() {
    let World { mut fs, tmp, .. } = world(SMALL);
    let a = fs
        .open(tmp, "a", WRITE | CREATE, &guest(), NOW)
        .unwrap()
        .ino;
    let page = vec![7u8; PAGE];
    for i in 0..SMALL.user_pages {
        fs.write(a, i * PAGE as u64, &page, NOW).unwrap();
    }
    assert_eq!(fs.usage(1001).pages, SMALL.user_pages);
    // A at its quarter: NO_SPACE, nothing written (the size stays).
    assert_eq!(
        fs.write(a, SMALL.user_pages * PAGE as u64, b"x", NOW),
        Err(NO_SPACE)
    );
    assert_eq!(fs.stat(a).unwrap().size, SMALL.user_pages * PAGE as u64);
    // A write into pages it holds still goes.
    assert_eq!(fs.write(a, 0, b"ok", NOW), Ok(2));
    // A second file of its: NO_SPACE as soon as it needs a page.
    let a2 = put(&mut fs, tmp, "a2", &guest(), b"").unwrap();
    assert_eq!(fs.write(a2, 0, b"y", NOW), Err(NO_SPACE));
    // B still writes.
    let b = put(&mut fs, tmp, "b", &test(), &page).unwrap();
    assert_eq!(read_all(&fs, b), page);
    // A write that would cross the limit writes nothing at all.
    let two = vec![1u8; 2 * PAGE];
    let b2 = put(&mut fs, tmp, "b2", &test(), b"").unwrap();
    for i in 0..(SMALL.user_pages - 2) {
        fs.write(b2, i * PAGE as u64, &page, NOW).unwrap();
    }
    assert_eq!(fs.usage(1000).pages, SMALL.user_pages - 1);
    assert_eq!(fs.write(b2, 100 * PAGE as u64, &two, NOW), Err(NO_SPACE));
    assert_eq!(fs.usage(1000).pages, SMALL.user_pages - 1);
    // Space comes back when A cuts its file.
    fs.set_size(a, PAGE as u64, NOW).unwrap();
    assert_eq!(fs.usage(1001).pages, 1);
    assert_eq!(fs.write(a2, 0, b"y", NOW), Ok(1));
}

#[test]
fn whole_service_limit() {
    let limits = Limits {
        user_pages: 100,
        user_inodes: 100,
        total_pages: 10,
        total_inodes: 7,
    };
    let World { mut fs, tmp, .. } = world(limits);
    let page = vec![1u8; PAGE];
    let a = put(&mut fs, tmp, "a", &guest(), b"").unwrap();
    for i in 0..10 {
        fs.write(a, i * PAGE as u64, &page, NOW).unwrap();
    }
    let b = put(&mut fs, tmp, "b", &test(), b"").unwrap();
    assert_eq!(fs.write(b, 0, b"x", NOW), Err(NO_SPACE));
    // 2 roots, 2 homes, a, b: one more inode, then none.
    put(&mut fs, tmp, "c", &test(), b"").unwrap();
    assert_eq!(
        fs.open(tmp, "d", WRITE | CREATE, &test(), NOW),
        Err(NO_SPACE)
    );
    assert_eq!(fs.mkdir(tmp, "e", 0o755, &test(), NOW), Err(NO_SPACE));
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
    assert_eq!(
        fs.open(tmp, "more", WRITE | CREATE, &guest(), NOW),
        Err(NO_SPACE)
    );
    assert_eq!(fs.mkdir(tmp, "more", 0o700, &guest(), NOW), Err(NO_SPACE));
    // Opening one it has is no new inode.
    fs.open(tmp, "f0", WRITE | CREATE, &guest(), NOW).unwrap();
    // Others still make files.
    put(&mut fs, tmp, "t", &test(), b"").unwrap();
    // Removing one gives it back.
    fs.unlink(tmp, "f0", &guest(), NOW).unwrap();
    put(&mut fs, tmp, "more", &guest(), b"").unwrap();
}

#[test]
fn root_has_its_own_quarter() {
    let World { mut fs, tmp, .. } = world(SMALL);
    let page = vec![3u8; PAGE];
    let r = put(&mut fs, tmp, "r", &root(), b"").unwrap();
    for i in 0..SMALL.user_pages {
        fs.write(r, i * PAGE as u64, &page, NOW).unwrap();
    }
    // Root is no exception (N10): at its quarter, NO_SPACE.
    assert_eq!(
        fs.write(r, SMALL.user_pages * PAGE as u64, &page, NOW),
        Err(NO_SPACE)
    );
    assert_eq!(fs.usage(0).pages, SMALL.user_pages);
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
    assert_eq!(
        fs.usage(1000),
        Usage {
            pages: 1,
            inodes: 2
        }
    );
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
fn open_flags() {
    let World { mut fs, tmp, .. } = world(SMALL);
    // CREATE makes; again it opens what is there; EXCLUSIVE refuses it.
    let a = fs.open(tmp, "a", WRITE | CREATE, &test(), NOW).unwrap();
    assert_eq!((a.kind, a.read, a.write), (kind::FILE, true, true));
    assert_eq!(
        fs.open(tmp, "a", WRITE | CREATE, &test(), NOW)
            .map(|o| o.ino),
        Ok(a.ino)
    );
    assert_eq!(
        fs.open(tmp, "a", WRITE | CREATE | EXCLUSIVE, &test(), NOW),
        Err(EXISTS)
    );
    // No CREATE: not there is NOT_FOUND.
    assert_eq!(fs.open(tmp, "b", WRITE, &test(), NOW), Err(NOT_FOUND));
    // TRUNCATE cuts.
    fs.write(a.ino, 0, b"hello", NOW).unwrap();
    fs.open(tmp, "a", WRITE | TRUNCATE, &test(), NOW).unwrap();
    assert_eq!(fs.stat(a.ino).unwrap().size, 0);
    // Flags that do not go together.
    assert_eq!(fs.open(tmp, "a", TRUNCATE, &test(), NOW), Err(INVALID));
    assert_eq!(fs.open(tmp, "a", EXCLUSIVE, &test(), NOW), Err(INVALID));
    assert_eq!(
        fs.open(tmp, "z", CREATE | DIRECTORY, &test(), NOW),
        Err(INVALID)
    );
    // DIRECTORY: only a directory.
    assert_eq!(fs.open(tmp, "a", DIRECTORY, &test(), NOW), Err(NOT_DIR));
    assert_eq!(
        fs.open(tmp, "", DIRECTORY, &test(), NOW).map(|o| o.ino),
        Ok(tmp)
    );
    // A directory is not opened for writing.
    assert_eq!(fs.open(tmp, "", WRITE, &test(), NOW), Err(INVALID));
    // Write without read: a write-only connection.
    fs.set_mode(tmp, "a", 0o200, &test(), NOW).unwrap();
    let w = fs.open(tmp, "a", WRITE, &test(), NOW).unwrap();
    assert!(w.write && !w.read);
    assert_eq!(fs.open(tmp, "a", 0, &test(), NOW), Err(DENIED));
    // Read-only file: no WRITE.
    fs.set_mode(tmp, "a", 0o444, &test(), NOW).unwrap();
    assert_eq!(fs.open(tmp, "a", WRITE, &test(), NOW), Err(DENIED));
    // Walking through a file.
    assert_eq!(fs.open(tmp, "a/b", 0, &test(), NOW), Err(NOT_DIR));
    assert_eq!(
        fs.open(tmp, "a/b", WRITE | CREATE, &test(), NOW),
        Err(NOT_DIR)
    );
    // A path the rules refuse.
    assert_eq!(fs.open(tmp, "../a", 0, &test(), NOW), Err(BAD_PATH));
    assert_eq!(fs.open(tmp, "", CREATE | WRITE, &test(), NOW), Err(INVALID));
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
    let s = fs.open(tmp, "s", 0, &test(), NOW).unwrap();
    assert_eq!(fs.read_dir(s.ino, &test(), 0, 8192).unwrap().0.len(), 1);
    // A directory without read: reached (search), not listed.
    fs.set_mode(tmp, "s", 0o100, &test(), NOW).unwrap();
    let s = fs.open(tmp, "s", 0, &test(), NOW).unwrap();
    assert_eq!(fs.read_dir(s.ino, &test(), 0, 8192), Err(DENIED));
    // Neither: not opened.
    fs.set_mode(tmp, "s", 0o000, &test(), NOW).unwrap();
    assert_eq!(fs.open(tmp, "s", 0, &test(), NOW), Err(DENIED));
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
    let World { mut fs, tmp, home } = world(Limits {
        user_pages: 12,
        user_inodes: 10,
        total_pages: 30,
        total_inodes: 25,
    });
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
                if let Ok(o) = fs.open(at, p, flags, who, NOW) {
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
        let (by_owner, pages, inodes) = fs.recount();
        for (uid, usage) in &by_owner {
            assert_eq!(fs.usage(*uid), *usage, "uid {uid}");
        }
        for uid in [0, 1000, 1001] {
            assert_eq!(
                fs.usage(uid),
                by_owner.get(&uid).copied().unwrap_or_default()
            );
            assert!(fs.usage(uid).pages <= 12 && fs.usage(uid).inodes <= 10);
        }
        assert_eq!(fs.total(), Usage { pages, inodes });
        assert!(pages <= 30 && inodes <= 25);
    }
    let _: BTreeMap<u32, Usage> = fs.recount().0;
    let _ = String::new();
}
