//! The tree's own rules on Kura: `/home` as a listing, nothing made in it, renames within and
//! across volumes, stable stat ids, cookies that survive changes, damage as a status, and the
//! status of every library error.

use std::collections::BTreeSet;
use std::format;
use std::string::{String, ToString};
use std::vec::Vec;

use sumi_kurafs::{Damage, DamageKind, DiskError, Error, ObjId, ObjKind, Owner, VolumeKind};
use sumi_proto::dir::{CREATE, ENTRY_OVERHEAD, EXCLUSIVE, TRUNCATE, WRITE};
use sumi_proto::{
    BAD_PATH, CROSS_DEVICE, EXISTS, IO, NO_SPACE, NOT_DIR, NOT_EMPTY, NOT_FOUND, kind,
};
use sumi_ramfs::{CREATE_MODE, Who};

use super::*;
use crate::{Node, ROOT_OBJ, status};

fn names(entries: &[(String, u32)]) -> Vec<&str> {
    entries.iter().map(|(n, _)| n.as_str()).collect()
}

fn uuid_word() -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&POOL_UUID[..8]);
    u64::from_le_bytes(a)
}

#[test]
fn home_lists_the_home_volumes() {
    let World { mut fs, home, .. } = world();
    // A volume named with two components below home/ is no home; other volumes are not
    // listed either.
    let sys = Owner {
        uid: 0,
        gid: 0,
        mode: 0o755,
    };
    fs.pool_mut()
        .create_volume("home/x/y", [9; 16], VolumeKind::File, sys, NOW)
        .unwrap();
    for who in [test(), guest(), root(), Who::nobody()] {
        let (all, next) = fs.read_dir(home, &who, 0, 8192).unwrap();
        assert_eq!(
            all,
            [
                ("guest".to_string(), kind::DIR),
                ("test".to_string(), kind::DIR)
            ]
        );
        assert_eq!(next, 0);
    }
    // One entry a page: the cookie is the index + 1.
    let one = ENTRY_OVERHEAD + "guest".len();
    let (page, cursor) = fs.read_dir(home, &test(), 0, one).unwrap();
    assert_eq!((names(&page), cursor), (["guest"].to_vec(), 2));
    let (page, cursor) = fs.read_dir(home, &test(), cursor, one).unwrap();
    assert_eq!((names(&page), cursor), (["test"].to_vec(), 0));
    // Its stat: root's, 0755, a directory.
    let st = fs.stat(home).unwrap();
    assert_eq!(
        (st.kind, st.uid, st.gid, st.mode, st.size),
        (kind::DIR, 0, 0, 0o755, 0)
    );
    // /home/NAME enters the volume home/NAME's root; nothing else is found there.
    assert_eq!(
        fs.lookup(home, "test", &test()),
        fs.volume_root("home/test")
    );
    for name in ["none", "x", "Mallory"] {
        assert_eq!(fs.lookup(home, name, &test()), Err(NOT_FOUND), "{name}");
    }
    assert_eq!(fs.volume_root("none"), Err(NOT_FOUND));
    assert_eq!(fs.lookup(home, "../etc", &test()), Err(BAD_PATH));
}

#[test]
fn nothing_is_made_in_home_itself() {
    let World { mut fs, home, .. } = world();
    for who in [root(), test(), Who::nobody()] {
        let who = &who;
        for name in ["new", "test"] {
            assert_eq!(fs.mkdir(home, name, 0o755, who, NOW), Err(DENIED), "{name}");
        }
        for flags in [CREATE, WRITE | CREATE] {
            assert_eq!(
                fs.open(home, "new", flags, CREATE_MODE, who, NOW),
                Err(DENIED)
            );
        }
        assert_eq!(fs.unlink(home, "test", who, NOW), Err(DENIED));
        assert_eq!(fs.unlink(home, "none", who, NOW), Err(DENIED));
        assert_eq!(fs.set_mode(home, "", 0o777, who, NOW), Err(DENIED));
        assert_eq!(fs.set_mtime(home, who, None, true, NOW), Err(DENIED));
        // A rename in /home itself, or into it, crosses volumes.
        assert_eq!(
            fs.rename(home, "test", "renamed", who, NOW),
            Err(CROSS_DEVICE)
        );
    }
    put(&mut fs, home, "test/f", &test(), b"f").unwrap();
    assert_eq!(
        fs.rename(home, "test/f", "f", &test(), NOW),
        Err(CROSS_DEVICE)
    );
    // It holds no data.
    assert_eq!(fs.read(home, 0, 8), Err(INVALID));
    assert_eq!(fs.write(home, 0, b"x", NOW), Err(INVALID));
    assert_eq!(fs.set_size(home, 0, NOW), Err(INVALID));
    // Everything is as it was.
    let (all, _) = fs.read_dir(home, &test(), 0, 8192).unwrap();
    assert_eq!(names(&all), ["guest", "test"]);
    assert!(fs.lookup(home, "test/f", &test()).is_ok());
    assert_eq!(fs.stat(home).unwrap().mode, 0o755);
}

