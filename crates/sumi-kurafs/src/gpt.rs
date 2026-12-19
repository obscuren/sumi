//! The GUID partition table: finding a partition by its type and writing a disk with one.
//!
//! Layout (UEFI 2.x): a protective MBR at LBA 0, the primary header at LBA 1, 128 entries of 128
//! bytes from LBA 2, the backup entries and then the backup header at the disk's end. Both
//! header CRCs and both entry-table CRCs are checked; [`find`] tries the primary pair and then
//! the backup pair. Nothing read from a disk is trusted before it is checked.

use crate::crc32::crc32;
use crate::disk::{Disk, DiskError};
use crate::{BLOCK, SECTOR};
use alloc::vec;
use alloc::vec::Vec;

/// Why the partition table could not be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GptError {
    /// Nothing on the disk looks like a GPT.
    NoGpt,
    /// There is a GPT, but neither copy is intact.
    Damaged,
    Disk(DiskError),
}

impl From<DiskError> for GptError {
    fn from(e: DiskError) -> Self {
        GptError::Disk(e)
    }
}

/// The type GUID of a Kura pool partition, `8f3c2a71-5b9e-4d0c-a6e1-4b5552414653`, as GPT
/// stores it (the first three fields little-endian).
pub const KURA_POOL_TYPE: [u8; 16] = [
    0x71, 0x2a, 0x3c, 0x8f, 0x9e, 0x5b, 0x0c, 0x4d, 0xa6, 0xe1, 0x4b, 0x55, 0x52, 0x41, 0x46, 0x53,
];

/// The EFI system partition's type GUID, `c12a7328-f81f-11d2-ba4b-00a0c93ec93b`, as GPT stores it.
pub const ESP_TYPE: [u8; 16] = [
    0x28, 0x73, 0x2a, 0xc1, 0x1f, 0xf8, 0xd2, 0x11, 0xba, 0x4b, 0x00, 0xa0, 0xc9, 0x3e, 0xc9, 0x3b,
];

const SIGNATURE: &[u8; 8] = b"EFI PART";
const HEADER_SIZE: usize = 92;
const ENTRY_SIZE: usize = 128;
const ENTRY_COUNT: usize = 128;
/// The largest table [`find`] reads: 1024 entries of 128 bytes (128 KiB), whatever a header says.
const ENTRIES_MAX: u32 = 1024;
const TABLE_BYTES: usize = ENTRY_COUNT * ENTRY_SIZE;
const TABLE_SECTORS: u64 = (TABLE_BYTES / SECTOR) as u64;
/// Partitions start on a 1 MiB boundary.
const ALIGN: u64 = 1 << 20;
const SECTOR64: u64 = SECTOR as u64;

fn rd<const N: usize>(b: &[u8], at: usize) -> Result<[u8; N], GptError> {
    let end = at.checked_add(N).ok_or(GptError::Damaged)?;
    b.get(at..end)
        .and_then(|s| s.try_into().ok())
        .ok_or(GptError::Damaged)
}
fn rd32(b: &[u8], at: usize) -> Result<u32, GptError> {
    Ok(u32::from_le_bytes(rd(b, at)?))
}
fn rd64(b: &[u8], at: usize) -> Result<u64, GptError> {
    Ok(u64::from_le_bytes(rd(b, at)?))
}

/// A disk read where a range outside the disk means the table lies, not that the caller erred.
fn read_table(disk: &mut impl Disk, off: u64, len: usize) -> Result<Vec<u8>, GptError> {
    let mut buf = vec![0u8; len];
    match disk.read(off, &mut buf) {
        Ok(()) => Ok(buf),
        Err(DiskError::OutOfRange) => Err(GptError::Damaged),
        Err(e) => Err(GptError::Disk(e)),
    }
}

/// A header and its entries, once both CRCs and the layout have checked out.
struct Table {
    first_usable: u64,
    last_usable: u64,
    entries: Vec<u8>,
    entry_size: usize,
}

