//! Power cuts at every point of an export: the oracle must find only what a FAT checker
//! repairs, every file published before the cut must read back exactly, and a volume this
//! writer would open again must be fully consistent.
//!
//! *Published* is the crate's meaning (src/lib.rs): complete (`finish`) and a flush returned
//! after that. The script publishes each export file under its staging name, renames it to
//! its final name (the window where a cut may lose it) and flushes again; the test then
//! expects it under the final name from that second flush on.
mod support;

use sumi_fat::{Device, DeviceError, Error, Volume};
use support::*;

impl Device for Overlay<'_> {
    fn size(&self) -> u64 {
        self.base.len() as u64
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DeviceError> {
        if off + buf.len() as u64 > self.size() {
            return Err(DeviceError::OutOfRange);
        }
        oracle::Image::read_at(self, off, buf);
        Ok(())
    }
    fn write(&mut self, _: u64, _: &[u8]) -> Result<(), DeviceError> {
        Err(DeviceError::Io)
    }
    fn flush(&mut self) -> Result<(), DeviceError> {
        Ok(())
    }
}

/// A file the script published, under its final name: once the operation count reaches
/// `durable` (the flush after its last rename, or after its `finish` when it was never
/// renamed), it must be there.
struct Published {
    path: String,
    data: Vec<u8>,
    durable: usize,
}

/// Runs an export on a recording device: staged files written, flushed, renamed to their final
/// names and flushed again, in two directories, with a leftover staging file removed, an
/// aborted file and a directory that grows. Answers the base image, the operations and which
/// file was published under its final name when.
fn export_script(spc: u8) -> (Vec<u8>, Vec<Op>, Vec<Published>) {
    let base = mkfs::image(SMALL * u64::from(spc), spc);
    let (dev, log) = MemDevice::recording(base.clone());
    let mut vol = Volume::open(dev).unwrap();
    let root = vol.root();
    let mut published = Vec::new();
    let ops = |log: &std::rc::Rc<std::cell::RefCell<Vec<Op>>>| log.borrow().len();

    // A file that existed before the export, published by an earlier session.
    let old = pattern(77, 1234);
    put(&mut vol, root, "Earlier file.txt", &old, 600);
    vol.flush().unwrap();
    published.push(Published {
        path: "/Earlier file.txt".into(),
        data: old,
        durable: ops(&log),
    });

    let export = vol
        .create_dir(root, "Kura export 2026-12-19", t0())
        .unwrap();
    let photos = vol.create_dir(export, "Photos", t0()).unwrap();
    let sizes = [
        0usize, 1, 700, 512, 3000, 9000, 1025, 64, 5000, 2048, 333, 7777,
    ];
    for (k, &n) in sizes.iter().enumerate() {
        let dir = if k % 3 == 2 { photos } else { export };
        let dname = if k % 3 == 2 {
            "/Kura export 2026-12-19/Photos"
        } else {
            "/Kura export 2026-12-19"
        };
        let staged = format!("document number {k}.dat.kura-partial");
        let final_name = format!("Document number {k}.dat");
        let data = pattern(k as u64, n);
        let mut w = vol.create_file(dir, &staged, t0()).unwrap();
        for c in data.chunks(1000) {
            vol.write(&mut w, c).unwrap();
        }
        vol.finish(w).unwrap();
        vol.flush().unwrap();
        vol.rename_file(dir, &staged, dir, &final_name).unwrap();
        vol.flush().unwrap();
        published.push(Published {
            path: format!("{dname}/{final_name}"),
            data,
            durable: ops(&log),
        });
        if k == 4 {
            // A file given up half way.
            let mut w = vol
                .create_file(export, "given up.kura-partial", t0())
                .unwrap();
            vol.write(&mut w, &pattern(99, 2500)).unwrap();
            vol.abort(w).unwrap();
        }
        if k == 7 {
            // A leftover staging file from an earlier cut, removed.
            put(
                &mut vol,
                export,
                "leftover.kura-partial",
                &pattern(98, 1800),
                900,
            );
            vol.flush().unwrap();
            vol.remove_file(export, "leftover.kura-partial").unwrap();
        }
    }
    vol.close().unwrap();
    let ops = log.borrow().clone();
    (base, ops, published)
}

