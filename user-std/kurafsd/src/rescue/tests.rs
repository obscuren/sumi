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

mod copying;
mod owner_tests;
pub(super) mod source;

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
            s.conns.get(1).unwrap().at,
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

#[test]
fn the_close_counter_includes_a_late_flush_and_outlives_the_mount() {
    let s = served_tree();
    let refused = s.source_refusals();
    assert_eq!(refused(), 0);
    let mut device = s.view.clone().into_inner();
    drop(s);
    assert_eq!(device.flush(), Err(DiskError::Io));
    drop(device);
    assert_eq!(refused(), 1);
}

/// 6J-7: on a tree connection the menu's read-only requests are answered with no approval:
/// the public state and a redacted check. The administrator's report and the rewind view are
/// `ACCESS_DENIED` on public connections, as is every
/// other `kura` operation and `GetStatus`; a request with a handle is `BAD_MESSAGE`, a node
/// connection answers none of them, and nothing is written or even tried.
#[test]
fn the_menu_inspects_without_writing() {
    use sumi_proto::kura::rescue::RewindAsk;
    use sumi_proto::kura::{Control, Op, Request, Row};
    let mut s = served_tree();
    let health = manage_page(&mut s, 6, &Request::new(Op::Health)).unwrap();
    assert!(matches!(health.row, Row::Health { .. }));
    let status = msg(|b| GetStatus.encode(b));
    assert_eq!(status_of(&ask(&mut s, 6, &status)), denied());
    // Administrator-only reads and mutations alike must be refused.
    let mut poll = Request::new(Op::Check);
    poll.value = 5;
    let mut scrub = Request::new(Op::Scrub);
    scrub.value = Control::Start as u64;
    scrub.revision = 1;
    scrub.nonce = 1;
    for q in [
        Request::new(Op::PoolStatus),
        poll,
        Request::new(Op::Usage),
        Request::new(Op::Volumes),
        Request::new(Op::Systems),
        scrub,
    ] {
        assert_eq!(manage_page(&mut s, 6, &q), Err(denied()), "{q:?}");
    }
    assert!(!s.checks.active());
    // The check deadline must wake a quiet service even if no export
    // or verifier session is active. The public page carries no commit.
    let start = manage_page(&mut s, 6, &Request::new(Op::Check)).unwrap();
    assert_eq!(start.revision, 0);
    assert!(matches!(start.row, Row::Report { poll, .. } if poll != 0));
    let end = s.checks.deadline().unwrap();
    assert_eq!(s.deadline(), Some(end));
    s.expire(end);
    assert!(!s.checks.active());
    assert_eq!(s.deadline(), None);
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

/// A check is tied to its starter even on a public connection.
#[test]
fn only_closing_the_starting_connection_ends_a_public_check() {
    use sumi_proto::kura::{Op, Request, Row};
    let mut s = served_tree();
    let started = manage_page(&mut s, 6, &Request::new(Op::Check)).unwrap();
    assert!(matches!(started.row, Row::Report { poll, .. } if poll != 0));
    assert!(s.checks.active());
    s.closed(5);
    assert!(s.checks.active());
    s.closed(6);
    assert!(!s.checks.active());
    assert_eq!(s.into_pool().into_disk().into_inner().denied(), 0);
}

/// A real read-only mount and a synthetic private verifier. The initial
/// connection with the matching kernel opener is tree directory 6.
mod protected {
    use super::*;
    use authority::{Action, Authority, Client, Principal, Request, Source, VerifiedRead};
    use sumi_kurafs::{RootId, rewind_targets};
    use sumi_proto::kura::{Op, Row};
    use sumi_proto::rescue::{RESCUE_GID, RESCUE_UID};

    type MountView = Served<RescueDisk<NoWrites>>;
    const CONSOLE: Stamp = Stamp {
        uid: RESCUE_UID,
        gid: RESCUE_GID,
        ..ASKER
    };
    const ADMIN: Principal = Principal::Administrator { uid: 1000 };

    // Two disks with different second commits but identical pool, device,
    // installation, commit numbers and installation generation.
    fn mount(variant: u8) -> MountView {
        mounted(NoWrites(medium(variant, 1)))
    }

    fn medium(variant: u8, boundary: u64) -> SimDisk {
        let mut disk = SimDisk::new(DISK_BYTES);
        let (start, len) = gpt::write_one(&mut disk, &KURA_POOL_TYPE, [1; 16], [2; 16]).unwrap();
        let opts = FormatOptions {
            pool_uuid: POOL_UUID,
            device_uuid: [4; 16],
            install_uuid: [0x49; 16],
            now_ns: NOW,
        };
        let mut pool = Pool::format(Partition::new(disk, start, len).unwrap(), &opts).unwrap();
        assert!(pool.committed_root().is_none());
        pool.create_volume("etc", [5; 16], VolumeKind::File, owner(0, 0o755), NOW)
            .unwrap();
        assert_eq!(pool.commit(NOW), Ok(1));
        if boundary == 1 {
            assert_eq!(pool.mark_provisioned(), Ok(1));
        }
        pool.create_volume("var", [variant; 16], VolumeKind::File, owner(0, 0o755), NOW)
            .unwrap();
        assert_eq!(pool.commit(NOW + 1), Ok(2));
        if boundary == 2 {
            assert_eq!(pool.mark_provisioned(), Ok(2));
        }
        pool.into_disk().into_inner()
    }

    fn mounted<D: Disk + 'static>(disk: D) -> Served<RescueDisk<D>> {
        let (pool, view) = open_read_only(disk).unwrap();
        let mut s = Served::new(pool, view, random);
        s.open(&args(None, 1, "etc", NODE, None)).unwrap();
        s.open(&args(Some(1), 6, "", dir::DIRECTORY, Some(&CONSOLE)))
            .unwrap();
        s
    }

    fn request<D: Disk + 'static>(
        s: &mut Served<RescueDisk<D>>,
        operation: u64,
        action: Action,
    ) -> Request {
        // Use the independent survey as the oracle for the mounted digest.
        let root = rewind_targets(&mut s.view).unwrap().head;
        assert_eq!(s.fs.pool().committed_root(), Some(([4; 16], root)));
        Request {
            operation,
            client: Client {
                connection: 6,
                stamp: CONSOLE,
                session: 11,
            },
            source: Source {
                access: Access::Admitted,
                mount: 42,
                pool: POOL_UUID,
                root,
                device: [4; 16],
                media_generation: 0,
                installation: [0x49; 16],
                install_generation: 2,
            },
            action,
        }
    }

    fn approve<D: Disk + 'static>(s: &mut Served<RescueDisk<D>>, request: Request) {
        let now = asker(&CONSOLE).clock;
        let challenge = s.authority.begin(now, request).unwrap();
        assert!(s.authority.verified(now, challenge, Some((request, ADMIN))));
    }

    fn read<D: Disk + 'static>(
        s: &mut Served<RescueDisk<D>>,
        request: Request,
    ) -> Result<VerifiedRead, Status> {
        s.verified_read(6, asker(&CONSOLE), request, Some(ADMIN))
    }

    #[test]
    fn each_protected_wire_reply_requires_its_own_exact_verdict() {
        use sumi_proto::kura::rescue::{REWIND_MAX, RewindAsk, RewindView};
        let mut s = mount(6);
        s.authority = Authority::connected();
        let mut ask = |msg: Vec<u8>| {
            let h = Header::decode(&msg).unwrap();
            let action = password::action(&msg).unwrap();
            let caller = asker(&CONSOLE);
            s.prompt(6, caller, action, 42, 0).unwrap();
            let (request, challenge) = s.resume(6, caller, action).unwrap();
            assert!(
                s.authority
                    .verified(caller.clock, challenge, Some((request, ADMIN)))
            );
            let reply = password::answer(&h, read(&mut s, request).unwrap());
            assert_eq!(Header::decode(&reply).unwrap(), h.reply(sumi_proto::OK));
            assert_eq!(read(&mut s, request).err(), Some(denied()));
            reply
        };
        let report = ask(msg(|b| KuraRequest::new(Op::PoolStatus).encode(b)));
        let page = sumi_proto::kura::Page::decode(&report).unwrap();
        assert!(matches!(page.row, Row::Report { poll: 0, .. }));
        let list = ask(msg(|b| RewindAsk { root: None }.encode(b)));
        assert!(list.len() <= REWIND_MAX);
        let view = RewindView::decode(&list).unwrap();
        assert!(view.text.starts_with("Pool "));
        let root = Some(view.roots[0].0);
        let reply = ask(msg(|b| RewindAsk { root }.encode(b)));
        let preview = RewindView::decode(&reply).unwrap();
        assert!(preview.roots.is_empty());
        assert!(preview.text.contains("Back to commit "));
        assert!(!preview.text.contains("REWIND "));
        let mut bad = msg(|b| RewindAsk { root: None }.encode(b));
        bad[HEADER_LEN] = 2;
        assert_eq!(RewindAsk::decode(&bad), Err(BAD_MESSAGE));
        assert!(password::action(&bad).is_none());
        s.closed(6);
        assert_eq!(s.source_refusals()(), 0);
    }

    #[test]
    fn a_prompt_never_authorizes_a_second_or_different_request() {
        let mut s = mount(6);
        s.authority = Authority::connected();
        let req = request(&mut s, 1, Action::ListRoots);
        let asker = asker(&CONSOLE);
        let stamp = *asker.stamp;
        let conn = req.client.connection;
        let begin = |s: &mut MountView| {
            s.prompt(conn, asker, Action::ListRoots, 42, 0).unwrap();
        };
        begin(&mut s);
        // A public message does not spend the grant. A mismatched
        // protected request consumes the prompt, even on a live mount.
        assert!(
            s.resume(conn, asker, Action::Inspect { revision: 0 })
                .is_none()
        );
        assert!(s.resume(conn, asker, Action::ListRoots).is_none());
        begin(&mut s);
        let other = Stamp {
            pid: stamp.pid + 1,
            ..stamp
        };
        assert!(
            s.resume(
                conn,
                Asker {
                    stamp: &other,
                    ..asker
                },
                Action::ListRoots
            )
            .is_none()
        );
        assert!(s.resume(conn, asker, Action::ListRoots).is_none());
        begin(&mut s);
        s.expire(s.deadline().unwrap());
        assert!(s.resume(conn, asker, Action::ListRoots).is_none());
        assert_eq!(s.source_refusals()(), 0);
    }

    #[test]
    fn a_provisioned_pool_without_accounts_allows_only_public_inspection() {
        let mut s = mount(6);
        s.authority = Authority::connected();
        let req = request(&mut s, 1, Action::Inspect { revision: 2 });
        let now = asker(&CONSOLE).clock;
        let challenge = s.authority.begin(now, req).unwrap();
        // The installation and exact root are known. With no private
        // account volume the verifier cannot return a password verdict.
        assert!(req.source.matches_pool(s.fs.pool()));
        assert!(inputs::Inputs::open(s.fs.pool_mut(), req.source).is_none());
        assert!(!s.authority.verified(now, challenge, None));
        assert_eq!(read(&mut s, req).err(), Some(denied()));
        assert_eq!(s.deadline(), None);

        let m = msg(|b| KuraRequest::new(Op::Health).encode(b));
        let reply = s
            .request(6, &Header::decode(&m).unwrap(), &m, 0, asker(&CONSOLE))
            .unwrap();
        let page = sumi_proto::kura::Page::decode(&reply).unwrap();
        assert!(matches!(page.row, Row::Health { .. }));
        assert_eq!(s.source_refusals()(), 0);
    }

    #[test]
    fn a_private_result_cannot_be_requested_or_spent_through_the_public_tree() {
        let mut s = mount(6);
        let inspect = request(&mut s, 1, Action::Inspect { revision: 2 });
        assert!(s.authority.begin(1, inspect).is_none());
        s.authority = Authority::connected();
        approve(&mut s, inspect);
        for m in [
            msg(|b| KuraRequest::new(Op::PoolStatus).encode(b)),
            msg(|b| rescue::RewindAsk { root: None }.encode(b)),
        ] {
            let reply = s
                .request(6, &Header::decode(&m).unwrap(), &m, 0, asker(&CONSOLE))
                .unwrap();
            assert_eq!(status_of(&reply), denied());
        }
        let VerifiedRead::Report(report) = read(&mut s, inspect).unwrap() else {
            panic!()
        };
        assert_eq!(report.revision, 2);
        assert!(matches!(report.row, Row::Report { poll: 0, .. }));
        assert_eq!(read(&mut s, inspect).err(), Some(denied()));
        assert!(!s.checks.active());
        assert_eq!(s.source_refusals()(), 0);
    }

    #[test]
    fn a_list_is_not_a_preview_and_the_preview_requires_the_exact_retained_slot() {
        let mut s = mount(6);
        s.authority = Authority::connected();
        let list = request(&mut s, 1, Action::ListRoots);
        approve(&mut s, list);
        let VerifiedRead::Rewind(view) = read(&mut s, list).unwrap() else {
            panic!()
        };
        let (root, eligible) = view.roots[0];
        assert!(eligible);
        let target = RootId {
            commit: root.commit,
            digest: root.digest,
        };
        // An older read-only view keeps its selected slot even when the
        // disk has since acquired a newer head.
        let earlier = Pool::open_at(&mut s.view, target.commit, Mode::ReadOnly).unwrap();
        assert_eq!(earlier.committed_root(), Some(([4; 16], target)));
        assert!(!list.source.matches_pool(&earlier));
        drop(earlier);
        let preview = Request {
            operation: 2,
            action: Action::Preview(target),
            ..list
        };
        assert_eq!(read(&mut s, preview).err(), Some(denied()));
        approve(&mut s, preview);
        let VerifiedRead::Rewind(view) = read(&mut s, preview).unwrap() else {
            panic!()
        };
        assert!(view.text.contains("Back to commit 1 "));
        assert!(!view.text.contains("REWIND "));
        assert!(view.roots.is_empty());
        let mut wrong = target;
        wrong.digest[31] ^= 1;
        let stale = Request {
            operation: 3,
            action: Action::Preview(wrong),
            ..list
        };
        approve(&mut s, stale);
        assert_eq!(read(&mut s, stale).err(), Some(denied()));
        assert_eq!(s.deadline(), None);
        assert_eq!(s.source_refusals()(), 0);
    }

    #[test]
    fn only_the_list_survey_sees_a_changed_provisioning_boundary() {
        // The same two commit slots have a different out-of-ring
        // provisioning boundary. Only commit one changes eligibility.
        // Restore the original before the service's final record check.
        struct DuringList {
            original: SimDisk,
            other: SimDisk,
            remaining: Rc<Cell<usize>>,
        }
        impl Disk for DuringList {
            fn size(&self) -> u64 {
                self.original.size()
            }
            fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
                if let Some(left) = self.remaining.get().checked_sub(1) {
                    self.remaining.set(left);
                    self.other.read(off, buf)
                } else {
                    self.original.read(off, buf)
                }
            }
            fn write(&mut self, _: u64, _: &[u8]) -> Result<(), DiskError> {
                panic!("write")
            }
            fn flush(&mut self) -> Result<(), DiskError> {
                panic!("flush")
            }
        }
        let remaining = Rc::new(Cell::new(0));
        let mut s = mounted(DuringList {
            original: medium(6, 1),
            other: medium(6, 2),
            remaining: remaining.clone(),
        });
        s.authority = Authority::connected();
        let req = request(&mut s, 1, Action::ListRoots);
        approve(&mut s, req);
        // Measure one full survey instead of depending on how many
        // times a particular block is read by the engine.
        let before = rewind_targets(&mut s.view).unwrap();
        remaining.set(usize::MAX);
        let changed = rewind_targets(&mut s.view).unwrap();
        assert_eq!(changed.head, before.head);
        assert!(before.targets[0].eligible());
        assert!(!changed.targets[0].eligible());
        remaining.set(usize::MAX - remaining.get());
        assert_eq!(read(&mut s, req).err(), Some(denied()));
        let next = Request {
            operation: 2,
            ..req
        };
        assert!(s.authority.begin(2_000_000_000, next).is_none());
        assert_eq!(s.source_refusals()(), 0);
    }

    #[test]
    fn a_changed_disk_or_a_different_held_slot_invalidates_the_verifier() {
        for action in [Action::Inspect { revision: 0 }, Action::ListRoots] {
            let mut s = mount(6);
            s.authority = Authority::connected();
            let mut req = request(&mut s, 1, action);
            // Replace only the disk view. Reusing the commit number must
            // not expose a report or list for a different root.
            let other = mount(7);
            assert_eq!(s.mount, other.mount);
            assert_ne!(
                s.fs.pool().committed_root(),
                other.fs.pool().committed_root()
            );
            if action == Action::ListRoots {
                // This proof agrees with the disk but contradicts the held
                // view. The report case agrees only with the held view.
                req.source.root = other.fs.pool().committed_root().unwrap().1;
            }
            approve(&mut s, req);
            s.view = other.view;
            assert_eq!(read(&mut s, req).err(), Some(denied()));
            let next = Request {
                operation: 2,
                ..req
            };
            assert!(s.authority.begin(2_000_000_000, next).is_none());
            assert_eq!(s.source_refusals()(), 0);
        }
    }

    #[test]
    fn a_matching_callback_still_needs_the_actual_directory_opener() {
        let mut s = mount(6);
        s.authority = Authority::connected();
        let mut req = request(&mut s, 1, Action::ListRoots);
        // One opener with different credentials and one with the same
        // credentials but a different kernel application identity.
        for opener in [ASKER, Stamp { app: 41, ..CONSOLE }] {
            s.closed(6);
            s.open(&args(Some(1), 6, "", dir::DIRECTORY, Some(&opener)))
                .unwrap();
            approve(&mut s, req);
            assert_eq!(read(&mut s, req).err(), Some(denied()));
            assert_eq!(s.deadline(), None);
            req.operation += 1;
        }
    }

    #[test]
    fn even_a_failed_preflight_spends_the_slot() {
        let mut s = mount(6);
        s.authority = Authority::connected();
        let mut req = request(&mut s, 1, Action::ListRoots);
        let wrong = Stamp { app: 41, ..CONSOLE };
        for (conn, sender, proof) in [
            (6, wrong, Some(ADMIN)),
            (1, CONSOLE, Some(ADMIN)),
            (6, CONSOLE, None),
        ] {
            approve(&mut s, req);
            assert_eq!(
                s.verified_read(conn, asker(&sender), req, proof).err(),
                Some(denied())
            );
            assert_eq!(read(&mut s, req).err(), Some(denied()));
            req.operation += 1;
        }
        // Even a valid password verdict for the administrator's own
        // files cannot start a protected inspection or a scan.
        let owner = authority::Owner {
            uid: 1000,
            home: [7; 16],
        };
        req.action = Action::Select(owner, [8; 32]);
        let now = asker(&CONSOLE).clock;
        let proof = Principal::Account(owner);
        let challenge = s.authority.begin(now, req).unwrap();
        assert!(s.authority.verified(now, challenge, Some((req, proof))));
        assert_eq!(
            s.verified_read(6, asker(&CONSOLE), req, Some(proof)).err(),
            Some(denied())
        );
        assert!(!s.checks.active());
        assert_eq!(s.deadline(), None);
    }

    #[test]
    fn cancellation_expiry_and_close_end_the_read_before_reuse() {
        let mut s = mount(6);
        s.authority = Authority::connected();
        let mut req = request(&mut s, 1, Action::ListRoots);
        approve(&mut s, req);
        s.authority.cancel(req);
        assert_eq!(s.deadline(), None);
        req.operation += 1;
        approve(&mut s, req);
        s.closed(1);
        assert!(s.deadline().is_some());
        s.closed(6);
        assert_eq!(s.deadline(), None);
        s.open(&args(None, 1, "etc", NODE, None)).unwrap();
        s.open(&args(Some(1), 6, "", dir::DIRECTORY, Some(&CONSOLE)))
            .unwrap();
        assert_eq!(read(&mut s, req).err(), Some(denied()));
        req.operation += 1;
        approve(&mut s, req);
        let end = s.deadline().unwrap();
        s.expire(end - 1);
        assert_eq!(s.deadline(), Some(end));
        s.expire(end);
        assert_eq!(s.deadline(), None);
        assert_eq!(read(&mut s, req).err(), Some(denied()));
    }

    #[test]
    fn both_live_deadlines_wake_the_serving_loop() {
        use crate::export::tests::{T0, bay, opener};
        use sumi_kurafs_serve::export::{Access as ExportAccess, Consent};
        let disk = bay(9);
        let mut s = mount(6).with_export(opener(&disk));
        let req = request(&mut s, 1, Action::ListRoots);
        s.authority = Authority::connected();
        let export = s.export().unwrap();
        let candidate = export.inspect().unwrap();
        let consent = Consent::confirmed(candidate.identity(), ExportAccess::Write, T0);
        let export_end = consent.expires_ns();
        export.admit(candidate, consent, 7, T0 + 1).unwrap();
        let challenge = s.authority.begin(T0 + 2, req).unwrap();
        let read_end = s.authority.deadline().unwrap();
        assert_ne!(export_end, read_end);
        assert_eq!(s.deadline(), Some(export_end.min(read_end)));
        s.expire(export_end.min(read_end));
        assert_eq!(s.deadline(), Some(export_end.max(read_end)));
        s.expire(export_end.max(read_end));
        assert_eq!(s.deadline(), None);
        assert!(
            !s.authority
                .verified(export_end.max(read_end), challenge, Some((req, ADMIN)))
        );
    }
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
    // A caller bypassing the wire decoder must not turn a malformed
    // target into the disk root. The live admission remains unused.
    let node = s.fs.volume_root("etc").unwrap();
    let before = counts(&disk);
    for bad in ["..", "/absolute", "a//b"] {
        assert_eq!(
            s.export_plan(6, node, bad, false, false, asker(&ASKER)),
            ExportAnswer::Refused {
                reason: rescue::ExportRefusal::Source,
                text: "Choose a valid folder on the export disk.".into(),
            }
        );
        assert_eq!(counts(&disk), before);
        assert!(s.export().unwrap().planned(6).is_none());
    }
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
    etc_with(etc_mode, |pool, etc| {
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
    })
}

