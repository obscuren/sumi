//! Rescue mode (6J-4b): every test runs on a device that fails the test on any write or flush
//! ([`NoWrites`]); the pool opens read-only with nothing replayed, the view refuses every
//! change with `ACCESS_DENIED`, each storage class gets its report and the rescue model's
//! access, and the status goes out on the storage connection.

use std::cell::Cell;
use std::rc::Rc;

use sumi_abi::{MAX_GROUPS, Stamp};
use sumi_kurafs::gpt::{self, KURA_POOL_TYPE};
use sumi_kurafs::purge::{Authorized, resume};
use sumi_kurafs::sim::SimDisk;
use sumi_kurafs::{FormatOptions, ObjKind, Owner, ROOT_OBJ, VolumeKind};
use sumi_proto::dir::{
    CREATE, EXCLUSIVE, Mkdir, NODE, ReadDir, Rename, SetMode, TRUNCATE, Unlink, WRITE,
};
use sumi_proto::file::{GetSnapshot, SetSize, Sync, Write};
use sumi_proto::kura::rescue::GetStatus;
use sumi_proto::storage::{
    Mounted, NoPoolClass, OpenDesktop, OpenLimited, OpenStorage, StartupState, StopCause,
};
use sumi_proto::{IO, OK};
use sumi_rescue::{Access, Storage};

use super::*;
use crate::decide::classify;
use crate::report::{Answer as Unanswer, Unmounted};

const NOW: u64 = 1_700_000_000_000_000_000;
const DISK_BYTES: u64 = 40 << 20;
const POOL_UUID: [u8; 16] = [3; 16];
/// The test's reader: uid 501, as the files' owner.
const ALICE: u32 = 501;

/// A device that fails the test on any write or flush: whatever rescue does, it must never
/// get here (the read-only disk above it refuses first, so this also catches its removal).
struct NoWrites(SimDisk);

impl Disk for NoWrites {
    fn size(&self) -> u64 {
        self.0.size()
    }

    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        self.0.read(off, buf)
    }

    fn write(&mut self, off: u64, _: &[u8]) -> Result<(), DiskError> {
        panic!("rescue wrote at {off}");
    }

    fn flush(&mut self) -> Result<(), DiskError> {
        panic!("rescue flushed");
    }
}

/// A device whose every read fails, and that fails the test on a write or flush.
struct Unreadable(NoWrites);

impl Disk for Unreadable {
    fn size(&self) -> u64 {
        self.0.size()
    }

    fn read(&mut self, _: u64, _: &mut [u8]) -> Result<(), DiskError> {
        Err(DiskError::Io)
    }

    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        self.0.write(off, buf)
    }

    fn flush(&mut self) -> Result<(), DiskError> {
        self.0.flush()
    }
}

fn device(image: &[u8]) -> NoWrites {
    NoWrites(SimDisk::from_image(image.to_vec()))
}

/// A disk that stops writing after `left` writes, as a crash would (xtask's purge fixture).
struct Failing {
    inner: SimDisk,
    left: Rc<Cell<u32>>,
}

impl Disk for Failing {
    fn size(&self) -> u64 {
        self.inner.size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        self.inner.read(off, buf)
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        let left = self.left.get().checked_sub(1).ok_or(DiskError::Io)?;
        self.left.set(left);
        self.inner.write(off, buf)
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        self.inner.flush()
    }
}

fn owner(uid: u32, mode: u32) -> Owner {
    Owner {
        uid,
        gid: uid,
        mode,
    }
}

/// A GPT disk whose Kura partition holds a pool with the volumes `etc` (the file `motd`,
/// 0644, "hello rescue") and `var`, and the volume `v` (the file `a`), written through a disk
/// that stops after `budget` writes once a purge of `v/a` starts; the image and whether the
/// purge finished.
fn pool_image(purge_budget: Option<u32>) -> (Vec<u8>, bool) {
    let mut disk = SimDisk::new(DISK_BYTES);
    let (start, len) = gpt::write_one(&mut disk, &KURA_POOL_TYPE, [1; 16], [2; 16]).unwrap();
    let left = Rc::new(Cell::new(u32::MAX));
    let part = Partition::new(
        Failing {
            inner: disk,
            left: left.clone(),
        },
        start,
        len,
    )
    .unwrap();
    let opts = FormatOptions {
        pool_uuid: POOL_UUID,
        device_uuid: [4; 16],
        install_uuid: [0x49; 16],
        now_ns: NOW,
    };
    let mut pool = Pool::format(part, &opts).unwrap();
    let etc = pool
        .create_volume("etc", [5; 16], VolumeKind::File, owner(0, 0o755), NOW)
        .unwrap();
    let motd = pool
        .create(etc, ROOT_OBJ, b"motd", ObjKind::File, owner(0, 0o644), NOW)
        .unwrap();
    pool.write(etc, motd, 0, b"hello rescue", NOW).unwrap();
    pool.create_volume("var", [6; 16], VolumeKind::File, owner(0, 0o755), NOW)
        .unwrap();
    let v = pool
        .create_volume("v", [33; 16], VolumeKind::File, owner(ALICE, 0o700), NOW)
        .unwrap();
    let a = pool
        .create(v, ROOT_OBJ, b"a", ObjKind::File, owner(ALICE, 0o600), NOW)
        .unwrap();
    pool.write(v, a, 0, &[7; 4096], NOW).unwrap();
    let prior = pool.commit(NOW).unwrap();
    let mut finished = true;
    if let Some(budget) = purge_budget {
        let mut op = [37; 16];
        op[..8].copy_from_slice(&prior.to_le_bytes());
        let review = pool.review_purge("v", "a").unwrap();
        left.set(budget);
        finished = pool
            .purge_authorized(Authorized {
                volume: "v",
                path: "a",
                review: &review,
                actor: ALICE,
                op,
                now: NOW + 1,
                request_hash: [39; 32],
            })
            .is_ok();
    }
    let image = pool.into_disk().into_inner().inner.image().to_vec();
    (image, finished)
}

/// Whether the purge guard on `image` is one the maintenance owner's `resume` would act on
/// (tried on a copy).
fn resumable(image: &[u8]) -> bool {
    let mut disk = SimDisk::from_image(image.to_vec());
    let (start, len) = gpt::find(&mut disk, &KURA_POOL_TYPE).unwrap().unwrap();
    let mut part = Partition::new(disk, start, len).unwrap();
    matches!(resume(&mut part), Ok(true))
}

