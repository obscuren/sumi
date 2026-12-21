//! The second 6K-4 review's cases: damage on the export disk, the staging numbers a record
//! holds, the cleanup paths, the probe's details and what refused files count for.

use super::*;
use export::{LeftReason, OpenRefusal, Outcome, Refusal, Stop, probe};
use sumi_kurafs::gpt::write_one;
use sumi_kurafs::sim::SimDisk;

/// Zeroes the first cluster of the one short entry named `short11` (a directory when `dir`).
fn break_entry(dev: &mut MemDevice, short11: &[u8; 11], dir: bool) {
    let img = &mut dev.data;
    let mut hits = 0;
    let mut i = 0;
    while i + 32 <= img.len() {
        if &img[i..i + 11] == short11 && (img[i + 11] & 0x10 != 0) == dir {
            img[i + 20] = 0;
            img[i + 21] = 0;
            img[i + 26] = 0;
            img[i + 27] = 0;
            hits += 1;
        }
        i += 32;
    }
    assert_eq!(hits, 1);
}

fn folder_names(dev: &MemDevice) -> Vec<String> {
    let prefix = format!("/Recovered/{FOLDER}/");
    files_below(&oracle(dev), &prefix)
        .keys()
        .map(|k| k[prefix.len()..].to_string())
        .collect()
}

fn left_names(r: &[export::Left], why: &LeftReason) -> Vec<String> {
    r.iter()
        .filter(|l| &l.why == why)
        .map(|l| l.name.clone())
        .collect()
}

// ---- damage on the export disk ---------------------------------------------------------

#[test]
fn a_published_file_damaged_since_counts_nothing_and_the_disk_takes_no_writes() {
    let c = pattern(7, 2000);
    let (mut src, sels) = world(&[("Xylophone.txt", c), ("b", pattern(2, 100))]);
    let j = job(sels);
    let mut dev = fresh();
    assert!(export(&mut dev, &mut src, &j).complete());
    break_entry(&mut dev, b"XYLOPH~1TXT", false);
    let before = dev.data.clone();
    let mut d = open(&mut dev);
    let c = export::check(&mut d, &j).expect("damage is not a lost disk");
    assert!(c.damaged);
    assert_eq!(c.kept.len(), 1, "{c:#?}");
    assert_eq!(c.kept[0].name, "b");
    assert_eq!(c.lost.len(), 1);
    assert_eq!(c.lost[0].name, "Xylophone.txt");
    assert_eq!(
        left_names(&c.left, &LeftReason::Unreadable),
        ["Xylophone.txt"]
    );
    drop(d);
    let r = export(&mut dev, &mut src, &j);
    assert_eq!(r.stopped, Some(Stop::DestinationDamaged));
    let text = r
        .left
        .iter()
        .find(|l| l.text().contains("does not read"))
        .unwrap()
        .text();
    assert!(
        text.contains("Preserve earlier copies and use another disk"),
        "{text}"
    );
    assert!(!text.contains("checker"), "{text}");
    assert_eq!(dev.data, before, "nothing is written to a damaged disk");
}

#[test]
fn a_damaged_lookalike_is_left_and_named_and_the_disk_takes_no_writes() {
    let c = pattern(7, 2000);
    let (mut src, sels) = world(&[("Xylophone.txt", c)]);
    let j = job(sels);
    let mut dev = fresh();
    assert!(export(&mut dev, &mut src, &j).complete());
    rm(&mut dev, &["Recovered"], "Xylophone.txt");
    plant(&mut dev, &["Recovered"], "X~1.TXT", &pattern(8, 2000));
    break_entry(&mut dev, b"X~1     TXT", false);
    let before = dev.data.clone();
    let mut d = open(&mut dev);
    let p = export::prepare(&mut d, &j).expect("a user's broken file never stops the job");
    assert!(p.damaged);
    assert_eq!(left_names(&p.left, &LeftReason::Unreadable), ["X~1.TXT"]);
    assert_eq!(p.plan.len(), 1, "the lost file is planned again");
    let r = export::execute(&mut src, d, &j, p);
    assert_eq!(r.stopped, Some(Stop::DestinationDamaged));
    assert_eq!(r.files[0].outcome, Outcome::NotAttempted);
    assert_eq!(dev.data, before);
}

#[test]
fn a_damaged_directory_refuses_what_goes_into_it_and_the_rest_is_planned() {
    let mut dev = fresh();
    plant(&mut dev, &["Recovered", "sub"], "theirs", b"user data");
    break_entry(&mut dev, b"SUB        ", true);
    let before = dev.data.clone();
    let (mut src, sels) = world(&[
        ("sub/x", pattern(1, 100)),
        ("sub/deeper/y", pattern(2, 100)),
        ("z", pattern(3, 100)),
    ]);
    let j = job(sels);
    let mut d = open(&mut dev);
    let p = export::prepare(&mut d, &j).expect("a damaged directory never stops the plan");
    assert!(p.damaged);
    let refused: Vec<_> = p.plan.iter().map(|pl| pl.refused).collect();
    assert_eq!(
        refused,
        [
            Some(Refusal::DamagedDirectory),
            Some(Refusal::DamagedDirectory),
            None
        ]
    );
    let r = export::execute(&mut src, d, &j, p);
    assert_eq!(r.stopped, Some(Stop::DestinationDamaged));
    assert_eq!(
        r.files[0].outcome,
        Outcome::Refused(Refusal::DamagedDirectory)
    );
    assert_eq!(r.files[2].outcome, Outcome::NotAttempted);
    assert_eq!(dev.data, before);
}

