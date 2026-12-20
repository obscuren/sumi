//! The boot sector (BIOS parameter block) and FSInfo: parsed and checked, never written.

use crate::{BpbFault, Error, le};

/// FSInfo's three signatures (Microsoft's FAT specification).
pub(crate) const FSI_LEAD: u32 = 0x4161_5252;
pub(crate) const FSI_STRUC: u32 = 0x6141_7272;
pub(crate) const FSI_TRAIL: u32 = 0xAA55_0000;
pub(crate) const FSI_FREE: usize = 488;
pub(crate) const FSI_NEXT: usize = 492;

/// The fewest clusters a FAT32 volume has; fewer make it FAT16 or FAT12 by definition.
pub(crate) const MIN_FAT32_CLUSTERS: u32 = 65_525;

/// The volume's layout, from a boot sector that passed every check.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Geometry {
    /// Bytes per sector: 512, 1024, 2048 or 4096.
    pub bps: u32,
    pub cluster_bytes: u32,
    pub reserved: u32,
    pub fats: u32,
    /// Sectors per FAT copy.
    pub fat_sectors: u32,
    pub root: u32,
    pub fsinfo: u32,
    pub first_data: u32,
    /// The number of data clusters: clusters 2 to `clusters + 1` exist.
    pub clusters: u32,
    pub media: u8,
}

impl Geometry {
    /// The highest cluster number.
    pub fn max_cluster(&self) -> u32 {
        self.clusters + 1
    }

    pub fn is_cluster(&self, c: u32) -> bool {
        c >= 2 && c <= self.max_cluster()
    }

    /// The byte offset of cluster `c` (which [`Geometry::is_cluster`] accepted).
    pub fn cluster_offset(&self, c: u32) -> u64 {
        let spc = u64::from(self.cluster_bytes / self.bps);
        (u64::from(self.first_data) + u64::from(c - 2) * spc) * u64::from(self.bps)
    }

    /// The byte offset of sector `sector` of FAT copy `copy`.
    pub fn fat_offset(&self, copy: u32, sector: u32) -> u64 {
        (u64::from(self.reserved)
            + u64::from(copy) * u64::from(self.fat_sectors)
            + u64::from(sector))
            * u64::from(self.bps)
    }

    pub fn entries_per_sector(&self) -> u32 {
        self.bps / 4
    }

    /// The FAT sectors that hold entries 0 to `max_cluster`.
    pub fn used_fat_sectors(&self) -> u32 {
        (self.max_cluster() / self.entries_per_sector()) + 1
    }
}

/// What a caller may learn about the volume.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Info {
    pub cluster_bytes: u32,
    /// Data clusters in the volume.
    pub clusters: u32,
    /// Free data clusters, counted from the FAT when the volume was opened, kept since.
    pub free_clusters: u32,
    /// The volume serial number from the boot sector.
    pub volume_id: u32,
    /// The volume label from the boot sector (`NO NAME    ` when none was given).
    pub label: [u8; 11],
}

impl Info {
    pub fn free_bytes(&self) -> u64 {
        u64::from(self.free_clusters) * u64::from(self.cluster_bytes)
    }
}

/// Checks sector 0 of a volume on a device of `device_bytes` bytes.
pub(crate) fn parse(b: &[u8], device_bytes: u64) -> Result<(Geometry, u32, [u8; 11]), Error> {
    let bad = |f| Err(Error::BadBpb(f));
    if b.get(510..512) != Some(&[0x55, 0xAA][..]) {
        return bad(BpbFault::Signature);
    }
    match b.first() {
        Some(0xEB) if b.get(2) == Some(&0x90) => {}
        Some(0xE9) => {}
        _ => return bad(BpbFault::Signature),
    }
    let bps = u32::from(le::u16(b, 11));
    if !matches!(bps, 512 | 1024 | 2048 | 4096) {
        return bad(BpbFault::SectorSize);
    }
    let spc = u32::from(b.get(13).copied().unwrap_or(0));
    if spc == 0 || !spc.is_power_of_two() || spc * bps > 65_536 {
        return bad(BpbFault::ClusterSize);
    }
    let reserved = u32::from(le::u16(b, 14));
    let fats = u32::from(b.get(16).copied().unwrap_or(0));
    if reserved == 0 || fats == 0 || fats > 4 {
        return bad(BpbFault::Layout);
    }
    let root_entries = le::u16(b, 17);
    let total16 = u32::from(le::u16(b, 19));
    let media = b.get(21).copied().unwrap_or(0);
    let fat16 = u32::from(le::u16(b, 22));
    let total32 = le::u32(b, 32);
    let total = if total16 != 0 { total16 } else { total32 };
    // FAT12 and FAT16 have a fixed root directory and a 16-bit FAT size.
    if root_entries != 0 || fat16 != 0 {
        return Err(Error::NotFat32);
    }
    let fat_sectors = le::u32(b, 36);
    let ext_flags = le::u16(b, 40);
    let version = le::u16(b, 42);
    let root = le::u32(b, 44);
    let fsinfo = u32::from(le::u16(b, 48));
    let volume_id = le::u32(b, 67);
    let mut label = [b' '; 11];
    if let Some(l) = b.get(71..82) {
        label.copy_from_slice(l);
    }
    if fat_sectors == 0 {
        return bad(BpbFault::FatSize);
    }
    let first_data = u64::from(reserved) + u64::from(fats) * u64::from(fat_sectors);
    if first_data >= u64::from(total) {
        return bad(BpbFault::FatSize);
    }
    let clusters64 = (u64::from(total) - first_data) / u64::from(spc);
    if clusters64 < u64::from(MIN_FAT32_CLUSTERS) {
        return Err(Error::NotFat32);
    }
    // Cluster numbers are 28 bits, and 0x0FFFFFF7 upwards are markers.
    if clusters64 > 0x0FFF_FFF5 {
        return bad(BpbFault::FatSize);
    }
    let clusters = clusters64 as u32;
    if u64::from(fat_sectors) * u64::from(bps) / 4 < u64::from(clusters) + 2 {
        return bad(BpbFault::FatSize);
    }
    if u64::from(total) * u64::from(bps) > device_bytes {
        return bad(BpbFault::DeviceTooSmall);
    }
    if version != 0 {
        return bad(BpbFault::Version);
    }
    // Bit 7 set: only the FAT named in bits 0-3 is active. Writers in the wild keep FATs
    // mirrored; this one does not handle the other case.
    if ext_flags & 0x80 != 0 {
        return Err(Error::Unsupported);
    }
    if fsinfo == 0 || fsinfo == 0xFFFF || fsinfo >= reserved {
        return bad(BpbFault::FsInfo);
    }
    if !(media == 0xF0 || media >= 0xF8) {
        return bad(BpbFault::Media);
    }
    let g = Geometry {
        bps,
        cluster_bytes: spc * bps,
        reserved,
        fats,
        fat_sectors,
        root,
        fsinfo,
        first_data: first_data as u32,
        clusters,
        media,
    };
    if !g.is_cluster(root) {
        return bad(BpbFault::RootCluster);
    }
    Ok((g, volume_id, label))
}

/// Checks the FSInfo sector's signatures; answers its free count and next-free hint.
pub(crate) fn parse_fsinfo(b: &[u8]) -> Result<(u32, u32), Error> {
    if le::u32(b, 0) != FSI_LEAD || le::u32(b, 484) != FSI_STRUC || le::u32(b, 508) != FSI_TRAIL {
        return Err(Error::BadBpb(BpbFault::FsInfo));
    }
    Ok((le::u32(b, FSI_FREE), le::u32(b, FSI_NEXT)))
}