/// Populate the synthetic source before opening it behind the no-write device.
fn etc_with(
    etc_mode: u32,
    populate: impl FnOnce(&mut Pool<Partition<SimDisk>>, sumi_kurafs::VolId),
) -> Served<RescueDisk<NoWrites>> {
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
    populate(&mut pool, etc);
    pool.commit(NOW).unwrap();
    let image = pool.into_disk().into_inner().image().to_vec();
    let (pool, view) = open_read_only(device(&image)).unwrap();
    let mut s = Served::new(pool, view, random);
    assert_eq!(s.open(&args(None, 1, "etc", NODE, None)), Ok(kind::DIR));
    s
}

fn plan_on(s: &mut Served<RescueDisk<NoWrites>>, conn: u64) -> rescue::PlanView {
    use sumi_proto::kura::rescue::ExportAccess;
    let ExportAnswer::Candidate(v) = export_ask(s, conn, &ExportAsk::Inspect).unwrap() else {
        panic!("no candidate");
    };
    let admit = ExportAsk::Admit {
        digest: v.digest,
        access: ExportAccess::Write,
    };
    assert_eq!(export_ask(s, conn, &admit), Ok(ExportAnswer::Admitted));
    let plan = ExportAsk::Plan {
        target: String::new(),
        best_effort: false,
        skip_collisions: false,
    };
    let ExportAnswer::Planned(view) = export_ask(s, conn, &plan).unwrap() else {
        panic!("no plan");
    };
    view
}