/// The first image in which a purge, cut after some number of writes, leaves a guard that
/// `resume` would act on: a genuine interrupted purge.
fn interrupted_purge() -> Vec<u8> {
    for budget in 0..400 {
        let (image, finished) = pool_image(Some(budget));
        assert!(
            !finished,
            "the purge finished with {budget} writes: no cut found"
        );
        if resumable(&image) {
            return image;
        }
    }
    panic!("no cut left a resumable guard");
}

/// The console's asker in these tests: alice's stamp.
const ASKER: Stamp = Stamp {
    pid: 40,
    app: 40,
    uid: ALICE,
    gid: ALICE,
    ngroups: 0,
    groups: [0; MAX_GROUPS],
};

/// `stamp` asking at [`NOW`], monotonic time 1 s.
fn asker(stamp: &Stamp) -> Asker<'_> {
    Asker {
        stamp,
        wall: NOW,
        clock: 1_000_000_000,
    }
}

/// A check's token source: fixed bytes.
fn random() -> Result<[u8; 16], Status> {
    Ok([0x5c; 16])
}

fn stamp(uid: u32) -> Stamp {
    Stamp {
        pid: 40,
        app: 40,
        uid,
        gid: uid,
        ngroups: 0,
        groups: [0; MAX_GROUPS],
    }
}

fn args<'a>(
    from: Option<u64>,
    conn: u64,
    path: &'a str,
    flags: u32,
    who: Option<&'a Stamp>,
) -> OpenArgs<'a> {
    OpenArgs {
        from,
        conn,
        path,
        flags,
        mode: 0o644,
        on_behalf_of: who,
    }
}

/// A request's bytes, with a nonzero txid (as a client's call sends).
fn msg(encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>) -> Vec<u8> {
    let mut buf = vec![0u8; 4096];
    let n = encode(&mut buf).unwrap();
    buf.truncate(n);
    set_txid(&mut buf, 77).unwrap();
    buf
}

/// The status a reply carries.
fn status_of(reply: &[u8]) -> Status {
    Header::decode(reply).unwrap().status
}

fn ask(served: &mut Served<RescueDisk<NoWrites>>, conn: u64, m: &[u8]) -> Vec<u8> {
    let reply = served
        .request(conn, &Header::decode(m).unwrap(), m, 0, asker(&ASKER))
        .expect("a reply");
    // Every reply is to the request: its txid and ordinal.
    let (h, r) = (Header::decode(m).unwrap(), Header::decode(&reply).unwrap());
    assert_eq!((r.txid, r.ordinal), (h.txid, h.ordinal));
    reply
}

/// The rescue view of a healthy pool, with the nodes `etc` (1), `var` (2) and `storage` (3)
/// published, a storage connection (4), and `etc/motd` opened as alice (5).
fn served() -> Served<RescueDisk<NoWrites>> {
    let (image, _) = pool_image(None);
    let (pool, view) = open_read_only(device(&image)).unwrap();
    let mut s = Served::new(pool, view, random);
    assert_eq!(s.open(&args(None, 1, "etc", NODE, None)), Ok(kind::DIR));
    assert_eq!(s.open(&args(None, 2, "var", NODE, None)), Ok(kind::DIR));
    assert_eq!(
        s.open(&args(None, 3, "storage", NODE, None)),
        Ok(kind::SERVICE)
    );
    assert_eq!(s.open(&args(Some(3), 4, "", 0, None)), Ok(kind::SERVICE));
    let alice = stamp(ALICE);
    assert_eq!(
        s.open(&args(Some(1), 5, "motd", 0, Some(&alice))),
        Ok(kind::FILE)
    );
    s
}

/// What the rescue model makes of a storage class (`sumi-rescue`'s startup docs: variant by
/// variant; `Stopped(Failed)` is `ServiceFailed`).
fn model(report: StorageReport) -> Option<Storage> {
    Some(match report {
        StorageReport::Pending => return None,
        StorageReport::Mounted(Mounted::Healthy) => Storage::Healthy,
        StorageReport::Mounted(Mounted::Degraded) => Storage::Degraded,
        StorageReport::Mounted(Mounted::ReadOnly) => Storage::ReadOnly,
        StorageReport::NoPool(NoPoolClass::NoDevice) => Storage::NoDevice,
        StorageReport::NoPool(NoPoolClass::Blank) => Storage::Blank,
        StorageReport::NoPool(NoPoolClass::NoPartition) => Storage::NoPartition,
        StorageReport::NoPool(NoPoolClass::NoLabel) => Storage::NoLabel,
        StorageReport::NoPool(NoPoolClass::Unsupported) => Storage::Unsupported,
        StorageReport::Stopped(StopCause::Unreadable) => Storage::Unreadable,
        StorageReport::Stopped(StopCause::BadPartitionTable) => Storage::BadPartitionTable,
        StorageReport::Stopped(StopCause::Damaged) => Storage::Damaged,
        StorageReport::Stopped(StopCause::ActiveGuard) => Storage::ActiveGuard,
        StorageReport::Stopped(StopCause::AmbiguousGuard) => Storage::AmbiguousGuard,
        StorageReport::Stopped(StopCause::NoSafeRoot) => Storage::NoSafeRoot,
        StorageReport::Stopped(StopCause::Failed) => Storage::ServiceFailed,
        StorageReport::Stopped(StopCause::NoDefaultSystem) => Storage::NoDefaultSystem,
    })
}

/// The status rescue gives a disk: a mount's, or the class of the failed open.
fn rescue_status(image: &[u8]) -> RescueStatus {
    match open_read_only(device(image)) {
        Ok((pool, view)) => {
            let served = Served::new(pool, view, random);
            let status = served.status();
            assert_eq!(served.into_pool().into_disk().into_inner().denied(), 0);
            status
        }
        Err(r) => {
            assert_eq!(r.denied, 0, "{:?}", r.why);
            unmounted_status(classify(r.why))
        }
    }
}

