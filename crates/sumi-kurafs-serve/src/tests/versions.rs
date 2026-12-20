//! Frozen versions (R88, R89): which requests a version answers and from which budget, and the
//! cache that keeps one handle per version.

use std::vec::Vec;

use sumi_kurafs::{ObjId, ObjKind, Owner, VolId, VolumeKind};
use sumi_proto::{EXISTS, NOT_FOUND, UNSUPPORTED};

use super::*;
use crate::versions::{
    Ask, Budget, SHARED_VERSIONS_MAX, SYS_VERSIONS_MAX, Version, VersionKey, Versions,
};
use crate::{Node, ROOT_OBJ};

/// The pool with `sys` (sealed) holding `bin/tool` (0755) and `lib/libc.so` (0644), root's,
/// and the home `home/a` holding `prog` (0755) and `note` (0644), uid 1000's; all written
/// through the library, as xtask does for `sys`.
struct Programs {
    fs: Fs<SimDisk>,
    tool: Node,
    libc: Node,
    prog: Node,
    note: Node,
}

fn file(fs: &mut Fs<SimDisk>, vol: VolId, dir: ObjId, name: &str, owner: Owner) -> Node {
    let obj = fs
        .pool_mut()
        .create(vol, dir, name.as_bytes(), ObjKind::File, owner, NOW)
        .unwrap();
    fs.pool_mut()
        .write(vol, obj, 0, name.as_bytes(), NOW)
        .unwrap();
    Node::In { vol, obj }
}

fn programs() -> Programs {
    let World { mut fs, .. } = world();
    let sys = fs.pool_mut().volume("sys").unwrap().unwrap();
    let dir = owner(0, 0, 0o755);
    let bin = fs
        .pool_mut()
        .create(sys, ROOT_OBJ, b"bin", ObjKind::Dir, dir, NOW)
        .unwrap();
    let lib = fs
        .pool_mut()
        .create(sys, ROOT_OBJ, b"lib", ObjKind::Dir, dir, NOW)
        .unwrap();
    let tool = file(&mut fs, sys, bin, "tool", owner(0, 0, 0o755));
    let libc = file(&mut fs, sys, lib, "libc.so", owner(0, 0, 0o644));
    // The record's system, as `kurafsd` gives it (6L-2b); here the volume named `sys`.
    fs.serve_system(sys).unwrap();
    let a = fs
        .pool_mut()
        .create_volume(
            "home/a",
            [0xaa; 16],
            VolumeKind::File,
            owner(1000, 1000, 0o700),
            NOW,
        )
        .unwrap();
    let prog = file(&mut fs, a, ROOT_OBJ, "prog", owner(1000, 1000, 0o755));
    let note = file(&mut fs, a, ROOT_OBJ, "note", owner(1000, 1000, 0o644));
    Programs {
        fs,
        tool,
        libc,
        prog,
        note,
    }
}

fn key(node: Node, data_gen: u64) -> VersionKey {
    let Node::In { vol, obj } = node else {
        panic!("not in a volume");
    };
    VersionKey { vol, obj, data_gen }
}