fn listed(s: &mut Served<RescueDisk<NoWrites>>, conn: u64) -> Vec<String> {
    let bytes = ask(s, conn, &msg(|b| ReadDir { cursor: 0 }.encode(b)));
    let page = ReadDirReply::decode(&bytes).unwrap();
    assert_eq!(page.next_cursor, 0);
    let mut names: Vec<_> = page.entries.iter().map(|e| e.name.to_owned()).collect();
    names.sort();
    names
}

/// S02. The old server returned Planned { files: 1, private: 0 } for each
/// nested folder. Deny the open before either browsing or planning can use
/// the connection. Planning a public parent must skip both subtrees.
#[test]
fn rescue_only_search_does_not_authorize_public_export() {
    use crate::export::tests::{bay, counts, opener};
    let disk = bay(2);
    let mut s = etc_with(0o755, |pool, v| {
        for (name, rights) in [
            ("owner", owner(90, 0o700)),
            (
                "group",
                Owner {
                    uid: ALICE,
                    gid: 90,
                    mode: 0o750,
                },
            ),
        ] {
            let private = pool
                .create(v, ROOT_OBJ, name.as_bytes(), ObjKind::Dir, rights, NOW)
                .unwrap();
            let folder = pool
                .create(
                    v,
                    private,
                    b"folder",
                    ObjKind::Dir,
                    owner(ALICE, 0o755),
                    NOW,
                )
                .unwrap();
            pool.create(v, folder, b"note", ObjKind::File, owner(ALICE, 0o644), NOW)
                .unwrap();
        }
    })
    .with_export(opener(&disk));
    let console = stamp(90);
    s.open(&args(Some(1), 5, "", 0, Some(&console))).unwrap();
    for path in [
        "owner/folder",
        "group/folder",
        "owner/folder/note",
        "group",
        "missing",
    ] {
        for from in [1, 5] {
            assert_eq!(
                s.open(&args(Some(from), 6, path, 0, Some(&console))),
                Err(NOT_FOUND),
                "{path}"
            );
            assert!(s.conns.get(6).is_none());
        }
    }
    assert!(listed(&mut s, 5).is_empty());
    let plan = plan_on(&mut s, 5);
    assert_eq!((plan.files, plan.private), (0, 2));
    for name in ["owner/", "group", "note"] {
        assert!(!plan.text.contains(name), "{}", plan.text);
    }
    assert!(s.export().unwrap().planned(5).unwrap().job.files.is_empty());
    assert_eq!(counts(&disk).0, 0);
    assert_eq!(s.into_pool().into_disk().into_inner().denied(), 0);
}

