//! A test-only FAT32 formatter, written from Microsoft's FAT specification (the FAT size
//! formula of section 3.5) without looking at the writer. Production code has no mkfs.
#![allow(dead_code)]

use sumi_fat::Device;

pub struct Params {
    pub bytes: u64,
    pub bps: u16,
    pub spc: u8,
    pub reserved: u16,
    pub fats: u8,
    pub volume_id: u32,
    pub label: [u8; 11],
    /// Write a volume-label entry in the root directory too.
    pub label_entry: bool,
}

impl Params {
    pub fn new(bytes: u64, spc: u8) -> Self {
        Params {
            bytes,
            bps: 512,
            spc,
            reserved: 32,
            fats: 2,
            volume_id: 0x1234_5678,
            label: *b"SUMI EXPORT",
            label_entry: false,
        }
    }
}

/// The layout mkfs chose.
#[derive(Debug, Clone, Copy)]
pub struct Layout {
    pub total_sectors: u32,
    pub fat_sectors: u32,
    pub first_data: u32,
    pub clusters: u32,
}

pub fn layout(p: &Params) -> Layout {
    let total = (p.bytes / u64::from(p.bps)) as u32;
    let tmp1 = total - u32::from(p.reserved);
    let tmp2 = (256 * u32::from(p.spc) + u32::from(p.fats)) / 2;
    let fat_sectors = tmp1.div_ceil(tmp2);
    let first_data = u32::from(p.reserved) + u32::from(p.fats) * fat_sectors;
    let clusters = (total - first_data) / u32::from(p.spc);
    Layout {
        total_sectors: total,
        fat_sectors,
        first_data,
        clusters,
    }
}

fn put16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes());
}
fn put32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}

/// Formats `dev` as FAT32. Writes only the metadata sectors (a sparse device stays small).
pub fn format<D: Device>(dev: &mut D, p: &Params) -> Layout {
    let l = layout(p);
    let bps = usize::from(p.bps);
    let mut bs = vec![0u8; bps];
    bs[0..3].copy_from_slice(&[0xEB, 0x58, 0x90]);
    bs[3..11].copy_from_slice(b"SUMITEST");
    put16(&mut bs, 11, p.bps);
    bs[13] = p.spc;
    put16(&mut bs, 14, p.reserved);
    bs[16] = p.fats;
    bs[21] = 0xF8;
    put16(&mut bs, 24, 63);
    put16(&mut bs, 26, 255);
    put32(&mut bs, 32, l.total_sectors);
    put32(&mut bs, 36, l.fat_sectors);
    put32(&mut bs, 44, 2);
    put16(&mut bs, 48, 1);
    put16(&mut bs, 50, 6);
    bs[64] = 0x80;
    bs[66] = 0x29;
    put32(&mut bs, 67, p.volume_id);
    bs[71..82].copy_from_slice(&p.label);
    bs[82..90].copy_from_slice(b"FAT32   ");
    bs[510] = 0x55;
    bs[511] = 0xAA;

    let mut fsi = vec![0u8; bps];
    put32(&mut fsi, 0, 0x4161_5252);
    put32(&mut fsi, 484, 0x6141_7272);
    put32(&mut fsi, 488, l.clusters - 1);
    put32(&mut fsi, 492, 3);
    put32(&mut fsi, 508, 0xAA55_0000);

    let bps64 = u64::from(p.bps);
    // Zero the reserved region and the FATs.
    let zeros = vec![0u8; bps * 64];
    let meta = u64::from(l.first_data) * bps64;
    let mut off = 0;
    while off < meta {
        let n = (meta - off).min(zeros.len() as u64) as usize;
        dev.write(off, &zeros[..n]).unwrap();
        off += n as u64;
    }
    dev.write(0, &bs).unwrap();
    dev.write(bps64, &fsi).unwrap();
    dev.write(6 * bps64, &bs).unwrap();
    dev.write(7 * bps64, &fsi).unwrap();
    let mut fat0 = vec![0u8; bps];
    put32(&mut fat0, 0, 0x0FFF_FFF8);
    put32(&mut fat0, 4, 0x0FFF_FFFF);
    put32(&mut fat0, 8, 0x0FFF_FFFF);
    for copy in 0..u64::from(p.fats) {
        let at = (u64::from(p.reserved) + copy * u64::from(l.fat_sectors)) * bps64;
        dev.write(at, &fat0).unwrap();
    }
    // The root directory's cluster.
    let mut root = vec![0u8; bps * usize::from(p.spc)];
    if p.label_entry {
        root[0..11].copy_from_slice(&p.label);
        root[11] = 0x08;
    }
    dev.write(u64::from(l.first_data) * bps64, &root).unwrap();
    dev.flush().unwrap();
    l
}

/// A fresh image of `bytes` bytes with `spc` sectors per cluster.
pub fn image(bytes: u64, spc: u8) -> Vec<u8> {
    let mut d = super::device::MemDevice::new(vec![0u8; bytes as usize]);
    format(&mut d, &Params::new(bytes, spc));
    d.data
}