/// The read-only disk refuses every write and flush (`Io`), counts them, and passes none on
/// (the device under it fails the test on one); reads go through. The count outlives the
/// disk (a failed open drops it: `Refused.denied`).
#[test]
fn the_read_only_disk_refuses_and_counts_every_write() {
    let mut image = vec![0u8; 8192];
    image[512] = 0x5a;
    let mut d = ReadOnlyDisk::new(device(&image));
    assert_eq!(d.size(), 8192);
    assert_eq!(d.write(0, &[1; 512]), Err(DiskError::Io));
    assert_eq!(d.flush(), Err(DiskError::Io));
    assert_eq!(d.write(4096, &[2; 1024]), Err(DiskError::Io));
    assert_eq!(d.denied(), 3);
    let mut buf = [0u8; 1024];
    d.read(0, &mut buf).unwrap();
    assert_eq!((buf[0], buf[512]), (0, 0x5a));
    assert_eq!(d.denied(), 3);
    let counter = d.counter();
    drop(d);
    assert_eq!(counter.load(std::sync::atomic::Ordering::Relaxed), 3);
}

/// A healthy pool opens read-only, its status names it (health from its evidence, UUID,
/// commit, read-only), a whole session of reads writes nothing, and the engine never even
/// tried to (nothing refused below it).
#[test]
fn a_rescue_mount_is_read_only_and_never_writes() {
    let (image, _) = pool_image(None);
    let (pool, _) = open_read_only(device(&image)).unwrap();
    assert_eq!(pool.mode(), Mode::ReadOnly);
    let commit = pool.last_commit();
    let mut s = served();
    let status = s.status();
    assert_eq!(
        status,
        RescueStatus {
            storage: StorageReport::Mounted(Mounted::Healthy),
            pool: Some(Mount {
                uuid: POOL_UUID,
                commit,
                read_only: true,
            }),
        }
    );
    // Reads: the file, its stat, the directory.
    let read = ask(&mut s, 5, &msg(|b| Read { offset: 0, len: 64 }.encode(b)));
    assert_eq!(ReadReply::decode(&read).unwrap().bytes, b"hello rescue");
    let stat = ask(&mut s, 5, &msg(|b| Stat.encode(b)));
    let stat = StatReply::decode(&stat).unwrap();
    assert_eq!((stat.size, stat.kind, stat.uid), (12, kind::FILE, 0));
    let alice = stamp(ALICE);
    assert_eq!(
        s.open(&args(Some(1), 6, "", 0, Some(&alice))),
        Ok(kind::DIR)
    );
    let list = ask(&mut s, 6, &msg(|b| ReadDir { cursor: 0 }.encode(b)));
    let list = ReadDirReply::decode(&list).unwrap();
    let names: Vec<&str> = list.entries.iter().map(|e| e.name).collect();
    assert_eq!(names, ["motd"]);
    let pool = s.into_pool();
    assert_eq!(pool.into_disk().into_inner().denied(), 0);
}

/// Every change through the view is refused with `ACCESS_DENIED`, at the open (each write
/// flag) and at each request (write, size, sync, snapshot, make, remove, rename, mode, and
/// `CONFINE` to data access); the server is asked to refuse write flags first.
#[test]
fn the_view_refuses_every_change_with_access_denied() {
    assert_eq!(OPEN_FLAGS & dir::WRITE_FLAGS, 0);
    let mut s = served();
    let alice = stamp(ALICE);
    for flags in [WRITE, CREATE, TRUNCATE, EXCLUSIVE, CREATE | WRITE] {
        assert_eq!(
            s.open(&args(Some(1), 9, "motd", flags, Some(&alice))),
            Err(denied()),
            "{flags:#x}"
        );
        assert_eq!(
            s.open(&args(Some(1), 9, "new", flags, Some(&alice))),
            Err(denied()),
            "{flags:#x}"
        );
    }
    let file_changes = [
        msg(|b| {
            Write {
                offset: 0,
                bytes: b"x",
            }
            .encode(b)
        }),
        msg(|b| SetSize { size: 0 }.encode(b)),
        msg(|b| Sync.encode(b)),
        msg(|b| GetSnapshot.encode(b)),
    ];
    for m in &file_changes {
        assert_eq!(
            status_of(&ask(&mut s, 5, m)),
            denied(),
            "{:?}",
            Header::decode(m)
        );
    }
    assert_eq!(
        s.open(&args(Some(1), 6, "", 0, Some(&alice))),
        Ok(kind::DIR)
    );
    let dir_changes = [
        msg(|b| {
            Mkdir {
                path: "d",
                mode: 0o755,
            }
            .encode(b)
        }),
        msg(|b| Unlink { path: "motd" }.encode(b)),
        msg(|b| {
            Rename {
                from: "motd",
                to: "m",
            }
            .encode(b)
        }),
        msg(|b| {
            SetMode {
                path: "motd",
                mode: 0o600,
            }
            .encode(b)
        }),
    ];
    for m in &dir_changes {
        assert_eq!(
            status_of(&ask(&mut s, 6, m)),
            denied(),
            "{:?}",
            Header::decode(m)
        );
    }
    // `CONFINE` may not widen read-only to data access; to read-only it is a no-op.
    let to_data = msg(|b| {
        let r = dir::Access::Data.request()?;
        b[..r.len()].copy_from_slice(&r);
        Ok(r.len())
    });
    assert_eq!(status_of(&ask(&mut s, 6, &to_data)), denied());
    assert_eq!(status_of(&ask(&mut s, 5, &to_data)), denied());
    let mkdir = msg(|b| {
        Mkdir {
            path: "d",
            mode: 0o755,
        }
        .encode(b)
    });
    assert_eq!(status_of(&ask(&mut s, 6, &mkdir)), denied());
    // The file still reads the same, and nothing below the engine was refused.
    let read = ask(&mut s, 5, &msg(|b| Read { offset: 0, len: 64 }.encode(b)));
    assert_eq!(ReadReply::decode(&read).unwrap().bytes, b"hello rescue");
    assert_eq!(s.into_pool().into_disk().into_inner().denied(), 0);
}