/// Reads and checks the header at `lba`; the entries it points at must pass their CRC too.
fn read_table_at(disk: &mut impl Disk, lba: u64, sectors: u64) -> Result<Table, GptError> {
    let raw = read_table(
        disk,
        lba.checked_mul(SECTOR64).ok_or(GptError::Damaged)?,
        SECTOR,
    )?;
    if raw.get(..8) != Some(&SIGNATURE[..]) {
        return Err(GptError::Damaged);
    }
    let size = rd32(&raw, 12)? as usize;
    if !(HEADER_SIZE..=SECTOR).contains(&size) {
        return Err(GptError::Damaged);
    }
    let mut head = raw.get(..size).ok_or(GptError::Damaged)?.to_vec();
    let crc = rd32(&head, 16)?;
    head.get_mut(16..20).ok_or(GptError::Damaged)?.fill(0);
    if crc32(&head) != crc || rd64(&head, 24)? != lba {
        return Err(GptError::Damaged);
    }
    let first_usable = rd64(&head, 40)?;
    let last_usable = rd64(&head, 48)?;
    let entries_lba = rd64(&head, 72)?;
    let count = rd32(&head, 80)?;
    let entry_size = rd32(&head, 84)?;
    let entries_crc = rd32(&head, 88)?;
    if count > ENTRIES_MAX
        || !(128..=512).contains(&entry_size)
        || !entry_size.is_power_of_two()
        || first_usable > last_usable
        || last_usable >= sectors
    {
        return Err(GptError::Damaged);
    }
    let bytes = (count as usize)
        .checked_mul(entry_size as usize)
        .ok_or(GptError::Damaged)?;
    let span = (bytes as u64).div_ceil(SECTOR64);
    let table_end = entries_lba.checked_add(span).ok_or(GptError::Damaged)?;
    if table_end > sectors {
        return Err(GptError::Damaged);
    }
    let padded = usize::try_from(span * SECTOR64).map_err(|_| GptError::Damaged)?;
    let mut entries = read_table(disk, entries_lba * SECTOR64, padded)?;
    entries.truncate(bytes);
    if crc32(&entries) != entries_crc {
        return Err(GptError::Damaged);
    }
    Ok(Table {
        first_usable,
        last_usable,
        entries,
        entry_size: entry_size as usize,
    })
}

/// The byte start and length of the first partition of type `ty`, from the primary GPT or, if
/// that is not intact, the backup.
pub fn find(disk: &mut impl Disk, ty: &[u8; 16]) -> Result<Option<(u64, u64)>, GptError> {
    let table = load(disk)?;
    for entry in table.entries.chunks_exact(table.entry_size) {
        let kind: [u8; 16] = rd(entry, 0)?;
        if kind == [0; 16] || kind != *ty {
            continue;
        }
        return span(&table, entry).map(Some);
    }
    Ok(None)
}

/// The primary table, or the backup when the primary is not intact.
fn load(disk: &mut impl Disk) -> Result<Table, GptError> {
    let size = disk.size();
    let sectors = size / SECTOR64;
    if sectors < 2 {
        return Err(GptError::NoGpt);
    }
    let mut any = false;
    let mut mbr = [0u8; SECTOR];
    disk.read(0, &mut mbr)?;
    any |= mbr[510] == 0x55 && mbr[511] == 0xAA;
    let backup_lba = sectors - 1;
    for lba in [1, backup_lba] {
        let mut head = [0u8; SECTOR];
        disk.read(lba * SECTOR64, &mut head)?;
        any |= head.get(..8) == Some(&SIGNATURE[..]);
    }
    if !any {
        return Err(GptError::NoGpt);
    }
    match read_table_at(disk, 1, sectors) {
        Ok(t) => Ok(t),
        Err(GptError::Damaged) => read_table_at(disk, backup_lba, sectors),
        Err(e) => Err(e),
    }
}

/// An entry's byte start and length, checked against the usable range.
fn span(table: &Table, entry: &[u8]) -> Result<(u64, u64), GptError> {
    let first = rd64(entry, 32)?;
    let last = rd64(entry, 40)?;
    if first > last || first < table.first_usable || last > table.last_usable {
        return Err(GptError::Damaged);
    }
    let start = first.checked_mul(SECTOR64).ok_or(GptError::Damaged)?;
    let len = (last - first + 1)
        .checked_mul(SECTOR64)
        .ok_or(GptError::Damaged)?;
    Ok((start, len))
}