#[test]
fn damage_found_while_exporting_stops_the_job_and_keeps_what_was_published() {
    // b's staging file (number 2) does not read back; the disk then refuses every change,
    // as `sumi-fat` does after damage.
    let (mut src, sels) = world(&[
        ("a", pattern(1, 3000)),
        ("b", pattern(2, 3000)),
        ("c", pattern(3, 3000)),
    ]);
    let mut j = job(sels);
    j.options.batch_files = 1;
    let mut dev = fresh();
    let r = spy_export(&mut dev, &mut src, &j, |s| {
        s.damage_on_read = Some("00000002.TMP")
    });
    assert_eq!(r.stopped, Some(Stop::DestinationDamaged));
    assert_eq!(r.files[0].outcome, Outcome::Exported);
    assert_eq!(r.files[1].outcome, Outcome::VerifyFailed);
    assert_eq!(
        r.files[2].outcome,
        Outcome::NotAttempted,
        "c is never tried"
    );
}

// ---- the staging numbers a record holds ------------------------------------------------

/// A disk whose newest record is open: the job stopped (a lost source) right after the
/// record that reserves the first batch's staging numbers, `1..1 + 2 * 64 + 64`.
fn open_record_disk() -> (MemDevice, Job, std::ops::Range<u64>) {
    let (mut src, sels) = world(&[("a", pattern(1, 100)), ("b", pattern(2, 100))]);
    src.lost_after = Some(0);
    let j = job(sels);
    let mut dev = fresh();
    let r = export(&mut dev, &mut src, &j);
    assert!(matches!(r.stopped, Some(Stop::SourceLost(_))), "{r:#?}");
    assert_eq!(folder_names(&dev), ["00000001.REC"]);
    // Batch of 64 files: two staging numbers each and 64 more (`RESERVE_SLACK`).
    (dev, j, 1..1 + 2 * 64 + 64)
}

#[test]
fn only_staging_files_inside_the_reservation_are_the_jobs() {
    let (mut dev, j, res) = open_record_disk();
    let name = |n: u64| format!("{n:08}.TMP");
    let inside = [res.start, res.end - 1];
    let outside = [res.start - 1, res.end, res.end + 1000];
    for n in inside.iter().chain(&outside) {
        plant(&mut dev, &["Recovered", FOLDER], &name(*n), b"?");
    }
    let (mut src, _) = world(&[("a", pattern(1, 100)), ("b", pattern(2, 100))]);
    let r = export(&mut dev, &mut src, &j);
    assert!(r.complete(), "{r:#?}");
    let names = folder_names(&dev);
    for n in inside {
        assert!(
            !names.contains(&name(n)),
            "{} is the job's: {names:?}",
            name(n)
        );
    }
    let left = left_names(&r.left, &LeftReason::UnrecordedStaging);
    for n in outside {
        assert!(
            names.contains(&name(n)),
            "{} is not the job's: {names:?}",
            name(n)
        );
        assert!(left.contains(&name(n)), "{left:?}");
    }
}

#[test]
fn files_named_like_a_finished_jobs_staging_are_left() {
    // A finished one-file job used staging number 1; its closed record reserves nothing.
    let (mut src, sels) = world(&[("a", pattern(1, 1000))]);
    let j = job(sels);
    let mut dev = fresh();
    assert!(export(&mut dev, &mut src, &j).complete());
    plant(&mut dev, &["Recovered", FOLDER], "00000001.TMP", b"mine");
    plant(
        &mut dev,
        &["Recovered", FOLDER],
        "00000002.TMP",
        b"mine too",
    );
    let r = export(&mut dev, &mut src, &j);
    assert!(r.complete(), "{r:#?}");
    let names = folder_names(&dev);
    assert!(names.contains(&"00000001.TMP".into()), "{names:?}");
    assert!(names.contains(&"00000002.TMP".into()), "{names:?}");
    assert_eq!(
        left_names(&r.left, &LeftReason::UnrecordedStaging),
        ["00000001.TMP", "00000002.TMP"]
    );
}

#[test]
fn a_reservation_after_files_left_starts_past_them() {
    let (mut src, sels) = world(&[("a", pattern(1, 100))]);
    let j = job(sels);
    let mut dev = fresh();
    assert!(export(&mut dev, &mut src, &j).complete());
    plant(&mut dev, &["Recovered", FOLDER], "00000005.TMP", b"left");
    // A second job run with one more file stops (lost source) after its first reservation.
    let (mut src2, sels2) = world(&[("a", pattern(1, 100)), ("b", pattern(2, 100))]);
    src2.lost_after = Some(0);
    let j2 = job(sels2);
    let r = export(&mut dev, &mut src2, &j2);
    assert!(matches!(r.stopped, Some(Stop::SourceLost(_))));
    // Its reservation must not have covered the file left, or this run would remove it.
    let (mut src3, _) = world(&[("a", pattern(1, 100)), ("b", pattern(2, 100))]);
    let r = export(&mut dev, &mut src3, &j2);
    assert!(r.complete(), "{r:#?}");
    assert!(folder_names(&dev).contains(&"00000005.TMP".into()));
    assert_eq!(
        left_names(&r.left, &LeftReason::UnrecordedStaging),
        ["00000005.TMP"]
    );
}

#[test]
fn numbers_spent_on_failed_files_are_reserved_again_before_they_run_out() {
    // Batches of one file: a reservation holds 2 + 64 numbers. Each failing file spends one;
    // a partial pair then needs two. Whatever is left when the pair comes, the job reserves
    // again in time.
    for failing in 60..=67u64 {
        let mut files: Vec<(String, Vec<u8>)> = (0..failing)
            .map(|i| (format!("f{i:03}"), pattern(i, 10)))
            .collect();
        files.push(("pair".into(), pattern(500, 3000)));
        files.push(("good".into(), pattern(501, 100)));
        let refs: Vec<(&str, Vec<u8>)> =
            files.iter().map(|(n, d)| (n.as_str(), d.clone())).collect();
        let (mut src, sels) = world(&refs);
        for i in 0..failing {
            src.files.get_mut(&(10 + i)).unwrap().fault = Some(SourceFault::NotFound);
        }
        src.files.get_mut(&(10 + failing)).unwrap().unreadable = vec![0..512];
        let mut j = job(sels);
        j.options.best_effort = true;
        j.options.batch_files = 1;
        let mut dev = fresh();
        let r = export(&mut dev, &mut src, &j);
        assert_eq!(r.stopped, None, "{failing} failing: {:?}", r.stopped);
        let n = failing as usize;
        assert!(matches!(r.files[n].outcome, Outcome::Partial { .. }));
        assert_eq!(r.files[n + 1].outcome, Outcome::Exported);
    }
}

