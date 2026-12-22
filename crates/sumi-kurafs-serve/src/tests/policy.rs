//! The commit policy `kurafsd` runs: a commit 5 s after the first change, after a batch of
//! changing calls, on `SYNC` only when something changed; and `NO_SPACE` (items 55 and 58):
//! commit once and retry, a full pool that recovers, a retry others' reservations refuse.

use std::cell::Cell;
use std::format;
use std::rc::Rc;
use std::vec;

use sumi_kurafs::sim::SimDisk;
use sumi_kurafs::{
    Damage, DamageKind, Disk, DiskError, Error, FormatOptions, Owner, Pool, VolumeKind,
};
use sumi_proto::dir::{CREATE, WRITE};
use sumi_proto::{EXISTS, IO, NO_SPACE, Status};
use sumi_ramfs::{CREATE_MODE, Who};

use super::*;
use crate::policy::commit_status;
use crate::{BATCH_OPS, COMMIT_INTERVAL_NS, DIRTY_COMMIT_BLOCKS, Mono, Node};

const MIB: usize = 1 << 20;
/// The monotonic clock in these tests: far from [`NOW`], the wall clock, so that a time taken
/// from the wrong one shows.
const MONO: Mono = Mono(100_000_000_000);

/// A changing call as `kurafsd` makes one: `who` sets the time of `node` to `when`.
fn touch<D: Disk>(fs: &mut Fs<D>, node: Node, who: &Who, when: u64) -> Result<(), Status> {
    fs.set_mtime(node, who, Some(when), false, NOW)
}

/// Changing calls of `who` on `node`, without a commit, until the pool refuses one: what the
/// calls since the last commit reserve then holds the pool's room (item 55).
fn exhaust<D: Disk>(fs: &mut Fs<D>, node: Node, who: &Who) -> u32 {
    for n in 0..10_000 {
        match touch(fs, node, who, NOW + u64::from(n)) {
            Ok(()) => {}
            Err(s) => {
                assert_eq!(s, NO_SPACE);
                return n;
            }
        }
    }
    panic!("the reservation never ran out");
}

#[test]
fn idle_recovery_drains_detached_file_and_stops_its_timer() {
    // The short private range now fits one commit. A longer range still
    // needs at least seven timer turns at the 192-entry ceiling.
    assert_eq!(idle_recovery(50), 1);
    assert!(idle_recovery(1200) >= 7);
}

fn idle_recovery(entries: u64) -> usize {
    let (mut fs, tmp) = small_world();
    let file = put(&mut fs, tmp, "gone", &test(), b"").unwrap();
    for i in 0..entries {
        fs.write(file, i * 8192, &[1; 4096], NOW).unwrap();
        if i % 10 == 9 {
            fs.commit(NOW).unwrap();
        }
    }
    fs.with_room(NOW, |fs| fs.unlink(tmp, "gone", &test(), NOW))
        .unwrap();
    fs.tick(MONO);
    fs.commit(NOW).unwrap();
    assert_eq!(fs.read(file, 0, 1), Err(sumi_proto::NOT_FOUND));
    assert_eq!(fs.next_commit_at(), Some(MONO + COMMIT_INTERVAL_NS));
    let pool = Pool::open(fs.into_pool().into_disk(), Mode::ReadWrite).unwrap();
    let mut fs = Fs::new(pool, POOL_UUID, super::test_uuid);
    let mut steps = 0;
    while let Some(at) = fs.next_commit_at() {
        assert_eq!(fs.changed_calls(), 0);
        assert!(fs.commit_due(at));
        fs.tick(at);
        fs.commit(NOW + at.0).unwrap();
        steps += 1;
        assert!(steps <= 50);
    }
    assert!(!fs.pool().has_background_work());
    assert!(fs.into_pool().check().unwrap().is_clean());
    steps
}

