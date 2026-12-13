//! The Kura disk on the Mac (phase 10 stage 2, Task B1): `cargo xtask kura-image` makes one,
//! `cargo xtask kura-check` checks one, with the library the system reads it with.

use password_hash::rand_core::{OsRng, RngCore};
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use sumi_kurafs::gpt::{self, KURA_POOL_TYPE};
use sumi_kurafs::{
    CheckReport, Disk, DiskError, FormatOptions, Mode, Owner, Partition, Pool, SECTOR, VolumeKind,
};

/// The size of the Kura disk a boot and `kura-image` use: 64 MiB.
pub const KURA_DISK_BYTES: u64 = 64 << 20;
/// The image for people, relative to the workspace root.
pub const KURA_IMAGE: &str = "target/sumi/kura.img";

/// The system volumes of a new disk, in this order; each is owned by 0/0 with mode 0o755.
const SYSTEM_VOLUMES: [(&str, VolumeKind); 5] = [
    ("sys", VolumeKind::Sealed),
    ("usr", VolumeKind::File),
    ("applications", VolumeKind::File),
    ("etc", VolumeKind::File),
    ("var", VolumeKind::File),
];

/// A disk in a file on the Mac.
pub struct FileDisk {
    file: File,
    size: u64,
    writable: bool,
}

impl FileDisk {
    pub fn open(path: &Path, writable: bool) -> Result<FileDisk, String> {
        let file = File::options()
            .read(true)
            .write(writable)
            .open(path)
            .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
        let size = file
            .metadata()
            .map_err(|e| format!("cannot stat {}: {e}", path.display()))?
            .len();
        Ok(FileDisk {
            file,
            size,
            writable,
        })
    }

    fn check(&self, off: u64, len: usize) -> Result<(), DiskError> {
        let sector = SECTOR as u64;
        let len = len as u64;
        if !off.is_multiple_of(sector) || !len.is_multiple_of(sector) {
            return Err(DiskError::Unaligned);
        }
        match off.checked_add(len) {
            Some(end) if end <= self.size => Ok(()),
            _ => Err(DiskError::OutOfRange),
        }
    }
}

impl Disk for FileDisk {
    fn size(&self) -> u64 {
        self.size
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        self.check(off, buf.len())?;
        self.file.read_exact_at(buf, off).map_err(|_| DiskError::Io)
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        self.check(off, buf.len())?;
        if !self.writable {
            return Err(DiskError::Io);
        }
        self.file.write_all_at(buf, off).map_err(|_| DiskError::Io)
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        self.file.sync_data().map_err(|_| DiskError::Io)
    }
}

/// A pool on a file's Kura partition.
pub type KuraPool = Pool<Partition<FileDisk>>;

/// Opens the pool of the Kura partition the file's GPT names.
pub fn open_pool(path: &Path, mode: Mode) -> Result<KuraPool, String> {
    let mut disk = FileDisk::open(path, mode == Mode::ReadWrite)?;
    let (start, len) = match gpt::find(&mut disk, &KURA_POOL_TYPE) {
        Ok(Some(found)) => found,
        Ok(None) => return Err(format!("{}: no Kura partition", path.display())),
        Err(e) => return Err(format!("{}: partition table: {e:?}", path.display())),
    };
    let part = Partition::new(disk, start, len)
        .map_err(|e| format!("{}: Kura partition: {e:?}", path.display()))?;
    Pool::open(part, mode).map_err(|e| format!("{}: cannot open the pool: {e:?}", path.display()))
}

/// What `make_image` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Made {
    Made,
    Kept,
}

fn random16() -> [u8; 16] {
    let mut b = [0u8; 16];
    OsRng.fill_bytes(&mut b);
    b
}

/// Whether every byte of the file is zero.
fn all_zero(path: &Path) -> Result<bool, String> {
    let mut file = File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if n == 0 {
            return Ok(true);
        }
        if buf.iter().take(n).any(|&b| b != 0) {
            return Ok(false);
        }
    }
}