#[test]
fn version_rules() {
    let Programs {
        mut fs,
        tool,
        libc,
        prog,
        note,
    } = programs();
    let who = test();

    // N11: a slice of any readable file of `sys`, no x bit needed.
    let v = fs.version_of(libc, &who, Ask::Slice).unwrap();
    assert_eq!(v.budget, Budget::Sys);
    assert_eq!(v.key, key(libc, fs.stat(libc).unwrap().data_gen));
    assert_eq!(v.size, "libc.so".len() as u64);
    // Off `sys`, no slice: `GET_SNAPSHOT` serves it.
    assert_eq!(fs.version_of(prog, &who, Ask::Slice), Err(UNSUPPORTED));

    // The x rule (F1) decides a snapshot; the volume decides the budget.
    let v = fs.version_of(prog, &who, Ask::Snapshot).unwrap();
    assert_eq!(v.budget, Budget::Shared);
    assert_eq!(v.key, key(prog, fs.stat(prog).unwrap().data_gen));
    assert_eq!(v.size, "prog".len() as u64);
    assert_eq!(fs.version_of(note, &who, Ask::Snapshot), Err(DENIED));
    let v = fs.version_of(tool, &who, Ask::Snapshot).unwrap();
    assert_eq!(v.budget, Budget::Sys);

    // A directory (P14): no slice; a snapshot keeps `snapshot_allowed`'s answer.
    let sys = fs.volume_root("sys").unwrap();
    let bin = fs.lookup(sys, "bin", &who).unwrap();
    for dir in [sys, bin, Node::Homes] {
        assert_eq!(fs.version_of(dir, &who, Ask::Slice), Err(UNSUPPORTED));
        assert_eq!(fs.version_of(dir, &who, Ask::Snapshot), Err(INVALID));
    }

    // A slice needs read on the file (F1): a `sys` file nobody may read is refused.
    let sys_id = fs.pool_mut().volume("sys").unwrap().unwrap();
    let Node::In { obj: lib, .. } = fs.lookup(sys, "lib", &who).unwrap() else {
        panic!("lib not in sys");
    };
    let secret = file(&mut fs, sys_id, lib, "secret", owner(0, 0, 0o600));
    assert_eq!(fs.version_of(secret, &who, Ask::Slice), Err(DENIED));

    // A write makes a new version of the same file.
    let before = fs.version_of(prog, &who, Ask::Snapshot).unwrap().key;
    fs.write(prog, 0, b"PROG", NOW).unwrap();
    let after = fs.version_of(prog, &who, Ask::Snapshot).unwrap().key;
    assert_eq!((after.vol, after.obj), (before.vol, before.obj));
    assert_ne!(after.data_gen, before.data_gen);
}

/// KuraFS 6L-2b: the slice rule and the `sys` budget follow the system `kurafsd` serves
/// (`Fs::serve_system`), never the name `sys`: a staged system the record selects gets them,
/// and the volume named `sys` is then an ordinary sealed volume (shared budget, no slice).
/// Serving nothing serves no slice, and the choice is made once per process.
#[test]
fn slices_and_the_sys_budget_follow_the_served_system_not_the_name() {
    let World { mut fs, .. } = world();
    let named = fs.pool_mut().volume("sys").unwrap().unwrap();
    let staged = fs
        .pool_mut()
        .create_volume(
            "system/b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2",
            [0xb2; 16],
            VolumeKind::Sealed,
            owner(0, 0, 0o755),
            NOW,
        )
        .unwrap();
    let old = file(&mut fs, named, ROOT_OBJ, "libc.so", owner(0, 0, 0o644));
    let new = file(&mut fs, staged, ROOT_OBJ, "libc.so", owner(0, 0, 0o644));
    let who = test();
    // Nothing served yet (a pool with no default): no slice anywhere, no `sys` budget, no
    // `/sys` root.
    assert_eq!(fs.served_system(), None);
    assert_eq!(fs.system_root(), Err(NOT_FOUND));
    for f in [old, new] {
        assert_eq!(fs.version_of(f, &who, Ask::Slice), Err(UNSUPPORTED));
        assert_eq!(
            fs.version_of(f, &who, Ask::Snapshot).err(),
            Some(DENIED),
            "0644: no x bit"
        );
    }
    let exe_old = file(&mut fs, named, ROOT_OBJ, "tool", owner(0, 0, 0o755));
    let exe_new = file(&mut fs, staged, ROOT_OBJ, "tool", owner(0, 0, 0o755));
    assert_eq!(
        fs.version_of(exe_old, &who, Ask::Snapshot).unwrap().budget,
        Budget::Shared
    );
    // A volume the pool does not list is refused, and serves nothing.
    assert_eq!(fs.serve_system(VolId(999)), Err(NOT_FOUND));
    assert_eq!(fs.served_system(), None);
    // The staged system served: it has the slices and the `sys` budget; `sys` has neither.
    fs.serve_system(staged).unwrap();
    assert_eq!(fs.served_system(), Some(staged));
    assert_eq!(
        fs.system_root(),
        Ok(Node::In {
            vol: staged,
            obj: ROOT_OBJ
        })
    );
    let v = fs.version_of(new, &who, Ask::Slice).unwrap();
    assert_eq!(v.budget, Budget::Sys);
    assert_eq!(v.key, key(new, fs.stat(new).unwrap().data_gen));
    assert_eq!(fs.version_of(old, &who, Ask::Slice), Err(UNSUPPORTED));
    assert_eq!(
        fs.version_of(exe_new, &who, Ask::Snapshot).unwrap().budget,
        Budget::Sys
    );
    assert_eq!(
        fs.version_of(exe_old, &who, Ask::Snapshot).unwrap().budget,
        Budget::Shared
    );
    // Once per process: a second choice is refused and changes nothing.
    assert_eq!(fs.serve_system(named), Err(EXISTS));
    assert_eq!(fs.serve_system(staged), Err(EXISTS));
    assert_eq!(fs.served_system(), Some(staged));
    assert_eq!(fs.version_of(old, &who, Ask::Slice), Err(UNSUPPORTED));
    // The by-name lookup still names the volume called `sys` (make_image, tools).
    assert_eq!(
        fs.volume_root("sys"),
        Ok(Node::In {
            vol: named,
            obj: ROOT_OBJ
        })
    );
}