fn check_cut(
    base: &[u8],
    ops: &[Op],
    published: &[Published],
    cut: usize,
    keep: &mut dyn FnMut() -> bool,
) {
    let img = cut_image(base, ops, cut, keep);
    let r = check(&img);
    if !r.damage().is_empty() {
        panic!("cut {cut}: damage {:#?}", r.damage());
    }
    let last_flush = ops[..cut].iter().rposition(|o| matches!(o, Op::Flush));
    for p in published {
        // Durable once the flush that ended its publication is inside the prefix.
        let durable = last_flush.is_some_and(|f| f + 1 >= p.durable);
        let got = r.file(&p.path);
        if durable {
            assert!(
                got.as_deref() == Some(&p.data[..]),
                "cut {cut}: {} missing or wrong",
                p.path
            );
        } else if let Some(g) = got {
            // Not yet durable: absent, the empty entry of an unfinished file, or complete.
            assert!(
                g.is_empty() || g == p.data,
                "cut {cut}: {} visible with other bytes",
                p.path
            );
        }
    }
    // Any staged file that is visible holds nothing or exactly its data.
    for (path, node) in &r.tree {
        if let (Some(stem), Node::File { data: Some(d), .. }) =
            (path.strip_suffix(".dat.kura-partial"), node)
        {
            if d.is_empty() {
                continue;
            }
            let k: usize = stem.rsplit(' ').next().unwrap().parse().unwrap();
            assert!(*d == pattern(k as u64, d.len()), "cut {cut}: {path}");
        }
    }
    // What this writer would open again is fully consistent.
    let mut img = img;
    match Volume::open(&mut img) {
        Ok(_) => r.assert_clean(),
        Err(Error::NeedsCheck(_)) => {}
        Err(e) => panic!("cut {cut}: {e:?}"),
    }
}

#[test]
fn every_cut_of_an_export_is_repairable_and_keeps_published_files() {
    for spc in [1u8, 2] {
        let (base, ops, published) = export_script(spc);
        assert!(ops.len() > 200, "{}", ops.len());
        let mut rng = Rng::new(u64::from(spc));
        for cut in 0..=ops.len() {
            check_cut(&base, &ops, &published, cut, &mut || true);
            check_cut(&base, &ops, &published, cut, &mut || false);
            check_cut(&base, &ops, &published, cut, &mut || rng.chance(1, 2));
        }
        // The finished volume is clean and holds everything.
        let all = cut_image(&base, &ops, ops.len(), &mut || true);
        let r = check(&all);
        r.assert_clean();
        for p in &published {
            assert_eq!(r.file(&p.path).unwrap(), p.data);
        }
        assert!(!r.tree.keys().any(|k| k.contains("kura-partial")));
    }
}

#[test]
fn the_write_order_of_one_file() {
    // Records the operations of one file and checks the order the crate documents: data,
    // flush, FAT copies (first, then second), flush, then the directory entry.
    let base = mkfs::image(SMALL, 1);
    let (dev, log) = MemDevice::recording(base.clone());
    let mut vol = Volume::open(dev).unwrap();
    let root = vol.root();
    let p = mkfs::Params::new(SMALL, 1);
    let l = mkfs::layout(&p);
    let fat1 = (32u64 * 512, (32 + u64::from(l.fat_sectors)) * 512);
    let fat2 = (fat1.1, fat1.1 + u64::from(l.fat_sectors) * 512);
    let data_start = u64::from(l.first_data) * 512;
    let root_dir = data_start;
    let w = vol.create_file(root, "x.bin", t0()).unwrap();
    let start = log.borrow().len();
    let mut w = w;
    vol.write(&mut w, &pattern(1, 1500)).unwrap();
    vol.finish(w).unwrap();
    let ops = log.borrow()[start..].to_vec();
    let kind = |o: &Op| match o {
        Op::Flush => 'F',
        Op::Write(off, _) if (fat1.0..fat1.1).contains(off) => '1',
        Op::Write(off, _) if (fat2.0..fat2.1).contains(off) => '2',
        Op::Write(off, _) if *off == root_dir => 'E',
        Op::Write(off, _) if *off > data_start => 'D',
        Op::Write(..) => '?',
    };
    let s: String = ops.iter().map(kind).collect();
    assert_eq!(s, "DDDF12FE", "{s}");
}

/// The long name of [`straddling_start`], over a sector boundary.
const STRADDLING: &str = "a name of thirty units ok.dat";

