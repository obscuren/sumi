//! The export disk: what the probe finds and refuses, and volumes recovery must not trust.

use super::*;
use export::{OpenRefusal, probe};
use sumi_fat::{CheckReason, Device, Volume};
use sumi_kurafs::gpt::{KURA_POOL_TYPE, write_one};
use sumi_kurafs::sim::SimDisk;

fn refusal(dev: &mut MemDevice) -> OpenRefusal {
    match FatDestination::open(dev, Rule::UTC) {
        Err(e) => e,
        Ok(_) => panic!("opened"),
    }
}

#[test]
fn a_dirty_volume_is_not_written_but_can_be_checked() {
    let mut dev = fresh();
    {
        let mut vol = Volume::open(&mut dev).unwrap();
        let root = vol.root();
        fat::put(&mut vol, root, "x", b"y", 10);
        vol.flush().unwrap();
        // Never closed: the clean bit stays clear.
        let _ = vol.into_device();
    }
    let writes = dev.writes;
    let e = refusal(&mut dev);
    assert_eq!(e, OpenRefusal::NeedsCheck(CheckReason::Dirty));
    assert!(e.message().contains("not closed cleanly"));
    assert!(e.message().contains("export again"));
    // Opened to check: reads work, every change is refused, and nothing is written.
    let mut d = FatDestination::open_to_check(&mut dev, Rule::UTC).unwrap();
    assert!(d.read_only());
    let root = d.root();
    assert_eq!(d.lookup(root, "X").unwrap().map(|e| e.len), Some(1));
    assert_eq!(
        d.create_dir(root, "new", NOW).err(),
        Some(export::DestFault::ReadOnly)
    );
    let c = export::check(&mut d, &job(Vec::new())).unwrap();
    assert_eq!(c, export::Checked::default(), "no record of this job");
    drop(d);
    assert_eq!(dev.writes, writes);
    // A clean volume opens to check too, read-only.
    let mut clean = fresh();
    assert!(
        FatDestination::open_to_check(&mut clean, Rule::UTC)
            .unwrap()
            .read_only()
    );
}

#[test]
fn a_volume_whose_fat_copies_disagree_is_refused_with_the_reexport_message() {
    let mut dev = fresh();
    let p = mkfs::Params::new(fat::SMALL, 1);
    let l = mkfs::layout(&p);
    // Entry 100 of the second FAT only.
    let at = (u64::from(p.reserved) + u64::from(l.fat_sectors)) as usize * 512 + 400;
    dev.data[at..at + 4].copy_from_slice(&0x0FFF_FFFFu32.to_le_bytes());
    let e = refusal(&mut dev);
    assert_eq!(e, OpenRefusal::ReExport(CheckReason::FatMismatch));
    assert!(e.message().contains("disagree"));
    assert!(e.message().contains("export again"));
    // Not opened to check either, dirty or not.
    for dirty in [false, true] {
        if dirty {
            let fat0 = usize::from(p.reserved) * 512 + 4;
            dev.data[fat0 + 3] &= !0x08;
        }
        assert!(matches!(
            FatDestination::open_to_check(&mut dev, Rule::UTC),
            Err(OpenRefusal::ReExport(CheckReason::FatMismatch))
        ));
    }
    // Nothing was written by the refusal.
    assert_eq!(dev.writes, 0);
}

#[test]
fn a_kura_pool_is_never_an_export_disk() {
    // A raw pool label at the start, and at the end.
    for end in [false, true] {
        let mut dev = fresh();
        let at = if end { dev.data.len() - 4096 } else { 0 };
        dev.data[at..at + 8].copy_from_slice(&sumi_kurafs::format::LABEL_MAGIC);
        assert_eq!(refusal(&mut dev), OpenRefusal::KuraPool, "end {end}");
    }
    // A GPT with a Kura partition (installation media is one, Q15).
    let mut sd = SimDisk::new(64 << 20);
    write_one(&mut sd, &KURA_POOL_TYPE, [1; 16], [2; 16]).unwrap();
    let mut dev = MemDevice::new(sd.image().to_vec());
    assert_eq!(probe(&mut dev), Err(OpenRefusal::KuraPool));
    assert_eq!(dev.writes, 0);
}