#[test]
fn commit_after_five_seconds() {
    let World { mut fs, tmp, .. } = world();
    let file = put(&mut fs, tmp, "f", &test(), b"").unwrap();
    fs.commit(NOW).unwrap();
    assert_eq!((fs.changed_calls(), fs.next_commit_at()), (0, None));
    assert!(!fs.commit_due(MONO + 3600 * COMMIT_INTERVAL_NS));
    let t = MONO + 7;
    fs.tick(t);
    fs.with_room(NOW, |fs| fs.write(file, 0, b"x", NOW))
        .unwrap();
    assert_eq!(fs.changed_calls(), 1);
    assert!(!fs.commit_due(t + 4_900_000_000));
    assert!(fs.commit_due(t + 5_000_000_000));
    assert_eq!(COMMIT_INTERVAL_NS, 5_000_000_000);
    assert_eq!(fs.next_commit_at(), Some(t + COMMIT_INTERVAL_NS));
    // A later change does not move the timer: the oldest change counts.
    fs.tick(t + 1_000_000_000);
    let later = NOW + 1_000_000_000;
    fs.with_room(later, |fs| fs.write(file, 1, b"y", later))
        .unwrap();
    assert_eq!(fs.next_commit_at(), Some(t + COMMIT_INTERVAL_NS));
    let before = fs.pool().last_commit();
    assert_eq!(fs.commit(NOW + COMMIT_INTERVAL_NS), Ok(before + 1));
    assert_eq!((fs.changed_calls(), fs.next_commit_at()), (0, None));
    assert!(!fs.commit_due(t + 3600 * COMMIT_INTERVAL_NS));
    // A refused call is no change.
    let refused = fs.with_room(NOW, |_| Err::<(), _>(EXISTS));
    assert_eq!(refused, Err(EXISTS));
    assert_eq!((fs.changed_calls(), fs.next_commit_at()), (0, None));
}

#[test]
fn commit_after_a_batch() {
    let World { mut fs, tmp, .. } = world();
    let file = put(&mut fs, tmp, "f", &test(), b"").unwrap();
    fs.commit(NOW).unwrap();
    assert_eq!(BATCH_OPS, 64);
    fs.tick(MONO);
    for n in 0..BATCH_OPS {
        assert!(!fs.commit_due(MONO), "after {n}");
        let when = NOW + u64::from(n);
        fs.with_room(NOW, |fs| touch(fs, file, &test(), when))
            .unwrap();
    }
    assert_eq!(fs.changed_calls(), BATCH_OPS);
    assert!(fs.commit_due(MONO));
    fs.commit(NOW).unwrap();
    assert!(!fs.commit_due(MONO));
}

#[test]
fn commit_after_dirty_blocks() {
    // One write that leaves more dirty pages than the bound: a commit is due at once.
    let World { mut fs, tmp, .. } = world();
    assert_eq!(DIRTY_COMMIT_BLOCKS, 2048);
    let data = vec![5u8; 9 * MIB];
    let file = put(&mut fs, tmp, "f", &test(), b"").unwrap();
    fs.commit(NOW).unwrap();
    fs.tick(MONO);
    fs.with_room(NOW, |fs| fs.write(file, 0, &data, NOW))
        .unwrap();
    assert!(fs.pool().dirty_blocks() >= DIRTY_COMMIT_BLOCKS);
    assert_eq!(fs.changed_calls(), 1);
    assert!(fs.commit_due(MONO));
}

#[test]
fn sync_commits_only_changes() {
    let World { mut fs, tmp, .. } = world();
    let before = fs.pool().last_commit();
    fs.sync(NOW).unwrap();
    assert_eq!(fs.pool().last_commit(), before);
    let file = fs
        .with_room(NOW, |fs| put(fs, tmp, "f", &test(), b"data"))
        .unwrap();
    fs.sync(NOW).unwrap();
    assert_eq!(fs.pool().last_commit(), before + 1);
    assert_eq!((fs.changed_calls(), fs.next_commit_at()), (0, None));
    fs.sync(NOW).unwrap();
    assert_eq!(fs.pool().last_commit(), before + 1);
    // A change made past `with_room` (on the pool, or by a call kurafsd did not count) is
    // still a change to sync.
    fs.write(file, 0, b"more", NOW).unwrap();
    assert_eq!(fs.changed_calls(), 0);
    fs.sync(NOW).unwrap();
    assert_eq!(fs.pool().last_commit(), before + 2);
}