/// KuraFS 6L-2b leaves rescue as it was: its `sys` node (`/pool/sys`) browses the volume
/// named `sys`, whatever the record selects (a staged default) and with no default at all;
/// nothing is consumed and nothing written.
#[test]
fn rescue_sys_is_still_the_volume_named_sys() {
    for default in [Some([5; 16]), None] {
        let opts = FormatOptions {
            pool_uuid: POOL_UUID,
            device_uuid: [4; 16],
            install_uuid: [0x49; 16],
            now_ns: NOW,
        };
        let mut pool = Pool::format(SimDisk::new(DISK_BYTES), &opts).unwrap();
        let named = pool
            .create_volume("sys", [4; 16], VolumeKind::Sealed, owner(0, 0o755), NOW)
            .unwrap();
        // A manifest this system can try, so `sys` can be armed (6L-3b).
        crate::system::tests::put_manifest(
            &mut pool,
            named,
            crate::system::tests::compatible().as_bytes(),
        );
        pool.create_volume(
            &sumi_kurafs::staged_system_name(&[5; 16]),
            [5; 16],
            VolumeKind::Sealed,
            owner(0, 0o755),
            NOW,
        )
        .unwrap();
        pool.commit(NOW).unwrap();
        if let Some(d) = default {
            pool.set_default_system(d).unwrap();
            pool.arm_trial([4; 16]).unwrap();
        }
        let record = pool.install_record();
        let disk = ReadOnlyDisk::new(pool.into_disk());
        let pool = Pool::open(disk.clone(), Mode::ReadOnly).unwrap();
        let mut s = Served::new(pool, disk, random);
        assert_eq!(s.open(&args(None, 1, "sys", NODE, None)), Ok(kind::DIR));
        assert_eq!(
            s.conns[&1].at,
            At::TreeNode(sumi_kurafs_serve::Node::In {
                vol: named,
                obj: ROOT_OBJ
            })
        );
        assert_eq!(s.fs.pool().install_record(), record);
    }
}

/// Only the tree's nodes and the storage node are published: no homes node, no control
/// node, nothing else, and only as the supervisor's `NODE` open; with or without a pool.
#[test]
fn only_the_rescue_nodes_are_published() {
    for name in TREE_NODES.iter().chain([&STORAGE_NODE]) {
        assert!(rescue_node(name), "{name}");
    }
    for name in ["admin", "control", "boot", "", "service/accountd", "pool"] {
        assert!(!rescue_node(name), "{name}");
    }
    let mut s = served();
    assert_eq!(s.open(&args(None, 20, "admin", NODE, None)), Err(NOT_FOUND));
    assert_eq!(
        s.open(&args(None, 21, "control", NODE, None)),
        Err(NOT_FOUND)
    );
    assert_eq!(s.open(&args(None, 22, "etc", 0, None)), Err(NOT_FOUND));
    assert_eq!(s.open(&args(None, 23, "sys", NODE, None)), Err(NOT_FOUND)); // no volume `sys`
    assert_eq!(s.open(&args(None, 24, "home", NODE, None)), Ok(kind::DIR));
    let mut u = Unmounted::rescue(StorageReport::NoPool(NoPoolClass::Blank));
    assert_eq!(u.open(&args(None, 1, "admin", NODE, None)), Err(NOT_FOUND));
    assert_eq!(
        u.open(&args(None, 2, "control", NODE, None)),
        Err(NOT_FOUND)
    );
    assert_eq!(u.open(&args(None, 3, "etc", NODE, None)), Ok(kind::DIR));
    assert_eq!(
        u.open(&args(None, 4, "storage", NODE, None)),
        Ok(kind::SERVICE)
    );
    // The normal no-pool state still accepts its every node.
    let mut n = Unmounted::new(StorageReport::NoPool(NoPoolClass::Blank));
    assert_eq!(
        n.open(&args(None, 1, "admin", NODE, None)),
        Ok(kind::SERVICE)
    );
}

/// On a storage connection: `StartupState` answers the class, `GetStatus` the status (each
/// `BAD_MESSAGE` with a handle or a byte more), the storage, limited and desktop opens
/// `ACCESS_DENIED`, anything else `UNSUPPORTED`; requests on a node are `UNSUPPORTED` and an
/// unknown connection gets no reply.
#[test]
fn the_storage_connection_answers_the_status() {
    let mut s = served();
    let status = s.status();
    let startup = msg(|b| StartupState.encode(b));
    let report = ask(&mut s, 4, &startup);
    assert_eq!(StorageReport::decode(&report), Ok(status.storage));
    let get = msg(|b| GetStatus.encode(b));
    let reply = ask(&mut s, 4, &get);
    assert_eq!(RescueStatus::decode(&reply), Ok(status));
    for m in [&startup, &get] {
        let h = Header::decode(m).unwrap();
        let reply = s.request(4, &h, m, 1, asker(&ASKER)).unwrap();
        assert_eq!(status_of(&reply), BAD_MESSAGE);
        let mut long = m.clone();
        long.push(0);
        assert_eq!(status_of(&ask(&mut s, 4, &long)), BAD_MESSAGE);
    }
    let opens = [
        msg(|b| OpenStorage { name: "accountd" }.encode(b)),
        msg(|b| {
            OpenLimited {
                name: "accountd",
                limit: 1 << 20,
            }
            .encode(b)
        }),
        msg(|b| OpenDesktop { uid: ALICE }.encode(b)),
    ];
    for m in &opens {
        let h = Header::decode(m).unwrap();
        assert_eq!(
            status_of(&s.request(4, &h, m, 1, asker(&ASKER)).unwrap()),
            denied()
        );
    }
    let read = msg(|b| Read { offset: 0, len: 1 }.encode(b));
    assert_eq!(status_of(&ask(&mut s, 4, &read)), UNSUPPORTED);
    // The status is asked on the storage connection only.
    for conn in [1, 3, 5] {
        assert_ne!(status_of(&ask(&mut s, conn, &get)), OK, "{conn}");
    }
    assert!(
        s.request(99, &Header::decode(&get).unwrap(), &get, 0, asker(&ASKER))
            .is_none()
    );
    s.closed(4);
    assert!(
        s.request(4, &Header::decode(&get).unwrap(), &get, 0, asker(&ASKER))
            .is_none()
    );
}

/// A genuine interrupted purge (a guard `resume` would finish) is not replayed: the rescue
/// open refuses the pool read-only (`ActiveGuard`, Stopped access, nothing served), writes
/// nothing, and leaves the same guard for the maintenance owner. No write or flush was even
/// tried on the way: a guard replay or purge resume would have one refused (`Refused.denied`),
/// which the device under the read-only disk could not see.
#[test]
fn guards_and_purges_are_not_replayed() {
    let image = interrupted_purge();
    let got = open_read_only(device(&image));
    let Err(Refused { why, words, denied }) = got else {
        panic!("the guarded pool opened");
    };
    assert_eq!(denied, 0, "the rescue open tried to write");
    assert!(words.starts_with("pool: "), "{words}");
    assert_eq!(why, NoPool::Guard(Replay::NotRun));
    let report = classify(why);
    assert_eq!(report, StorageReport::Stopped(StopCause::ActiveGuard));
    assert_eq!(model(report).map(Access::of), Some(Access::Stopped));
    // The same guard is there to resume, by the owner only.
    assert!(resumable(&image));
    // Without a pool, nothing below the nodes is served.
    let mut u = Unmounted::rescue(report);
    assert_eq!(u.open(&args(None, 1, "etc", NODE, None)), Ok(kind::DIR));
    assert_eq!(u.open(&args(Some(1), 2, "motd", 0, None)), Err(IO));
}