#[test]
fn conditional_publication_checks_identity_and_bytes_without_truncating() {
    use sumi_proto::dir::publish::{Prior, Publish};
    let World { mut fs, tmp, .. } = world();
    let who = test();
    let publish = Publish {
        name: "draft",
        prior: None,
        bytes: b"hello",
    };
    fs.publish(tmp, publish, "stage", &who, NOW).unwrap();
    let old = fs.lookup(tmp, "draft", &who).unwrap();
    let s = fs.stat(old).unwrap();
    let prior = Prior {
        file: s.file_id,
        service: s.service_id,
        mtime_ns: s.mtime_ns,
        bytes: b"hello",
    };
    let replace = Publish {
        name: "draft",
        prior: Some(prior),
        bytes: b"updated",
    };
    assert_eq!(fs.publish(tmp, publish, "stage", &who, NOW), Err(EXISTS));
    fs.write(old, 0, b"other", NOW).unwrap();
    assert_eq!(
        fs.publish(tmp, replace, "stage", &who, NOW),
        Err(sumi_proto::BUSY)
    );
    assert_eq!(read_all(&mut fs, old), b"other");
    fs.write(old, 0, b"hello", NOW).unwrap();
    let collision = put(&mut fs, tmp, "stage", &who, b"keep").unwrap();
    assert_eq!(fs.publish(tmp, replace, "stage", &who, NOW), Err(EXISTS));
    assert_eq!(read_all(&mut fs, collision), b"keep");
    fs.publish(tmp, replace, "stage2", &who, NOW).unwrap();
    let new = fs.lookup(tmp, "draft", &who).unwrap();
    assert_ne!(new, old);
    assert_eq!(fs.lookup(tmp, "stage2", &who), Err(NOT_FOUND));
    assert_eq!(read_all(&mut fs, new), b"updated");
    fs.unlink(tmp, "draft", &who, NOW).unwrap();
    assert_eq!(
        fs.publish(tmp, replace, "stage3", &who, NOW),
        Err(NOT_FOUND)
    );
    let other = put(&mut fs, tmp, "draft", &who, b"hello").unwrap();
    assert_eq!(
        fs.publish(tmp, replace, "stage3", &who, NOW),
        Err(sumi_proto::BUSY)
    );
    assert_eq!(read_all(&mut fs, other), b"hello");
}
#[test]
fn conditional_publication_refuses_read_only_and_wrong_owner() {
    use sumi_proto::dir::publish::{Prior, Publish};
    let World { mut fs, tmp, .. } = world();
    let old = put(&mut fs, tmp, "private", &test(), b"keep").unwrap();
    let s = fs.stat(old).unwrap();
    let q = Publish {
        name: "private",
        prior: Some(Prior {
            file: s.file_id,
            service: s.service_id,
            mtime_ns: s.mtime_ns,
            bytes: b"keep",
        }),
        bytes: b"bad",
    };
    assert!(fs.publish(tmp, q, "stage", &guest(), NOW).is_err());
    fs.set_mode(tmp, "private", 0o400, &test(), NOW).unwrap();
    assert!(fs.publish(tmp, q, "stage", &test(), NOW).is_err());
    assert_eq!(read_all(&mut fs, old), b"keep");
    assert_eq!(fs.lookup(tmp, "stage", &test()), Err(NOT_FOUND));
}
#[test]
fn rename_within_a_volume_is_atomic() {
    let World { mut fs, home, .. } = world();
    let a = put(&mut fs, home, "test/a", &test(), b"one").unwrap();
    put(&mut fs, home, "test/over", &test(), b"replaced").unwrap();
    fs.mkdir(home, "test/d", 0o755, &test(), NOW).unwrap();
    // Into another directory of the volume, then over a file: one name at every step.
    fs.rename(home, "test/a", "test/d/b", &test(), NOW).unwrap();
    fs.rename(home, "test/d/b", "test/over", &test(), NOW)
        .unwrap();
    let only_over = |fs: &mut Fs<SimDisk>| {
        assert_eq!(fs.lookup(home, "test/a", &test()), Err(NOT_FOUND));
        assert_eq!(fs.lookup(home, "test/d/b", &test()), Err(NOT_FOUND));
        let over = fs.lookup(home, "test/over", &test()).unwrap();
        assert_eq!(over, a, "the object is the one renamed");
        assert_eq!(read_all(fs, over), b"one");
        let t = fs.lookup(home, "test", &test()).unwrap();
        let (all, _) = fs.read_dir(t, &test(), 0, 8192).unwrap();
        assert_eq!(names(&all).len(), 2, "d and over: {all:?}");
    };
    only_over(&mut fs);
    let mut fs = reopen(fs);
    only_over(&mut fs);
}