/// A pool of 32 MiB, the smallest, with the scratch volume `tmp-test` (root's, 1777).
fn small_world() -> (Fs<SimDisk>, Node) {
    scratch_world(false)
}

fn scratch_world(duplicate: bool) -> (Fs<SimDisk>, Node) {
    let opts = FormatOptions {
        pool_uuid: POOL_UUID,
        device_uuid: [7; 16],
        install_uuid: [0x49; 16],
        now_ns: NOW,
    };
    let mut pool = Pool::format(SimDisk::new(32 << 20), &opts).unwrap();
    let scratch = Owner {
        uid: 0,
        gid: 0,
        mode: 0o1777,
    };
    let v = pool
        .create_volume("tmp-test", [1; 16], VolumeKind::File, scratch, NOW)
        .unwrap();
    pool.commit(NOW).unwrap();
    if duplicate {
        pool.set_copy_policy(v, pool.copy_policy(v).unwrap(), 2, false, NOW)
            .unwrap();
    }
    let mut fs = Fs::new(pool, POOL_UUID, super::test_uuid);
    let tmp = fs.volume_root("tmp-test").unwrap();
    (fs, tmp)
}

/// Writes `data` to the new file `name` in `tmp` as `kurafsd` would: through `with_room`.
fn put_mib(
    fs: &mut Fs<SimDisk>,
    tmp: Node,
    name: &str,
    data: &[u8],
    now: u64,
) -> Result<usize, Status> {
    fs.with_room(now, |fs| {
        let o = fs.open(tmp, name, WRITE | CREATE, CREATE_MODE, &test(), now)?;
        fs.write(o.node, 0, data, now)
    })
}

/// Review Focus 4: a write past the room answers `NO_SPACE` after one commit and retry; the
/// pool is not failed, and removing files gives the room back once the keep lets their blocks
/// go.
#[test]
fn a_full_pool_answers_no_space_and_recovers() {
    full_pool(true);
}

#[test]
fn a_full_pool_answers_no_space_and_recovers_after_normal_retention() {
    full_pool(false);
}

fn full_pool(duplicate: bool) {
    let (mut fs, tmp) = scratch_world(duplicate);
    let data = vec![9u8; MIB];
    let mut files = 0;
    loop {
        match put_mib(&mut fs, tmp, &format!("f{files}"), &data, NOW) {
            Ok(n) => assert_eq!(n, MIB),
            Err(s) => {
                assert_eq!(s, NO_SPACE);
                break;
            }
        }
        files += 1;
        assert!(files < 32, "a 32 MiB pool never filled");
    }
    assert!(files >= 4, "only {files} files fit");
    assert!(!fs.pool().is_failed());
    // What is there still reads.
    let first = fs.lookup(tmp, "f0", &test()).unwrap();
    assert_eq!(read_all(&mut fs, first), data);
    for name in ["f0", "f1"] {
        fs.with_room(NOW, |fs| fs.unlink(tmp, name, &test(), NOW))
            .unwrap();
    }
    fs.commit(NOW).unwrap();
    let cut = fs.pool().last_commit();
    // With DUP, the short kind has pending blocks. R18 shortens the keep to
    // four roots, releasing the unlinks at commit cut + 3. SINGLE faces
    // cross-kind pressure here. Ordinary pools keep their history (A10).
    let mut tries = 0;
    let r = loop {
        tries += 1;
        let r = put_mib(&mut fs, tmp, "again", &data, NOW);
        assert_eq!(fs.pool().last_commit(), cut + tries);
        let roots = fs.pool().kept_roots();
        assert_eq!(
            roots.iter().any(|h| h.commit == cut - 1),
            !duplicate || tries < 3,
            "pre-unlink root after retry {tries}: {roots:?}"
        );
        assert!(!fs.pool().is_failed());
        if r != Err(NO_SPACE) || tries == 3 {
            break r;
        }
    };
    let mut now = NOW;
    if duplicate {
        assert_eq!((r, tries), (Ok(MIB), 3));
        assert_eq!(fs.pool().kept_roots().len(), 4);
    } else {
        assert_eq!((r, tries), (Err(NO_SPACE), 3));
        assert!(fs.pool().kept_roots().len() > 4);
        // Age out the 64 recent roots and the ten 30-second timed roots.
        for _ in 0..64 {
            now += 30_000_000_000;
            fs.commit(now).unwrap();
        }
        assert!(fs.pool().kept_roots().iter().all(|h| h.commit >= cut));
        assert_eq!(put_mib(&mut fs, tmp, "again", &data, now), Ok(MIB));
    }
    fs.commit(now).unwrap();
    assert!(!fs.pool().is_failed());
    let again = fs.lookup(tmp, "again", &test()).unwrap();
    assert_eq!(read_all(&mut fs, again), data);
}