// ---- cleanup paths ---------------------------------------------------------------------

fn spy_export(
    dev: &mut MemDevice,
    src: &mut FakeSource,
    j: &Job,
    set: impl FnOnce(&mut Spy),
) -> Report {
    let mut spy = Spy::new(open(dev));
    set(&mut spy);
    let p = export::prepare(&mut spy, j).unwrap();
    export::execute(src, spy, j, p)
}

#[test]
fn a_partial_whose_rename_fails_takes_its_report_and_staging_with_it() {
    let (mut src, sels) = world(&[("bad", pattern(1, 3000)), ("ok", pattern(2, 100))]);
    src.files.get_mut(&10).unwrap().unreadable = vec![0..512];
    let mut j = job(sels);
    j.options.best_effort = true;
    let mut dev = fresh();
    let r = spy_export(&mut dev, &mut src, &j, |s| {
        s.fail_rename = Some((".partial", export::DestFault::DirectoryFull))
    });
    assert_eq!(r.stopped, None);
    assert_eq!(
        r.files[0].outcome,
        Outcome::DestinationError(export::DestFault::DirectoryFull)
    );
    assert_eq!(r.files[1].outcome, Outcome::Exported);
    let got = files_below(&oracle(&dev), "/Recovered");
    assert!(
        !got.contains_key("/Recovered/bad.damage.txt"),
        "{:?}",
        got.keys()
    );
    assert!(!got.keys().any(|k| is_staging(k)), "{:?}", got.keys());
}

#[test]
fn a_report_whose_rename_fails_takes_both_staging_files_with_it() {
    let (mut src, sels) = world(&[("bad", pattern(1, 3000))]);
    src.files.get_mut(&10).unwrap().unreadable = vec![0..512];
    let mut j = job(sels);
    j.options.best_effort = true;
    let mut dev = fresh();
    let r = spy_export(&mut dev, &mut src, &j, |s| {
        s.fail_rename = Some((".damage.txt", export::DestFault::DirectoryFull))
    });
    assert_eq!(
        r.files[0].outcome,
        Outcome::DestinationError(export::DestFault::DirectoryFull)
    );
    let got = files_below(&oracle(&dev), "/Recovered");
    assert!(!got.keys().any(|k| is_staging(k)), "{:?}", got.keys());
    assert!(!got.keys().any(|k| k.contains("bad")), "{:?}", got.keys());
}

#[test]
fn a_file_whose_rename_fails_takes_its_staging_file_with_it() {
    let (mut src, sels) = world(&[("a.txt", pattern(1, 300)), ("b", pattern(2, 100))]);
    let j = job(sels);
    let mut dev = fresh();
    let r = spy_export(&mut dev, &mut src, &j, |s| {
        s.fail_rename = Some(("a.txt", export::DestFault::DirectoryFull))
    });
    assert_eq!(
        r.files[0].outcome,
        Outcome::DestinationError(export::DestFault::DirectoryFull)
    );
    assert_eq!(r.files[1].outcome, Outcome::Exported);
    let got = files_below(&oracle(&dev), "/Recovered");
    assert!(!got.keys().any(|k| is_staging(k)), "{:?}", got.keys());
}

#[test]
fn an_unexpected_answer_stops_the_job_as_a_loss() {
    // A destination answering what the export never expects of it (Kura: `NotEmpty`, `Busy`,
    // `Invalid`) stops the job: nothing more is written, and what was renamed is unconfirmed.
    let (mut src, sels) = world(&[("a.txt", pattern(1, 300)), ("b", pattern(2, 100))]);
    let j = job(sels);
    let mut dev = fresh();
    let r = spy_export(&mut dev, &mut src, &j, |s| {
        s.fail_rename = Some(("a.txt", export::DestFault::Unexpected))
    });
    assert_eq!(
        r.stopped,
        Some(Stop::DestinationLost(export::DestFault::Unexpected))
    );
    assert!(
        r.files.iter().all(|f| f.outcome != Outcome::Exported),
        "{r:#?}"
    );
}

#[test]
fn no_room_for_the_batch_record_takes_the_batch_back() {
    let (mut src, sels) = world(&[("a", pattern(1, 300)), ("b", pattern(2, 100))]);
    let j = job(sels);
    let mut dev = fresh();
    // Record 1 reserves the first batch's numbers; record 2 would name the batch.
    let r = spy_export(&mut dev, &mut src, &j, |s| {
        s.fail_record = Some((2, export::DestFault::NoSpace))
    });
    assert_eq!(r.stopped, Some(Stop::NoSpaceForRecord));
    assert_eq!(r.files[0].outcome, Outcome::NoSpace);
    assert_eq!(r.files[1].outcome, Outcome::NoSpace);
    let got = files_below(&oracle(&dev), "/Recovered");
    assert!(!got.keys().any(|k| is_staging(k)), "{:?}", got.keys());
    assert!(!got.contains_key("/Recovered/a"));
}

// ---- refused files count for nothing ---------------------------------------------------