#[test]
fn rename_across_volumes_is_cross_device() {
    let World { mut fs, home, .. } = world();
    put(&mut fs, home, "test/x", &test(), b"x").unwrap();
    for who in [test(), guest()] {
        assert_eq!(
            fs.rename(home, "test/x", "guest/x", &who, NOW),
            Err(CROSS_DEVICE)
        );
    }
    let x = fs.lookup(home, "test/x", &test()).unwrap();
    assert_eq!(read_all(&mut fs, x), b"x");
    let g = fs.lookup(home, "guest", &guest()).unwrap();
    assert_eq!(fs.read_dir(g, &guest(), 0, 8192), Ok((Vec::new(), 0)));
    // /etc to /var (two directories of different volumes, as one rename names them).
    let etc = fs.volume_root("etc").unwrap();
    let var = fs.volume_root("var").unwrap();
    put(&mut fs, etc, "conf", &root(), b"c").unwrap();
    assert_eq!(
        fs.rename_between(etc, "conf", var, "conf", &root(), NOW),
        Err(CROSS_DEVICE)
    );
    assert!(fs.lookup(etc, "conf", &root()).is_ok());
    let (all, _) = fs.read_dir(var, &root(), 0, 8192).unwrap();
    let mut got = names(&all);
    got.sort();
    assert_eq!(got, ["log", "private", "state"]);
    // Within one volume the same call renames.
    fs.rename_between(etc, "conf", etc, "conf2", &root(), NOW)
        .unwrap();
    assert!(fs.lookup(etc, "conf2", &root()).is_ok());
}

#[test]
fn stat_ids_are_stable() {
    let World { mut fs, home, tmp } = world();
    let f = put(&mut fs, home, "test/f", &test(), b"f").unwrap();
    let Node::In { vol, obj } = f else {
        panic!("a file is in a volume");
    };
    let ids = |fs: &mut Fs<SimDisk>, n: Node| {
        let st = fs.stat(n).unwrap();
        (st.file_id, st.service_id)
    };
    let before = [ids(&mut fs, f), ids(&mut fs, home), ids(&mut fs, tmp)];
    assert_eq!(before[0], (obj.0, uuid_word() ^ (vol.0 << 32)));
    assert_eq!(before[1], (ROOT_OBJ.0, uuid_word()));
    let mut fs = reopen(fs);
    let f2 = fs.lookup(home, "test/f", &test()).unwrap();
    assert_eq!(f2, f);
    assert_eq!(
        [ids(&mut fs, f2), ids(&mut fs, home), ids(&mut fs, tmp)],
        before
    );
    let mut fs = Fs::new(fs.into_pool(), POOL_UUID, super::test_uuid);
    assert_eq!(
        [ids(&mut fs, f), ids(&mut fs, home), ids(&mut fs, tmp)],
        before
    );
    // Every volume's root, and /home, is a device of its own.
    let mut devices = BTreeSet::new();
    for n in [home, tmp, fs.lookup(home, "test", &test()).unwrap()] {
        assert!(devices.insert(ids(&mut fs, n).1));
    }
    for name in ["home/guest", "etc", "var"] {
        let root = fs.volume_root(name).unwrap();
        assert!(devices.insert(ids(&mut fs, root).1), "{name}");
    }
}