/// Item 55: the reservation exhausted by calls without a commit is answered through one
/// commit inside `with_room`.
#[test]
fn no_space_commits_once_then_retries() {
    let World { mut fs, tmp, .. } = world();
    let file = put(&mut fs, tmp, "f", &test(), b"").unwrap();
    fs.commit(NOW).unwrap();
    let calls = exhaust(&mut fs, file, &test());
    assert!(calls > BATCH_OPS, "{calls} calls fit");
    assert_eq!(touch(&mut fs, file, &test(), 1), Err(NO_SPACE));
    let before = fs.pool().last_commit();
    let mut tries = 0;
    let r = fs.with_room(NOW, |fs| {
        tries += 1;
        touch(fs, file, &test(), 42)
    });
    assert_eq!((r, tries), (Ok(()), 2));
    assert_eq!(fs.pool().last_commit(), before + 1);
    assert_eq!(fs.stat(file).unwrap().mtime_ns, 42);
    assert_eq!(fs.changed_calls(), 1);
    // A call that fits is called once, and commits nothing.
    let mut tries = 0;
    let r = fs.with_room(NOW, |fs| {
        tries += 1;
        touch(fs, file, &test(), 43)
    });
    assert_eq!((r, tries), (Ok(()), 1));
    assert_eq!(fs.pool().last_commit(), before + 1);
}

/// Item 58: between `with_room`'s commit and its retry, another uid's pending changes take the
/// room (as concurrent callers' reservations would); the retry answers `NO_SPACE`, nothing of
/// the refused call changes, there is no second commit and the pool is not failed.
#[test]
fn a_retry_may_be_refused_while_others_hold_the_room() {
    let World { mut fs, home, .. } = world();
    let mine = put(&mut fs, home, "test/f", &test(), b"").unwrap();
    let theirs = put(&mut fs, home, "guest/g", &guest(), b"").unwrap();
    fs.commit(NOW).unwrap();
    let st = fs.stat(mine).unwrap();
    let theirs_at = fs.stat(theirs).unwrap().mtime_ns;
    exhaust(&mut fs, mine, &test());
    let before = fs.pool().last_commit();
    let mut tries = 0;
    let r = fs.with_room(NOW, |fs| {
        tries += 1;
        if tries == 2 {
            exhaust(fs, theirs, &guest());
        }
        touch(fs, mine, &test(), 42)
    });
    assert_eq!((r, tries), (Err(NO_SPACE), 2));
    assert_eq!(fs.pool().last_commit(), before + 1, "one commit");
    assert!(!fs.pool().is_failed());
    // `exhaust` gave the first call an mtime past NOW; the commit kept it, the retry is gone.
    let after = fs.stat(mine).unwrap();
    assert_ne!(after.mtime_ns, 42);
    assert_eq!((after.size, after.mode), (st.size, st.mode));
    assert_eq!(fs.changed_calls(), 0, "a refused call is no change");
    // The guest's changes are pending, and go in the next commit.
    assert_ne!(fs.stat(theirs).unwrap().mtime_ns, theirs_at);
    fs.sync(NOW).unwrap();
    assert_eq!(fs.pool().last_commit(), before + 2);
    // With the room back, the call goes through.
    assert_eq!(fs.with_room(NOW, |fs| touch(fs, mine, &test(), 42)), Ok(()));
}

