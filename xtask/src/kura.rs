//! The Kura disk on the Mac (phase 10 stage 2, Task B1): `cargo xtask kura-image` makes one,
//! `cargo xtask kura-check` checks one, with the library the system reads it with. Every new
//! disk is seeded (phase 10 stage 3, decision C6; [`Seed`]) with the accounts of the image it is
//! booted with, as `accountd`'s record in its storage, and with `/etc`'s files.

use password_hash::rand_core::{OsRng, RngCore};
use std::fs::{self, File, TryLockError};
use std::io::Read;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use sumi_kurafs::gpt::{self, KURA_POOL_TYPE};
use sumi_kurafs::{
    CheckReport, Disk, DiskError, FormatOptions, Mode, ObjKind, OpenError, Owner, Partition, Pool,
    ROOT_OBJ, SECTOR, VolumeKind,
};

/// The size of the Kura disk a boot and `kura-image` use: 64 MiB.
pub const KURA_DISK_BYTES: u64 = 64 << 20;
/// The image for people, relative to the workspace root.
pub const KURA_IMAGE: &str = "target/sumi/kura.img";
/// The disk `cargo xtask run` keeps, relative to the main checkout.
pub const RUN_DISK: &str = "run/disk.img";
/// Its size, sparse.
pub const RUN_DISK_BYTES: u64 = 256 << 20;

/// The system volumes of a new disk, in this order; each is owned by 0/0 with mode 0o755.
const SYSTEM_VOLUMES: [(&str, VolumeKind); 5] = [
    ("sys", VolumeKind::Sealed),
    ("usr", VolumeKind::File),
    ("applications", VolumeKind::File),
    ("etc", VolumeKind::File),
    ("var", VolumeKind::File),
];

/// The directories a new pool's `var` volume starts with, each owned by 0/0 with mode 0o755.
const VAR_DIRS: [&str; 3] = ["log", "state", "private"];

/// The directories of the volume `usr` (`/usr`, phase 10 stage 4), each owned by 0/0 with mode
/// 0o755, made when missing (by a new pool here, and by every `/sys` sync), parents first.
pub const USR_DIRS: &[&str] = &["local", "local/bin", "local/lib", "bin", "lib"];

/// `accountd`'s storage volume (`service/` and its name; phase 10 stage 3, Task 11), and its
/// root's owner and mode.
const ACCOUNTD_STORAGE: &str = "service/accountd";
const STORAGE_ROOT: Owner = Owner {
    uid: 0,
    gid: 0,
    mode: 0o700,
};
/// The owner and mode of `accountd`'s storage files.
const PRIVATE_FILE: Owner = Owner {
    uid: 0,
    gid: 0,
    mode: 0o600,
};
/// The owner and mode of `/etc`'s files.
const PUBLIC_FILE: Owner = Owner {
    uid: 0,
    gid: 0,
    mode: 0o644,
};

/// What a new disk is seeded with (phase 10 stage 3, decision C6): the accounts files and the
/// `console.conf` of the image it is booted with (`image::Image::seed`, read from that image's
/// ramdisk), so a first boot finds `accountd`'s record in its storage and `/etc` filled.
pub struct Seed {
    pub accounts: crate::accounts::Files,
    pub console_conf: Vec<u8>,
}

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

/// Why [`open_pool`] did not open a file's pool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PoolError {
    /// The file holds no Kura pool of this version: no partition table, no Kura partition, no
    /// Kura label, or a label or commit of a format this build does not know.
    NotKura(String),
    /// Anything else: the file did not open or read, or what looks like a Kura disk is damaged.
    Other(String),
}

impl std::fmt::Display for PoolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PoolError::NotKura(why) | PoolError::Other(why) => f.write_str(why),
        }
    }
}

impl From<PoolError> for String {
    fn from(e: PoolError) -> String {
        e.to_string()
    }
}