/// A clean volume whose root holds `F0.TXT` to `F13.TXT` (one slot each: slots 0 to 13) and
/// then [`STRADDLING`] in slots 14 to 17, across the sector (here the cluster) boundary at 16.
fn straddling_start() -> Vec<u8> {
    let base = mkfs::image(SMALL, 1);
    let mut d = MemDevice::new(base);
    let mut vol = Volume::open(&mut d).unwrap();
    let root = vol.root();
    for i in 0..14 {
        put(&mut vol, root, &format!("F{i}.TXT"), b"x", 1);
    }
    let e = put(&mut vol, root, STRADDLING, &pattern(5, 900), 300);
    assert!(e.has_long_name());
    vol.close().unwrap();
    let start = d.data.clone();
    assert!(check(&MemDevice::new(start.clone())).problems.is_empty());
    start
}

/// Calls `f` with every image a power cut inside `ops` can leave: for each cut, the writes
/// before the prefix's last flush, plus every subset of the writes after it. Exhaustive, so it
/// refuses a recording with more than 12 writes between two flushes (4 096 subsets).
fn every_unflushed_subset(base: &[u8], ops: &[Op], mut f: impl FnMut(usize, &MemDevice)) {
    for cut in 0..=ops.len() {
        let prefix = &ops[..cut];
        let last_flush = prefix.iter().rposition(|o| matches!(o, Op::Flush));
        let durable = last_flush.map_or(0, |f| f + 1);
        let mut img = MemDevice::new(base.to_vec());
        for op in &prefix[..durable] {
            if let Op::Write(off, d) = op {
                img.data[*off as usize..*off as usize + d.len()].copy_from_slice(d);
            }
        }
        let pending: Vec<(u64, &[u8])> = prefix[durable..]
            .iter()
            .filter_map(|o| match o {
                Op::Write(off, d) => Some((*off, d.as_slice())),
                Op::Flush => None,
            })
            .collect();
        assert!(
            pending.len() <= 12,
            "cut {cut}: {} unflushed writes",
            pending.len()
        );
        for m in 0..1u32 << pending.len() {
            let mut cur = img.clone();
            for (k, (off, d)) in pending.iter().enumerate() {
                if (m >> k) & 1 == 1 {
                    cur.data[*off as usize..*off as usize + d.len()].copy_from_slice(d);
                }
            }
            f(cut, &cur);
        }
    }
}

/// Renames [`STRADDLING`] to `to` in the same directory and checks every image of
/// [`every_unflushed_subset`]: no damage, the other files intact, and the file under one name
/// at most, with its bytes (or lost, which a checker frees).
fn rename_straddling_at_every_subset(to: &str) {
    let start = straddling_start();
    let (dev, log) = MemDevice::recording(start.clone());
    let mut vol = Volume::open(dev).unwrap();
    let root = vol.root();
    vol.rename_file(root, STRADDLING, root, to).unwrap();
    vol.close().unwrap();
    let ops = log.borrow().clone();
    let data = pattern(5, 900);
    let (from_path, to_path) = (format!("/{STRADDLING}"), format!("/{to}"));
    let mut images = 0;
    every_unflushed_subset(&start, &ops, |cut, img| {
        images += 1;
        let r = check(img);
        assert!(r.damage().is_empty(), "cut {cut}: {:#?}", r.damage());
        for i in 0..14 {
            assert_eq!(r.file(&format!("/F{i}.TXT")).as_deref(), Some(&b"x"[..]));
        }
        let (old, new) = (r.file(&from_path), r.file(&to_path));
        assert!(old.is_none() || new.is_none(), "cut {cut}: under two names");
        for got in [old, new].into_iter().flatten() {
            assert_eq!(got, data, "cut {cut}");
        }
    });
    assert!(images > ops.len(), "{images}");
}

#[test]
fn renaming_a_straddling_name_to_a_short_one_survives_every_subset_of_unflushed_writes() {
    rename_straddling_at_every_subset("DONE.DAT");
}

#[test]
fn renaming_a_straddling_name_to_a_long_one_survives_every_subset_of_unflushed_writes() {
    rename_straddling_at_every_subset("Another rather long final name.dat");
}