/// Public rights never override F1 in either direction. The opener owns
/// one file with no owner read bit and belongs to a group with no search
/// bit on another subtree. A different opener may read both.
#[test]
fn browsing_and_selection_intersect_public_and_held_rights() {
    use crate::export::tests::{bay, opener};
    let disk = bay(2);
    let mut s = etc_with(0o755, |pool, v| {
        let grouped = Owner {
            uid: ALICE,
            gid: 80,
            mode: 0o705,
        };
        let dir = pool
            .create(v, ROOT_OBJ, b"shared", ObjKind::Dir, grouped, NOW)
            .unwrap();
        pool.create(v, dir, b"inside", ObjKind::File, owner(ALICE, 0o644), NOW)
            .unwrap();
        for (name, mode) in [("hidden", 0o6600), ("other", 0o004), ("visible", 0o6755)] {
            pool.create(
                v,
                ROOT_OBJ,
                name.as_bytes(),
                ObjKind::File,
                owner(90, mode),
                NOW,
            )
            .unwrap();
        }
        let sticky = pool
            .create(v, ROOT_OBJ, b"sticky", ObjKind::Dir, owner(90, 0o1777), NOW)
            .unwrap();
        pool.create(v, sticky, b"ok", ObjKind::File, owner(ALICE, 0o644), NOW)
            .unwrap();
    })
    .with_export(opener(&disk));
    let mut console = stamp(90);
    console.groups[0] = 80;
    console.ngroups = 1;
    s.open(&args(Some(1), 5, "", 0, Some(&console))).unwrap();
    assert_eq!(listed(&mut s, 5), ["sticky", "visible"]);
    for path in ["shared/inside", "other", "hidden"] {
        // A forwarded stamp cannot replace the held directory's opener.
        assert_eq!(
            s.open(&args(Some(5), 6, path, 0, Some(&stamp(0)))),
            Err(NOT_FOUND)
        );
    }
    let plan = plan_on(&mut s, 5);
    assert_eq!((plan.files, plan.private), (2, 3));
    for name in ["shared", "hidden", "inside", "  other"] {
        assert!(!plan.text.contains(name), "{}", plan.text);
    }
    let job = &s.export().unwrap().planned(5).unwrap().job;
    assert!(
        job.files
            .iter()
            .any(|f| f.mode == 0o6755 && f.path == [b"visible".to_vec()])
    );
    assert!(
        job.files
            .iter()
            .any(|f| f.path == [b"sticky".to_vec(), b"ok".to_vec()])
    );
    s.closed(5);
    s.open(&args(Some(1), 5, "", 0, Some(&stamp(0)))).unwrap();
    assert_eq!(listed(&mut s, 5), ["other", "shared", "sticky", "visible"]);
    assert_eq!(
        s.open(&args(Some(5), 6, "shared/inside", 0, None)),
        Ok(kind::FILE)
    );
    assert_eq!(s.open(&args(Some(5), 7, "hidden", 0, None)), Err(NOT_FOUND));
    let plan = plan_on(&mut s, 5);
    assert_eq!((plan.files, plan.private), (4, 1));
}