/// Every partition of the GPT, in table order: its type and its byte start and length, from
/// the primary GPT or, if that is not intact, the backup. A partition outside the usable range
/// (or ending before it starts) is `Damaged`; overlaps are the caller's to judge.
pub fn partitions(disk: &mut impl Disk) -> Result<Vec<([u8; 16], u64, u64)>, GptError> {
    let table = load(disk)?;
    let mut out = Vec::new();
    for entry in table.entries.chunks_exact(table.entry_size) {
        let kind: [u8; 16] = rd(entry, 0)?;
        if kind == [0; 16] {
            continue;
        }
        let (start, len) = span(&table, entry)?;
        out.push((kind, start, len));
    }
    Ok(out)
}

/// Writes a GPT with one partition of type `ty` on a blank `disk` and returns its byte start
/// and length. The partition starts on a 1 MiB boundary and ends before the backup entries
/// (rounded down to a whole [`BLOCK`]).
pub fn write_one(
    disk: &mut impl Disk,
    ty: &[u8; 16],
    part_guid: [u8; 16],
    disk_guid: [u8; 16],
) -> Result<(u64, u64), GptError> {
    let size = disk.size();
    if !size.is_multiple_of(SECTOR64) {
        return Err(DiskError::Unaligned.into());
    }
    let sectors = size / SECTOR64;
    // MBR + header + entries in front, entries + header behind.
    let first_usable = 2 + TABLE_SECTORS;
    let last_usable = sectors
        .checked_sub(TABLE_SECTORS + 2)
        .ok_or(DiskError::OutOfRange)?;
    let backup_entries_lba = last_usable + 1;
    let start = ALIGN;
    let end = (backup_entries_lba * SECTOR64) / BLOCK as u64 * BLOCK as u64;
    if start < first_usable * SECTOR64 || end <= start {
        return Err(DiskError::OutOfRange.into());
    }
    let len = end - start;

    let mut entries = [0u8; TABLE_BYTES];
    entries[0..16].copy_from_slice(ty);
    entries[16..32].copy_from_slice(&part_guid);
    entries[32..40].copy_from_slice(&(start / SECTOR64).to_le_bytes());
    entries[40..48].copy_from_slice(&((end / SECTOR64) - 1).to_le_bytes());
    let entries_crc = crc32(&entries);

    let header = |my_lba: u64, other_lba: u64, entries_lba: u64| {
        let mut h = [0u8; SECTOR];
        h[0..8].copy_from_slice(SIGNATURE);
        h[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
        h[12..16].copy_from_slice(&(HEADER_SIZE as u32).to_le_bytes());
        h[24..32].copy_from_slice(&my_lba.to_le_bytes());
        h[32..40].copy_from_slice(&other_lba.to_le_bytes());
        h[40..48].copy_from_slice(&first_usable.to_le_bytes());
        h[48..56].copy_from_slice(&last_usable.to_le_bytes());
        h[56..72].copy_from_slice(&disk_guid);
        h[72..80].copy_from_slice(&entries_lba.to_le_bytes());
        h[80..84].copy_from_slice(&(ENTRY_COUNT as u32).to_le_bytes());
        h[84..88].copy_from_slice(&(ENTRY_SIZE as u32).to_le_bytes());
        h[88..92].copy_from_slice(&entries_crc.to_le_bytes());
        let crc = crc32(&h[..HEADER_SIZE]);
        h[16..20].copy_from_slice(&crc.to_le_bytes());
        h
    };
    let backup_lba = sectors - 1;

    // The protective MBR: one partition of type 0xEE covering the disk.
    let mut mbr = [0u8; SECTOR];
    mbr[446..450].copy_from_slice(&[0x00, 0x00, 0x02, 0x00]);
    mbr[450] = 0xEE;
    mbr[451..454].copy_from_slice(&[0xFF, 0xFF, 0xFF]);
    mbr[454..458].copy_from_slice(&1u32.to_le_bytes());
    let covered = u32::try_from(sectors - 1).unwrap_or(u32::MAX);
    mbr[458..462].copy_from_slice(&covered.to_le_bytes());
    mbr[510] = 0x55;
    mbr[511] = 0xAA;

    // Backup first, flushed, then the primary: a cut in between leaves one intact copy.
    disk.write(backup_entries_lba * SECTOR64, &entries)?;
    disk.write(
        backup_lba * SECTOR64,
        &header(backup_lba, 1, backup_entries_lba),
    )?;
    disk.flush()?;
    disk.write(0, &mbr)?;
    disk.write(2 * SECTOR64, &entries)?;
    disk.write(SECTOR64, &header(1, backup_lba, 2))?;
    disk.flush()?;
    Ok((start, len))
}