/// 6J-5b: `Refused.denied` counts what the open tried, through the counter it took before the
/// disk went into the partition: an open made to try a guard replay between its two halves
/// (as a normal start would) reports the refused writes, so the zero above is evidence.
#[test]
fn refused_counts_what_the_open_tried() {
    let image = interrupted_purge();
    let (mut part, denied) = rescue_partition(device(&image)).unwrap();
    let replayed = sumi_kurafs::purge::resume(&mut part).is_err();
    let got = rescue_pool(part, &denied);
    assert!(replayed, "the read-only disk let the replay through");
    let Err(Refused { why, denied, .. }) = got else {
        panic!("the guarded pool opened");
    };
    assert!(denied > 0, "the refused replay was not counted");
    assert_eq!(
        classify(why),
        StorageReport::Stopped(StopCause::ActiveGuard)
    );
    // The image is untouched: the same guard is there.
    assert!(resumable(&image));
}

/// Each class the disk gives has its report, its status (a pool exactly when mounted), and
/// the rescue model's access: uncertain disks (unreadable, a damaged table, no label, an
/// unsupported pool) are never read further, formatted or erased; a guard is stopped; only a
/// mounted pool is readable.
#[test]
fn each_storage_class_has_its_report_and_access() {
    let (healthy, _) = pool_image(None);
    let blank = vec![0u8; DISK_BYTES as usize];
    let mut no_partition = SimDisk::new(DISK_BYTES);
    gpt::write_one(&mut no_partition, &[0x77; 16], [1; 16], [2; 16]).unwrap();
    let no_partition = no_partition.image().to_vec();
    let mut no_label = SimDisk::new(DISK_BYTES);
    gpt::write_one(&mut no_label, &KURA_POOL_TYPE, [1; 16], [2; 16]).unwrap();
    let no_label = no_label.image().to_vec();
    // Both GPT headers fail their checksum, but keep their signature.
    let mut bad_table = healthy.clone();
    bad_table[512 + 60] ^= 0xff;
    let backup = DISK_BYTES as usize - 512;
    bad_table[backup + 60] ^= 0xff;
    let cases = [
        (
            &healthy,
            StorageReport::Mounted(Mounted::Healthy),
            Access::Admitted,
        ),
        (
            &blank,
            StorageReport::NoPool(NoPoolClass::Blank),
            Access::NoPool,
        ),
        (
            &no_partition,
            StorageReport::NoPool(NoPoolClass::NoPartition),
            Access::NoPool,
        ),
        (
            &no_label,
            StorageReport::NoPool(NoPoolClass::NoLabel),
            Access::Uncertain,
        ),
        (
            &bad_table,
            StorageReport::Stopped(StopCause::BadPartitionTable),
            Access::Uncertain,
        ),
    ];
    for (image, report, access) in cases {
        let status = rescue_status(image);
        assert_eq!(status.storage, report);
        assert_eq!(
            status.pool.is_some(),
            matches!(report, StorageReport::Mounted(_))
        );
        let got = model(status.storage).map(Access::of).unwrap();
        assert_eq!(got, access, "{report:?}");
        // A pool is served exactly when the model lets rescue read.
        assert_eq!(status.pool.is_some(), got.no_read().is_none(), "{report:?}");
    }
    // An unreadable device: every read fails.
    let Err(Refused { why, denied, .. }) = open_read_only(Unreadable(device(&healthy))) else {
        panic!("an unreadable disk opened");
    };
    assert_eq!(denied, 0);
    assert_eq!(classify(why), StorageReport::Stopped(StopCause::Unreadable));
    // Every class: the uncertain ones are never read, formatted or erased, a stop holds the
    // disk, and only a mount is read; no status without a pool carries one.
    let every = [
        StorageReport::NoPool(NoPoolClass::NoDevice),
        StorageReport::NoPool(NoPoolClass::Blank),
        StorageReport::NoPool(NoPoolClass::NoPartition),
        StorageReport::NoPool(NoPoolClass::NoLabel),
        StorageReport::NoPool(NoPoolClass::Unsupported),
        StorageReport::Stopped(StopCause::Unreadable),
        StorageReport::Stopped(StopCause::BadPartitionTable),
        StorageReport::Stopped(StopCause::Damaged),
        StorageReport::Stopped(StopCause::ActiveGuard),
        StorageReport::Stopped(StopCause::AmbiguousGuard),
        StorageReport::Stopped(StopCause::NoSafeRoot),
        StorageReport::Stopped(StopCause::Failed),
    ];
    for report in every {
        let status = unmounted_status(report);
        assert_eq!(status.pool, None);
        let access = Access::of(model(report).unwrap());
        assert!(access.no_read().is_some(), "{report:?}");
        assert!(access.no_write().is_some(), "{report:?}");
        let uncertain = matches!(
            report,
            StorageReport::Stopped(StopCause::Unreadable | StopCause::BadPartitionTable)
                | StorageReport::NoPool(NoPoolClass::NoLabel | NoPoolClass::Unsupported)
        );
        assert_eq!(access == Access::Uncertain, uncertain, "{report:?}");
        if uncertain {
            assert!(access.no_format().is_some(), "{report:?}");
        }
        let guard = matches!(
            report,
            StorageReport::Stopped(StopCause::ActiveGuard | StopCause::AmbiguousGuard)
        );
        if guard {
            assert_eq!(access, Access::Stopped, "{report:?}");
        }
        // Rescue without a pool answers the status, and `IO` below its nodes.
        let mut u = Unmounted::rescue(report);
        assert_eq!(
            u.open(&args(None, 1, "storage", NODE, None)),
            Ok(kind::SERVICE)
        );
        assert_eq!(u.open(&args(Some(1), 2, "", 0, None)), Ok(kind::SERVICE));
        let get = msg(|b| GetStatus.encode(b));
        let h = Header::decode(&get).unwrap();
        assert_eq!(u.request(2, &h, &get, 0), Unanswer::Rescue(status));
        assert_eq!(u.request(2, &h, &get, 1), Unanswer::Status(BAD_MESSAGE));
        let startup = msg(|b| StartupState.encode(b));
        let hs = Header::decode(&startup).unwrap();
        assert_eq!(u.request(2, &hs, &startup, 0), Unanswer::Report(report));
        assert_eq!(u.request(1, &h, &get, 0), Unanswer::Status(IO));
        let bytes = answer_bytes(&h, Ok(Answer::Status(status)));
        assert_eq!(RescueStatus::decode(&bytes), Ok(status));
    }
    // The normal no-pool state does not answer the rescue status.
    let mut n = Unmounted::new(StorageReport::NoPool(NoPoolClass::Blank));
    assert_eq!(
        n.open(&args(None, 1, "storage", NODE, None)),
        Ok(kind::SERVICE)
    );
    assert_eq!(n.open(&args(Some(1), 2, "", 0, None)), Ok(kind::SERVICE));
    let get = msg(|b| GetStatus.encode(b));
    let h = Header::decode(&get).unwrap();
    assert_eq!(n.request(2, &h, &get, 0), Unanswer::Status(IO));
}