#[test]
fn a_blank_disk_is_not_formatted() {
    let mut dev = MemDevice::new(vec![0u8; 8 << 20]);
    assert_eq!(refusal(&mut dev), OpenRefusal::NotFat32);
    assert_eq!(dev.writes, 0);
    assert!(refusal(&mut dev).message().contains("never formats"));
}

/// A disk with an MBR whose entries are `(type, first LBA, sectors)`, and a FAT32 volume
/// formatted in the first FAT32 entry.
fn mbr_disk(parts: &[(u8, u32, u32)]) -> MemDevice {
    let total = 40u64 << 20;
    let mut img = vec![0u8; total as usize];
    for (i, &(ty, lba, n)) in parts.iter().enumerate() {
        let e = 446 + 16 * i;
        img[e + 4] = ty;
        img[e + 8..e + 12].copy_from_slice(&lba.to_le_bytes());
        img[e + 12..e + 16].copy_from_slice(&n.to_le_bytes());
    }
    img[510] = 0x55;
    img[511] = 0xAA;
    if let Some(&(_, lba, n)) = parts
        .iter()
        .find(|p| p.0 == 0x0C && u64::from(p.1 + p.2) * 512 <= total)
    {
        let vol = mkfs::image(u64::from(n) * 512, 1);
        let at = lba as usize * 512;
        img[at..at + vol.len()].copy_from_slice(&vol);
    }
    MemDevice::new(img)
}

#[test]
fn the_one_fat32_partition_of_an_mbr_is_found_and_written_inside_its_bounds() {
    let n = (fat::SMALL / 512) as u32;
    let mut dev = mbr_disk(&[(0x83, 2048 + n, 2048), (0x0C, 2048, n)]);
    assert_eq!(probe(&mut dev), Ok((2048 * 512, u64::from(n) * 512)));
    let before = dev.data.clone();
    let (mut src, sels) = world(&[("a", pattern(1, 3000))]);
    let r = export(&mut dev, &mut src, &job(sels));
    assert!(r.complete(), "{r:#?}");
    // Nothing outside the partition changed.
    let (s, e) = (2048 * 512, (2048 + n as usize) * 512);
    assert_eq!(dev.data[..s], before[..s]);
    assert_eq!(dev.data[e..], before[e..]);
    let part = MemDevice::new(dev.data[s..e].to_vec());
    let o = check(&part);
    o.assert_clean();
    assert_eq!(o.file("/Recovered/a"), Some(pattern(1, 3000)));
    assert!(part.size() > 0);
}

#[test]
fn ambiguous_partitions_are_refused() {
    let n = (fat::SMALL / 512) as u32;
    // Overlapping.
    let mut dev = mbr_disk(&[(0x0C, 2048, n), (0x83, 4096, 100)]);
    assert_eq!(probe(&mut dev), Err(OpenRefusal::Ambiguous));
    // Two FAT32 partitions.
    let mut dev = mbr_disk(&[(0x0C, 2048, 20_000), (0x0B, 30_000, 20_000)]);
    assert_eq!(probe(&mut dev), Err(OpenRefusal::Ambiguous));
    // Past the end of the disk.
    let mut dev = mbr_disk(&[(0x0C, 2048, 200_000)]);
    assert_eq!(probe(&mut dev), Err(OpenRefusal::Ambiguous));
    // No FAT32 partition at all.
    let mut dev = mbr_disk(&[(0x83, 2048, 100)]);
    assert_eq!(probe(&mut dev), Err(OpenRefusal::NotFat32));
    // A protective MBR without a GPT.
    let mut dev = mbr_disk(&[(0xEE, 1, 1000)]);
    assert_eq!(probe(&mut dev), Err(OpenRefusal::Ambiguous));
}

#[test]
fn the_whole_device_is_the_volume_when_a_boot_sector_is_at_byte_zero() {
    let mut dev = fresh();
    let len = dev.data.len() as u64;
    assert_eq!(probe(&mut dev), Ok((0, len)));
}

/// A GPT disk with one basic data partition (`write_one`), plus a second entry of type `ty`
/// whose first and last LBAs are `at(first, last)` of the first partition's, in both tables.
fn gpt_plus(ty: [u8; 16], at: impl Fn(u64, u64) -> (u64, u64)) -> MemDevice {
    gpt_with(ty, |f, l| {
        let (a, b) = at(f, l);
        (a, b, l)
    })
}