#[test]
fn refused_files_count_in_neither_the_warnings_nor_the_bytes() {
    let (mut src, mut sels) = world(&[("a", pattern(1, 300))]);
    let mut big = sel("big", 90, 5 << 30);
    big.private = true;
    big.uid = 2000;
    src.files.insert(
        90,
        FakeFile {
            never_read: true,
            ..Default::default()
        },
    );
    let mut dup = sels[0].clone();
    dup.private = true;
    dup.uid = 2000;
    sels.push(big);
    sels.push(dup);
    let j = job(sels);
    let mut dev = fresh();
    let mut d = open(&mut dev);
    let p = export::prepare(&mut d, &j).unwrap();
    assert_eq!(p.plan[1].refused, Some(Refusal::TooLarge));
    assert_eq!(p.plan[2].refused, Some(Refusal::Duplicate));
    assert_eq!(p.warnings.private_files, 0);
    assert_eq!(p.warnings.other_owners, 0);
    assert_eq!(p.bytes, d.bytes_for(300));
    let r = export::execute(&mut src, d, &j, p);
    assert_eq!(r.files[0].outcome, Outcome::Exported);
}

// ---- probe details ---------------------------------------------------------------------

#[test]
fn a_kura_label_at_a_basic_data_partitions_start_is_a_pool() {
    let mut sd = SimDisk::new(64 << 20);
    let (start, _) = write_one(&mut sd, &BASIC, [1; 16], [2; 16]).unwrap();
    let mut img = sd.image().to_vec();
    let at = start as usize;
    img[at..at + 8].copy_from_slice(&sumi_kurafs::format::LABEL_MAGIC[..8]);
    let mut dev = MemDevice::new(img);
    assert_eq!(probe(&mut dev), Err(OpenRefusal::KuraPool));
}

#[test]
fn an_mbr_partition_at_sector_zero_is_ambiguous() {
    let mut img = vec![0u8; 40 << 20];
    img[0] = 0x33; // MBR boot code, not a jump
    let e = 446;
    img[e + 4] = 0x0C;
    img[e + 8..e + 12].copy_from_slice(&0u32.to_le_bytes());
    img[e + 12..e + 16].copy_from_slice(&1000u32.to_le_bytes());
    img[510] = 0x55;
    img[511] = 0xAA;
    let mut dev = MemDevice::new(img);
    assert_eq!(probe(&mut dev), Err(OpenRefusal::Ambiguous));
}

#[test]
fn a_boot_sector_starts_with_a_jump() {
    let mut dev = fresh();
    let len = dev.data.len() as u64;
    dev.data[0] = 0xE9; // the near jump: a boot sector too
    assert_eq!(probe(&mut dev), Ok((0, len)));
    dev.data[0] = 0x00;
    assert_ne!(probe(&mut dev), Ok((0, len)));
}

/// An MBR whose code is Windows-style (no jump) and one FAT32 partition at 20 MiB.
fn windows_mbr() -> (MemDevice, u32, u32) {
    let mut dev = fresh();
    let total = dev.data.len() as u64;
    let lba: u32 = 40960;
    let n: u32 = ((total / 512) as u32) - lba;
    let vol = mkfs::image(u64::from(n) * 512, 1);
    let at = lba as usize * 512;
    dev.data[at..at + vol.len()].copy_from_slice(&vol);
    (dev, lba, n)
}

fn set_entry(img: &mut [u8], ty: u8, lba: u32, n: u32) {
    let e = 446;
    for b in &mut img[446..510] {
        *b = 0;
    }
    img[e + 4] = ty;
    img[e + 8..e + 12].copy_from_slice(&lba.to_le_bytes());
    img[e + 12..e + 16].copy_from_slice(&n.to_le_bytes());
}

#[test]
fn a_whole_disk_volume_beside_an_mbr_fat_partition_is_ambiguous_either_way() {
    // A stale whole-disk boot sector with a table naming a live FAT32 partition (p3).
    let (mut dev, lba, n) = windows_mbr();
    set_entry(&mut dev.data, 0x0C, lba, n);
    assert_eq!(probe(&mut dev), Err(OpenRefusal::Ambiguous));
    // The same table under Windows MBR code: the partition is the volume.
    dev.data[..4].copy_from_slice(&[0x33, 0xC0, 0x8E, 0xD0]);
    assert_eq!(
        probe(&mut dev),
        Ok((u64::from(lba) * 512, u64::from(n) * 512))
    );
}

#[test]
fn boot_code_that_looks_like_a_table_entry_with_no_volume_behind_is_not_refused() {
    // A whole-disk volume whose boot code bytes happen to read as a 0x0C entry pointing at
    // sectors that hold no boot sector.
    let mut dev = fresh();
    let len = dev.data.len() as u64;
    set_entry(&mut dev.data, 0x0C, 40960, 1000);
    assert_eq!(probe(&mut dev), Ok((0, len)));
    // Out of range, or at sector 0: not a candidate either.
    set_entry(&mut dev.data, 0x0B, 0, 1000);
    assert_eq!(probe(&mut dev), Ok((0, len)));
    set_entry(&mut dev.data, 0x0C, u32::MAX - 8, 4);
    assert_eq!(probe(&mut dev), Ok((0, len)));
}

#[test]
fn after_a_read_finds_damage_the_fat_disk_refuses_every_change_as_damage() {
    let (mut src, sels) = world(&[("Xylophone.txt", pattern(7, 2000))]);
    let mut dev = fresh();
    assert!(export(&mut dev, &mut src, &job(sels)).complete());
    break_entry(&mut dev, b"XYLOPH~1TXT", false);
    let mut d = open(&mut dev);
    let root = d.root();
    let rec = d.open_dir(root, "Recovered").unwrap();
    assert!(!d.damaged());
    assert_eq!(
        d.read_file(rec, "Xylophone.txt", &mut |_| {}),
        Err(export::DestFault::Damaged)
    );
    assert!(d.damaged());
    // Reads go on; changes are refused as damage, not as a lost disk.
    assert!(d.lookup(rec, "Xylophone.txt").unwrap().is_some());
    assert_eq!(
        d.create_dir(root, "new", NOW).err(),
        Some(export::DestFault::Damaged)
    );
}

