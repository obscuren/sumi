//! Objects and directories (Task 6): names, cookies, listings that resume while the directory
//! changes, the rename rules, times, and a random run against a model. Pools of 64 MiB.

use super::check::clean;
use super::pool::{MIB, S, opts};
use super::volume::ROOT;
use crate::object::{INODE_VALUE, Inode};
use crate::pool::Pool;
use crate::sim::{Rng, SimDisk};
use crate::{
    Damage, DamageKind, DirEntry, Error, Mode, ObjId, ObjKind, Owner, ROOT_OBJ, Stat, VolId,
    VolumeKind,
};
use std::collections::{BTreeMap, BTreeSet};
use std::format;
use std::vec;
use std::vec::Vec;

const POOL: u64 = 64 * MIB;

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
}

fn new_pool() -> (Pool<SimDisk>, VolId) {
    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    let v = p
        .create_volume("home/test", [7; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    (p, v)
}

fn reopen(p: Pool<SimDisk>) -> Pool<SimDisk> {
    Pool::open(p.into_disk(), Mode::ReadWrite).unwrap()
}

/// Every entry of `dir`, read in pages of `page`.
fn list(p: &mut Pool<SimDisk>, v: VolId, dir: ObjId, page: usize) -> Vec<DirEntry> {
    let mut out = Vec::new();
    let mut start = 0;
    loop {
        let pg = p.read_dir(v, dir, start, page).unwrap();
        assert!(pg.entries.len() <= page);
        out.extend(pg.entries);
        match pg.next {
            Some(n) => start = n,
            None => return out,
        }
    }
}

/// What a directory tree looks like from outside: every directory's listing (name, object,
/// kind, cookie) and every object's stat, from the root down.
type Picture = BTreeMap<u64, (Stat, Vec<(Vec<u8>, u64, ObjKind, u64)>)>;

fn picture(p: &mut Pool<SimDisk>, v: VolId) -> Picture {
    let mut out = Picture::new();
    let mut todo = vec![ROOT_OBJ];
    while let Some(d) = todo.pop() {
        let entries = list(p, v, d, 5);
        let mut names = Vec::new();
        for e in entries {
            if e.kind == ObjKind::Dir {
                todo.push(e.obj);
            } else {
                out.insert(e.obj.0, (p.stat(v, e.obj).unwrap(), Vec::new()));
            }
            names.push((e.name, e.obj.0, e.kind, e.cookie));
        }
        out.insert(d.0, (p.stat(v, d).unwrap(), names));
    }
    out
}

#[test]
fn names_are_checked() {
    let (mut p, v) = new_pool();
    let long = vec![b'n'; 256];
    let bad: [&[u8]; 8] = [b".", b"..", b".versions", b"a/b", b"a\0", &long, b"", b"/"];
    let f = p
        .create(v, ROOT_OBJ, b"file", ObjKind::File, ROOT, S)
        .unwrap();
    for name in bad {
        let what = format!("{name:?}");
        let r = p.create(v, ROOT_OBJ, name, ObjKind::File, ROOT, S);
        assert_eq!(r, Err(Error::InvalidName), "create {what}");
        assert_eq!(
            p.lookup(v, ROOT_OBJ, name),
            Err(Error::InvalidName),
            "{what}"
        );
        assert_eq!(
            p.unlink(v, ROOT_OBJ, name, S),
            Err(Error::InvalidName),
            "{what}"
        );
        let r = p.rename(v, ROOT_OBJ, b"file", ROOT_OBJ, name, S);
        assert_eq!(r, Err(Error::InvalidName), "rename to {what}");
        let r = p.rename(v, ROOT_OBJ, name, ROOT_OBJ, b"x", S);
        assert_eq!(r, Err(Error::InvalidName), "rename from {what}");
        // A refused call leaves the pool able to commit.
        p.commit(S).unwrap();
    }
    let symlink = p.create(v, ROOT_OBJ, b"link", ObjKind::Symlink, ROOT, S);
    assert_eq!(symlink, Err(Error::Invalid));
    // Not a directory, and no such object.
    let r = p.create(v, f, b"x", ObjKind::File, ROOT, S);
    assert_eq!(r, Err(Error::NotDir));
    assert_eq!(p.lookup(v, f, b"x"), Err(Error::NotDir));
    assert_eq!(p.read_dir(v, f, 0, 10).map(|_| ()), Err(Error::NotDir));
    let r = p.create(v, ObjId(999), b"x", ObjKind::File, ROOT, S);
    assert_eq!(r, Err(Error::NotFound));
    assert_eq!(p.stat(v, ObjId(999)), Err(Error::NotFound));
    let r = p.create(VolId(999), ROOT_OBJ, b"x", ObjKind::File, ROOT, S);
    assert_eq!(r, Err(Error::NotFound));
    p.commit(2 * S).unwrap();

    let max = vec![b'm'; 255];
    let raw: &[u8] = &[0xFF, 0xFE, 0x80, b'.', 0x01];
    let a = p
        .create(v, ROOT_OBJ, &max, ObjKind::File, ROOT, 3 * S)
        .unwrap();
    let b = p
        .create(v, ROOT_OBJ, raw, ObjKind::Dir, ROOT, 3 * S)
        .unwrap();
    let dots: &[u8] = b"...";
    let c = p
        .create(v, ROOT_OBJ, dots, ObjKind::File, ROOT, 3 * S)
        .unwrap();
    p.commit(4 * S).unwrap();
    let mut p = reopen(p);
    assert_eq!(p.lookup(v, ROOT_OBJ, &max).unwrap(), Some(a));
    assert_eq!(p.lookup(v, ROOT_OBJ, raw).unwrap(), Some(b));
    assert_eq!(p.lookup(v, ROOT_OBJ, dots).unwrap(), Some(c));
    assert_eq!(p.lookup(v, ROOT_OBJ, b"nope").unwrap(), None);
    let names: BTreeSet<Vec<u8>> = list(&mut p, v, ROOT_OBJ, 2)
        .into_iter()
        .map(|e| e.name)
        .collect();
    let want: BTreeSet<Vec<u8>> =
        [max.clone(), raw.to_vec(), dots.to_vec(), b"file".to_vec()].into();
    assert_eq!(names, want);
}

#[test]
fn set_mtime_sets_mtime_and_ctime() {
    let (mut p, v) = new_pool();
    let f = p.create(v, ROOT_OBJ, b"f", ObjKind::File, ROOT, S).unwrap();
    p.set_mtime(v, f, 5, 9).unwrap();
    let st = p.stat(v, f).unwrap();
    assert_eq!((st.mtime_ns, st.ctime_ns, st.btime_ns), (5, 9, S));
    p.set_mtime(v, ROOT_OBJ, 7, 11).unwrap();
    p.commit(20 * S).unwrap();
    let mut p = reopen(p);
    let st = p.stat(v, f).unwrap();
    assert_eq!((st.mtime_ns, st.ctime_ns, st.btime_ns), (5, 9, S));
    let st = p.stat(v, ROOT_OBJ).unwrap();
    assert_eq!((st.mtime_ns, st.ctime_ns), (7, 11));
    assert_eq!(p.set_mtime(v, ObjId(999), 1, 2), Err(Error::NotFound));
}

#[test]
fn data_gen_starts_at_zero() {
    let (mut p, v) = new_pool();
    let f = p.create(v, ROOT_OBJ, b"f", ObjKind::File, ROOT, S).unwrap();
    assert_eq!(p.stat(v, f).unwrap().data_gen, 0);
    let d = p.create(v, ROOT_OBJ, b"d", ObjKind::Dir, ROOT, S).unwrap();
    assert_eq!(p.stat(v, d).unwrap().data_gen, 0);
}

#[test]
fn write_raises_data_gen() {
    let (mut p, v) = new_pool();
    let f = p.create(v, ROOT_OBJ, b"f", ObjKind::File, ROOT, S).unwrap();
    p.write(v, f, 0, b"one", 2 * S).unwrap();
    assert_eq!(p.stat(v, f).unwrap().data_gen, 1);
    // The same bytes again are still a write: a new version.
    p.write(v, f, 0, b"one", 3 * S).unwrap();
    assert_eq!(p.stat(v, f).unwrap().data_gen, 2);
    p.write(v, f, 1 << 20, b"far", 4 * S).unwrap();
    assert_eq!(p.stat(v, f).unwrap().data_gen, 3);
    // P13: a zero-length write returns before it touches the inode.
    assert_eq!(p.write(v, f, 0, b"", 5 * S), Ok(0));
    assert_eq!(p.stat(v, f).unwrap().data_gen, 3);
}

#[test]
fn set_size_raises_data_gen() {
    let (mut p, v) = new_pool();
    let f = p.create(v, ROOT_OBJ, b"f", ObjKind::File, ROOT, S).unwrap();
    p.set_size(v, f, 10_000, 2 * S).unwrap();
    assert_eq!(p.stat(v, f).unwrap().data_gen, 1);
    p.set_size(v, f, 10, 3 * S).unwrap();
    assert_eq!(p.stat(v, f).unwrap().data_gen, 2);
    // The size it has already changes nothing.
    p.set_size(v, f, 10, 4 * S).unwrap();
    assert_eq!(p.stat(v, f).unwrap().data_gen, 2);
}

#[test]
fn metadata_keeps_data_gen() {
    let (mut p, v) = new_pool();
    let f = p.create(v, ROOT_OBJ, b"f", ObjKind::File, ROOT, S).unwrap();
    p.write(v, f, 0, b"code", 2 * S).unwrap();
    p.set_size(v, f, 2, 3 * S).unwrap();
    assert_eq!(p.stat(v, f).unwrap().data_gen, 2);
    p.set_mode(v, f, 0o755, 4 * S).unwrap();
    p.set_owner(v, f, 7, 8, 5 * S).unwrap();
    p.set_mtime(v, f, 1, 6 * S).unwrap();
    p.rename(v, ROOT_OBJ, b"f", ROOT_OBJ, b"g", 7 * S).unwrap();
    let st = p.stat(v, f).unwrap();
    assert_eq!((st.mode, st.uid, st.ctime_ns), (0o755, 7, 7 * S));
    assert_eq!(st.data_gen, 2);
}

#[test]
fn data_gen_survives_commit_and_reopen() {
    let (mut p, v) = new_pool();
    let f = p.create(v, ROOT_OBJ, b"f", ObjKind::File, ROOT, S).unwrap();
    for i in 0..5u64 {
        p.write(v, f, i * 100, b"x", (2 + i) * S).unwrap();
    }
    p.set_size(v, f, 1, 8 * S).unwrap();
    assert_eq!(p.stat(v, f).unwrap().data_gen, 6);
    p.commit(10 * S).unwrap();
    let mut p = reopen(p);
    assert_eq!(p.stat(v, f).unwrap().data_gen, 6);
    p.write(v, f, 0, b"y", 11 * S).unwrap();
    assert_eq!(p.stat(v, f).unwrap().data_gen, 7);
}

#[test]
fn old_inode_reads_zero() {
    let new = Inode::new(ObjKind::File, ROOT, 1, S).encode();
    // A pool written before data_gen: zeros in 57..85.
    assert_eq!(new.get(57..), Some(&[0u8; 28][..]));
    let old = Inode::decode(&new).unwrap();
    assert_eq!(old.data_gen, 0);
    // data_gen is bytes 57..65 (little-endian); what is past it, 65..85, is kept as read.
    let mut v = new;
    v[57..65].copy_from_slice(&0x0102_0304_0506_0708u64.to_le_bytes());
    for (i, b) in v[65..].iter_mut().enumerate() {
        *b = 0xa0 + i as u8;
    }
    let i = Inode::decode(&v).unwrap();
    assert_eq!(i.data_gen, 0x0102_0304_0506_0708);
    assert_eq!(i.encode(), v);
    assert_eq!(v.len(), INODE_VALUE);
}

#[test]
fn modes_owners_and_times() {
    let (mut p, v) = new_pool();
    let owner = Owner {
        uid: 5,
        gid: 6,
        mode: 0o170_644,
    };
    let d = p
        .create(v, ROOT_OBJ, b"d", ObjKind::Dir, owner, 2 * S)
        .unwrap();
    let st = p.stat(v, d).unwrap();
    // Only 0o7777 of a mode is kept.
    assert_eq!((st.uid, st.gid, st.mode, st.nlink), (5, 6, 0o644, 2));
    assert_eq!(
        (st.mtime_ns, st.ctime_ns, st.btime_ns),
        (2 * S, 2 * S, 2 * S)
    );
    let root = p.stat(v, ROOT_OBJ).unwrap();
    assert_eq!(
        (root.nlink, root.mtime_ns, root.ctime_ns),
        (3, 2 * S, 2 * S)
    );
    assert_eq!(root.btime_ns, S);
    p.set_mode(v, d, 0o104_755, 3 * S).unwrap();
    p.set_owner(v, d, 7, 8, 4 * S).unwrap();
    let st = p.stat(v, d).unwrap();
    assert_eq!((st.uid, st.gid, st.mode), (7, 8, 0o4755));
    assert_eq!(
        (st.mtime_ns, st.ctime_ns, st.btime_ns),
        (2 * S, 4 * S, 2 * S)
    );
    // The parent is not touched by changes to a child.
    assert_eq!(p.stat(v, ROOT_OBJ).unwrap().ctime_ns, 2 * S);
    p.unlink(v, ROOT_OBJ, b"d", 5 * S).unwrap();
    let root = p.stat(v, ROOT_OBJ).unwrap();
    assert_eq!(
        (root.nlink, root.mtime_ns, root.ctime_ns),
        (2, 5 * S, 5 * S)
    );
    assert_eq!(p.stat(v, d), Err(Error::NotFound));
    assert_eq!(p.unlink(v, ROOT_OBJ, b"d", 5 * S), Err(Error::NotFound));
    assert_eq!(p.set_mode(v, d, 0o600, 6 * S), Err(Error::NotFound));
    assert_eq!(p.set_owner(v, d, 1, 1, 6 * S), Err(Error::NotFound));
    p.commit(10 * S).unwrap();
    let mut q = Pool::open(p.into_disk(), Mode::ReadOnly).unwrap();
    assert_eq!(q.stat(v, ROOT_OBJ).unwrap().nlink, 2);
    let r = q.create(v, ROOT_OBJ, b"x", ObjKind::File, ROOT, S);
    assert_eq!(r, Err(Error::ReadOnly));
    assert_eq!(q.set_mode(v, ROOT_OBJ, 0o700, S), Err(Error::ReadOnly));
    assert_eq!(q.unlink(v, ROOT_OBJ, b"x", S), Err(Error::ReadOnly));
    let r = q.rename(v, ROOT_OBJ, b"x", ROOT_OBJ, b"y", S);
    assert_eq!(r, Err(Error::ReadOnly));
    let r = q.create_volume("x", [0; 16], VolumeKind::File, ROOT, S);
    assert_eq!(r, Err(Error::ReadOnly));
    assert_eq!(q.remove_volume(v), Err(Error::ReadOnly));
}

#[test]
fn rename_edge_cases() {
    let (mut p, v) = new_pool();
    let mk = |p: &mut Pool<SimDisk>, dir, name: &[u8], kind| {
        p.create(v, dir, name, kind, ROOT, 2 * S).unwrap()
    };
    let a = mk(&mut p, ROOT_OBJ, b"a", ObjKind::Dir);
    let b = mk(&mut p, a, b"b", ObjKind::Dir);
    let _f = mk(&mut p, b, b"f", ObjKind::File);
    let c = mk(&mut p, ROOT_OBJ, b"c", ObjKind::Dir);
    mk(&mut p, c, b"g", ObjKind::File);
    let e = mk(&mut p, ROOT_OBJ, b"e", ObjKind::Dir);
    let x = mk(&mut p, ROOT_OBJ, b"x", ObjKind::File);
    let y = mk(&mut p, ROOT_OBJ, b"y", ObjKind::File);
    p.commit(3 * S).unwrap();

    // Refused, each changing nothing (times included), and the pool still commits.
    type Refused<'a> = (&'a str, ObjId, &'a [u8], ObjId, &'a [u8], Error);
    let refused: [Refused; 8] = [
        ("a into a/b", ROOT_OBJ, b"a", b, b"a", Error::Invalid),
        ("a into a", ROOT_OBJ, b"a", a, b"z", Error::Invalid),
        (
            "a over non-empty c",
            ROOT_OBJ,
            b"a",
            ROOT_OBJ,
            b"c",
            Error::NotEmpty,
        ),
        (
            "file x over dir e",
            ROOT_OBJ,
            b"x",
            ROOT_OBJ,
            b"e",
            Error::IsDir,
        ),
        (
            "dir e over file x",
            ROOT_OBJ,
            b"e",
            ROOT_OBJ,
            b"x",
            Error::NotDir,
        ),
        (
            "a over its child b",
            ROOT_OBJ,
            b"a",
            a,
            b"b",
            Error::Invalid,
        ),
        (
            "missing",
            ROOT_OBJ,
            b"nope",
            ROOT_OBJ,
            b"z",
            Error::NotFound,
        ),
        ("into a file", ROOT_OBJ, b"y", x, b"z", Error::NotDir),
    ];
    let before = picture(&mut p, v);
    for (what, fd, fname, td, tname, err) in refused {
        assert_eq!(p.rename(v, fd, fname, td, tname, 9 * S), Err(err), "{what}");
        assert_eq!(picture(&mut p, v), before, "{what}");
        p.commit(4 * S).unwrap();
    }
    // A rename onto itself changes nothing, times included.
    p.rename(v, ROOT_OBJ, b"a", ROOT_OBJ, b"a", 9 * S).unwrap();
    p.rename(v, a, b"b", a, b"b", 9 * S).unwrap();
    assert_eq!(picture(&mut p, v), before, "onto itself");
    p.commit(5 * S).unwrap();
    let mut p = reopen(p);
    assert_eq!(picture(&mut p, v), before, "after a reopen");

    // A file over a file: y now names x's object, x's name and y's old object are gone.
    p.rename(v, ROOT_OBJ, b"x", ROOT_OBJ, b"y", 10 * S).unwrap();
    assert_eq!(p.lookup(v, ROOT_OBJ, b"y").unwrap(), Some(x));
    assert_eq!(p.lookup(v, ROOT_OBJ, b"x").unwrap(), None);
    assert_eq!(p.stat(v, y), Err(Error::NotFound));
    assert_eq!(p.stat(v, x).unwrap().ctime_ns, 10 * S);
    // y kept its cookie.
    let cookie = |p: &mut Pool<SimDisk>, dir, n: &[u8]| {
        list(p, v, dir, 100)
            .into_iter()
            .find(|e| e.name == n)
            .map(|e| e.cookie)
    };
    let y_cookie = before[&ROOT_OBJ.0]
        .1
        .iter()
        .find(|e| e.0 == b"y")
        .map(|e| e.3);
    assert_eq!(cookie(&mut p, ROOT_OBJ, b"y"), y_cookie);
    let root = p.stat(v, ROOT_OBJ).unwrap();
    assert_eq!(
        (root.nlink, root.mtime_ns, root.ctime_ns),
        (5, 10 * S, 10 * S)
    );

    // A directory over an empty directory: e names a's object (with b in it).
    p.rename(v, ROOT_OBJ, b"a", ROOT_OBJ, b"e", 11 * S).unwrap();
    assert_eq!(p.lookup(v, ROOT_OBJ, b"e").unwrap(), Some(a));
    assert_eq!(p.lookup(v, a, b"b").unwrap(), Some(b));
    assert_eq!(p.stat(v, e), Err(Error::NotFound));
    let root = p.stat(v, ROOT_OBJ).unwrap();
    assert_eq!(
        root.nlink, 4,
        "a and e were one subdirectory each; one is left"
    );

    // A directory moved to another parent: nlinks move, both parents' times and the moved
    // directory's ctime change, nothing else's.
    let st_b = p.stat(v, b).unwrap();
    p.rename(v, a, b"b", c, b"b2", 12 * S).unwrap();
    let (sa, sc, sb) = (
        p.stat(v, a).unwrap(),
        p.stat(v, c).unwrap(),
        p.stat(v, b).unwrap(),
    );
    assert_eq!((sa.nlink, sa.mtime_ns, sa.ctime_ns), (2, 12 * S, 12 * S));
    assert_eq!((sc.nlink, sc.mtime_ns, sc.ctime_ns), (3, 12 * S, 12 * S));
    assert_eq!(
        (sb.nlink, sb.mtime_ns, sb.ctime_ns),
        (st_b.nlink, st_b.mtime_ns, 12 * S)
    );
    assert_eq!(p.stat(v, ROOT_OBJ).unwrap().mtime_ns, 11 * S);
    // Now that b is out of a, c (holding b2) cannot go into b2, and a can go into c's b2.
    let r = p.rename(v, ROOT_OBJ, b"c", b, b"c", 13 * S);
    assert_eq!(r, Err(Error::Invalid));
    p.rename(v, ROOT_OBJ, b"e", b, b"a", 13 * S).unwrap();
    assert_eq!(p.lookup(v, b, b"a").unwrap(), Some(a));
    // Within one directory, to a new name: the same object under a new cookie.
    p.rename(v, c, b"g", c, b"h", 14 * S).unwrap();
    let names: Vec<Vec<u8>> = list(&mut p, v, c, 10).into_iter().map(|e| e.name).collect();
    assert_eq!(names.len(), 2);
    assert!(names.contains(&b"h".to_vec()) && names.contains(&b"b2".to_vec()));
    p.commit(20 * S).unwrap();
    let mut q = reopen(p);
    let after = picture(&mut q, v);
    // root, y (x's object), c, h (g's), b (as b2), f, a (in b).
    assert_eq!(after.len(), 7, "{after:?}");
}

#[test]
fn collisions_get_distinct_cookies() {
    let (mut p, v) = new_pool();
    let h: u64 = 0xDEAD_BEEF_0000_00AB;
    let base = h & !0xFF;
    p.set_hash_hook(Some(h));
    let d = p.create(v, ROOT_OBJ, b"d", ObjKind::Dir, ROOT, S).unwrap();
    let name = |i: u64| format!("n{i:03}").into_bytes();
    let mut objs = BTreeMap::new();
    for i in 0..256 {
        objs.insert(i, p.create(v, d, &name(i), ObjKind::File, ROOT, S).unwrap());
        // Every call reserves metadata for the next commit (Task 8): commit now and then.
        if i % 100 == 99 {
            p.commit(S).unwrap();
        }
    }
    let r = p.create(v, d, &name(256), ObjKind::File, ROOT, S);
    assert_eq!(r, Err(Error::NoSpace));
    // Refused before anything changed: the pool commits.
    p.commit(2 * S).unwrap();
    let mut p = reopen(p);
    p.set_hash_hook(Some(h));
    let entries = list(&mut p, v, d, 17);
    let cookies: Vec<u64> = entries.iter().map(|e| e.cookie).collect();
    assert_eq!(cookies, (0..256).map(|i| base | i).collect::<Vec<_>>());
    for (i, o) in &objs {
        assert_eq!(p.lookup(v, d, &name(*i)).unwrap(), Some(*o), "{i}");
    }
    // Taking one out frees its index for the next name.
    p.unlink(v, d, &name(100), 3 * S).unwrap();
    assert_eq!(p.lookup(v, d, &name(100)).unwrap(), None);
    let n = p
        .create(v, d, &name(300), ObjKind::File, ROOT, 3 * S)
        .unwrap();
    let e = list(&mut p, v, d, 300)
        .into_iter()
        .find(|e| e.obj == n)
        .unwrap();
    assert_eq!(e.cookie, base | 100);
    for (i, o) in &objs {
        let want = if *i == 100 { None } else { Some(*o) };
        assert_eq!(p.lookup(v, d, &name(*i)).unwrap(), want, "{i}");
    }

    // The top bucket: cookies up to u64::MAX, and a listing that ends there.
    p.set_hash_hook(Some(u64::MAX));
    let top = p
        .create(v, ROOT_OBJ, b"top", ObjKind::Dir, ROOT, S)
        .unwrap();
    for i in 0..256 {
        p.create(v, top, &name(i), ObjKind::File, ROOT, S).unwrap();
        if i % 100 == 99 {
            p.commit(4 * S).unwrap();
        }
    }
    let page = p.read_dir(v, top, u64::MAX - 2, 10).unwrap();
    let got: Vec<u64> = page.entries.iter().map(|e| e.cookie).collect();
    assert_eq!(got, vec![u64::MAX - 2, u64::MAX - 1, u64::MAX]);
    assert_eq!(page.next, None);
    let page = p.read_dir(v, top, u64::MAX - 2, 3).unwrap();
    assert_eq!((page.entries.len(), page.next), (3, None));
    assert_eq!(list(&mut p, v, top, 100).len(), 256);
    // Volume names share the rule.
    let v2 = p
        .create_volume("other", [1; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    let v3 = p
        .create_volume("third", [1; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    assert_eq!(p.volume("other").unwrap(), Some(v2));
    assert_eq!(p.volume("third").unwrap(), Some(v3));
    assert_eq!(
        p.volume("home/test").unwrap(),
        None,
        "made under the real hash"
    );
    p.set_hash_hook(None);
    assert_eq!(p.volume("home/test").unwrap(), Some(v));
    p.commit(4 * S).unwrap();
}

/// M-2: `read_dir` with `max = 0` gave no entries and `next = Some(start)`, so a caller looping
/// on `next` never ended. It is `Invalid`.
#[test]
fn read_dir_of_nothing_is_invalid() {
    let (mut p, v) = new_pool();
    p.create(v, ROOT_OBJ, b"a", ObjKind::File, ROOT, S).unwrap();
    assert_eq!(p.read_dir(v, ROOT_OBJ, 0, 0), Err(Error::Invalid));
    assert_eq!(p.read_dir(v, ROOT_OBJ, 0, 1).unwrap().entries.len(), 1);
}

#[test]
fn read_dir_resumes_while_changing() {
    let (mut p, v) = new_pool();
    let d = p.create(v, ROOT_OBJ, b"d", ObjKind::Dir, ROOT, S).unwrap();
    let mut keep = BTreeMap::new();
    for i in 0..1000 {
        let n = format!("keep-{i:04}").into_bytes();
        keep.insert(
            n.clone(),
            p.create(v, d, &n, ObjKind::File, ROOT, S).unwrap(),
        );
        // Every call reserves metadata for the next commit (Task 8): commit now and then.
        if i % 100 == 99 {
            p.commit(S).unwrap();
        }
    }
    p.commit(2 * S).unwrap();
    let mut rng = Rng::new(6);
    let mut extra: Vec<Vec<u8>> = Vec::new();
    let mut seen: BTreeMap<Vec<u8>, u32> = BTreeMap::new();
    let mut start = 0;
    let mut pages = 0u64;
    loop {
        let page = p.read_dir(v, d, start, 37).unwrap();
        assert!(page.entries.len() <= 37);
        for e in &page.entries {
            *seen.entry(e.name.clone()).or_default() += 1;
            assert!(e.cookie >= start);
        }
        pages += 1;
        // Between pages: new entries, some removed, some renamed.
        for _ in 0..20 {
            let n = format!("new-{}", rng.next_u64()).into_bytes();
            p.create(v, d, &n, ObjKind::File, ROOT, S).unwrap();
            extra.push(n);
        }
        for _ in 0..15 {
            let i = rng.below(extra.len() as u64) as usize;
            let n = extra.swap_remove(i);
            if rng.below(2) == 0 {
                p.unlink(v, d, &n, S).unwrap();
            } else {
                let to = format!("moved-{}", rng.next_u64()).into_bytes();
                p.rename(v, d, &n, d, &to, S).unwrap();
                extra.push(to);
            }
        }
        if pages.is_multiple_of(2) {
            p.commit((2 + pages) * S).unwrap();
        }
        if pages == 13 {
            p.commit(100 * S).unwrap();
            p = reopen(p);
        }
        match page.next {
            Some(n) => start = n,
            None => break,
        }
    }
    assert!(pages >= 27, "{pages} pages");
    for n in keep.keys() {
        assert_eq!(
            seen.get(n),
            Some(&1),
            "{}",
            std::string::String::from_utf8_lossy(n)
        );
    }
    let twice: Vec<_> = seen.iter().filter(|(_, c)| **c > 1).collect();
    assert!(twice.is_empty(), "seen twice: {twice:?}");
}

// --- The model run -------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
struct MObj {
    kind: ObjKind,
    uid: u32,
    gid: u32,
    mode: u32,
    mtime: u64,
    ctime: u64,
    btime: u64,
}

/// The directory tree as it should be.
#[derive(Default)]
struct Model {
    objs: BTreeMap<u64, MObj>,
    /// Directory -> its entries (name -> object).
    dirs: BTreeMap<u64, BTreeMap<Vec<u8>, u64>>,
    /// Directory -> its parent (not for the root).
    parent: BTreeMap<u64, u64>,
}

impl Model {
    fn new(root: MObj) -> Model {
        let mut m = Model::default();
        m.objs.insert(ROOT_OBJ.0, root);
        m.dirs.insert(ROOT_OBJ.0, BTreeMap::new());
        m
    }

    fn nlink(&self, o: u64) -> u32 {
        match self.dirs.get(&o) {
            Some(es) => {
                2 + es
                    .values()
                    .filter(|c| self.objs[c].kind == ObjKind::Dir)
                    .count() as u32
            }
            None => 1,
        }
    }

    fn stat(&self, o: u64) -> Stat {
        let m = &self.objs[&o];
        Stat {
            kind: m.kind,
            size: 0,
            nlink: self.nlink(o),
            uid: m.uid,
            gid: m.gid,
            mode: m.mode,
            mtime_ns: m.mtime,
            ctime_ns: m.ctime,
            btime_ns: m.btime,
            data_gen: 0,
        }
    }

    fn is_dir(&self, o: u64) -> bool {
        self.dirs.contains_key(&o)
    }

    /// Whether `t` is `s` or below it.
    fn within(&self, mut t: u64, s: u64) -> bool {
        loop {
            if t == s {
                return true;
            }
            match self.parent.get(&t) {
                Some(&up) => t = up,
                None => return false,
            }
        }
    }

    fn touch(&mut self, d: u64, now: u64) {
        let m = self.objs.get_mut(&d).unwrap();
        m.mtime = now;
        m.ctime = now;
    }

    fn remove_obj(&mut self, o: u64) {
        self.objs.remove(&o);
        self.dirs.remove(&o);
        self.parent.remove(&o);
    }

    fn create(&self, d: u64, name: &[u8]) -> Result<(), Error> {
        let es = self.dirs.get(&d).ok_or(Error::NotDir)?;
        if es.contains_key(name) {
            return Err(Error::Exists);
        }
        Ok(())
    }

    fn unlink(&self, d: u64, name: &[u8]) -> Result<u64, Error> {
        let es = self.dirs.get(&d).ok_or(Error::NotDir)?;
        let &o = es.get(name).ok_or(Error::NotFound)?;
        if self.dirs.get(&o).is_some_and(|c| !c.is_empty()) {
            return Err(Error::NotEmpty);
        }
        Ok(o)
    }

    /// The outcome of a rename: `Ok(None)` for a no-op, `Ok(Some(replaced))` otherwise.
    fn rename(
        &self,
        fd: u64,
        fname: &[u8],
        td: u64,
        tname: &[u8],
    ) -> Result<Option<Option<u64>>, Error> {
        let fes = self.dirs.get(&fd).ok_or(Error::NotDir)?;
        let tes = self.dirs.get(&td).ok_or(Error::NotDir)?;
        let &s = fes.get(fname).ok_or(Error::NotFound)?;
        if fd == td && fname == tname {
            return Ok(None);
        }
        if self.is_dir(s) && self.within(td, s) {
            return Err(Error::Invalid);
        }
        match tes.get(tname) {
            None => Ok(Some(None)),
            Some(&t) => match (self.is_dir(s), self.is_dir(t)) {
                (false, true) => Err(Error::IsDir),
                (true, false) => Err(Error::NotDir),
                (true, true) if !self.dirs[&t].is_empty() => Err(Error::NotEmpty),
                _ => Ok(Some(Some(t))),
            },
        }
    }
}

/// Checks every directory the model has, and every object's stat, against the pool.
fn check_model(p: &mut Pool<SimDisk>, v: VolId, m: &Model, what: &str) {
    for (&d, es) in &m.dirs {
        let got: BTreeMap<Vec<u8>, (u64, ObjKind)> = list(p, v, ObjId(d), 9)
            .into_iter()
            .map(|e| (e.name, (e.obj.0, e.kind)))
            .collect();
        let want: BTreeMap<Vec<u8>, (u64, ObjKind)> = es
            .iter()
            .map(|(n, &o)| (n.clone(), (o, m.objs[&o].kind)))
            .collect();
        assert_eq!(got, want, "{what}: directory {d}");
    }
    for &o in m.objs.keys() {
        assert_eq!(
            p.stat(v, ObjId(o)).unwrap(),
            m.stat(o),
            "{what}: object {o}"
        );
    }
}

pub(super) fn model_run(ops: u64, seed: u64) {
    let (mut p, v) = new_pool();
    let mut m = Model::new(MObj {
        kind: ObjKind::Dir,
        uid: 0,
        gid: 0,
        mode: 0o755,
        mtime: S,
        ctime: S,
        btime: S,
    });
    let mut rng = Rng::new(seed);
    let names: Vec<Vec<u8>> = (0..10)
        .map(|i| format!("n{i}").into_bytes())
        .chain([vec![0xC3, 0x28], vec![b'L'; 255]])
        .collect();
    let mut counts: BTreeMap<&str, (u32, u32)> = BTreeMap::new();
    let mut tally = |op: &'static str, ok: bool| {
        let e = counts.entry(op).or_default();
        if ok { e.0 += 1 } else { e.1 += 1 }
    };
    for i in 0..ops {
        let now = (10 + i) * S;
        let all: Vec<u64> = m.objs.keys().copied().collect();
        let dirs: Vec<u64> = m.dirs.keys().copied().collect();
        // A parent: mostly a directory, now and then a file (NotDir).
        let pick_dir = |rng: &mut Rng| {
            if rng.below(20) == 0 {
                all[rng.below(all.len() as u64) as usize]
            } else {
                dirs[rng.below(dirs.len() as u64) as usize]
            }
        };
        // Mostly an entry that exists (for unlink and rename), else any name in any directory.
        let entries: Vec<(u64, &Vec<u8>)> = m
            .dirs
            .iter()
            .flat_map(|(&d, es)| es.keys().map(move |n| (d, n)))
            .collect();
        let existing = |rng: &mut Rng| {
            if entries.is_empty() || rng.below(3) == 0 {
                None
            } else {
                let (d, n) = entries[rng.below(entries.len() as u64) as usize];
                Some((d, n.clone()))
            }
        };
        let name = names[rng.below(names.len() as u64) as usize].clone();
        match rng.below(10) {
            0..=3 => {
                let d = pick_dir(&mut rng);
                let kind = if rng.below(3) == 0 {
                    ObjKind::Dir
                } else {
                    ObjKind::File
                };
                let o = Owner {
                    uid: rng.below(4) as u32,
                    gid: rng.below(4) as u32,
                    mode: rng.below(0o10000) as u32,
                };
                let want = m.create(d, &name);
                let got = p.create(v, ObjId(d), &name, kind, o, now);
                assert_eq!(got.map(|_| ()), want, "op {i}: create");
                tally("create", got.is_ok());
                if let Ok(id) = got {
                    m.objs.insert(
                        id.0,
                        MObj {
                            kind,
                            uid: o.uid,
                            gid: o.gid,
                            mode: o.mode,
                            mtime: now,
                            ctime: now,
                            btime: now,
                        },
                    );
                    if kind == ObjKind::Dir {
                        m.dirs.insert(id.0, BTreeMap::new());
                        m.parent.insert(id.0, d);
                    }
                    m.dirs.get_mut(&d).unwrap().insert(name, id.0);
                    m.touch(d, now);
                }
            }
            4..=5 => {
                let (d, name) = existing(&mut rng).unwrap_or_else(|| (pick_dir(&mut rng), name));
                let want = m.unlink(d, &name);
                let got = p.unlink(v, ObjId(d), &name, now);
                assert_eq!(got, want.map(|_| ()), "op {i}: unlink");
                tally("unlink", got.is_ok());
                if let Ok(o) = want {
                    m.dirs.get_mut(&d).unwrap().remove(&name);
                    m.remove_obj(o);
                    m.touch(d, now);
                }
            }
            6..=7 => {
                let (fd, name) = existing(&mut rng).unwrap_or_else(|| (pick_dir(&mut rng), name));
                let td = pick_dir(&mut rng);
                let tname = names[rng.below(names.len() as u64) as usize].clone();
                let want = m.rename(fd, &name, td, &tname);
                let got = p.rename(v, ObjId(fd), &name, ObjId(td), &tname, now);
                assert_eq!(got, want.map(|_| ()), "op {i}: rename");
                tally("rename", got.is_ok());
                if let Ok(Some(replaced)) = want {
                    let s = m.dirs.get_mut(&fd).unwrap().remove(&name).unwrap();
                    if let Some(t) = replaced {
                        m.remove_obj(t);
                    }
                    m.dirs.get_mut(&td).unwrap().insert(tname, s);
                    if m.is_dir(s) {
                        m.parent.insert(s, td);
                    }
                    m.touch(fd, now);
                    m.touch(td, now);
                    m.objs.get_mut(&s).unwrap().ctime = now;
                }
            }
            8 => {
                let o = all[rng.below(all.len() as u64) as usize];
                let mode = rng.below(0o10000) as u32;
                p.set_mode(v, ObjId(o), mode, now).unwrap();
                let mo = m.objs.get_mut(&o).unwrap();
                mo.mode = mode;
                mo.ctime = now;
                tally("set_mode", true);
            }
            _ => {
                let o = all[rng.below(all.len() as u64) as usize];
                let (uid, gid) = (rng.below(1 << 20) as u32, rng.below(1 << 20) as u32);
                p.set_owner(v, ObjId(o), uid, gid, now).unwrap();
                let mo = m.objs.get_mut(&o).unwrap();
                mo.uid = uid;
                mo.gid = gid;
                mo.ctime = now;
                tally("set_owner", true);
            }
        }
        if i % 50 == 49 {
            p.commit(now).unwrap();
            clean(&mut p, &format!("op {i}"));
        }
        if i % 500 == 499 {
            p = reopen(p);
            clean(&mut p, &format!("op {i}, reopened"));
            check_model(&mut p, v, &m, &format!("op {i}"));
        }
    }
    p.commit((20 + ops) * S).unwrap();
    let mut p = reopen(p);
    clean(&mut p, "the end");
    check_model(&mut p, v, &m, "the end");
    // Every kind of operation both succeeded and was refused.
    for op in ["create", "unlink", "rename"] {
        let (ok, refused) = counts[op];
        assert!(
            ok > 300 && refused > 100,
            "{op}: {ok} done, {refused} refused"
        );
    }
}

#[test]
fn tree_matches_a_model() {
    model_run(5_000, env_u64("KURAFS_SEED", 1));
}

#[test]
fn create_refuses_an_object_id_in_use() {
    // A volume whose `next_obj` names an object that exists (a damaged or hostile item): `create`
    // looks before it puts and changes nothing (item 42).
    let (mut p, v) = new_pool();
    let a = p
        .create(v, ROOT_OBJ, b"a", ObjKind::File, ROOT, 2 * S)
        .unwrap();
    let b = p
        .create(v, ROOT_OBJ, b"b", ObjKind::File, ROOT, 2 * S)
        .unwrap();
    assert_eq!((a, b), (ObjId(2), ObjId(3)));
    p.vol_mut(v).unwrap().next_obj = 2;
    let reserved = p.store.space().reserved();
    assert_eq!(
        p.create(v, ROOT_OBJ, b"c", ObjKind::File, ROOT, 3 * S),
        Err(Error::Damaged(Damage {
            addr: 0,
            what: DamageKind::Tree,
            vol: Some(v),
            obj: Some(ObjId(2)),
        }))
    );
    assert_eq!(p.lookup(v, ROOT_OBJ, b"a").unwrap(), Some(a));
    assert_eq!(p.lookup(v, ROOT_OBJ, b"c").unwrap(), None);
    assert_eq!(p.read(v, a, 0, &mut [0; 4]), Ok(0));
    assert_eq!(p.store.space().reserved(), reserved);
    p.vol_mut(v).unwrap().next_obj = 4;
    p.commit(4 * S).unwrap();
    clean(&mut p, "after the refusal");
}
