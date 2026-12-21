//! 6J-1: a host refresh never replays maintenance. The fixture is a purge the engine itself
//! started and a failing disk interrupted between steps, so its guard is genuine and
//! `purge::resume` would finish it. Public engine API only.
use super::attach_tests::snapshot;
use super::tests::sys_list;
use super::*;
use sumi_kurafs::purge::{Authorized, resume};

/// A disk that stops writing after `left` writes, as a crash would.
struct Failing<D: Disk> {
    inner: D,
    left: std::rc::Rc<std::cell::Cell<u32>>,
}

impl<D: Disk> Disk for Failing<D> {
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

/// Formats a pool in `path` (40 MiB) with the file `v/a` and runs one purge of it in the same
/// session, the disk failing after `budget` writes once the purge is reviewed.
fn purge_cut(path: &Path, budget: u32) -> Result<u64, sumi_kurafs::Error> {
    let file = File::create(path).unwrap();
    file.set_len(40 << 20).unwrap();
    drop(file);
    let mut disk = FileDisk::open(path, true).unwrap();
    let (start, len) = gpt::write_one(&mut disk, &KURA_POOL_TYPE, [1; 16], [2; 16]).unwrap();
    let left = std::rc::Rc::new(std::cell::Cell::new(u32::MAX));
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
        pool_uuid: [3; 16],
        device_uuid: [4; 16],
        install_uuid: [0x49; 16],
        now_ns: 1,
    };
    let mut pool = Pool::format(part, &opts).unwrap();
    let owner = Owner {
        uid: 501,
        gid: 501,
        mode: 0o700,
    };
    let vol = pool
        .create_volume("v", [33; 16], VolumeKind::File, owner, 1_000_000_000)
        .unwrap();
    let file = pool
        .create(vol, ROOT_OBJ, b"a", ObjKind::File, owner, 1_000_000_000)
        .unwrap();
    pool.write(vol, file, 0, &[7; 4096], 1_000_000_000).unwrap();
    let prior = pool.commit(1_000_000_000).unwrap();
    let mut op = [37; 16];
    op[..8].copy_from_slice(&prior.to_le_bytes());
    let review = pool.review_purge("v", "a")?;
    left.set(budget);
    pool.purge_authorized(Authorized {
        volume: "v",
        path: "a",
        review: &review,
        actor: 501,
        op,
        now: 2_000_000_000,
        request_hash: [39; 32],
    })
}

/// Whether the guard on the image is one `resume` would act on (tried on a copy).
fn resumable(path: &Path, scratch: &Path) -> bool {
    fs::copy(path, scratch).unwrap();
    let mut disk = FileDisk::open(scratch, true).unwrap();
    let (start, len) = gpt::find(&mut disk, &KURA_POOL_TYPE).unwrap().unwrap();
    let mut part = Partition::new(disk, start, len).unwrap();
    matches!(resume(&mut part), Ok(true))
}

/// A pool with the file `v/a`, and the first image in which a purge of it, cut after some
/// number of writes, leaves a guard that `resume` would act on.
fn interrupted_purge(root: &Path) -> PathBuf {
    let cut = root.join("cut.img");
    let scratch = root.join("scratch.img");
    for budget in 0..400 {
        assert!(
            purge_cut(&cut, budget).is_err(),
            "the purge finished with {budget} writes: no cut found"
        );
        if resumable(&cut, &scratch) {
            fs::remove_file(&scratch).unwrap();
            return cut;
        }
    }
    panic!("no cut left a resumable guard");
}

#[test]
fn a_resumable_purge_is_never_replayed_by_a_host_refresh() {
    let root = std::env::temp_dir().join(format!("xtask-purge-cut-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let cut = interrupted_purge(&root);
    let path = root.join("run-disk.img");
    fs::rename(&cut, &path).unwrap();
    let before = fs::read(&path).unwrap();
    let listing = snapshot(&root);
    let files = sys_list();
    for guest in [crate::guest::Guest::X86, crate::guest::Guest::Arm] {
        let (_lock, selected) = RunMode::Recovery
            .attach(guest, &path, Some(&files))
            .unwrap();
        assert_eq!(selected, Some(path.as_path()));
        assert!(fs::read(&path).unwrap() == before);
    }
    let done = refresh_sys(&path, &files, 5);
    assert!(matches!(done, Refresh::Unsafe(_)), "{done:?}");
    let (_lock, selected) = lock_run_disk(&path).unwrap();
    refresh_run_disk(crate::guest::Guest::X86, &path, selected, Some(&files));
    assert!(fs::read(&path).unwrap() == before);
    assert_eq!(snapshot(&root), listing);
    // Still the same interrupted purge, which only the guest's maintenance owner may finish.
    assert!(resumable(&path, &root.join("again.img")));
    fs::remove_dir_all(&root).unwrap();
}