/// A disk whose flushes fail with `Io` while `fail` is set (the sim's own fault hooks are the
/// library's tests' alone).
struct FlushFails {
    disk: SimDisk,
    fail: Rc<Cell<bool>>,
}

impl Disk for FlushFails {
    fn size(&self) -> u64 {
        self.disk.size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        self.disk.read(off, buf)
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        self.disk.write(off, buf)
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        if self.fail.get() {
            return Err(DiskError::Io);
        }
        self.disk.flush()
    }
}

/// A 64 MiB pool on a [`FlushFails`] disk with `tmp-test` and test's file `f` in it,
/// committed; the switch that fails its flushes.
fn flaky_world() -> (Fs<FlushFails>, Node, Rc<Cell<bool>>) {
    let fail = Rc::new(Cell::new(false));
    let disk = FlushFails {
        disk: SimDisk::new(64 << 20),
        fail: fail.clone(),
    };
    let opts = FormatOptions {
        pool_uuid: POOL_UUID,
        device_uuid: [7; 16],
        install_uuid: [0x49; 16],
        now_ns: NOW,
    };
    let mut pool = Pool::format(disk, &opts).unwrap();
    let scratch = Owner {
        uid: 0,
        gid: 0,
        mode: 0o1777,
    };
    pool.create_volume("tmp-test", [1; 16], VolumeKind::File, scratch, NOW)
        .unwrap();
    let mut fs = Fs::new(pool, POOL_UUID, super::test_uuid);
    let tmp = fs.volume_root("tmp-test").unwrap();
    let o = fs
        .open(tmp, "f", WRITE | CREATE, CREATE_MODE, &test(), NOW)
        .unwrap();
    fs.commit(NOW).unwrap();
    (fs, o.node, fail)
}

/// A commit that fails fails the pool (library rule): `with_room` answers `IO`, never
/// `NO_SPACE` (which says the pool is not failed), and does not call again.
#[test]
fn a_failed_commit_in_with_room_answers_io() {
    let (mut fs, file, fail) = flaky_world();
    exhaust(&mut fs, file, &test());
    fail.set(true);
    let mut tries = 0;
    let r = fs.with_room(NOW, |fs| {
        tries += 1;
        touch(fs, file, &test(), 42)
    });
    assert_eq!((r, tries), (Err(IO), 1));
    assert!(fs.pool().is_failed());
    assert_eq!(fs.changed_calls(), 0);
}

/// `SYNC` answers `IO` when its commit fails, and the pool is failed.
#[test]
fn a_failed_sync_answers_io() {
    let (mut fs, file, fail) = flaky_world();
    fs.with_room(NOW, |fs| fs.write(file, 0, b"data", NOW))
        .unwrap();
    fail.set(true);
    assert_eq!(fs.sync(NOW), Err(IO));
    assert!(fs.pool().is_failed());
    // Every later call answers IO too.
    assert_eq!(fs.sync(NOW), Err(IO));
    assert_eq!(
        fs.with_room(NOW, |fs| fs.write(file, 0, b"x", NOW)),
        Err(IO)
    );
}

/// Every error a commit fails with is `IO`: the pool failed with it, `NoSpace` after the
/// shortened keep included (the library's "a failed pool"), so no client is told `NO_SPACE`
/// for a pool that is gone.
#[test]
fn every_commit_error_is_io() {
    let damage = Damage {
        addr: 4096,
        what: DamageKind::Checksum,
        vol: None,
        obj: None,
    };
    for e in [
        Error::NoSpace,
        Error::TooBig,
        Error::Disk(DiskError::Io),
        Error::Disk(DiskError::Gone),
        Error::Damaged(damage),
        Error::Failed,
        Error::ReadOnly,
        Error::Invalid,
    ] {
        assert_eq!(commit_status(e), IO, "{e:?}");
    }
}