/// As [`gpt_plus`], `at` also giving the first partition's new last LBA.
fn gpt_with(ty: [u8; 16], at: impl Fn(u64, u64) -> (u64, u64, u64)) -> MemDevice {
    let mut sd = SimDisk::new(64 << 20);
    write_one(&mut sd, &BASIC, [1; 16], [2; 16]).unwrap();
    let mut img = sd.image().to_vec();
    let sectors = img.len() / 512;
    for lba in [1usize, sectors - 1] {
        let h = lba * 512;
        let u32_at = |img: &[u8], o: usize| u32::from_le_bytes(img[o..o + 4].try_into().unwrap());
        let hs = u32_at(&img, h + 12) as usize;
        let t = u64::from_le_bytes(img[h + 72..h + 80].try_into().unwrap()) as usize * 512;
        let n = u32_at(&img, h + 80) as usize;
        let es = u32_at(&img, h + 84) as usize;
        let first = u64::from_le_bytes(img[t + 32..t + 40].try_into().unwrap());
        let last = u64::from_le_bytes(img[t + 40..t + 48].try_into().unwrap());
        let (a, b, first_last) = at(first, last);
        img[t + 40..t + 48].copy_from_slice(&first_last.to_le_bytes());
        let e = t + es;
        img[e..e + 16].copy_from_slice(&ty);
        img[e + 16..e + 32].copy_from_slice(&[3; 16]);
        img[e + 32..e + 40].copy_from_slice(&a.to_le_bytes());
        img[e + 40..e + 48].copy_from_slice(&b.to_le_bytes());
        let ec = crc32(&img[t..t + n * es]);
        img[h + 88..h + 92].copy_from_slice(&ec.to_le_bytes());
        img[h + 16..h + 20].copy_from_slice(&[0; 4]);
        let hc = crc32(&img[h..h + hs]);
        img[h + 16..h + 20].copy_from_slice(&hc.to_le_bytes());
    }
    MemDevice::new(img)
}

#[test]
fn gpt_partitions_that_overlap_are_ambiguous() {
    const OTHER: [u8; 16] = [7; 16];
    // Another kind of partition inside the basic data one.
    let mut dev = gpt_plus(OTHER, |f, l| (f + 8, l - 8));
    assert_eq!(probe(&mut dev), Err(OpenRefusal::Ambiguous));
    // A second basic data partition over the first's second half.
    let mut dev = gpt_plus(BASIC, |f, l| (f + (l - f) / 2 + 1, l));
    assert_eq!(probe(&mut dev), Err(OpenRefusal::Ambiguous));
    // A disjoint partition of another kind: the one basic data partition is found.
    let mut sd = SimDisk::new(64 << 20);
    let one = write_one(&mut sd, &BASIC, [1; 16], [2; 16]).unwrap();
    let mut dev = gpt_plus(OTHER, |f, _| (f - 1024, f - 1));
    assert_eq!(probe(&mut dev), Ok(one));
}

#[test]
fn a_gpt_beside_a_boot_sector_at_byte_zero_is_ambiguous() {
    // A whole-disk FAT volume over a disk that kept its backup GPT header at the end.
    let mut dev = fresh();
    let mut sd = SimDisk::new(dev.data.len() as u64);
    write_one(&mut sd, &BASIC, [1; 16], [2; 16]).unwrap();
    // The backup table and header: the last 33 sectors, intact.
    let n = dev.data.len();
    dev.data[n - 33 * 512..].copy_from_slice(&sd.image()[n - 33 * 512..]);
    let e = probe(&mut dev).unwrap_err();
    assert_eq!(e, OpenRefusal::Ambiguous);
    assert!(
        e.message()
            .contains("a partition table and a volume at the start")
    );
}

#[test]
fn the_one_basic_data_partition_of_a_gpt_is_found() {
    let mut sd = SimDisk::new(64 << 20);
    let one = write_one(&mut sd, &BASIC, [1; 16], [2; 16]).unwrap();
    let mut dev = MemDevice::new(sd.image().to_vec());
    assert_eq!(probe(&mut dev), Ok(one));
}

#[test]
fn two_disjoint_basic_data_partitions_are_ambiguous() {
    let mut dev = gpt_with(BASIC, |f, l| {
        let mid = f + (l - f) / 2;
        (mid + 1, l, mid)
    });
    assert_eq!(probe(&mut dev), Err(OpenRefusal::Ambiguous));
}