/// An ancestor need only be searchable. Even a rescue-owned search-only
/// directory cannot be listed, but its known public child may be selected.
#[test]
fn known_paths_cross_search_only_ancestors() {
    use crate::export::tests::{bay, opener};
    let disk = bay(2);
    let mut s = etc_with(0o755, |pool, v| {
        let parent = pool
            .create(v, ROOT_OBJ, b"by-name", ObjKind::Dir, owner(90, 0o711), NOW)
            .unwrap();
        let folder = pool
            .create(v, parent, b"folder", ObjKind::Dir, owner(ALICE, 0o755), NOW)
            .unwrap();
        pool.create(v, folder, b"ok", ObjKind::File, owner(ALICE, 0o644), NOW)
            .unwrap();
    })
    .with_export(opener(&disk));
    s.open(&args(Some(1), 5, "by-name", 0, Some(&stamp(90))))
        .unwrap();
    let reply = ask(&mut s, 5, &msg(|b| ReadDir { cursor: 0 }.encode(b)));
    assert_eq!(status_of(&reply), denied());
    s.open(&args(Some(5), 6, "folder", 0, None)).unwrap();
    s.closed(5);
    assert_eq!(listed(&mut s, 6), ["ok"]);
    assert_eq!(plan_on(&mut s, 6).files, 1);
    assert_eq!(
        s.open(&args(Some(1), 7, "by-name/folder/ok", 0, Some(&stamp(90)))),
        Ok(kind::FILE)
    );
}

