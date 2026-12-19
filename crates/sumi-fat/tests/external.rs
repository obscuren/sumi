//! Lane X, opt in: an independent formatter and checker (macOS's `newfs_msdos` and
//! `fsck_msdos`) on temporary image files. Run with
//! `cargo test -p sumi-fat --test external -- --ignored --nocapture`; `TMPDIR` chooses where
//! the images go. Where the tools are missing (any host but macOS) each test prints
//! `SKIPPED: fsck_msdos not found` (or `newfs_msdos`) and passes as a skip: a lane X run off
//! macOS checks nothing, and its report must say so (qualification row C06 wants skips
//! reported).
mod support;

use std::path::{Path, PathBuf};
use std::process::Command;

use sumi_fat::Volume;
use support::*;

const NEWFS: &str = "/sbin/newfs_msdos";
const FSCK: &str = "/sbin/fsck_msdos";

/// Whether the tools this test needs are there; prints the skip line when not.
fn tools(newfs: bool) -> bool {
    for (need, path, name) in [(newfs, NEWFS, "newfs_msdos"), (true, FSCK, "fsck_msdos")] {
        if need && !Path::new(path).exists() {
            eprintln!("SKIPPED: {name} not found ({path}); lane X passes as a skip");
            return false;
        }
    }
    true
}

/// A folder of its own for one test's images under `TMPDIR`, removed with everything in it
/// when dropped, also when the test fails (a panic unwinds through the drop).
struct Scratch(PathBuf);

impl Scratch {
    fn new(test: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("sumi-fat-external-{}-{test}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `fsck_msdos` with `flag` (`-n` checks only, `-y` repairs); answers success and the output.
fn fsck(path: &Path, flag: &str) -> (bool, String) {
    let out = Command::new(FSCK).arg(flag).arg(path).output().unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), text)
}

/// A tree with long names, collisions resolved by `free_name`, removals and renames.
fn fill(vol: &mut Volume<MemDevice>) {
    let root = vol.root();
    let export = vol
        .create_dir(root, "Kura export 2026-12-19", t0())
        .unwrap();
    for i in 0..300 {
        let dir = if i % 2 == 0 { root } else { export };
        let name = match i % 5 {
            0 => format!("Long file name number {i}.txt"),
            1 => format!("日本語 {i}.テキスト"),
            2 => format!("F{i}.BIN"),
            3 => format!("emoji 😀 {i}"),
            _ => format!("{}{i}", "x".repeat(200)),
        };
        let data = pattern(i, (i as usize * 997) % 20_000);
        put(vol, dir, &name, &data, 4096);
    }
    for i in (0..300).step_by(7) {
        let dir = if i % 2 == 0 { root } else { export };
        let name = format!("Long file name number {i}.txt");
        if i % 5 == 0 {
            vol.remove_file(dir, &name).unwrap();
        }
    }
    let staged = "big.bin.kura-partial";
    put(vol, export, staged, &pattern(1, 3 << 20), 65536);
    vol.rename_file(export, staged, export, "Big.bin").unwrap();
    let n = vol.free_name(export, "BIG.BIN").unwrap();
    put(vol, export, &n, b"second", 6);
}

#[test]
#[ignore = "lane X: needs /sbin/newfs_msdos and /sbin/fsck_msdos"]
fn an_independent_checker_accepts_what_we_write() {
    if !tools(true) {
        return;
    }
    let scratch = Scratch::new("accepts");
    // A volume formatted by newfs_msdos, written by us.
    let path = scratch.path("newfs.img");
    let sectors = 140_000u64;
    std::fs::write(&path, vec![0u8; (sectors * 512) as usize]).unwrap();
    let st = Command::new(NEWFS)
        .args([
            "-F",
            "32",
            "-c",
            "1",
            "-s",
            &sectors.to_string(),
            "-h",
            "16",
            "-u",
            "63",
        ])
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        st.status.success(),
        "{}",
        String::from_utf8_lossy(&st.stderr)
    );
    let (ok, text) = fsck(&path, "-n");
    assert!(ok, "fresh: {text}");
    let mut vol = Volume::open(MemDevice::new(std::fs::read(&path).unwrap())).unwrap();
    fill(&mut vol);
    let (dev, r) = close_and_check(vol);
    r.assert_clean();
    std::fs::write(&path, &dev.data).unwrap();
    let (ok, text) = fsck(&path, "-n");
    assert!(ok, "newfs_msdos + sumi-fat: {text}");
    eprintln!("newfs_msdos volume: {}", text.lines().last().unwrap_or(""));

