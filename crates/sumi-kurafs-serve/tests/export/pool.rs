//! A real Kura pool as the source: selection, salvage reads, damage, and a source disk that
//! is the same before and after the export.

use super::*;
use export::{Outcome, PoolSource, SkipReason, View, select};
use sumi_kurafs::sim::SimDisk;
use sumi_kurafs::{FormatOptions, Mode, ObjKind, Owner, Pool, ROOT_OBJ, VolumeKind};

const T: u64 = NOW;

fn owner(uid: u32, mode: u32) -> Owner {
    Owner {
        uid,
        gid: uid,
        mode,
    }
}

/// A pool with `home/test` (0700): `notes.txt` (0644), `photos/` (0755) with `a.jpg` (0600)
/// and `b.jpg` (0644), a symlink-free tree. Answers the committed image and the volume.
fn pool_image(big: &[u8]) -> (Vec<u8>, VolId) {
    let opts = FormatOptions {
        pool_uuid: SOURCE.pool,
        device_uuid: [2; 16],
        install_uuid: [3; 16],
        now_ns: T,
    };
    let mut p = Pool::format(SimDisk::new(64 << 20), &opts).unwrap();
    let v = p
        .create_volume(
            "home/test",
            [4; 16],
            VolumeKind::File,
            owner(1000, 0o700),
            T,
        )
        .unwrap();
    let f = p
        .create(
            v,
            ROOT_OBJ,
            b"notes.txt",
            ObjKind::File,
            owner(1000, 0o644),
            T,
        )
        .unwrap();
    p.write(v, f, 0, &pattern(1, 5000), T).unwrap();
    let d = p
        .create(v, ROOT_OBJ, b"photos", ObjKind::Dir, owner(1000, 0o755), T)
        .unwrap();
    let a = p
        .create(v, d, b"a.jpg", ObjKind::File, owner(1000, 0o600), T)
        .unwrap();
    p.write(v, a, 0, big, T).unwrap();
    let b = p
        .create(v, d, b"b.jpg", ObjKind::File, owner(1000, 0o644), T)
        .unwrap();
    p.write(v, b, 0, &pattern(3, 100), T).unwrap();
    p.create(v, d, b"link", ObjKind::Symlink, owner(1000, 0o777), T)
        .ok();
    p.commit(T).unwrap();
    (p.into_disk().image().to_vec(), v)
}

fn job_from(sel: Vec<Selected>, commit: u64) -> Job {
    let mut j = job(sel);
    j.source = SourceId {
        pool: SOURCE.pool,
        commit,
    };
    j
}

#[test]
fn a_read_only_pool_exports_byte_for_byte_and_its_disk_is_unchanged() {
    let big = pattern(2, 300_000);
    let (img, v) = pool_image(&big);
    let mut pool = Pool::open(SimDisk::from_image(img.clone()), Mode::ReadOnly).unwrap();
    let sel = select(&mut pool, View::Live, v, ROOT_OBJ, true).unwrap();
    let mut paths: Vec<String> = sel
        .files
        .iter()
        .map(|f| {
            f.path
                .iter()
                .map(|c| format!("/{}", String::from_utf8_lossy(c)))
                .collect()
        })
        .collect();
    paths.sort();
    assert_eq!(paths, ["/notes.txt", "/photos/a.jpg", "/photos/b.jpg"]);
    assert!(sel.skipped.iter().all(|s| s.why == SkipReason::Symlink));
    // The volume root is 0700: nothing in it is readable by others.
    assert!(sel.files.iter().all(|f| f.private));
    let commit = pool.last_commit();
    let j = job_from(sel.files, commit);
    let mut dev = fresh();
    let mut d = open(&mut dev);
    let p = export::prepare(&mut d, &j).unwrap();
    assert_eq!(p.warnings.private_files, 3);
    assert!(p.warnings.private_data());
    let r = export::execute(
        &mut PoolSource {
            pool: &mut pool,
            view: View::Live,
        },
        d,
        &j,
        p,
    );
    assert!(r.complete(), "{r:#?}");
    let o = oracle(&dev);
    o.assert_clean();
    assert_eq!(o.file("/Recovered/notes.txt"), Some(pattern(1, 5000)));
    assert_eq!(o.file("/Recovered/photos/a.jpg"), Some(big));
    assert_eq!(o.file("/Recovered/photos/b.jpg"), Some(pattern(3, 100)));
    assert_eq!(
        pool.into_disk().image(),
        &img[..],
        "the source disk changed"
    );
}