/// Records removing (or renaming) a name whose entries straddle a sector boundary, and checks
/// every cut of that removal.
fn straddle(rename: bool) {
    let start = straddling_start();
    let (dev, log) = MemDevice::recording(start.clone());
    let mut vol = Volume::open(dev).unwrap();
    let root = vol.root();
    if rename {
        // To a short name: the new entry fits in a slot before the boundary once freed.
        vol.rename_file(root, STRADDLING, root, "DONE.DAT").unwrap();
    } else {
        vol.remove_file(root, STRADDLING).unwrap();
    }
    vol.close().unwrap();
    let ops = log.borrow().clone();
    let mut rng = Rng::new(3);
    for cut in 0..=ops.len() {
        for mode in 0..3 {
            let img = cut_image(&start, &ops, cut, &mut || match mode {
                0 => true,
                1 => false,
                _ => rng.chance(1, 2),
            });
            let r = check(&img);
            assert!(
                r.damage().is_empty(),
                "cut {cut} mode {mode}: {:#?}",
                r.damage()
            );
            for i in 0..14 {
                assert_eq!(r.file(&format!("/F{i}.TXT")).as_deref(), Some(&b"x"[..]));
            }
            // The removal is the first change after opening: a volume this writer would open
            // again (still marked clean) must be fully consistent.
            let mut img = img;
            if Volume::open(&mut img).is_ok() {
                assert!(
                    r.problems.is_empty(),
                    "cut {cut} mode {mode}: {:?}",
                    r.problems
                );
            }
        }
    }
}

#[test]
fn removing_a_name_across_a_sector_never_leaves_a_dangling_long_name() {
    straddle(false);
}

#[test]
fn renaming_a_name_across_a_sector_never_leaves_a_dangling_long_name() {
    straddle(true);
}

/// Free clusters that hold old directory-like bytes (as on a used stick): a directory that
/// grows into one must zero it before linking it, or a cut between the link and the zeros
/// shows those bytes as entries. Every subset of the unflushed writes at every cut.
#[test]
fn a_directory_growing_over_old_bytes_never_shows_them_at_any_cut() {
    let mut base = mkfs::image(SMALL, 1);
    let l = mkfs::layout(&mkfs::Params::new(SMALL, 1));
    let data0 = l.first_data as usize * 512;
    // A plausible short entry: `GARBAGE.TXT`, cluster 777, 5000 bytes.
    let mut slot = [0u8; 32];
    slot[..11].copy_from_slice(b"GARBAGE TXT");
    slot[11] = 0x20;
    slot[26..28].copy_from_slice(&777u16.to_le_bytes());
    slot[28..32].copy_from_slice(&5000u32.to_le_bytes());
    // Every slot of clusters 3 to 399 (cluster 2 is the root), all free in the FAT.
    for c in 3..400usize {
        let off = data0 + (c - 2) * 512;
        for s in 0..16 {
            base[off + s * 32..off + s * 32 + 32].copy_from_slice(&slot);
        }
    }
    check(&MemDevice::new(base.clone())).assert_clean();
    let (dev, log) = MemDevice::recording(base.clone());
    let mut vol = Volume::open(dev).unwrap();
    let root = vol.root();
    // Long names grow the root past its first cluster, then a new directory grows too.
    for i in 0..12 {
        put(&mut vol, root, &format!("Long name number {i}.txt"), b"", 1);
        vol.flush().unwrap();
    }
    let sub = vol.create_dir(root, "Sub directory", t0()).unwrap();
    vol.flush().unwrap();
    for i in 0..10 {
        put(&mut vol, sub, &format!("Inner long name {i}.txt"), b"", 1);
    }
    vol.close().unwrap();
    let ops = log.borrow().clone();
    let mut images = 0;
    every_unflushed_subset(&base, &ops, |cut, img| {
        images += 1;
        let r = check(img);
        assert!(r.damage().is_empty(), "cut {cut}: {:#?}", r.damage());
        assert!(
            !r.tree.keys().any(|k| k.contains("GARBAGE")),
            "cut {cut}: old bytes shown as an entry"
        );
    });
    assert!(images > ops.len(), "{images}");
    let r = check(&cut_image(&base, &ops, ops.len(), &mut || true));
    r.assert_clean();
    assert_eq!(r.tree.len(), 1 + 12 + 1 + 10);
}