#[test]
fn service_volumes_private_homes_and_the_bin_alias_do_not_bypass_the_walk() {
    let mut s = etc_with(0o755, |pool, _| {
        for (id, name, kind, mode) in [
            (7, "service/accountd", VolumeKind::Service, 0o755),
            (8, "home/service", VolumeKind::Service, 0o755),
            (9, "var", VolumeKind::Service, 0o755),
            (10, "home/private", VolumeKind::File, 0o700),
            (11, "home/open", VolumeKind::File, 0o755),
            (12, "sys", VolumeKind::Sealed, 0o700),
        ] {
            let vol = pool
                .create_volume(name, [id; 16], kind, owner(90, mode), NOW)
                .unwrap();
            pool.create(vol, ROOT_OBJ, b"bin", ObjKind::Dir, owner(90, 0o755), NOW)
                .unwrap();
        }
    });
    for (id, name) in [(2, "home"), (3, "bin"), (4, "var"), (5, "sys")] {
        s.open(&args(None, id, name, NODE, None)).unwrap();
    }
    let console = stamp(90);
    s.open(&args(Some(2), 6, "", 0, Some(&console))).unwrap();
    assert_eq!(listed(&mut s, 6), ["open"]);
    // The only visible home is behind us. A supplied cursor must never
    // become an index into the unfiltered home volume list.
    let reply = ask(&mut s, 6, &msg(|b| ReadDir { cursor: 1 }.encode(b)));
    let page = ReadDirReply::decode(&reply).unwrap();
    assert!(page.entries.is_empty() && page.next_cursor == 0);
    for (from, path) in [
        (2, "service/bin"),
        (6, "private/bin"),
        (3, ""),
        (4, "bin"),
        (5, "bin"),
    ] {
        assert_eq!(
            s.open(&args(Some(from), 7, path, 0, Some(&console))),
            Err(NOT_FOUND)
        );
    }
    assert_eq!(
        s.open(&args(Some(6), 7, "open/bin", 0, None)),
        Ok(kind::DIR)
    );
}