#[test]
fn stat_tells_the_data_gen() {
    let World { mut fs, home, .. } = world();
    let f = put(&mut fs, home, "test/f", &test(), b"one").unwrap();
    assert_eq!(fs.stat(f).unwrap().data_gen, 1);
    fs.write(f, 0, b"two", NOW).unwrap();
    fs.set_size(f, 1, NOW).unwrap();
    assert_eq!(fs.stat(f).unwrap().data_gen, 3);
    fs.set_mode(home, "test/f", 0o700, &test(), NOW).unwrap();
    let mut fs = reopen(fs);
    assert_eq!(fs.stat(f).unwrap().data_gen, 3);
    // /home itself and a directory are never written.
    assert_eq!(fs.stat(home).unwrap().data_gen, 0);
    let dir = fs.lookup(home, "test", &test()).unwrap();
    assert_eq!(fs.stat(dir).unwrap().data_gen, 0);
}

#[test]
fn cookies_survive_changes() {
    let World { mut fs, tmp, .. } = world();
    let all: Vec<String> = (0..40).map(|i| format!("name-{i:02}")).collect();
    for n in &all {
        put(&mut fs, tmp, n, &test(), b"").unwrap();
    }
    // About four entries a page.
    let max = 4 * (ENTRY_OVERHEAD + 7);
    let (first, mut cursor) = fs.read_dir(tmp, &test(), 0, max).unwrap();
    assert_eq!(first.len(), 4);
    assert_ne!(cursor, 0);
    let mut listed: Vec<String> = first.into_iter().map(|(n, _)| n).collect();
    // One name already listed and one not yet listed go between two pages.
    let unlisted = all.iter().find(|n| !listed.contains(n)).unwrap().clone();
    fs.unlink(tmp, &listed[0].clone(), &test(), NOW).unwrap();
    fs.unlink(tmp, &unlisted, &test(), NOW).unwrap();
    for _ in 0..100 {
        let (page, next) = fs.read_dir(tmp, &test(), cursor, max).unwrap();
        listed.extend(page.into_iter().map(|(n, _)| n));
        if next == 0 {
            break;
        }
        cursor = next;
    }
    let seen: BTreeSet<&String> = listed.iter().collect();
    assert_eq!(seen.len(), listed.len(), "no name twice: {listed:?}");
    let want: BTreeSet<&String> = all.iter().filter(|n| **n != unlisted).collect();
    assert_eq!(seen, want);
}

#[test]
fn a_listing_spans_library_pages() {
    // More names than one library page holds (256), in one reply: every one, once.
    let World { mut fs, tmp, .. } = world();
    let mut all: Vec<String> = (0..300).map(|i| format!("n-{i:03}")).collect();
    for (i, n) in all.iter().enumerate() {
        // A commit now and then gives the pool's reservation back (Task 7 does it in `Fs`).
        if i % 100 == 99 {
            fs.pool_mut().commit(NOW).unwrap();
        }
        put(&mut fs, tmp, n, &test(), b"").unwrap();
    }
    let (page, next) = fs.read_dir(tmp, &test(), 0, 8192).unwrap();
    assert_eq!(next, 0);
    let mut got: Vec<String> = page.into_iter().map(|(n, _)| n).collect();
    got.sort();
    all.sort();
    assert_eq!(got, all);
}

#[test]
fn disk_damage_is_a_status() {
    let World { mut fs, home, .. } = world();
    const MARK: &[u8; 16] = b"KURA-DAMAGE-TEST";
    let data: Vec<u8> = MARK.iter().copied().cycle().take(2 * 4096).collect();
    put(&mut fs, home, "test/big", &test(), &data).unwrap();
    fs.pool_mut().commit(NOW + 1).unwrap();
    let mut disk = fs.into_pool().into_disk();
    // Every block of the file's data (and any copy of it), smashed.
    let blocks: Vec<u64> = disk
        .image()
        .chunks(4096)
        .enumerate()
        .filter(|(_, b)| b.starts_with(MARK))
        .map(|(i, _)| i as u64 * 4096)
        .collect();
    assert!(!blocks.is_empty());
    for at in blocks {
        disk.corrupt(at + 9, &[0xFF]);
    }
    let pool = Pool::open(disk, Mode::ReadWrite).unwrap();
    let mut fs = Fs::new(pool, POOL_UUID, super::test_uuid);
    let f = fs.lookup(home, "test/big", &test()).unwrap();
    assert_eq!(fs.read(f, 0, 100), Err(IO));
    assert_eq!(fs.read(f, 4096, 100), Err(IO));
    // A write that must read the damaged page first is refused too, and nothing changes.
    assert_eq!(fs.write(f, 10, b"x", NOW), Err(IO));
    assert_eq!(fs.stat(f).unwrap().size, 2 * 4096);
    // A write over a whole page needs no read: the file is whole again.
    fs.write(f, 0, &data, NOW).unwrap();
    assert_eq!(read_all(&mut fs, f), data);
}