    // Our test mkfs, written by us.
    let path2 = scratch.path("mkfs.img");
    let mut vol = fresh(SMALL, 1);
    fill(&mut vol);
    let (dev, _) = close_and_check(vol);
    std::fs::write(&path2, &dev.data).unwrap();
    let (ok, text) = fsck(&path2, "-n");
    assert!(ok, "test mkfs + sumi-fat: {text}");
}

#[test]
#[ignore = "lane X: needs /sbin/fsck_msdos"]
fn an_independent_checker_repairs_cut_exports_without_losing_files() {
    if !tools(false) {
        return;
    }
    // Record an export; cut it at many points; let fsck_msdos repair each; the earlier file
    // and every flushed file must survive.
    let base = mkfs::image(SMALL, 1);
    let (dev, log) = MemDevice::recording(base.clone());
    let mut vol = Volume::open(dev).unwrap();
    let root = vol.root();
    put(&mut vol, root, "Earlier.txt", b"earlier", 7);
    vol.flush().unwrap();
    let mut marks = vec![(
        log.borrow().len(),
        "/Earlier.txt".to_string(),
        b"earlier".to_vec(),
    )];
    for k in 0..8 {
        let data = pattern(k, 700 * k as usize + 13);
        let staged = format!("doc {k}.kura-partial");
        put(&mut vol, root, &staged, &data, 1000);
        vol.flush().unwrap();
        vol.rename_file(root, &staged, root, &format!("Document {k}.dat"))
            .unwrap();
        vol.flush().unwrap();
        marks.push((log.borrow().len(), format!("/Document {k}.dat"), data));
    }
    vol.close().unwrap();
    let ops = log.borrow().clone();
    let scratch = Scratch::new("repairs");
    let path = scratch.path("cut.img");
    let mut rng = Rng::new(7);
    let mut checked = 0;
    for (cut, all) in (0..=ops.len()).flat_map(|c| [(c, true), (c, false)]) {
        let img = if all {
            cut_image(&base, &ops, cut, &mut || true).to_vec()
        } else {
            cut_image(&base, &ops, cut, &mut || rng.chance(1, 2)).to_vec()
        };
        std::fs::write(&path, &img).unwrap();
        let (_, _) = fsck(&path, "-y");
        let (ok, text) = fsck(&path, "-n");
        assert!(ok, "cut {cut}: still damaged after repair: {text}");
        let fixed = MemDevice::new(std::fs::read(&path).unwrap());
        let r = check(&fixed);
        // fsck_msdos repairs the first FAT only: copies may still differ, nothing else.
        assert!(
            r.problems
                .iter()
                .all(|p| matches!(p, Problem::FatCopiesDiffer(_))),
            "cut {cut}: {:?}",
            r.problems
        );
        if !r.problems.is_empty() {
            assert!(matches!(
                Volume::open(fixed.clone()).err(),
                Some(sumi_fat::Error::NeedsCheck(
                    sumi_fat::CheckReason::FatMismatch
                ))
            ));
        }
        // Opened trusting the first FAT, written to and closed: fully consistent.
        let mut vol = Volume::open_trusting_first_fat(fixed.clone()).unwrap();
        let root = vol.root();
        put(&mut vol, root, "after repair.txt", b"after", 5);
        let (again, r2) = close_and_check(vol);
        r2.assert_clean();
        std::fs::write(&path, &again.data).unwrap();
        let (ok, text) = fsck(&path, "-n");
        assert!(
            ok,
            "cut {cut}: after writing on the repaired volume: {text}"
        );
        let last_flush = ops[..cut].iter().rposition(|o| matches!(o, Op::Flush));
        for (durable, p, data) in &marks {
            if last_flush.is_some_and(|f| f + 1 >= *durable) {
                assert!(
                    r.file(p).as_deref() == Some(&data[..]),
                    "cut {cut}: {p} lost by repair"
                );
            }
        }
        checked += 1;
    }
    eprintln!("{checked} cut images repaired by fsck_msdos");
}