/// A `kura::MANAGE` page from `conn`, or its refusal.
fn manage_page(
    s: &mut Served<RescueDisk<NoWrites>>,
    conn: u64,
    q: &sumi_proto::kura::Request,
) -> Result<sumi_proto::kura::Page, Status> {
    let reply = ask(s, conn, &msg(|b| q.encode(b)));
    match Header::decode(&reply).unwrap().status {
        OK => Ok(sumi_proto::kura::Page::decode(&reply).unwrap()),
        st => Err(st),
    }
}

/// `served()` with a tree connection 6 on `etc`'s directory.
fn served_tree() -> Served<RescueDisk<NoWrites>> {
    let mut s = served();
    assert_eq!(
        s.open(&args(Some(1), 6, "", dir::DIRECTORY, None)),
        Ok(kind::DIR)
    );
    s
}

/// 6J-7: on a tree connection the menu's read-only requests are answered with no approval:
/// the public state. The administrator's report, a check and the rewind view are
/// `ACCESS_DENIED` while the rescue model's switch is off (pending the owner), as is every
/// other `kura` operation and `GetStatus`; a request with a handle is `BAD_MESSAGE`, a node
/// connection answers none of them, and nothing is written or even tried.
#[test]
fn the_menu_inspects_without_writing() {
    use sumi_proto::kura::rescue::RewindAsk;
    use sumi_proto::kura::{Control, Op, Request, Row};
    let mut s = served_tree();
    assert_eq!(s.admin_reads, sumi_rescue::ADMIN_READS);
    s.admin_reads = false;
    let health = manage_page(&mut s, 6, &Request::new(Op::Health)).unwrap();
    assert!(matches!(health.row, Row::Health { .. }));
    let status = msg(|b| GetStatus.encode(b));
    assert_eq!(status_of(&ask(&mut s, 6, &status)), denied());
    // The administrator's reads wait for the owner; everything else is refused either way.
    let mut poll = Request::new(Op::Check);
    poll.value = 5;
    let mut scrub = Request::new(Op::Scrub);
    scrub.value = Control::Start as u64;
    scrub.revision = 1;
    scrub.nonce = 1;
    for q in [
        Request::new(Op::PoolStatus),
        Request::new(Op::Check),
        poll,
        Request::new(Op::Usage),
        Request::new(Op::Volumes),
        Request::new(Op::Systems),
        scrub,
    ] {
        assert_eq!(manage_page(&mut s, 6, &q), Err(denied()), "{q:?}");
    }
    assert!(!s.checks.active());
    // The rewind view, the list and a preview alike.
    for root in [
        None,
        Some(sumi_proto::kura::rescue::RootRef {
            commit: 1,
            digest: [1; 32],
        }),
    ] {
        let reply = ask(&mut s, 6, &msg(|b| RewindAsk { root }.encode(b)));
        assert_eq!(status_of(&reply), denied(), "{root:?}");
    }
    // A handle is refused; a node connection answers none of these.
    let rewind = msg(|b| RewindAsk { root: None }.encode(b));
    for m in [msg(|b| Request::new(Op::Health).encode(b)), rewind] {
        let h = Header::decode(&m).unwrap();
        let reply = s.request(6, &h, &m, 1, asker(&ASKER)).unwrap();
        assert_eq!(status_of(&reply), BAD_MESSAGE);
        assert_eq!(status_of(&ask(&mut s, 1, &m)), UNSUPPORTED);
    }
    s.closed(6);
    assert_eq!(s.into_pool().into_disk().into_inner().denied(), 0);
}

/// 6J-7, the switch on (as the owner's "yes" would make it): the report and a check are
/// answered, the check is tied to the connection that started it (closing it ends the check,
/// another connection's close does not), and the rewind list, a preview and a malformed ask
/// get their answers; nothing is written or tried.
#[test]
fn with_the_admin_reads_the_menu_reports_checks_and_previews() {
    use sumi_proto::header::HEADER_LEN;
    use sumi_proto::kura::rescue::{REWIND_MAX, RewindAsk, RewindView, RootRef};
    use sumi_proto::kura::{Op, Request, Row};
    let mut s = served_tree();
    s.admin_reads = true;
    let report = manage_page(&mut s, 6, &Request::new(Op::PoolStatus)).unwrap();
    assert!(
        matches!(report.row, Row::Report { poll: 0, .. }),
        "{report:?}"
    );
    let started = manage_page(&mut s, 6, &Request::new(Op::Check)).unwrap();
    assert!(matches!(started.row, Row::Report { poll, .. } if poll != 0));
    assert!(s.checks.active());
    s.closed(5);
    assert!(s.checks.active());
    s.closed(6);
    assert!(!s.checks.active());
    // The list, then a preview of its first root (or of a commit not kept).
    assert_eq!(
        s.open(&args(Some(1), 7, "", dir::DIRECTORY, None)),
        Ok(kind::DIR)
    );
    let list = ask(&mut s, 7, &msg(|b| RewindAsk { root: None }.encode(b)));
    assert!(list.len() <= REWIND_MAX);
    let view = RewindView::decode(&list).unwrap();
    assert!(view.text.starts_with("Pool "), "{}", view.text);
    let root = view.roots.first().map_or(
        RootRef {
            commit: 999,
            digest: [9; 32],
        },
        |r| r.0,
    );
    let reply = ask(
        &mut s,
        7,
        &msg(|b| RewindAsk { root: Some(root) }.encode(b)),
    );
    let preview = RewindView::decode(&reply).unwrap();
    assert!(preview.roots.is_empty());
    assert!(
        preview.text.contains("\nBack to commit ") || preview.text.starts_with("No preview: "),
        "{}",
        preview.text
    );
    assert!(!preview.text.contains("REWIND "), "{}", preview.text);
    // A malformed ask.
    let mut bad = msg(|b| RewindAsk { root: None }.encode(b));
    bad[HEADER_LEN] = 2;
    assert_eq!(status_of(&ask(&mut s, 7, &bad)), BAD_MESSAGE);
    s.closed(7);
    assert_eq!(s.into_pool().into_disk().into_inner().denied(), 0);
}