/// Opens the pool of the Kura partition the file's GPT names.
pub fn open_pool(path: &Path, mode: Mode) -> Result<KuraPool, PoolError> {
    let mut disk = FileDisk::open(path, mode == Mode::ReadWrite).map_err(PoolError::Other)?;
    let (start, len) = match gpt::find(&mut disk, &KURA_POOL_TYPE) {
        Ok(Some(found)) => found,
        Ok(None) => {
            let why = format!("{}: no Kura partition", path.display());
            return Err(PoolError::NotKura(why));
        }
        Err(e) => {
            let why = format!("{}: partition table: {e:?}", path.display());
            return Err(match e {
                gpt::GptError::NoGpt => PoolError::NotKura(why),
                gpt::GptError::Damaged | gpt::GptError::Disk(_) => PoolError::Other(why),
            });
        }
    };
    let part = Partition::new(disk, start, len)
        .map_err(|e| PoolError::Other(format!("{}: Kura partition: {e:?}", path.display())))?;
    Pool::open(part, mode).map_err(|e| {
        let why = format!("{}: cannot open the pool: {e:?}", path.display());
        match e {
            OpenError::NotKura | OpenError::Unsupported => PoolError::NotKura(why),
            OpenError::NoSuchRoot | OpenError::Damaged(_) | OpenError::Disk(_) => {
                PoolError::Other(why)
            }
        }
    })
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
/// volumes, `seed` ([`write_seed`]), one commit. An existing Kura disk is kept (`fresh` false),
/// unseeded; a file that is not one and not all zeros is refused, and only `fresh` replaces it.
pub fn make_image(
    path: &Path,
    bytes: u64,
    fresh: bool,
    now_ns: u64,
    seed: &Seed,
) -> Result<Made, String> {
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
    let var = pool
        .volume("var")
        .map_err(|e| fail("volume var", &e))?
        .ok_or_else(|| fail("volume var", &"missing"))?;
    for name in VAR_DIRS {
        pool.create(var, ROOT_OBJ, name.as_bytes(), ObjKind::Dir, root, now_ns)
            .map_err(|e| fail(&format!("var/{name}"), &e))?;
    }
    make_usr_dirs(&mut pool, now_ns).map_err(|e| format!("{}: {e}", path.display()))?;
    write_seed(&mut pool, seed, now_ns).map_err(|e| format!("{}: {e}", path.display()))?;
    pool.commit(now_ns).map_err(|e| fail("commit", &e))?;
    Ok(Made::Made)
}

/// Makes each of [`USR_DIRS`] that is missing in the volume `usr`, a directory `0/0/0o755`
/// (phase 10 stage 4); one that is there is left as it is. Not committed.
pub fn make_usr_dirs<D: Disk>(pool: &mut Pool<D>, now_ns: u64) -> Result<(), String> {
    let usr = pool
        .volume("usr")
        .map_err(|e| format!("volume usr: {e:?}"))?
        .ok_or("no volume usr")?;
    let owner = Owner {
        uid: 0,
        gid: 0,
        mode: 0o755,
    };
    for path in USR_DIRS {
        let mut at = ROOT_OBJ;
        for name in path.split('/') {
            at = match pool.lookup(usr, at, name.as_bytes()) {
                Ok(Some(obj)) => obj,
                Ok(None) => pool
                    .create(usr, at, name.as_bytes(), ObjKind::Dir, owner, now_ns)
                    .map_err(|e| format!("usr/{path}: {e:?}"))?,
                Err(e) => return Err(format!("usr/{path}: {e:?}")),
            };
        }
    }
    Ok(())
}

/// Writes `seed` into a new pool (decision C6): the volume `service/accountd` (`0/0/0o700`,
/// as `kurafsd` makes a storage volume) with `passwd`, `group`, `hashes` and an empty
/// `retired`, each `0/0/0o600`; and `passwd`, `group` and `console.conf` in the `etc` volume,
/// each `0/0/0o644`.
fn write_seed<D: Disk>(pool: &mut Pool<D>, seed: &Seed, now_ns: u64) -> Result<(), String> {
    let a = &seed.accounts;
    let storage = pool
        .create_volume(
            ACCOUNTD_STORAGE,
            random16(),
            VolumeKind::Service,
            STORAGE_ROOT,
            now_ns,
        )
        .map_err(|e| format!("volume {ACCOUNTD_STORAGE}: {e:?}"))?;
    let etc = pool
        .volume("etc")
        .map_err(|e| format!("volume etc: {e:?}"))?
        .ok_or("volume etc: missing")?;
    let files: [(_, &str, &[u8], Owner); 7] = [
        (storage, "passwd", a.passwd.as_bytes(), PRIVATE_FILE),
        (storage, "group", a.group.as_bytes(), PRIVATE_FILE),
        (storage, "hashes", a.hashes.as_bytes(), PRIVATE_FILE),
        (storage, "retired", b"", PRIVATE_FILE),
        (etc, "passwd", a.passwd.as_bytes(), PUBLIC_FILE),
        (etc, "group", a.group.as_bytes(), PUBLIC_FILE),
        (etc, "console.conf", &seed.console_conf, PUBLIC_FILE),
    ];
    for (vol, name, data, owner) in files {
        let at = if vol == storage {
            ACCOUNTD_STORAGE
        } else {
            "etc"
        };
        let obj = pool
            .create(vol, ROOT_OBJ, name.as_bytes(), ObjKind::File, owner, now_ns)
            .map_err(|e| format!("{at}/{name}: {e:?}"))?;
        pool.write(vol, obj, 0, data, now_ns)
            .map_err(|e| format!("{at}/{name}: {e:?}"))?;
    }
    Ok(())
}

/// The main checkout, given the workspace `root` and the output of
/// `git rev-parse --git-common-dir` there: the parent of the common `.git` directory (a
/// relative answer, `.git`, is the checkout `root` itself).
pub fn main_checkout_of(root: &Path, common_dir: &str) -> PathBuf {
    let common = root.join(common_dir.trim());
    common
        .parent()
        .map_or_else(|| root.to_path_buf(), Path::to_path_buf)
}

/// The main checkout of the workspace at `root` (a worktree's runs share its disk).
pub fn main_checkout(root: &Path) -> Result<PathBuf, String> {
    let out = std::process::Command::new("git")
        .args(["rev-parse", "--git-common-dir"])
        .current_dir(root)
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git rev-parse --git-common-dir: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(main_checkout_of(
        root,
        &String::from_utf8_lossy(&out.stdout),
    ))
}

/// The run disk's path under the main checkout `main`.
pub fn run_disk_path(main: &Path) -> PathBuf {
    main.join(RUN_DISK)
}

/// Takes `run/disk.img.lock` under `main` exclusively, as `lock_esp` takes the ESP's lock; held
/// until the file is dropped.
pub fn lock_run_disk(main: &Path) -> Result<File, String> {
    let path = PathBuf::from(format!("{}.lock", run_disk_path(main).display()));
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            eprintln!(
                "xtask: waiting for another run of the run disk ({})",
                path.display()
            );
            file.lock()
                .map_err(|e| format!("cannot lock {}: {e}", path.display()))?;
        }
        Err(TryLockError::Error(e)) => return Err(format!("cannot lock {}: {e}", path.display())),
    }
    Ok(file)
}