// Name order follows the engine's cookies. Pick public entries in that
// order, so the first entry beyond the raw page is definitely private.
const PUBLIC_PAGE: usize = dir::READ_DIR_MAX / (dir::ENTRY_OVERHEAD + 240);

fn mixed_listing(later: bool) -> (Served<RescueDisk<NoWrites>>, Vec<String>) {
    let mut expected = Vec::new();
    let mut s = etc_with(0o755, |pool, v| {
        let count = PUBLIC_PAGE + 8;
        for i in 0..count {
            let name = format!("{i:0240}");
            pool.create(
                v,
                ROOT_OBJ,
                name.as_bytes(),
                ObjKind::File,
                owner(90, 0o600),
                NOW,
            )
            .unwrap();
        }
        let raw = pool.read_dir(v, ROOT_OBJ, 0, count).unwrap();
        for (i, entry) in raw.entries.into_iter().enumerate() {
            if i == 0
                || later && (i < PUBLIC_PAGE - 1 || i == PUBLIC_PAGE + 2 || i == PUBLIC_PAGE + 5)
            {
                pool.set_mode(v, entry.obj, 0o644, NOW).unwrap();
                expected.push(String::from_utf8(entry.name).unwrap());
            }
        }
    });
    s.open(&args(Some(1), 5, "", 0, Some(&stamp(90)))).unwrap();
    (s, expected)
}