fn version(obj: u64, data_gen: u64, budget: Budget) -> Version {
    Version {
        key: VersionKey {
            vol: VolId(2),
            obj: ObjId(obj),
            data_gen,
        },
        budget,
        size: 4096,
    }
}

#[test]
fn cache_same_key_same_handle() {
    let mut cache = Versions::new();
    let v = version(7, 1, Budget::Shared);
    assert!(cache.insert(&v, 70u32).is_empty());
    assert_eq!(cache.get(&v.key), Some(&70));
    assert_eq!(cache.get(&v.key), Some(&70));
    let other = version(7, 2, Budget::Shared);
    assert_eq!(cache.get(&other.key), None);
    let sys = version(8, 1, Budget::Sys);
    assert!(cache.insert(&sys, 80).is_empty());
    assert_eq!(cache.get(&sys.key), Some(&80));
    assert_eq!(cache.get(&v.key), Some(&70));
}

#[test]
fn cache_new_generation_drops_old() {
    for budget in [Budget::Shared, Budget::Sys] {
        let mut cache = Versions::new();
        let one = version(7, 1, budget);
        let two = version(7, 2, budget);
        assert!(cache.insert(&one, 1u32).is_empty());
        assert!(cache.insert(&version(9, 1, budget), 9).is_empty());
        assert_eq!(cache.insert(&two, 2), [1]);
        assert_eq!(cache.get(&one.key), None);
        assert_eq!(cache.get(&two.key), Some(&2));
        // Another file's version stays.
        assert_eq!(cache.get(&version(9, 1, budget).key), Some(&9));
    }
}

#[test]
fn cache_shared_lru() {
    let mut cache = Versions::new();
    let max = SHARED_VERSIONS_MAX as u64;
    for obj in 0..max {
        assert!(
            cache
                .insert(&version(obj, 1, Budget::Shared), obj)
                .is_empty()
        );
    }
    // The next one evicts the least recently used: the first.
    assert_eq!(cache.insert(&version(max, 1, Budget::Shared), max), [0]);
    assert_eq!(cache.get(&version(0, 1, Budget::Shared).key), None);
    // A `get` refreshes a version: the second is now the newest, so the third goes.
    assert_eq!(cache.get(&version(1, 1, Budget::Shared).key), Some(&1));
    assert_eq!(
        cache.insert(&version(max + 1, 1, Budget::Shared), max + 1),
        [2]
    );
    assert_eq!(cache.get(&version(1, 1, Budget::Shared).key), Some(&1));
    assert_eq!(cache.evict_shared(), Some(3));
    // `sys` versions never count against the shared entries.
    for obj in 0..4 {
        let sys = version(1000 + obj, 1, Budget::Sys);
        assert!(cache.insert(&sys, 1000 + obj).is_empty());
    }
    assert_eq!(
        cache.insert(&version(max + 2, 1, Budget::Shared), max + 2),
        Vec::<u64>::new()
    );
    assert!(!cache.full(Budget::Shared));
}

