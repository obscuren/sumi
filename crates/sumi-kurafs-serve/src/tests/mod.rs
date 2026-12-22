//! Host tests: F1 on Kura (`f1.rs`, `sumi-ramfs`'s tests carried scenario by scenario), the
//! tree's own rules (`tree.rs`: `/home`, renames, stat ids, cookies, damage, statuses), homes
//! and service storage as volumes (`homes.rs`), the certificate folders (`certs.rs`), the
//! installation state `accountd` asks for (`install.rs`, KuraFS 6M-3), the commit policy
//! (`policy.rs`) and frozen versions (`versions.rs`).

mod account_lifecycle;
mod certs;
mod f1;
mod homes;
mod install;
mod management;
mod history;
mod policy;
mod tree;
mod versions;
mod watch;

use std::vec::Vec;

use sumi_abi::Error;
use sumi_kurafs::sim::SimDisk;
use sumi_kurafs::{FormatOptions, Mode, ObjKind, Owner, Pool, ROOT_OBJ, VolumeKind};
use sumi_proto::dir::{CREATE, WRITE};
use sumi_proto::{Status, from_error};
use sumi_ramfs::{CREATE_MODE, Who};

use crate::{Fs, Node};

pub(crate) const DENIED: Status = from_error(Error::AccessDenied);
pub(crate) const INVALID: Status = from_error(Error::Invalid);
pub(crate) const NOW: u64 = 1_700_000_000_000_000_000;
pub(crate) const POOL_UUID: [u8; 16] = [
    0x10, 0x32, 0x54, 0x76, 0x98, 0xba, 0xdc, 0xfe, 1, 2, 3, 4, 5, 6, 7, 8,
];

pub(crate) fn test() -> Who {
    Who::new(1000, 1000, &[1000, 10])
}

pub(crate) fn guest() -> Who {
    Who::new(1001, 1001, &[1001])
}

pub(crate) fn root() -> Who {
    Who::new(0, 0, &[0])
}

/// `/tmp` (the scratch volume `tmp-test`, root's, 1777) and `/home` (the listing) with the
/// volumes `home/test` (test's, 0700) and `home/guest` (guest's, 0700), beside stage 2's
/// system volumes (xtask's `make_image`).
pub(crate) struct World {
    pub(crate) fs: Fs<SimDisk>,
    pub(crate) tmp: Node,
    pub(crate) home: Node,
}

const SYSTEM_VOLUMES: [(&str, VolumeKind); 5] = [
    ("sys", VolumeKind::Sealed),
    ("usr", VolumeKind::File),
    ("applications", VolumeKind::File),
    ("etc", VolumeKind::File),
    ("var", VolumeKind::File),
];

fn owner(uid: u32, gid: u32, mode: u32) -> Owner {
    Owner { uid, gid, mode }
}

/// A fresh pool of 64 MiB as xtask makes it, plus the homes and `tmp-test`, committed.
pub(crate) fn pool() -> Pool<SimDisk> {
    let opts = FormatOptions {
        pool_uuid: POOL_UUID,
        device_uuid: [7; 16],
        install_uuid: [0x49; 16],
        now_ns: NOW,
    };
    let mut pool = Pool::format(SimDisk::new(64 << 20), &opts).unwrap();
    let sys = owner(0, 0, 0o755);
    let mut uuid = 0u8;
    let mut next_uuid = || {
        uuid += 1;
        [uuid; 16]
    };
    for (name, kind) in SYSTEM_VOLUMES {
        pool.create_volume(name, next_uuid(), kind, sys, NOW)
            .unwrap();
    }
    let var = pool.volume("var").unwrap().unwrap();
    for name in ["log", "state", "private"] {
        pool.create(var, ROOT_OBJ, name.as_bytes(), ObjKind::Dir, sys, NOW)
            .unwrap();
    }
    let file = VolumeKind::File;
    pool.create_volume(
        "home/test",
        next_uuid(),
        file,
        owner(1000, 1000, 0o700),
        NOW,
    )
    .unwrap();
    pool.create_volume(
        "home/guest",
        next_uuid(),
        file,
        owner(1001, 1001, 0o700),
        NOW,
    )
    .unwrap();
    pool.create_volume("tmp-test", next_uuid(), file, owner(0, 0, 0o1777), NOW)
        .unwrap();
    pool.commit(NOW).unwrap();
    pool
}

fn test_uuid() -> Result<[u8; 16], sumi_proto::Status> {
    use core::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    Ok(u128::from(NEXT.fetch_add(1, Ordering::Relaxed)).to_le_bytes())
}

pub(crate) fn world() -> World {
    let mut fs = Fs::new(pool(), POOL_UUID, test_uuid);
    let tmp = fs.volume_root("tmp-test").unwrap();
    World {
        fs,
        tmp,
        home: Node::Homes,
    }
}

/// Opens (making it) `path` below `from` for writing as `who`, and writes `bytes` at 0.
pub(crate) fn put<D: sumi_kurafs::Disk>(
    fs: &mut Fs<D>,
    from: Node,
    path: &str,
    who: &Who,
    bytes: &[u8],
) -> Result<Node, Status> {
    let o = fs.open(from, path, WRITE | CREATE, CREATE_MODE, who, NOW)?;
    fs.write(o.node, 0, bytes, NOW)?;
    Ok(o.node)
}

pub(crate) fn read_all(fs: &mut Fs<SimDisk>, node: Node) -> Vec<u8> {
    let size = fs.stat(node).unwrap().size as usize;
    fs.read(node, 0, size + 10).unwrap()
}

/// `fs` committed, its disk opened again as a new pool and a new `Fs` on it.
pub(crate) fn reopen(mut fs: Fs<SimDisk>) -> Fs<SimDisk> {
    fs.pool_mut().commit(NOW + 1).unwrap();
    let disk = fs.into_pool().into_disk();
    Fs::new(
        Pool::open(disk, Mode::ReadWrite).unwrap(),
        POOL_UUID,
        test_uuid,
    )
}