/// 6K-1b: the export disk's admission is the mounted pool's (its context names `/dev/blk0`
/// and the pool's UUID), a closed connection ends the export session it owned, and the
/// loop's deadline is the admitted session's consent end, after which it lets the disk go.
/// The pool's disk, behind `ReadOnlyDisk`, refuses nothing meanwhile: nothing wrote to it.
#[test]
fn the_export_disk_is_this_pools_and_ends_with_its_connection() {
    use crate::export::tests::{T0, bay, opener};
    use sumi_kurafs_serve::export::{Access, Consent};
    let disk = bay(3);
    let mut s = served().with_export(opener(&disk));
    let uuid = s.mount.uuid;
    assert_eq!(s.deadline(), None);
    let x = s.export().unwrap();
    assert_eq!(x.context().source_node, "/dev/blk0");
    assert_eq!(x.context().source_pool, uuid);
    let c = x.inspect().unwrap();
    let k = Consent::confirmed(c.identity(), Access::Write, T0);
    let end = k.expires_ns();
    x.admit(c, k, 5, T0 + 1).unwrap();
    assert_eq!(s.deadline(), Some(end));
    s.closed(4);
    assert!(s.export().unwrap().busy());
    s.closed(5);
    assert!(!s.export().unwrap().busy());
    let x = s.export().unwrap();
    let c = x.inspect().unwrap();
    let k = Consent::confirmed(c.identity(), Access::Write, T0);
    x.admit(c, k, 6, T0 + 1).unwrap();
    s.expire(end - 1);
    assert!(s.export().unwrap().busy());
    s.expire(end);
    assert!(!s.export().unwrap().busy());
    assert_eq!(s.deadline(), None);
    // Nothing of the export touched the pool's disk: it refused nothing.
    assert_eq!(s.into_pool().into_disk().into_inner().denied(), 0);
}

/// 6K-6a: an export request from tree connection `conn`, and its answer (`None`: a bare
/// status, given as `Err`).
fn export_ask(
    s: &mut Served<RescueDisk<NoWrites>>,
    conn: u64,
    q: &sumi_proto::kura::rescue::ExportAsk,
) -> Result<sumi_proto::kura::rescue::ExportAnswer, Status> {
    use sumi_proto::kura::rescue::{EXPORT_MAX, ExportAnswer};
    let reply = ask(s, conn, &msg(|b| q.encode(b)));
    assert!(reply.len() <= EXPORT_MAX);
    match status_of(&reply) {
        OK => Ok(ExportAnswer::decode(&reply).unwrap()),
        st => Err(st),
    }
}

/// 6K-6a: the export over the wire, on the tree connection to `etc`: inspect, admit by the
/// digest shown, plan (only what everyone may read: `motd`), end. The export disk is never
/// written, nor is the pool's disk asked to be; the plan's job is the derived id of this
/// pool's mounted commit, this folder and the target.
#[test]
fn the_export_is_asked_inspected_admitted_planned_and_ended() {
    use crate::export::tests::{bay, counts, opener};
    use sumi_kurafs_serve::export::{FileRef, SourceId, job_id};
    use sumi_proto::kura::rescue::{ExportAccess, ExportAnswer, ExportAsk};
    let disk = bay(2);
    let mut s = served().with_export(opener(&disk));
    s.open(&args(Some(1), 6, "", dir::DIRECTORY, None)).unwrap();
    let ExportAnswer::Candidate(v) = export_ask(&mut s, 6, &ExportAsk::Inspect).unwrap() else {
        panic!("no candidate");
    };
    let admit = ExportAsk::Admit {
        digest: v.digest,
        access: ExportAccess::Write,
    };
    assert_eq!(export_ask(&mut s, 6, &admit), Ok(ExportAnswer::Admitted));
    let plan = ExportAsk::Plan {
        target: "saved/etc".into(),
        best_effort: false,
        skip_collisions: false,
    };
    let Ok(ExportAnswer::Planned(p)) = export_ask(&mut s, 6, &plan) else {
        panic!("no plan");
    };
    assert_eq!((p.files, p.private, p.skipped), (1, 0, 0), "{p:?}");
    assert!(p.text.contains("\"saved/etc\""), "{}", p.text);
    let source = SourceId {
        pool: s.mount.uuid,
        commit: s.mount.commit,
    };
    let Node::In { vol, obj } = s.fs.volume_root("etc").unwrap() else {
        unreachable!()
    };
    let target = vec!["saved".to_string(), "etc".to_string()];
    let x = s.export().unwrap();
    let kept = x.planned(6).unwrap();
    assert_eq!(kept.job.id, job_id(source, FileRef { vol, obj }, &target));
    assert_eq!(kept.job.files[0].path, vec![b"motd".to_vec()]);
    assert_eq!(kept.job.now_ns, NOW);
    assert_eq!(
        export_ask(&mut s, 6, &ExportAsk::End),
        Ok(ExportAnswer::Ended)
    );
    assert!(!s.export().unwrap().busy());
    let (writes, closed, opens) = counts(&disk);
    assert_eq!((writes, closed), (0, opens));
    assert_eq!(s.into_pool().into_disk().into_inner().denied(), 0);
}