/// Breaks the FAT chain of the one directory named `short11`: its first cluster's FAT entry
/// (in every FAT copy, so the copies still agree) becomes free, so the directory opens but
/// does not read.
fn break_dir_chain(dev: &mut MemDevice, short11: &[u8; 11]) {
    let img = &mut dev.data;
    let u16_at = |img: &[u8], o: usize| u16::from_le_bytes([img[o], img[o + 1]]) as usize;
    let bps = u16_at(img, 11);
    let reserved = u16_at(img, 14);
    let fats = img[16] as usize;
    let fat_sectors = u32::from_le_bytes(img[36..40].try_into().unwrap()) as usize;
    let mut cluster = None;
    let mut i = 0;
    while i + 32 <= img.len() {
        if &img[i..i + 11] == short11 && img[i + 11] & 0x10 != 0 {
            assert!(cluster.is_none());
            cluster = Some(u16_at(img, i + 20) << 16 | u16_at(img, i + 26));
        }
        i += 32;
    }
    let c = cluster.expect("the directory");
    for k in 0..fats {
        let at = (reserved + k * fat_sectors) * bps + 4 * c;
        img[at..at + 4].copy_from_slice(&0u32.to_le_bytes());
    }
}

#[test]
fn a_directory_that_opens_but_does_not_read_is_named_and_refused() {
    // Validation: a published file in such a directory is not exported, and is named.
    let (mut src, sels) = world(&[("sub/x", pattern(1, 100)), ("y", pattern(2, 100))]);
    let j = job(sels);
    let mut dev = fresh();
    assert!(export(&mut dev, &mut src, &j).complete());
    break_dir_chain(&mut dev, b"SUB        ");
    let mut d = open(&mut dev);
    let c = export::check(&mut d, &j).expect("damage is not a lost disk");
    assert!(c.damaged);
    assert_eq!(c.kept.len(), 1);
    // The file does not read, nor does the directory's listing (searched for a short-name
    // copy of it).
    assert_eq!(left_names(&c.left, &LeftReason::Unreadable), ["x", "sub"]);
    drop(d);
    // Planning: files bound for an existing directory whose listing does not read.
    let mut dev = fresh();
    plant(&mut dev, &["Recovered", "sub"], "theirs", b"user data");
    break_dir_chain(&mut dev, b"SUB        ");
    let mut d = open(&mut dev);
    let p = export::prepare(&mut d, &j).expect("a damaged listing never stops the plan");
    assert!(p.damaged);
    assert_eq!(p.plan[0].refused, Some(Refusal::DamagedDirectory));
    assert_eq!(p.plan[1].refused, None);
}

#[test]
fn a_destination_that_says_it_is_damaged_is_never_written() {
    let (mut src, sels) = world(&[("a", pattern(1, 100))]);
    let j = job(sels);
    let mut dev = fresh();
    let before = dev.data.clone();
    let r = spy_export(&mut dev, &mut src, &j, |s| s.says_damaged = true);
    assert_eq!(r.stopped, Some(Stop::DestinationDamaged));
    assert_eq!(r.files[0].outcome, Outcome::NotAttempted);
    assert_eq!(dev.data, before);
}

// ---- files the job never removes -------------------------------------------------------

/// A user's own file, byte-identical to a source file, with an 8.3 name holding `~`, in the
/// target before any export; the user deletes the exported copy and runs the job again.
#[test]
fn a_users_identical_short_name_file_is_left_and_never_removed() {
    let c = pattern(7, 2000);
    let mut dev = fresh();
    plant(&mut dev, &["Recovered"], "X~1.TXT", &c);
    let (mut src, sels) = world(&[("Xylophone.txt", c.clone())]);
    let j = job(sels);
    assert!(export(&mut dev, &mut src, &j).complete());
    rm(&mut dev, &["Recovered"], "Xylophone.txt");
    let r = export(&mut dev, &mut src, &j);
    assert!(r.complete(), "{r:#?}");
    let got = files_below(&oracle(&dev), "/Recovered");
    assert_eq!(
        got.get("/Recovered/X~1.TXT"),
        Some(&c),
        "the user's file stays"
    );
    assert_eq!(
        got.get("/Recovered/Xylophone.txt"),
        Some(&c),
        "exported again"
    );
    assert_eq!(
        left_names(
            &r.left,
            &LeftReason::MaybeEarlierCopy {
                of: "Xylophone.txt".into()
            }
        ),
        ["X~1.TXT"]
    );
}

/// Two source files with the same bytes, one with a literal 8.3 `~` name. The other's copy
/// is deleted; the rerun counts the first as already exported and never removes it.
#[test]
fn a_kept_file_is_never_removed_by_another_entrys_lookalike_scan() {
    let c = pattern(9, 2000);
    let (mut src, sels) = world(&[("X~1.TXT", c.clone()), ("Xylophone.txt", c.clone())]);
    let mut dev = fresh();
    let mut j = job(sels);
    j.options.batch_files = 1;
    assert!(export(&mut dev, &mut src, &j).complete());
    rm(&mut dev, &["Recovered"], "Xylophone.txt");
    let r = export(&mut dev, &mut src, &j);
    let x = r.files.iter().find(|f| f.name == "X~1.TXT").unwrap();
    assert_eq!(x.outcome, Outcome::AlreadyExported);
    assert!(r.left.is_empty(), "{:?}", r.left);
    let got = files_below(&oracle(&dev), "/Recovered");
    assert_eq!(got.get("/Recovered/X~1.TXT"), Some(&c));
    assert_eq!(got.get("/Recovered/Xylophone.txt"), Some(&c));
}