/// Makes sure `run/disk.img` under `main` is a Kura disk of this version: kept if it is one;
/// renamed to `run/disk.img.old` if it is none ([`PoolError::NotKura`]: a `SUMI` disk, a disk
/// of an older format), and a new [`RUN_DISK_BYTES`] disk made, seeded with `seed` (the image
/// `run` boots: decision C6). It is the owner's only persistent data, so nothing is lost
/// unasked: a disk that did not open for another reason (a read or permission error, damage) is
/// left as it is, and an existing `run/disk.img.old` is never replaced; both are an error that
/// says what to move. The path, and the message to print if the disk was replaced. Call with
/// [`lock_run_disk`] held.
pub fn keep_run_disk(
    main: &Path,
    now_ns: u64,
    seed: &Seed,
) -> Result<(PathBuf, Option<String>), String> {
    let path = run_disk_path(main);
    let mut message = None;
    if path.exists() {
        match open_pool(&path, Mode::ReadOnly) {
            Ok(_) => {}
            Err(PoolError::Other(why)) => {
                return Err(format!(
                    "{RUN_DISK} did not open ({why}); left as it is: check it with `cargo \
                     xtask kura-check {}`, or move it away to have a new one made",
                    path.display()
                ));
            }
            Err(PoolError::NotKura(why)) => {
                let old = PathBuf::from(format!("{}.old", path.display()));
                if fs::symlink_metadata(&old).is_ok() {
                    return Err(format!(
                        "{RUN_DISK} is no Kura disk of this version ({why}), and \
                         {RUN_DISK}.old is still there: move {} away to have {RUN_DISK} \
                         kept as it and a new one made",
                        old.display()
                    ));
                }
                fs::rename(&path, &old).map_err(|e| {
                    format!("cannot rename {} to {}: {e}", path.display(), old.display())
                })?;
                message = Some(format!(
                    "xtask: {RUN_DISK} is no Kura disk of this version ({why}); kept as \
                     {RUN_DISK}.old, made a new one"
                ));
            }
        }
    }
    make_image(&path, RUN_DISK_BYTES, false, now_ns, seed)?;
    Ok((path, message))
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

/// `cargo xtask kura-image [--fresh]`: a new disk is seeded as the normal image `cargo xtask
/// build` makes would seed it ([`crate::image::normal_seed`]).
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
    let seed = crate::image::normal_seed(root)?;
    match make_image(&path, KURA_DISK_BYTES, fresh, now_ns(), &seed)? {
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
            make_image(&p, KURA_DISK_BYTES, false, 1_000_000_000, &seed()),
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
            // The seed's (decision C6).
            ("service/accountd", VolumeKind::Service),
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
        make_image(&p, KURA_DISK_BYTES, false, 1_000_000_000, &seed()).unwrap();
        let last = open_pool(&p, Mode::ReadOnly).unwrap().last_commit();
        let before = std::fs::read(&p).unwrap();
        assert_eq!(
            make_image(&p, KURA_DISK_BYTES, false, 2_000_000_000, &seed()),
            Ok(Made::Kept)
        );
        assert_eq!(open_pool(&p, Mode::ReadOnly).unwrap().last_commit(), last);
        assert!(std::fs::read(&p).unwrap() == before);
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn make_image_fresh_replaces_it() {
        let p = temp("fresh");
        make_image(&p, KURA_DISK_BYTES, false, 1_000_000_000, &seed()).unwrap();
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
            make_image(&p, KURA_DISK_BYTES, true, 2_000_000_000, &seed()),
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
            let e = make_image(&p, KURA_DISK_BYTES, false, 1_000_000_000, &seed()).unwrap_err();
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

    #[test]
    fn new_pools_have_var_dirs() {
        use sumi_kurafs::{ObjKind, ROOT_OBJ};
        let p = temp("vardirs");
        make_image(&p, KURA_DISK_BYTES, false, 1_000_000_000, &seed()).unwrap();
        let mut pool = open_pool(&p, Mode::ReadOnly).unwrap();
        let var = pool.volume("var").unwrap().unwrap();
        for name in ["log", "state", "private"] {
            let obj = pool.lookup(var, ROOT_OBJ, name.as_bytes()).unwrap();
            let st = pool
                .stat(var, obj.unwrap_or_else(|| panic!("no {name}")))
                .unwrap();
            assert_eq!(st.kind, ObjKind::Dir, "{name}");
            assert_eq!((st.uid, st.gid, st.mode), (0, 0, 0o755), "{name}");
        }
        assert!(check_image(&p).unwrap().is_clean());
        std::fs::remove_file(&p).unwrap();
    }

    /// Phase 10 stage 4, Task 5: a new pool's `usr` volume holds [`USR_DIRS`], each a
    /// directory `0/0/0o755`, in this order of depth (`local` before `local/bin`).
    #[test]
    fn new_pool_has_usr_dirs() {
        use sumi_kurafs::{ObjKind, ROOT_OBJ};
        assert_eq!(
            USR_DIRS,
            &["local", "local/bin", "local/lib", "bin", "lib"][..]
        );
        let p = temp("usrdirs");
        make_image(&p, KURA_DISK_BYTES, false, 1_000_000_000, &seed()).unwrap();
        let mut pool = open_pool(&p, Mode::ReadOnly).unwrap();
        let usr = pool.volume("usr").unwrap().unwrap();
        for path in USR_DIRS {
            let mut obj = ROOT_OBJ;
            for name in path.split('/') {
                obj = pool
                    .lookup(usr, obj, name.as_bytes())
                    .unwrap()
                    .unwrap_or_else(|| panic!("no usr/{path}"));
            }
            let st = pool.stat(usr, obj).unwrap();
            assert_eq!(st.kind, ObjKind::Dir, "{path}");
            assert_eq!((st.uid, st.gid, st.mode), (0, 0, 0o755), "{path}");
        }
        assert!(check_image(&p).unwrap().is_clean());
        std::fs::remove_file(&p).unwrap();
    }

    /// A seed of root alone (nothing to hash) and a `console.conf`.
    fn seed() -> Seed {
        Seed {
            accounts: crate::accounts::files(&[], || [5; 16]).unwrap(),
            console_conf: b"timezone = UTC0\n".to_vec(),
        }
    }

    /// A seed of the test users (`user/testconf/accounts`) and a `console.conf`.
    fn test_seed() -> Seed {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let accounts = crate::accounts::read(&root.join(crate::accounts::TEST)).unwrap();
        Seed {
            accounts: crate::accounts::files(&accounts, || [5; 16]).unwrap(),
            console_conf: b"# the image's\ntimezone = UTC0\n".to_vec(),
        }
    }

    /// The contents, uid, gid and mode of the file `name` in the root of volume `vol`.
    fn file(pool: &mut KuraPool, vol: &str, name: &str) -> (Vec<u8>, u32, u32, u32) {
        use sumi_kurafs::ROOT_OBJ;
        let vol = pool
            .volume(vol)
            .unwrap()
            .unwrap_or_else(|| panic!("no {vol}"));
        let obj = pool.lookup(vol, ROOT_OBJ, name.as_bytes()).unwrap();
        let obj = obj.unwrap_or_else(|| panic!("no {name}"));
        let st = pool.stat(vol, obj).unwrap();
        let mut buf = vec![0u8; st.size as usize + 1];
        let n = pool.read(vol, obj, 0, &mut buf).unwrap();
        buf.truncate(n);
        (buf, st.uid, st.gid, st.mode)
    }

    /// Phase 10 stage 3, decision C6: a new disk holds `accountd`'s record in its storage, the
    /// four files `0/0/0o600` (`retired` empty), and the public copies and `console.conf` in
    /// `/etc`, `0o644`.
    #[test]
    fn seeded_pool_holds_the_record() {
        let p = temp("seeded");
        let seed = test_seed();
        make_image(&p, KURA_DISK_BYTES, false, 1_000_000_000, &seed).unwrap();
        assert!(check_image(&p).unwrap().is_clean());
        let mut pool = open_pool(&p, Mode::ReadOnly).unwrap();
        let storage = pool.volume("service/accountd").unwrap().unwrap();
        let st = pool.stat(storage, sumi_kurafs::ROOT_OBJ).unwrap();
        assert_eq!((st.uid, st.gid, st.mode), (0, 0, 0o700));
        let kind = pool
            .volumes()
            .unwrap()
            .into_iter()
            .find(|v| v.name == "service/accountd")
            .map(|v| v.kind);
        assert_eq!(kind, Some(VolumeKind::Service));
        let a = &seed.accounts;
        for (name, want) in [
            ("passwd", a.passwd.as_bytes()),
            ("group", a.group.as_bytes()),
            ("hashes", a.hashes.as_bytes()),
            ("retired", &b""[..]),
        ] {
            let got = file(&mut pool, "service/accountd", name);
            assert!(got.0 == want, "{name}");
            assert_eq!((got.1, got.2, got.3), (0, 0, 0o600), "{name}");
        }
        for (name, want) in [
            ("passwd", a.passwd.as_bytes()),
            ("group", a.group.as_bytes()),
            ("console.conf", &seed.console_conf[..]),
        ] {
            let got = file(&mut pool, "etc", name);
            assert!(got.0 == want, "{name}");
            assert_eq!((got.1, got.2, got.3), (0, 0, 0o644), "{name}");
        }
        std::fs::remove_file(&p).unwrap();
    }

    fn temp_dir(name: &str) -> PathBuf {
        let d = temp(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn main_checkout_from_a_worktree() {
        let root = Path::new("/x/os/.worktrees/w");
        assert_eq!(
            main_checkout_of(root, "/x/os/.git\n"),
            PathBuf::from("/x/os")
        );
        assert_eq!(
            run_disk_path(&main_checkout_of(root, "/x/os/.git\n")),
            PathBuf::from("/x/os/run/disk.img")
        );
        let main = Path::new("/x/os");
        assert_eq!(main_checkout_of(main, ".git\n"), PathBuf::from("/x/os"));
        assert_eq!(
            run_disk_path(&main_checkout_of(main, ".git\n")),
            PathBuf::from("/x/os/run/disk.img")
        );
    }

    #[test]
    fn a_foreign_run_disk_is_kept_as_old() {
        let main = temp_dir("foreign-run");
        let disk = run_disk_path(&main);
        std::fs::create_dir_all(disk.parent().unwrap()).unwrap();
        let sumi = b"SUMI".repeat(4 << 20 >> 2);
        std::fs::write(&disk, &sumi).unwrap();
        let old = std::fs::read(&disk).unwrap();
        let (path, message) = keep_run_disk(&main, 1_000_000_000, &seed()).unwrap();
        assert_eq!(path, disk);
        let message = message.unwrap();
        assert!(message.contains("run/disk.img.old"), "{message}");
        assert!(
            message.contains("no Kura disk of this version"),
            "{message}"
        );
        assert_eq!(std::fs::metadata(&disk).unwrap().len(), RUN_DISK_BYTES);
        assert!(check_image(&disk).unwrap().is_clean());
        assert!(std::fs::read(disk.with_extension("img.old")).unwrap() == old);
        std::fs::remove_dir_all(&main).unwrap();
    }

    /// A kept `.old` is never replaced: the owner moves it first (the final review's A).
    #[test]
    fn a_run_disk_old_is_never_replaced() {
        let main = temp_dir("old-kept");
        let disk = run_disk_path(&main);
        let old = disk.with_extension("img.old");
        std::fs::create_dir_all(disk.parent().unwrap()).unwrap();
        std::fs::write(&old, b"the owner's").unwrap();
        std::fs::write(&disk, b"again").unwrap();
        let e = keep_run_disk(&main, 1_000_000_000, &seed()).unwrap_err();
        assert!(e.contains("run/disk.img.old"), "{e}");
        assert!(e.contains("move"), "{e}");
        assert_eq!(std::fs::read(&old).unwrap(), b"the owner's");
        assert_eq!(std::fs::read(&disk).unwrap(), b"again");
        std::fs::remove_dir_all(&main).unwrap();
    }

    /// A Kura disk that does not open for another reason than its format (here a truncated
    /// one: its partition table no longer fits) is left as it is, not renamed.
    #[test]
    fn a_damaged_run_disk_is_refused() {
        let main = temp_dir("damaged-run");
        let (disk, _) = keep_run_disk(&main, 1_000_000_000, &seed()).unwrap();
        File::options()
            .write(true)
            .open(&disk)
            .unwrap()
            .set_len(RUN_DISK_BYTES / 2)
            .unwrap();
        let before = std::fs::read(&disk).unwrap();
        let e = keep_run_disk(&main, 2_000_000_000, &seed()).unwrap_err();
        assert!(e.contains("left as it is"), "{e}");
        assert!(std::fs::read(&disk).unwrap() == before);
        assert!(!disk.with_extension("img.old").exists());
        std::fs::remove_dir_all(&main).unwrap();
    }

    /// A run disk that cannot be read (here: no permission) is left as it is, not renamed.
    #[test]
    fn an_unreadable_run_disk_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let main = temp_dir("unreadable-run");
        let (disk, _) = keep_run_disk(&main, 1_000_000_000, &seed()).unwrap();
        std::fs::set_permissions(&disk, std::fs::Permissions::from_mode(0o000)).unwrap();
        if File::open(&disk).is_ok() {
            // Run as root: the mode does not stop it, and there is nothing to test.
            eprintln!("an_unreadable_run_disk_is_refused: the disk still opens; skipped");
        } else {
            let e = keep_run_disk(&main, 2_000_000_000, &seed()).unwrap_err();
            assert!(e.contains("left as it is"), "{e}");
            assert!(!disk.with_extension("img.old").exists());
        }
        std::fs::set_permissions(&disk, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(check_image(&disk).unwrap().is_clean());
        std::fs::remove_dir_all(&main).unwrap();
    }

    #[test]
    fn a_kura_run_disk_is_kept() {
        let main = temp_dir("kept-run");
        let (disk, message) = keep_run_disk(&main, 1_000_000_000, &seed()).unwrap();
        assert_eq!(message, None);
        let before = std::fs::read(&disk).unwrap();
        let (again, message) = keep_run_disk(&main, 2_000_000_000, &seed()).unwrap();
        assert_eq!((again, message), (disk.clone(), None));
        assert!(std::fs::read(&disk).unwrap() == before);
        assert!(!disk.with_extension("img.old").exists());
        std::fs::remove_dir_all(&main).unwrap();
    }
}