/// A clean volume whose root holds `FILE00.TXT` to `FILE13.TXT` (slots 0 to 13) and its end
/// marker in slot 14, with old bytes (a plausible `GARBAGE.TXT`, cluster 777, 5000 bytes) in
/// every later slot of its first two sectors, as another writer may leave them. With `spc` 2
/// the two sectors are one cluster; with `spc` 1 the root is two linked clusters.
fn old_bytes_past_the_end(spc: u8) -> Vec<u8> {
    let bytes = if spc == 1 { SMALL } else { 72 << 20 };
    let l = mkfs::layout(&mkfs::Params::new(bytes, spc));
    let mut base = mkfs::image(bytes, spc);
    let slot = |img: &mut Vec<u8>, at: usize, n: &[u8; 11], c: u32, size: u32| {
        let e = &mut img[at..at + 32];
        e.fill(0);
        e[..11].copy_from_slice(n);
        e[11] = 0x20;
        e[26..28].copy_from_slice(&(c as u16).to_le_bytes());
        e[28..32].copy_from_slice(&size.to_le_bytes());
    };
    let data0 = l.first_data as usize * 512;
    // Root slot `s` lives in cluster 2 (sector 0) or, past 16 with one sector per cluster, in
    // cluster 3, linked from 2 in both FATs.
    let at = |s: usize| {
        if spc == 1 && s >= 16 {
            data0 + 512 + (s - 16) * 32
        } else {
            data0 + s * 32
        }
    };
    if spc == 1 {
        for copy in 0..2usize {
            let fat = (32 + copy * l.fat_sectors as usize) * 512;
            base[fat + 8..fat + 12].copy_from_slice(&3u32.to_le_bytes());
            base[fat + 12..fat + 16].copy_from_slice(&0x0FFF_FFFFu32.to_le_bytes());
        }
        // The FSInfo free count follows the FAT.
        let free = u32::from_le_bytes(base[512 + 488..512 + 492].try_into().unwrap()) - 1;
        base[512 + 488..512 + 492].copy_from_slice(&free.to_le_bytes());
    }
    for s in 0..14 {
        let mut n = *b"FILE00  TXT";
        n[4] = b'0' + (s / 10) as u8;
        n[5] = b'0' + (s % 10) as u8;
        slot(&mut base, at(s), &n, 0, 0);
    }
    base[at(14)..at(14) + 32].fill(0);
    for s in 15..32 {
        slot(&mut base, at(s), b"GARBAGE TXT", 777, 5000);
    }
    let r = check(&MemDevice::new(base.clone()));
    assert!(
        r.problems.iter().all(|p| matches!(p, Problem::AfterEnd(_))),
        "{:?}",
        r.problems
    );
    assert_eq!(r.tree.len(), 15);
    base
}

/// A new name whose entries replace the end marker and reach into the next sector over old
/// bytes: no cut, with any subset of the unflushed writes, may show those bytes as entries.
#[test]
fn old_bytes_past_the_end_marker_never_show_at_any_cut() {
    for (spc, name) in [
        (2u8, "A rather long new name 123.txt"),
        (1, "A rather long new name 123.txt"),
        // 1 + 1 slots at 14 and 15, one sector: the slot after the run is the next
        // sector's first.
        (2, "short.txt"),
    ] {
        let base = old_bytes_past_the_end(spc);
        let (dev, log) = MemDevice::recording(base.clone());
        let mut vol = Volume::open(dev).unwrap();
        let root = vol.root();
        put(&mut vol, root, name, b"new", 3);
        vol.close().unwrap();
        let ops = log.borrow().clone();
        let path = format!("/{name}");
        let mut images = 0;
        every_unflushed_subset(&base, &ops, |cut, img| {
            images += 1;
            let r = check(img);
            let damage: Vec<_> = r
                .damage()
                .into_iter()
                .filter(|p| !matches!(p, Problem::AfterEnd(_)))
                .collect();
            assert!(damage.is_empty(), "spc {spc} {name} cut {cut}: {damage:#?}");
            assert!(
                !r.tree.keys().any(|k| k.contains("GARBAGE")),
                "spc {spc} {name} cut {cut}: old bytes shown as an entry"
            );
            for s in 0..14 {
                assert!(
                    r.tree.contains_key(&format!("/FILE{s:02}.TXT")),
                    "cut {cut}"
                );
            }
            if let Some(got) = r.file(&path) {
                assert!(got.is_empty() || got == b"new", "cut {cut}: {got:?}");
            }
        });
        assert!(images > ops.len(), "{images}");
        // Old bytes beyond the new end marker may stay (hidden), nothing else.
        let r = check(&cut_image(&base, &ops, ops.len(), &mut || true));
        assert!(
            r.problems.iter().all(|p| matches!(p, Problem::AfterEnd(_))),
            "spc {spc} {name}: {:?}",
            r.problems
        );
        assert_eq!(r.file(&path).unwrap(), b"new");
    }
}
