//! Shared test support: devices, a test-only mkfs and the independent oracle.
#![allow(dead_code)]

pub mod device;
pub mod mkfs;
pub mod oracle;

use sumi_fat::{FileTimes, Timestamp, Volume};

#[allow(unused_imports)]
pub use device::{MemDevice, Op, Overlay, Rng, SparseDevice, cut_image};
#[allow(unused_imports)]
pub use oracle::{Node, Problem, Report, check};

/// The smallest FAT32 volume with 512-byte clusters is about 33 MiB; 36 MiB leaves room.
pub const SMALL: u64 = 36 << 20;

pub fn t0() -> FileTimes {
    FileTimes::all(Timestamp::new(2026, 12, 19, 10, 30, 0).unwrap())
}

/// A fresh volume of `bytes` with `spc` sectors per cluster, opened for writing.
pub fn fresh(bytes: u64, spc: u8) -> Volume<MemDevice> {
    Volume::open(MemDevice::new(mkfs::image(bytes, spc))).unwrap()
}

/// Deterministic file contents.
pub fn pattern(seed: u64, len: usize) -> Vec<u8> {
    let mut r = Rng::new(seed);
    let mut v = Vec::with_capacity(len);
    while v.len() < len {
        v.extend_from_slice(&r.next().to_le_bytes());
    }
    v.truncate(len);
    v
}

/// Writes a whole file in chunks of `chunk` bytes.
pub fn put<D: sumi_fat::Device>(
    vol: &mut Volume<D>,
    dir: sumi_fat::Dir,
    name: &str,
    data: &[u8],
    chunk: usize,
) -> sumi_fat::Entry {
    let mut w = vol.create_file(dir, name, t0()).unwrap();
    for c in data.chunks(chunk.max(1)) {
        vol.write(&mut w, c).unwrap();
    }
    vol.finish(w).unwrap()
}

/// Reads a whole file through the writer's own reader.
pub fn get<D: sumi_fat::Device>(vol: &mut Volume<D>, dir: sumi_fat::Dir, name: &str) -> Vec<u8> {
    let e = vol.lookup(dir, name).unwrap().expect("no such file");
    let mut r = vol.open_reader(&e).unwrap();
    let mut out = vec![0u8; e.len() as usize];
    let mut at = 0;
    while at < out.len() {
        let n = vol.read(&mut r, &mut out[at..]).unwrap();
        assert!(n > 0, "short read");
        at += n;
    }
    assert_eq!(vol.read(&mut r, &mut [0u8; 8]).unwrap(), 0);
    out
}

/// Closes the volume and runs the oracle on the result.
pub fn close_and_check(vol: Volume<MemDevice>) -> (MemDevice, Report) {
    let dev = vol.close().unwrap();
    let r = check(&dev);
    (dev, r)
}