/// `kurafsd`'s test argument `commit_interval_s N` (shutdown Task 7): the interval replaces
/// [`COMMIT_INTERVAL_NS`] in [`Fs::commit_due`] and [`Fs::next_commit_at`]; the batch and the
/// dirty bounds stay.
#[test]
fn commit_interval_set() {
    let World { mut fs, tmp, .. } = world();
    let file = put(&mut fs, tmp, "f", &test(), b"").unwrap();
    fs.commit(NOW).unwrap();
    let hour = 3600 * 1_000_000_000;
    fs.set_commit_interval(hour);
    let t = MONO + 7;
    fs.tick(t);
    fs.with_room(NOW, |fs| fs.write(file, 0, b"x", NOW))
        .unwrap();
    assert!(!fs.commit_due(t + COMMIT_INTERVAL_NS));
    assert!(!fs.commit_due(t + (hour - 1)));
    assert!(fs.commit_due(t + hour));
    assert_eq!(fs.next_commit_at(), Some(t + hour));
    fs.commit(NOW).unwrap();
    for n in 0..BATCH_OPS {
        let when = NOW + u64::from(n);
        fs.with_room(NOW, |fs| touch(fs, file, &test(), when))
            .unwrap();
    }
    assert!(fs.commit_due(t));
}

/// Review focus 4 (shutdown Task 7): a write answered before the `STOP` is in the last
/// commit. [`Fs::close`] commits it (with the flush every commit ends with), so the disk's
/// durable bytes alone, as a power off right after leaves them, hold it.
#[test]
fn stop_after_answered_write_is_committed() {
    let World { mut fs, tmp, .. } = world();
    let file = fs
        .with_room(NOW, |fs| put(fs, tmp, "kept", &test(), b"kept\n"))
        .unwrap();
    fs.with_room(NOW, |fs| fs.write(file, 5, b"too\n", NOW))
        .unwrap();
    let before = fs.pool().last_commit();
    assert_eq!(fs.close(NOW + 1), Ok(before + 1));
    assert_eq!(fs.pool().last_commit(), before + 1);
    let durable = SimDisk::from_image(fs.into_pool().into_disk().image().to_vec());
    let pool = Pool::open(durable, Mode::ReadWrite).unwrap();
    assert_eq!(pool.last_commit(), before + 1);
    let mut fs = Fs::new(pool, POOL_UUID, super::test_uuid);
    let tmp = fs.volume_root("tmp-test").unwrap();
    let o = fs.open(tmp, "kept", 0, CREATE_MODE, &test(), NOW).unwrap();
    assert_eq!(read_all(&mut fs, o.node), b"kept\ntoo\n");
}

/// [`Fs::close`] with nothing changed since the last commit writes nothing: the pool's
/// commit stays, and nothing reaches the disk (its flushes fail, and the pool does not). A
/// change made past `with_room` still counts.
#[test]
fn close_with_nothing_changed_writes_nothing() {
    let (mut fs, file, fail) = flaky_world();
    let before = fs.pool().last_commit();
    fail.set(true);
    assert_eq!(fs.close(NOW), Ok(before));
    assert_eq!(fs.pool().last_commit(), before);
    assert!(!fs.pool().is_failed());
    fail.set(false);
    fs.write(file, 0, b"more", NOW).unwrap();
    assert_eq!(fs.changed_calls(), 0);
    assert_eq!(fs.close(NOW), Ok(before + 1));
}

/// [`Fs::close`] of a pool that failed, or whose last commit fails, is `IO`: what was
/// written may be lost, even with nothing changed since.
#[test]
fn close_of_a_failed_pool_is_io() {
    let (mut fs, file, fail) = flaky_world();
    fs.with_room(NOW, |fs| fs.write(file, 0, b"data", NOW))
        .unwrap();
    fail.set(true);
    assert_eq!(fs.close(NOW), Err(IO));
    assert!(fs.pool().is_failed());
    assert_eq!(fs.close(NOW), Err(IO));
}

const SECOND: u64 = 1_000_000_000;

/// The two clocks `kurafsd` reads: the monotonic one the interval is counted on, and the wall
/// clock, which can be set to anything at any moment (phase 12) and only dates what is stored.
struct Clocks {
    mono: Mono,
    wall: u64,
}

impl Clocks {
    /// 100 s after boot, on a system that has the date.
    fn new() -> Self {
        Clocks {
            mono: MONO,
            wall: NOW,
        }
    }