#[test]
fn cache_sys_never_evicted() {
    let mut cache = Versions::new();
    let max = SYS_VERSIONS_MAX as u64;
    assert_eq!(cache.evict_shared(), None);
    for obj in 0..max {
        assert!(!cache.full(Budget::Sys));
        assert!(cache.insert(&version(obj, 1, Budget::Sys), obj).is_empty());
    }
    assert!(cache.full(Budget::Sys));
    assert!(!cache.full(Budget::Shared));
    assert_eq!(cache.evict_shared(), None);
    assert!(
        cache
            .insert(&version(max, 1, Budget::Shared), max)
            .is_empty()
    );
    assert_eq!(cache.evict_shared(), Some(max));
    assert_eq!(cache.evict_shared(), None);
    // Every `sys` version is still there.
    for obj in 0..max {
        assert_eq!(cache.get(&version(obj, 1, Budget::Sys).key), Some(&obj));
    }
}

/// As `kurafsd`'s device (`conn/recover.rs`): a recovery view's pool reads the same storage.
#[derive(Clone)]
struct Shared(alloc::rc::Rc<core::cell::RefCell<SimDisk>>);

impl sumi_kurafs::Disk for Shared {
    fn size(&self) -> u64 {
        self.0.borrow().size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), sumi_kurafs::DiskError> {
        self.0.borrow_mut().read(off, buf)
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), sumi_kurafs::DiskError> {
        self.0.borrow_mut().write(off, buf)
    }
    fn flush(&mut self) -> Result<(), sumi_kurafs::DiskError> {
        self.0.borrow_mut().flush()
    }
}

/// A recovery view (6L-2b) serves the system its writer serves, slices and the `sys` budget
/// included, and nothing when the writer serves nothing; it is fixed for the view's life.
#[test]
fn a_recovery_view_serves_the_system_its_writer_serves() {
    use sumi_kurafs::{Mode, Pool};
    let disk = Shared(alloc::rc::Rc::new(core::cell::RefCell::new(
        pool().into_disk(),
    )));
    let mut fs = Fs::new(
        Pool::open(disk, Mode::ReadWrite).unwrap(),
        POOL_UUID,
        test_uuid,
    );
    let staged = fs
        .pool_mut()
        .create_volume(
            "system/b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2",
            [0xb2; 16],
            VolumeKind::Sealed,
            owner(0, 0, 0o755),
            NOW,
        )
        .unwrap();
    let obj = fs
        .pool_mut()
        .create(
            staged,
            ROOT_OBJ,
            b"libc.so",
            ObjKind::File,
            owner(0, 0, 0o644),
            NOW,
        )
        .unwrap();
    fs.pool_mut().write(staged, obj, 0, b"libc", NOW).unwrap();
    fs.pool_mut().commit(NOW + 1).unwrap();
    let lib = Node::In { vol: staged, obj };
    let who = test();
    let unserved = fs.recovery_read_view().unwrap();
    assert_eq!(unserved.served_system(), None);
    assert_eq!(unserved.system_root(), Err(NOT_FOUND));
    drop(unserved);
    fs.serve_system(staged).unwrap();
    let mut view = fs.recovery_read_view().unwrap();
    assert_eq!(view.served_system(), Some(staged));
    assert_eq!(view.system_root(), fs.system_root());
    assert_eq!(
        view.version_of(lib, &who, Ask::Slice).unwrap().budget,
        Budget::Sys
    );
    let named = view.pool_mut().volume("sys").unwrap().unwrap();
    assert_eq!(view.serve_system(named), Err(EXISTS));
}