#[test]
fn a_published_files_directory_that_does_not_open_is_named() {
    let (mut src, sels) = world(&[("sub/x", pattern(1, 100)), ("y", pattern(2, 100))]);
    let j = job(sels);
    let mut dev = fresh();
    assert!(export(&mut dev, &mut src, &j).complete());
    break_entry(&mut dev, b"SUB        ", true);
    let mut d = open(&mut dev);
    let c = export::check(&mut d, &j).expect("damage is not a lost disk");
    assert!(c.damaged, "{c:#?}");
    assert_eq!(c.kept.len(), 1);
    assert_eq!(c.lost.len(), 1);
    let sub: Vec<_> = c
        .left
        .iter()
        .filter(|l| l.why == LeftReason::Unreadable)
        .map(|l| (l.dir.clone(), l.name.clone()))
        .collect();
    assert_eq!(sub, [(Vec::<String>::new(), "sub".to_string())]);
}

#[test]
fn a_record_that_cannot_be_made_stops_the_job_and_the_disk_is_still_closed() {
    let (mut src, sels) = world(&[("a", pattern(1, 300)), ("b", pattern(2, 100))]);
    let mut j = job(sels);
    j.options.batch_files = 1;
    let mut dev = fresh();
    let r = spy_export(&mut dev, &mut src, &j, |s| {
        s.fail_record = Some((2, export::DestFault::DirectoryFull))
    });
    assert_eq!(
        r.stopped,
        Some(Stop::RecordNotWritten(export::DestFault::DirectoryFull))
    );
    assert!(r.files.iter().all(|f| f.outcome == Outcome::NotAttempted));
    // The batch went back, and the disk was closed cleanly: it opens for writing again.
    let o = oracle(&dev);
    o.assert_clean();
    assert!(folder_names(&dev).iter().all(|n| n.ends_with(".REC")));
    assert!(FatDestination::open(&mut dev, Rule::UTC).is_ok());
}

#[test]
fn a_batch_that_never_verifies_reserves_numbers_again_before_the_next_file() {
    // Every staged copy reads back wrong. Each batch of one spends a staging number and
    // publishes nothing, so no batch record renews the reservation; the job does.
    let files: Vec<(String, Vec<u8>)> = (0..80)
        .map(|i| (format!("f{i:03}"), pattern(i, 10)))
        .collect();
    let refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(n, d)| (n.as_str(), d.clone())).collect();
    let (mut src, sels) = world(&refs);
    let mut j = job(sels);
    j.options.batch_files = 1;
    let mut dev = fresh();
    let r = spy_export(&mut dev, &mut src, &j, |s| s.flip = usize::MAX);
    assert_eq!(r.stopped, None, "{:?}", r.stopped);
    assert!(r.files.iter().all(|f| f.outcome == Outcome::VerifyFailed));
}

/// A watch that cancels at a given point and records every progress it is told.
struct Stopper {
    at: Box<dyn Fn(&export::Progress) -> bool>,
    seen: Vec<export::Progress>,
}

impl export::Watch for Stopper {
    fn should_stop(&mut self) -> bool {
        self.seen.last().is_some_and(|p| (self.at)(p))
    }
    fn progress(&mut self, now: export::Progress) {
        self.seen.push(now);
    }
}

fn watched(dev: &mut MemDevice, src: &mut FakeSource, j: &Job, w: &mut Stopper) -> Report {
    let mut d = open(dev);
    let p = export::prepare(&mut d, j).unwrap();
    export::execute_watched(src, d, j, p, w)
}

#[test]
fn a_cancel_publishes_what_is_staged_closes_cleanly_and_a_rerun_goes_on() {
    let files: Vec<(String, Vec<u8>)> = (0..6)
        .map(|i| (format!("f{i}"), pattern(i, 1000)))
        .collect();
    let refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(n, d)| (n.as_str(), d.clone())).collect();
    let (mut src, sels) = world(&refs);
    let mut j = job(sels);
    j.options.batch_files = 4;
    let mut dev = fresh();
    let mut w = Stopper {
        at: Box::new(|p| p.files_done == 3),
        seen: Vec::new(),
    };
    let r = watched(&mut dev, &mut src, &j, &mut w);
    assert_eq!(r.stopped, Some(Stop::Cancelled));
    let outcomes: Vec<_> = r.files.iter().map(|f| f.outcome.clone()).collect();
    assert_eq!(
        outcomes[..3],
        [Outcome::Exported, Outcome::Exported, Outcome::Exported]
    );
    assert!(outcomes[3..].iter().all(|o| *o == Outcome::NotAttempted));
    let o = oracle(&dev);
    o.assert_clean();
    assert!(
        folder_names(&dev).iter().all(|n| n.ends_with(".REC")),
        "nothing staged left"
    );
    let mut d = open(&mut dev);
    let c = export::check(&mut d, &j).unwrap();
    assert_eq!((c.kept.len(), c.closed), (3, false));
    drop(d);
    // The cancel's record names the three as published and reserves nothing, so no
    // staging name is the job's: users' files under any of them are left.
    let mine: Vec<String> = (1..=80).map(|n| format!("{n:08}.TMP")).collect();
    for n in &mine {
        plant(&mut dev, &["Recovered", FOLDER], n, b"mine");
    }
    let r = export(&mut dev, &mut src, &j);
    assert!(r.complete(), "{r:#?}");
    assert_eq!(r.recovered(), 6);
    assert_eq!(left_names(&r.left, &LeftReason::UnrecordedStaging), mine);
    let got = files_below(&oracle(&dev), "/Recovered");
    for (n, d) in &files {
        assert_eq!(got.get(&format!("/Recovered/{n}")), Some(d));
    }
}