    fn run(&mut self, ns: u64) {
        self.mono = self.mono + ns;
        self.wall = self.wall.saturating_add(ns);
    }

    fn due<D: Disk>(&self, fs: &Fs<D>) -> bool {
        fs.commit_due(self.mono)
    }

    /// A client's write, as `kurafsd` serves one.
    fn write<D: Disk>(&self, fs: &mut Fs<D>, file: Node) {
        fs.tick(self.mono);
        fs.with_room(self.wall, |fs| fs.write(file, 0, b"x", self.wall))
            .unwrap();
    }

    /// `kurafsd`'s loop for `ns`, waking every quarter second: how long after the start each
    /// commit came.
    fn serve<D: Disk>(&mut self, fs: &mut Fs<D>, ns: u64) -> Vec<u64> {
        let start = self.mono;
        let mut commits = Vec::new();
        while self.mono < start + ns {
            self.run(SECOND / 4);
            if self.due(fs) {
                fs.tick(self.mono);
                fs.commit(self.wall).unwrap();
                commits.push(self.mono.0 - start.0);
            }
        }
        commits
    }
}

/// A file in a fresh world, everything committed.
fn settled_file() -> (Fs<SimDisk>, Node) {
    let World { mut fs, tmp, .. } = world();
    let file = put(&mut fs, tmp, "f", &test(), b"").unwrap();
    fs.commit(NOW).unwrap();
    (fs, file)
}

/// The date set back by an hour right after a change: the commit still comes one interval of
/// real time after the change, not an hour later (a power cut in that hour lost the write).
#[test]
fn a_clock_set_back_does_not_delay_the_commit() {
    let (mut fs, file) = settled_file();
    let mut clocks = Clocks::new();
    clocks.write(&mut fs, file);
    clocks.wall -= 3600 * SECOND;
    assert_eq!(clocks.serve(&mut fs, 3600 * SECOND), [COMMIT_INTERVAL_NS]);
    // What is stored keeps the wall time it was given.
    assert_eq!(fs.stat(file).unwrap().mtime_ns, NOW);
    // The next change is counted, and dated, on the clocks as they are now.
    clocks.write(&mut fs, file);
    let written = clocks.wall;
    assert_eq!(clocks.serve(&mut fs, 60 * SECOND), [COMMIT_INTERVAL_NS]);
    assert_eq!(fs.stat(file).unwrap().mtime_ns, written);
}

/// Steps back each shorter than the interval add up: a clock corrected by two seconds every
/// second never reaches a deadline kept in wall time.
#[test]
fn small_steps_back_do_not_add_up() {
    let (mut fs, file) = settled_file();
    let mut clocks = Clocks::new();
    clocks.write(&mut fs, file);
    let mut waited = 0;
    while !clocks.due(&fs) {
        clocks.run(SECOND);
        clocks.wall -= 2 * SECOND;
        waited += SECOND;
        assert!(waited <= COMMIT_INTERVAL_NS, "late by {waited} ns");
    }
    assert_eq!(waited, COMMIT_INTERVAL_NS);
}

/// The date set far ahead, to the end of the clock, or lost (it then counts from boot) and
/// found again, right after a change: one commit, on time, and none after it.
#[test]
fn a_clock_that_jumps_makes_one_commit() {
    let year = 365 * 24 * 3600 * SECOND;
    for (before, after) in [
        (NOW, NOW + year),
        (NOW, u64::MAX),
        (NOW, 100 * SECOND),
        (100 * SECOND, NOW),
        (0, 0),
    ] {
        let (mut fs, file) = settled_file();
        let mut clocks = Clocks::new();
        clocks.wall = before;
        clocks.write(&mut fs, file);
        clocks.wall = after;
        assert_eq!(
            clocks.serve(&mut fs, 60 * SECOND),
            [COMMIT_INTERVAL_NS],
            "{before} to {after}"
        );
        assert!(!fs.pool().is_failed());
    }
}

/// A change made before any [`Fs::tick`] counts from boot: a call `kurafsd` forgot makes a
/// commit early, never late.
#[test]
fn a_change_before_the_first_tick_counts_from_boot() {
    let (mut fs, file) = settled_file();
    fs.with_room(NOW, |fs| fs.write(file, 0, b"x", NOW))
        .unwrap();
    assert_eq!(fs.next_commit_at(), Some(Mono(COMMIT_INTERVAL_NS)));
}