/// Makes the Kura disk at `path`: `bytes` long, a GPT with one pool partition, the system
/// volumes, one commit. An existing Kura disk is kept (`fresh` false); a file that is not one
/// and not all zeros is refused, and only `fresh` replaces it.
pub fn make_image(path: &Path, bytes: u64, fresh: bool, now_ns: u64) -> Result<Made, String> {
    if !fresh && path.exists() {
        if open_pool(path, Mode::ReadOnly).is_ok() {
            return Ok(Made::Kept);
        }
        if !all_zero(path)? {
            return Err(format!(
                "{} is not a Kura disk: cargo xtask kura-image --fresh replaces it",
                path.display()
            ));
        }
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
        .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    file.set_len(bytes)
        .map_err(|e| format!("cannot size {}: {e}", path.display()))?;
    drop(file);
    let fail = |what: &str, e: &dyn std::fmt::Debug| format!("{}: {what}: {e:?}", path.display());
    let mut disk = FileDisk::open(path, true)?;
    let (start, len) = gpt::write_one(&mut disk, &KURA_POOL_TYPE, random16(), random16())
        .map_err(|e| fail("partition table", &e))?;
    let part = Partition::new(disk, start, len).map_err(|e| fail("Kura partition", &e))?;
    let mut pool = Pool::format(
        part,
        &FormatOptions {
            pool_uuid: random16(),
            device_uuid: random16(),
            now_ns,
        },
    )
    .map_err(|e| fail("format", &e))?;
    let root = Owner {
        uid: 0,
        gid: 0,
        mode: 0o755,
    };
    for (name, kind) in SYSTEM_VOLUMES {
        pool.create_volume(name, random16(), kind, root, now_ns)
            .map_err(|e| fail(&format!("volume {name}"), &e))?;
    }
    pool.commit(now_ns).map_err(|e| fail("commit", &e))?;
    Ok(Made::Made)
}

/// Opens the disk read-only and runs the pool's check.
pub fn check_image(path: &Path) -> Result<CheckReport, String> {
    let mut pool = open_pool(path, Mode::ReadOnly)?;
    pool.check()
        .map_err(|e| format!("{}: check: {e:?}", path.display()))
}

/// The Mac's clock, in nanoseconds since the Unix epoch.
pub fn now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_nanos()).ok())
        .unwrap_or(0)
}

/// `cargo xtask kura-image [--fresh]`.
pub fn image_command(
    root: &Path,
    args: impl Iterator<Item = String>,
    usage: &str,
) -> Result<bool, String> {
    let mut fresh = false;
    for arg in args {
        match arg.as_str() {
            "--fresh" => fresh = true,
            _ => return Err(format!("unknown argument `{arg}`\n{usage}")),
        }
    }
    let path = root.join(KURA_IMAGE);
    match make_image(&path, KURA_DISK_BYTES, fresh, now_ns())? {
        Made::Made => println!("kura: made {KURA_IMAGE} ({} MiB)", KURA_DISK_BYTES >> 20),
        Made::Kept => println!("kura: kept {KURA_IMAGE}"),
    }
    Ok(true)
}