#[test]
fn a_cancel_inside_a_file_drops_that_file_alone() {
    let (mut src, sels) = world(&[("a", pattern(1, 1000)), ("b", pattern(2, 1000))]);
    let mut j = job(sels);
    j.options.chunk = 100;
    let mut dev = fresh();
    let mut w = Stopper {
        at: Box::new(|p| p.bytes_done >= 1300),
        seen: Vec::new(),
    };
    let r = watched(&mut dev, &mut src, &j, &mut w);
    assert_eq!(r.stopped, Some(Stop::Cancelled));
    assert_eq!(r.files[0].outcome, Outcome::Exported);
    assert_eq!(r.files[1].outcome, Outcome::NotAttempted);
    oracle(&dev).assert_clean();
    assert!(folder_names(&dev).iter().all(|n| n.ends_with(".REC")));
    let got = files_below(&oracle(&dev), "/Recovered");
    assert!(!got.contains_key("/Recovered/b"));
}

#[test]
fn progress_counts_files_and_bytes_up_to_the_totals() {
    let (mut src, sels) = world(&[
        ("a", pattern(1, 250)),
        ("b", pattern(2, 0)),
        ("c", pattern(3, 130)),
    ]);
    let mut j = job(sels);
    j.options.chunk = 100;
    let mut dev = fresh();
    let mut w = Stopper {
        at: Box::new(|_| false),
        seen: Vec::new(),
    };
    let r = watched(&mut dev, &mut src, &j, &mut w);
    assert!(r.complete(), "{r:#?}");
    let last = *w.seen.last().unwrap();
    assert_eq!(
        last,
        export::Progress {
            files_done: 3,
            files_total: 3,
            bytes_done: 380,
            bytes_total: 380
        }
    );
    assert!(
        w.seen
            .windows(2)
            .all(|p| p[0].bytes_done <= p[1].bytes_done && p[0].files_done <= p[1].files_done)
    );
    // After each chunk and each file: a three chunks and itself, b (empty) itself, c two
    // chunks and itself.
    assert_eq!(w.seen.len(), 8);
}

// ---- the third review's probes ---------------------------------------------------------

/// A job folder with a staging file and no valid record (a torn record beside it): nothing
/// identifies the staging file, so it is left (verifier probe a6).
#[test]
fn staging_files_with_no_valid_record_are_left() {
    let mut dev = fresh();
    plant(
        &mut dev,
        &["Recovered", FOLDER],
        "00000001.TMP",
        b"user one",
    );
    plant(&mut dev, &["Recovered", FOLDER], "00000002.REC", b"torn");
    let (mut src, sels) = world(&[("a", pattern(1, 100))]);
    let r = export(&mut dev, &mut src, &job(sels));
    assert!(r.complete(), "{r:#?}");
    let got = files_below(&oracle(&dev), "/Recovered");
    assert_eq!(
        got.get(&format!("/Recovered/{FOLDER}/00000001.TMP")),
        Some(&b"user one".to_vec())
    );
    assert_eq!(
        left_names(&r.left, &LeftReason::UnrecordedStaging),
        ["00000001.TMP"]
    );
    assert_eq!(
        left_names(&r.left, &LeftReason::UnreadableRecord),
        ["00000002.REC"]
    );
}

/// User files everywhere the job looks survive five runs, three of them stopped by a lost
/// source at different points (verifier probe a5).
#[test]
fn user_files_survive_reruns_and_stops() {
    let mut dev = fresh();
    let planted: Vec<(Vec<&str>, &str, Vec<u8>)> = vec![
        (vec!["Recovered"], "a", b"user a".to_vec()),
        (vec!["Recovered"], "A~1", b"user".to_vec()),
        (vec!["Recovered"], "a.partial", b"user p".to_vec()),
        (vec!["Recovered"], "a.damage.txt", b"user d".to_vec()),
        (vec!["Recovered", FOLDER], "notes.txt", b"user n".to_vec()),
        (vec!["Recovered", FOLDER], "1.TMP", b"user t".to_vec()),
        (
            vec!["Recovered", FOLDER],
            "000000001.TMP",
            b"user 9".to_vec(),
        ),
        (
            vec!["Recovered", FOLDER],
            "00000001.REC",
            b"user r".to_vec(),
        ),
        (vec!["Recovered", "sub"], "c", b"user c".to_vec()),
    ];
    for (d, n, b) in &planted {
        plant(&mut dev, d, n, b);
    }
    let (mut src, sels) = world(&[
        ("a", pattern(1, 3000)),
        ("sub/c", pattern(2, 3000)),
        ("d", pattern(3, 3000)),
    ]);
    src.files.get_mut(&10).unwrap().unreadable = vec![0..512];
    let mut j = job(sels);
    j.options.best_effort = true;
    j.options.batch_files = 1;
    for lost_after in [Some(0), Some(3), Some(8), None, None] {
        let mut s = src.clone();
        s.reads = Rc::default();
        s.lost_after = lost_after;
        let r = export(&mut dev, &mut s, &j);
        // A run whose files were already exported reads less and may not stop.
        assert!(
            matches!(r.stopped, None | Some(Stop::SourceLost(SourceFault::Lost))),
            "{r:#?}"
        );
        if lost_after == Some(0) {
            assert!(r.stopped.is_some(), "the first run stops at once");
        }
        let got = files_below(&oracle(&dev), "/");
        for (d, n, b) in &planted {
            let p = format!("/{}/{}", d.join("/"), n);
            assert_eq!(
                got.get(&p),
                Some(b),
                "{lost_after:?}: {p} changed or removed"
            );
        }
    }
    assert!(export(&mut dev, &mut src.clone(), &j).complete());
}