#[test]
fn a_damaged_pool_file_becomes_a_partial_with_its_report() {
    // Distinct 4 KiB blocks, so one can be found on the disk and broken.
    let big: Vec<u8> = (0..65_536u32)
        .flat_map(|i| (i.wrapping_mul(2_654_435_761) ^ 0x5a5a_0000 ^ (i >> 10)).to_le_bytes())
        .collect();
    let (mut img, v) = pool_image(&big);
    let needle = &big[8192..8192 + 64];
    let mut hits = 0;
    let mut at = 0;
    while let Some(i) = img[at..].windows(64).position(|w| w == needle) {
        let o = at + i;
        img[o + 100] ^= 0xff;
        hits += 1;
        at = o + 64;
    }
    assert!(hits >= 1, "block not found on the disk");
    let mut pool = Pool::open(SimDisk::from_image(img.clone()), Mode::ReadOnly).unwrap();
    let sel = select(&mut pool, View::Live, v, ROOT_OBJ, true).unwrap();
    let commit = pool.last_commit();
    let mut j = job_from(sel.files, commit);
    j.options.best_effort = true;
    let mut dev = fresh();
    let mut d = open(&mut dev);
    let p = export::prepare(&mut d, &j).unwrap();
    let r = export::execute(
        &mut PoolSource {
            pool: &mut pool,
            view: View::Live,
        },
        d,
        &j,
        p,
    );
    let line = r
        .files
        .iter()
        .find(|f| f.source.last().unwrap() == b"a.jpg")
        .unwrap();
    let damage = match &line.outcome {
        Outcome::Partial { damage, .. } => *damage,
        o => panic!("{o:?}"),
    };
    assert!(damage.unreadable >= 4096, "{damage:?}");
    let o = oracle(&dev);
    o.assert_clean();
    let partial = o.file("/Recovered/photos/a.jpg.partial").unwrap();
    assert_eq!(partial.len(), big.len(), "offsets kept");
    assert!(
        partial[8192..12288].iter().all(|&b| b == 0),
        "unreadable bytes are zeros"
    );
    // Every byte outside the unreadable ranges is the original.
    let diff = partial.iter().zip(&big).filter(|(a, b)| a != b).count() as u64;
    assert!(diff <= damage.unreadable);
    let text = String::from_utf8(o.file("/Recovered/photos/a.jpg.damage.txt").unwrap()).unwrap();
    assert!(text.contains("Original length:  262144 bytes"), "{text}");
    assert!(o.file("/Recovered/photos/a.jpg").is_none());
    assert_eq!(
        pool.into_disk().image(),
        &img[..],
        "the source disk changed"
    );
}

#[test]
fn a_file_is_private_by_its_own_mode_and_every_directory_above_it() {
    let opts = FormatOptions {
        pool_uuid: SOURCE.pool,
        device_uuid: [2; 16],
        install_uuid: [3; 16],
        now_ns: T,
    };
    let mut p = Pool::format(SimDisk::new(64 << 20), &opts).unwrap();
    let v = p
        .create_volume("shared", [5; 16], VolumeKind::File, owner(1000, 0o755), T)
        .unwrap();
    let mk = |p: &mut Pool<SimDisk>, dir, name: &[u8], kind, mode| {
        p.create(v, dir, name, kind, owner(1000, mode), T).unwrap()
    };
    let open_f = mk(&mut p, ROOT_OBJ, b"open.txt", ObjKind::File, 0o644);
    let own_f = mk(&mut p, ROOT_OBJ, b"own.txt", ObjKind::File, 0o600);
    let pub_d = mk(&mut p, ROOT_OBJ, b"pub", ObjKind::Dir, 0o755);
    let in_pub = mk(&mut p, pub_d, b"in-pub.txt", ObjKind::File, 0o644);
    let shut = mk(&mut p, ROOT_OBJ, b"shut", ObjKind::Dir, 0o700);
    let in_shut = mk(&mut p, shut, b"in-shut.txt", ObjKind::File, 0o644);
    let nox = mk(&mut p, pub_d, b"nox", ObjKind::Dir, 0o754);
    let in_nox = mk(&mut p, nox, b"deep.txt", ObjKind::File, 0o644);
    for f in [open_f, own_f, in_pub, in_shut, in_nox] {
        p.write(v, f, 0, b"x", T).unwrap();
    }
    p.commit(T).unwrap();
    let sel = select(&mut p, View::Live, v, ROOT_OBJ, true).unwrap();
    let mut got: Vec<(String, bool)> = sel
        .files
        .iter()
        .map(|f| {
            let path: Vec<String> = f
                .path
                .iter()
                .map(|c| String::from_utf8_lossy(c).into_owned())
                .collect();
            (path.join("/"), f.private)
        })
        .collect();
    got.sort();
    assert_eq!(
        got,
        [
            ("open.txt".to_string(), false),
            ("own.txt".to_string(), true),
            ("pub/in-pub.txt".to_string(), false),
            ("pub/nox/deep.txt".to_string(), true),
            ("shut/in-shut.txt".to_string(), true),
        ]
    );
}