/// 6K-6a: who may ask. With no export wiring every request is `ACCESS_DENIED`; a request
/// with a handle is `BAD_MESSAGE`, a malformed one `BAD_MESSAGE`; a node connection answers
/// none (`UNSUPPORTED`); a plan on a file connection is refused (`Source`, before the
/// destination is opened: the session stays, for `End`); another connection cannot plan on
/// it; a closed connection lets the disk go.
#[test]
fn the_export_asks_who_and_where() {
    use crate::export::tests::{bay, counts, opener};
    use sumi_proto::header::HEADER_LEN;
    use sumi_proto::kura::rescue::{ExportAccess, ExportAnswer, ExportAsk, ExportRefusal};
    let inspect = msg(|b| ExportAsk::Inspect.encode(b));
    let mut plain = served_tree();
    assert_eq!(status_of(&ask(&mut plain, 6, &inspect)), denied());
    let disk = bay(2);
    let mut s = served_tree().with_export(opener(&disk));
    let h = Header::decode(&inspect).unwrap();
    let reply = s.request(6, &h, &inspect, 1, asker(&ASKER)).unwrap();
    assert_eq!(status_of(&reply), BAD_MESSAGE);
    let mut bad = inspect.clone();
    bad[HEADER_LEN] = 9;
    assert_eq!(status_of(&ask(&mut s, 6, &bad)), BAD_MESSAGE);
    assert_eq!(status_of(&ask(&mut s, 1, &inspect)), UNSUPPORTED);
    assert_eq!(counts(&disk).2, 0, "no open for a refused request");
    // Connection 5 is alice's `etc/motd`: a file, not a folder.
    let ExportAnswer::Candidate(v) = export_ask(&mut s, 5, &ExportAsk::Inspect).unwrap() else {
        panic!("no candidate");
    };
    let admit = ExportAsk::Admit {
        digest: v.digest,
        access: ExportAccess::Write,
    };
    assert_eq!(export_ask(&mut s, 5, &admit), Ok(ExportAnswer::Admitted));
    let plan = ExportAsk::Plan {
        target: String::new(),
        best_effort: false,
        skip_collisions: false,
    };
    assert_eq!(
        export_ask(&mut s, 5, &plan),
        Ok(ExportAnswer::Refused {
            reason: ExportRefusal::Source,
            text: "Choose a folder, not a file.".into()
        })
    );
    assert!(
        s.export().unwrap().busy(),
        "a refused source keeps the session"
    );
    // The tree connection 6 cannot plan on 5's session.
    match export_ask(&mut s, 6, &plan) {
        Ok(ExportAnswer::Refused { reason, .. }) => assert_eq!(reason, ExportRefusal::Order),
        other => panic!("{other:?}"),
    }
    s.closed(5);
    assert!(!s.export().unwrap().busy());
    assert_eq!(counts(&disk).0, 0);
    assert_eq!(s.into_pool().into_disk().into_inner().denied(), 0);
}

/// 6K-6a: a pool with only the volume `etc` (mode `etc_mode`), holding `console.conf` with
/// `conf` if given, served by rescue with the node `etc` (1) published.
fn etc_pool(etc_mode: u32, conf: Option<&str>) -> Served<RescueDisk<NoWrites>> {
    let mut disk = SimDisk::new(DISK_BYTES);
    let (start, len) = gpt::write_one(&mut disk, &KURA_POOL_TYPE, [1; 16], [2; 16]).unwrap();
    let part = Partition::new(disk, start, len).unwrap();
    let opts = FormatOptions {
        pool_uuid: POOL_UUID,
        device_uuid: [4; 16],
        install_uuid: [0x49; 16],
        now_ns: NOW,
    };
    let mut pool = Pool::format(part, &opts).unwrap();
    let etc = pool
        .create_volume("etc", [5; 16], VolumeKind::File, owner(0, etc_mode), NOW)
        .unwrap();
    if let Some(conf) = conf {
        let f = pool
            .create(
                etc,
                ROOT_OBJ,
                b"console.conf",
                ObjKind::File,
                owner(0, 0o644),
                NOW,
            )
            .unwrap();
        pool.write(etc, f, 0, conf.as_bytes(), NOW).unwrap();
    }
    pool.commit(NOW).unwrap();
    let image = pool.into_disk().into_inner().image().to_vec();
    let (pool, view) = open_read_only(device(&image)).unwrap();
    let mut s = Served::new(pool, view, random);
    assert_eq!(s.open(&args(None, 1, "etc", NODE, None)), Ok(kind::DIR));
    s
}

/// 6K-6a: a folder not open to everyone (here one others may search but not list, so the
/// console can open it) is refused before the destination opens (the console exports only
/// what everyone may read), and the session stays for `End`.
#[test]
fn a_private_folder_is_not_exported() {
    use crate::export::tests::{bay, counts, opener};
    use sumi_proto::kura::rescue::{ExportAccess, ExportAnswer, ExportAsk, ExportRefusal};
    let disk = bay(2);
    let mut s = etc_pool(0o711, None).with_export(opener(&disk));
    assert_eq!(
        s.open(&args(Some(1), 6, "", dir::DIRECTORY, None)),
        Ok(kind::DIR)
    );
    let ExportAnswer::Candidate(v) = export_ask(&mut s, 6, &ExportAsk::Inspect).unwrap() else {
        panic!("no candidate");
    };
    let admit = ExportAsk::Admit {
        digest: v.digest,
        access: ExportAccess::Write,
    };
    assert_eq!(export_ask(&mut s, 6, &admit), Ok(ExportAnswer::Admitted));
    let plan = ExportAsk::Plan {
        target: String::new(),
        best_effort: false,
        skip_collisions: false,
    };
    let Ok(ExportAnswer::Refused { reason, text }) = export_ask(&mut s, 6, &plan) else {
        panic!("not refused");
    };
    assert_eq!(reason, ExportRefusal::Source);
    assert!(
        text.starts_with("Not everyone may read this folder"),
        "{text}"
    );
    assert!(s.export().unwrap().busy());
    assert_eq!(
        export_ask(&mut s, 6, &ExportAsk::End),
        Ok(ExportAnswer::Ended)
    );
    assert!(!s.export().unwrap().busy());
    assert_eq!(counts(&disk).0, 0);
}

/// 6K-6a: FAT times are written in the zone of the pool's own `/etc/console.conf`; with no
/// such file (or no rule in it) UTC.
#[test]
fn the_export_zone_is_the_pools() {
    let who = sumi_ramfs::Who::nobody();
    let mut s = served();
    assert_eq!(pool_zone(&mut s.fs, &who), sumi_tz::Rule::UTC);
    let rule = "AEST-10AEDT,M10.1.0,M4.1.0/3";
    let mut s = etc_pool(0o755, Some(&format!("timezone = {rule}\n")));
    assert_eq!(
        pool_zone(&mut s.fs, &who),
        sumi_tz::Rule::parse(rule).unwrap()
    );
    let mut s = etc_pool(0o755, Some("timezone = junk\n"));
    assert_eq!(pool_zone(&mut s.fs, &who), sumi_tz::Rule::UTC);
}