/// `cargo xtask kura-check [PATH]`; false when the disk is not clean.
pub fn check_command(
    root: &Path,
    mut args: impl Iterator<Item = String>,
    usage: &str,
) -> Result<bool, String> {
    let path = match args.next() {
        Some(p) => PathBuf::from(p),
        None => root.join(KURA_IMAGE),
    };
    if let Some(extra) = args.next() {
        return Err(format!("unexpected argument `{extra}`\n{usage}"));
    }
    let r = check_image(&path)?;
    println!("kura: {} blocks verified", r.blocks_verified);
    println!("kura: {} repaired", r.repaired.len());
    println!("kura: {} damaged items", r.damaged.len());
    println!(
        "kura: free {} recorded, {} recomputed",
        r.free_recorded, r.free_recomputed
    );
    println!("kura: {} leaked, {} used twice", r.leaked, r.doubly_used);
    if r.is_clean() {
        println!("kura: clean");
        Ok(true)
    } else {
        println!("kura: NOT clean");
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sumi_kurafs::{Disk, DiskError, Mode, VolumeKind};

    fn temp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("xtask-kura-{name}-{}", std::process::id()))
    }

    fn volumes(p: &Path) -> Vec<(String, VolumeKind)> {
        let mut pool = open_pool(p, Mode::ReadOnly).unwrap();
        pool.volumes()
            .unwrap()
            .into_iter()
            .map(|v| (v.name, v.kind))
            .collect()
    }

    #[test]
    fn make_image_writes_a_clean_pool_with_the_system_volumes() {
        let p = temp("make");
        assert_eq!(
            make_image(&p, KURA_DISK_BYTES, false, 1_000_000_000),
            Ok(Made::Made)
        );
        assert_eq!(std::fs::metadata(&p).unwrap().len(), KURA_DISK_BYTES);
        assert!(check_image(&p).unwrap().is_clean());
        let want: Vec<(String, VolumeKind)> = [
            ("sys", VolumeKind::Sealed),
            ("usr", VolumeKind::File),
            ("applications", VolumeKind::File),
            ("etc", VolumeKind::File),
            ("var", VolumeKind::File),
        ]
        .into_iter()
        .map(|(n, k)| (n.to_string(), k))
        .collect();
        assert_eq!(volumes(&p), want);
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn make_image_keeps_an_existing_pool() {
        let p = temp("keep");
        make_image(&p, KURA_DISK_BYTES, false, 1_000_000_000).unwrap();
        let last = open_pool(&p, Mode::ReadOnly).unwrap().last_commit();
        let before = std::fs::read(&p).unwrap();
        assert_eq!(
            make_image(&p, KURA_DISK_BYTES, false, 2_000_000_000),
            Ok(Made::Kept)
        );
        assert_eq!(open_pool(&p, Mode::ReadOnly).unwrap().last_commit(), last);
        assert!(std::fs::read(&p).unwrap() == before);
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn make_image_fresh_replaces_it() {
        let p = temp("fresh");
        make_image(&p, KURA_DISK_BYTES, false, 1_000_000_000).unwrap();
        {
            let mut pool = open_pool(&p, Mode::ReadWrite).unwrap();
            let root = sumi_kurafs::Owner {
                uid: 0,
                gid: 0,
                mode: 0o755,
            };
            pool.create_volume("extra", [7; 16], VolumeKind::File, root, 1_500_000_000)
                .unwrap();
            pool.commit(1_600_000_000).unwrap();
        }
        assert!(volumes(&p).iter().any(|(n, _)| n == "extra"));
        assert_eq!(
            make_image(&p, KURA_DISK_BYTES, true, 2_000_000_000),
            Ok(Made::Made)
        );
        assert!(!volumes(&p).iter().any(|(n, _)| n == "extra"));
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn make_image_refuses_a_foreign_file() {
        let p = temp("foreign");
        let files: [Vec<u8>; 2] = [b"SUMI".repeat(1 << 20), vec![0x5A; 1000]];
        for bytes in files {
            std::fs::write(&p, &bytes).unwrap();
            let e = make_image(&p, KURA_DISK_BYTES, false, 1_000_000_000).unwrap_err();
            assert!(e.contains("--fresh"), "{e}");
            assert!(e.contains(p.to_str().unwrap()), "{e}");
            assert!(std::fs::read(&p).unwrap() == bytes);
        }
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn file_disk_checks_ranges() {
        let p = temp("range");
        std::fs::write(&p, vec![0u8; 65536]).unwrap();
        let mut d = FileDisk::open(&p, true).unwrap();
        assert_eq!(d.size(), 65536);
        assert_eq!(d.read(1, &mut [0u8; 512]), Err(DiskError::Unaligned));
        assert_eq!(
            d.read(65536 - 512, &mut [0u8; 1024]),
            Err(DiskError::OutOfRange)
        );
        let data: Vec<u8> = (0..4096u32).map(|i| (i * 7) as u8).collect();
        d.write(4096, &data).unwrap();
        d.flush().unwrap();
        let mut back = vec![0u8; 4096];
        d.read(4096, &mut back).unwrap();
        assert!(back == data);
        drop(d);
        let mut ro = FileDisk::open(&p, false).unwrap();
        assert_eq!(ro.write(0, &[0u8; 512]), Err(DiskError::Io));
        std::fs::remove_file(&p).unwrap();
    }
}