/// A tree whose last commit left cleanup work for several more (a long file, deleted), and a
/// file `kept` beside it; with their directory.
fn cleanup_waiting() -> (Fs<SimDisk>, Node) {
    let (mut fs, tmp) = small_world();
    put(&mut fs, tmp, "kept", &test(), b"data").unwrap();
    let file = put(&mut fs, tmp, "gone", &test(), b"").unwrap();
    for i in 0..1200 {
        fs.write(file, i * 8192, &[1; 4096], NOW).unwrap();
        if i % 10 == 9 {
            fs.commit(NOW).unwrap();
        }
    }
    fs.unlink(tmp, "gone", &test(), NOW).unwrap();
    fs.commit(NOW).unwrap();
    assert!(fs.pool().has_background_work());
    (fs, tmp)
}

/// Cleanup work found at the mount is due at once, however long the interval (an hour in the
/// shutdown boots) and however soon after boot. What its commit leaves waits one interval.
#[test]
fn recovery_work_found_at_the_mount_is_due_at_once() {
    let disk = cleanup_waiting().0.into_pool().into_disk();
    let pool = Pool::open(disk, Mode::ReadWrite).unwrap();
    let mut fs = Fs::new(pool, POOL_UUID, super::test_uuid);
    let hour = 3600 * SECOND;
    fs.set_commit_interval(hour);
    fs.tick(MONO);
    assert!(fs.commit_due(MONO));
    fs.commit(NOW).unwrap();
    assert!(fs.pool().has_background_work());
    assert_eq!(fs.next_commit_at(), Some(MONO + hour));
}

/// A pool opened read-only refuses every commit without failing, so none is ever due there:
/// `kurafsd` would try it again at once, for ever. The cleanup waits for a writable mount.
#[test]
fn nothing_is_due_on_a_read_only_pool() {
    let (fs, tmp) = cleanup_waiting();
    let pool = Pool::open(fs.into_pool().into_disk(), Mode::ReadOnly).unwrap();
    let mut fs = Fs::new(pool, POOL_UUID, super::test_uuid);
    fs.tick(MONO);
    assert!(fs.pool().has_background_work());
    let never = |fs: &Fs<SimDisk>| {
        assert_eq!(fs.next_commit_at(), None);
        for after in [0, COMMIT_INTERVAL_NS, 3600 * SECOND] {
            assert!(!fs.commit_due(MONO + after), "after {after} ns");
        }
    };
    never(&fs);
    // An open that may make a file counts as a change, also when the file is there: a batch.
    let kept = fs.lookup(tmp, "kept", &test()).unwrap();
    for _ in 0..BATCH_OPS {
        let open = |fs: &mut Fs<SimDisk>| fs.open(tmp, "kept", CREATE, 0o600, &test(), NOW);
        assert_eq!(fs.with_room(NOW, open).unwrap().node, kept);
    }
    assert_eq!(fs.changed_calls(), BATCH_OPS);
    never(&fs);
    assert_eq!(fs.read(kept, 0, 4).unwrap(), b"data");
    assert_eq!(fs.commit(NOW), Err(IO));
    assert!(!fs.pool().is_failed());

    let pool = Pool::open(fs.into_pool().into_disk(), Mode::ReadWrite).unwrap();
    let fs = Fs::new(pool, POOL_UUID, super::test_uuid);
    assert!(fs.commit_due(MONO));
}

/// Cleanup work a history decision finds is timed on the monotonic clock too, not from the
/// calendar's date.
#[test]
fn a_history_decision_times_its_cleanup_on_the_monotonic_clock() {
    let (mut fs, _) = cleanup_waiting();
    // As when the work appeared with no change and no commit of this tree's.
    fs.first_change = None;
    fs.history_tick(&mut Default::default(), NOW, MONO).unwrap();
    assert_eq!(fs.next_commit_at(), Some(MONO + COMMIT_INTERVAL_NS));
}