/// A continuation would reveal both a private tail and its first cookie.
#[test]
fn public_listing_has_no_continuation_for_a_private_tail() {
    let (mut s, expected) = mixed_listing(false);
    assert_eq!(expected.len(), 1);
    assert_eq!(listed(&mut s, 5), expected);
}

/// The first public page crosses the raw page boundary. Only another
/// visible file justifies a continuation, expressed in public entries.
#[test]
fn public_listing_paginates_only_visible_entries() {
    let (mut s, expected) = mixed_listing(true);
    assert_eq!(expected.len(), PUBLIC_PAGE + 1);
    let read = |s: &mut Served<_>, cursor| {
        let bytes = ask(s, 5, &msg(|b| ReadDir { cursor }.encode(b)));
        let page = ReadDirReply::decode(&bytes).unwrap();
        let names: Vec<_> = page.entries.iter().map(|e| e.name.to_owned()).collect();
        (names, page.next_cursor)
    };
    let (mut names, next) = read(&mut s, 0);
    assert_eq!(next, PUBLIC_PAGE as u64);
    assert_eq!(names.len(), PUBLIC_PAGE);
    let (rest, end) = read(&mut s, next);
    assert_eq!(end, 0);
    names.extend(rest);
    assert_eq!(names, expected);
    assert_eq!(read(&mut s, u64::MAX), (Vec::new(), 0));
    assert_eq!(read(&mut s, 1), (expected[1..].to_vec(), 0));
}

/// A filtered page may be empty even while the engine has another page.
/// Consume it here so clients never see an empty page with a continuation.
#[test]
fn public_listing_skips_pages_of_private_names() {
    let mut s = etc_with(0o755, |pool, v| {
        for i in 0..40 {
            let name = format!("{i:0240}");
            pool.create(
                v,
                ROOT_OBJ,
                name.as_bytes(),
                ObjKind::File,
                owner(90, 0o600),
                NOW,
            )
            .unwrap();
        }
    });
    let root = s.fs.volume_root("etc").unwrap();
    let who = Who::new(90, 90, &[]);
    let (_, next) = s.fs.read_dir(root, &who, 0, dir::READ_DIR_MAX).unwrap();
    assert_ne!(next, 0, "fixture must span pages");
    s.open(&args(Some(1), 5, "", 0, Some(&stamp(90)))).unwrap();
    assert!(listed(&mut s, 5).is_empty());
    assert_eq!(
        s.open(&args(Some(5), 6, ".versions", 0, None)),
        Err(NOT_FOUND)
    );
}

/// Even the FAT timezone helper cannot read a private file.
#[test]
fn a_private_zone_falls_back_to_utc() {
    let mut s = etc_with(0o755, |pool, v| {
        let conf = pool
            .create(
                v,
                ROOT_OBJ,
                b"console.conf",
                ObjKind::File,
                owner(90, 0o600),
                NOW,
            )
            .unwrap();
        pool.write(
            v,
            conf,
            0,
            b"timezone = AEST-10AEDT,M10.1.0,M4.1.0/3\n",
            NOW,
        )
        .unwrap();
    });
    assert_eq!(
        pool_zone(&mut s.fs, &Who::new(90, 90, &[])),
        sumi_tz::Rule::UTC
    );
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
    assert_eq!(
        text,
        "Not everyone may read this folder. Choose a public folder for this preview."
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