#[test]
fn every_error_is_a_status() {
    let damage = Damage {
        addr: 7,
        what: DamageKind::Checksum,
        vol: None,
        obj: Some(ObjId(3)),
    };
    let cases = [
        (Error::NotFound, NOT_FOUND),
        (Error::Exists, EXISTS),
        (Error::NotDir, NOT_DIR),
        (Error::NotEmpty, NOT_EMPTY),
        (Error::InvalidName, BAD_PATH),
        (Error::NoSpace, NO_SPACE),
        (Error::TooBig, NO_SPACE),
        (Error::ReadOnly, DENIED),
        (Error::IsDir, INVALID),
        (Error::Invalid, INVALID),
        (Error::Damaged(damage), IO),
        (Error::Disk(DiskError::Io), IO),
        (Error::Disk(DiskError::Gone), IO),
        (Error::Failed, IO),
    ];
    for (e, want) in cases {
        assert_eq!(status(e), want, "{e:?}");
    }
}

/// The pool with `bin/tool` in the sealed volume `sys`, written through the library as xtask
/// does, and the root of `sys`.
fn sealed_world() -> (World, Node) {
    let mut w = world();
    let sys = w.fs.pool_mut().volume("sys").unwrap().unwrap();
    let owner = Owner {
        uid: 0,
        gid: 0,
        mode: 0o755,
    };
    let bin =
        w.fs.pool_mut()
            .create(sys, ROOT_OBJ, b"bin", ObjKind::Dir, owner, NOW)
            .unwrap();
    let tool =
        w.fs.pool_mut()
            .create(sys, bin, b"tool", ObjKind::File, owner, NOW)
            .unwrap();
    w.fs.pool_mut().write(sys, tool, 0, b"tool!", NOW).unwrap();
    let root = w.fs.volume_root("sys").unwrap();
    (w, root)
}

#[test]
fn clone_rejects_sealed_service_cross_volume_and_overwrite() {
    use sumi_proto::dir::cloning::CloneTo;
    let (World { mut fs, tmp, .. }, sys) = sealed_world();
    let who = root();
    let src = fs.open(sys, "bin/tool", 0, 0, &who, NOW).unwrap();
    let to = CloneTo {
        token: 1,
        mode: 0o640,
        name: "dest",
    };
    assert_eq!(fs.begin_clone(src, sys, to, &who, NOW).err(), Some(DENIED));
    assert_eq!(
        fs.begin_clone(src, tmp, to, &who, NOW).err(),
        Some(CROSS_DEVICE)
    );
    assert_eq!(
        fs.begin_clone(src, Node::Homes, to, &who, NOW).err(),
        Some(DENIED)
    );
    let regular = fs
        .open(tmp, "dest", CREATE | WRITE, 0o600, &who, NOW)
        .unwrap();
    assert_eq!(
        fs.begin_clone(regular, tmp, to, &who, NOW).err(),
        Some(EXISTS)
    );
    let owner = Owner {
        uid: 0,
        gid: 0,
        mode: 0o700,
    };
    fs.pool_mut()
        .create_volume("private", [88; 16], VolumeKind::Service, owner, NOW)
        .unwrap();
    let svc = fs.volume_root("private").unwrap();
    let private = fs
        .open(svc, "file", CREATE | WRITE, 0o600, &who, NOW)
        .unwrap();
    assert_eq!(
        fs.begin_clone(private, svc, to, &who, NOW).err(),
        Some(DENIED)
    );
    assert_eq!(fs.lookup(svc, "dest", &who), Err(NOT_FOUND));
}