/// A partial pair whose damage report reads back wrong is not published (M29).
#[test]
fn a_damage_report_that_reads_back_wrong_publishes_neither_half() {
    let (mut src, sels) = world(&[("bad", pattern(1, 3000)), ("ok", pattern(2, 100))]);
    src.files.get_mut(&10).unwrap().unreadable = vec![0..512];
    let mut j = job(sels);
    j.options.best_effort = true;
    let mut dev = fresh();
    let r = spy_export(&mut dev, &mut src, &j, |s| {
        s.flip_prefix = Some(b"Sumi recovery: damage report")
    });
    assert_eq!(r.stopped, None);
    assert_eq!(r.files[0].outcome, Outcome::VerifyFailed);
    assert_eq!(r.files[1].outcome, Outcome::Exported);
    let got = files_below(&oracle(&dev), "/Recovered");
    assert!(!got.keys().any(|k| k.contains("bad")), "{:?}", got.keys());
    assert!(folder_names(&dev).iter().all(|n| n.ends_with(".REC")));
}

/// A damage report that cannot be staged takes its partial's staging file with it (M20).
#[test]
fn a_damage_report_that_cannot_be_staged_takes_its_partial_with_it() {
    let (mut src, sels) = world(&[("bad", pattern(1, 3000)), ("ok", pattern(2, 100))]);
    src.files.get_mut(&10).unwrap().unreadable = vec![0..512];
    let mut j = job(sels);
    j.options.best_effort = true;
    let mut dev = fresh();
    // Staging file 1 is the partial, 2 its report.
    let r = spy_export(&mut dev, &mut src, &j, |s| {
        s.fail_staging = Some((2, export::DestFault::NoSpace))
    });
    assert_eq!(r.stopped, None);
    assert_eq!(r.files[0].outcome, Outcome::NoSpace);
    assert_eq!(r.files[1].outcome, Outcome::Exported);
    assert!(folder_names(&dev).iter().all(|n| n.ends_with(".REC")));
}

/// A record that does not read (damage) is left and named; it never stops `prepare` (M26).
#[test]
fn a_damaged_record_is_left_and_validation_goes_on() {
    let (mut src, sels) = world(&[("a", pattern(1, 100))]);
    let j = job(sels);
    let mut dev = fresh();
    assert!(export(&mut dev, &mut src, &j).complete());
    let rec = folder_names(&dev)
        .into_iter()
        .find(|n| n.ends_with(".REC"))
        .unwrap();
    let mut short = [b' '; 11];
    short[..8].copy_from_slice(&rec.as_bytes()[..8]);
    short[8..].copy_from_slice(b"REC");
    break_entry(&mut dev, &short, false);
    let mut d = open(&mut dev);
    let p = export::prepare(&mut d, &j).expect("a damaged record never stops the plan");
    assert!(p.damaged);
    assert_eq!(left_names(&p.left, &LeftReason::UnreadableRecord), [rec]);
    assert!(p.kept.is_empty());
    assert_eq!(p.plan.len(), 1, "the file is planned again");
}

/// Ruling 13, numbers never reused: a run stopped after its reservation and before any
/// staging file survived leaves nothing on the disk but the record, and the next run still
/// starts past the reservation.
#[test]
fn a_reservation_alone_keeps_its_numbers_from_the_next_run() {
    let (src, sels) = world(&[("a", pattern(1, 100)), ("b", pattern(2, 100))]);
    let j = job(sels);
    let mut dev = fresh();
    let first = Rc::new(RefCell::new(Vec::new()));
    let mut s = src.clone();
    s.lost_after = Some(0);
    let r = spy_export(&mut dev, &mut s, &j, |sp| sp.staged = first.clone());
    assert_eq!(r.stopped, Some(Stop::SourceLost(SourceFault::Lost)));
    assert!(folder_names(&dev).iter().all(|n| n.ends_with(".REC")));
    let second = Rc::new(RefCell::new(Vec::new()));
    let r = spy_export(&mut dev, &mut src.clone(), &j, |sp| {
        sp.staged = second.clone()
    });
    assert!(r.complete(), "{r:#?}");
    let first = first.borrow();
    assert!(!first.is_empty());
    assert!(
        second.borrow().iter().all(|n| !first.contains(n)),
        "{first:?} reused in {:?}",
        second.borrow()
    );
}

#[test]
fn cancel_at_final_progress_still_settles_without_claiming_success() {
    let (mut src, sels) = world(&[("a", pattern(1, 10))]);
    let j = job(sels);
    let mut dev = fresh();
    let mut w = Stopper {
        at: Box::new(|p| p.files_done == 1),
        seen: Vec::new(),
    };
    let r = watched(&mut dev, &mut src, &j, &mut w);
    assert_eq!(r.stopped, Some(Stop::Cancelled));
    oracle(&dev).assert_clean();
    let mut d = open(&mut dev);
    let checked = export::check(&mut d, &j).unwrap();
    assert_eq!((checked.kept.len(), checked.closed), (1, false));
}

/// Stop after the first completed file, precisely when a subsequent
/// batch flush reaches the device. The next file occupies a single
/// chunk and would escape a check only between chunks.
#[test]
fn cancel_during_batch_flush_never_starts_the_next_single_chunk_file() {
    let (mut src, sels) = world(&[("a", pattern(1, 10)), ("b", pattern(2, 10))]);
    let mut j = job(sels);
    j.options.batch_files = 1;
    let (mut dev, log) = MemDevice::recording(fresh().data);
    let at_first = std::cell::Cell::new(None);
    let mut w = Stopper {
        at: Box::new(move |p| {
            if p.files_done != 1 {
                return false;
            }
            let count = log
                .borrow()
                .iter()
                .filter(|o| matches!(o, fat::Op::Flush))
                .count();
            match at_first.get() {
                Some(n) => count > n,
                None => {
                    at_first.set(Some(count));
                    false
                }
            }
        }),
        seen: Vec::new(),
    };
    let r = watched(&mut dev, &mut src, &j, &mut w);
    assert_eq!(r.stopped, Some(Stop::Cancelled));
    assert_eq!(r.files[0].outcome, Outcome::Exported);
    assert_eq!(r.files[1].outcome, Outcome::NotAttempted);
    let checked = oracle(&dev);
    checked.assert_clean();
    assert!(checked.file("/Recovered/b").is_none());
}