#[test]
fn sealed_open_for_change_denied() {
    let (World { mut fs, .. }, sys) = sealed_world();
    for who in [root(), test()] {
        for flags in [
            WRITE,
            CREATE,
            TRUNCATE,
            EXCLUSIVE,
            WRITE | TRUNCATE,
            WRITE | CREATE | EXCLUSIVE,
        ] {
            assert_eq!(
                fs.open(sys, "bin/tool", flags, CREATE_MODE, &who, NOW),
                Err(DENIED),
                "{flags:#x} as {}",
                who.uid
            );
        }
        // A missing name is denied, not NOT_FOUND.
        assert_eq!(
            fs.open(sys, "bin/new", WRITE | CREATE, CREATE_MODE, &who, NOW),
            Err(DENIED)
        );
        assert_eq!(
            fs.open(sys, "bin/new", CREATE, CREATE_MODE, &who, NOW),
            Err(DENIED)
        );
    }
    let tool = fs.lookup(sys, "bin/tool", &root()).unwrap();
    assert_eq!(read_all(&mut fs, tool), b"tool!");
    assert_eq!(fs.lookup(sys, "bin/new", &root()), Err(NOT_FOUND));
}

#[test]
fn sealed_changes_denied() {
    let (World { mut fs, .. }, sys) = sealed_world();
    let tool = fs.lookup(sys, "bin/tool", &root()).unwrap();
    for who in [root(), test()] {
        let who = &who;
        assert_eq!(fs.mkdir(sys, "bin/d", 0o755, who, NOW), Err(DENIED));
        assert_eq!(fs.mkdir(sys, "d", 0o755, who, NOW), Err(DENIED));
        assert_eq!(fs.unlink(sys, "bin/tool", who, NOW), Err(DENIED));
        assert_eq!(fs.set_mode(sys, "bin/tool", 0o777, who, NOW), Err(DENIED));
        assert_eq!(fs.set_mtime(tool, who, None, true, NOW), Err(DENIED));
        assert_eq!(fs.set_mtime(tool, who, Some(5), true, NOW), Err(DENIED));
        assert_eq!(fs.write(tool, 0, b"x", NOW), Err(DENIED));
        assert_eq!(fs.set_size(tool, 0, NOW), Err(DENIED));
        assert_eq!(
            fs.rename(sys, "bin/tool", "bin/other", who, NOW),
            Err(DENIED)
        );
        assert_eq!(fs.rename(sys, "bin/tool", "tool", who, NOW), Err(DENIED));
    }
    assert_eq!(read_all(&mut fs, tool), b"tool!");
    assert_eq!(fs.stat(tool).unwrap().mode, 0o755);
}

#[test]
fn sealed_cross_volume_rename_stays_cross_device() {
    let (World { mut fs, home, .. }, sys) = sealed_world();
    put(&mut fs, home, "test/a", &test(), b"a").unwrap();
    let from = fs.lookup(home, "test", &test()).unwrap();
    // Both names below one directory: a name that climbs is no path, so the two volumes meet
    // through `rename_between`.
    for who in [root(), test()] {
        assert_eq!(
            fs.rename_between(from, "a", sys, "bin/a", &who, NOW),
            Err(CROSS_DEVICE)
        );
        assert_eq!(
            fs.rename_between(sys, "bin/tool", from, "a", &who, NOW),
            Err(CROSS_DEVICE)
        );
    }
}

#[test]
fn sealed_reads_unchanged() {
    let (World { mut fs, .. }, sys) = sealed_world();
    for who in [root(), test()] {
        let o = fs.open(sys, "bin/tool", 0, 0, &who, NOW).unwrap();
        assert_eq!((o.kind, o.read, o.write), (kind::FILE, true, false));
        assert_eq!(fs.read(o.node, 1, 100).unwrap(), b"ool!");
        let st = fs.stat(o.node).unwrap();
        assert_eq!((st.size, st.kind, st.mode), (5, kind::FILE, 0o755));
        let (all, next) = fs.read_dir(sys, &who, 0, 8192).unwrap();
        assert_eq!((names(&all), next), (["bin"].to_vec(), 0));
        assert_eq!(fs.open(sys, "none", 0, 0, &who, NOW), Err(NOT_FOUND));
    }
}

#[test]
fn library_writes_sealed() {
    let (World { mut fs, .. }, sys) = sealed_world();
    let tool = fs.lookup(sys, "bin/tool", &root()).unwrap();
    let Node::In { vol, obj } = tool else {
        panic!("not in a volume")
    };
    fs.pool_mut().write(vol, obj, 0, b"newer", NOW).unwrap();
    assert_eq!(read_all(&mut fs, tool), b"newer");
    // And through a fresh tree over the same pool, the volume is still sealed.
    assert_eq!(fs.write(tool, 0, b"x", NOW), Err(DENIED));
}
