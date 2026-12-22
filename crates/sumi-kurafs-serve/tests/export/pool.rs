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
    // The engine cannot create links. Exercise an actual symlink Stat
    // in public_selection_uses_the_inode_kind_and_rejects_service_storage.
    assert_eq!(
        p.create(v, d, b"link", ObjKind::Symlink, owner(1000, 0o777), T),
        Err(sumi_kurafs::Error::Invalid)
    );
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
fn owner_selection_requires_a_current_home_and_an_exact_live_path() {
    let (img, volume) = pool_image(b"private");
    let home = [4; 16];
    let mut pool = Pool::open(SimDisk::from_image(img.clone()), Mode::ReadOnly).unwrap();
    let mut choose =
        |name, uid, id, path: &str| export::Selection::for_owner(&mut pool, name, uid, id, path);
    for (name, uid, id) in [
        ("test", 1001, home),    // the login now names another uid
        ("test", 1000, [8; 16]), // the home was replaced
        ("other", 1000, home),
        ("../service/accountd", 1000, home),
        ("test", 0, home),
    ] {
        assert!(choose(name, uid, id, "").is_err());
    }
    for path in [
        "/",
        "../test",
        "/home/test",
        "photos/",
        "photos//a.jpg",
        "photos/./a.jpg",
        "photos/../notes.txt",
        "photos/link",
        "photos/link/a.jpg",
        ".versions/a",
        "photos/.versions",
        "notes.txt/child",
        "missing",
    ] {
        assert!(choose("test", 1000, home, path).is_err(), "{path}");
    }
    let (f, single) = choose("test", 1000, home, "photos/a.jpg").unwrap();
    assert_eq!(f.vol, volume);
    assert_eq!(single.files.len(), 1);
    assert_eq!(single.files[0].file, f);
    assert_eq!(single.files[0].path, vec![b"a.jpg".to_vec()]);
    assert!(single.files[0].private);
    let (_, subtree) = choose("test", 1000, home, "photos").unwrap();
    assert_eq!(subtree.files.len(), 2);
    assert!(subtree.files.iter().all(|f| f.path.len() == 1 && f.private));
    let (_, whole) = choose("test", 1000, home, "").unwrap();
    assert_eq!(whole.files.len(), 3);
    assert!(whole.skipped.iter().all(|s| s.path.is_empty()));
    assert_eq!(pool.into_disk().image(), img);
}

#[test]
fn a_personal_walk_checks_the_owner_bits_and_never_names_hidden_entries() {
    let (img, v) = pool_image(b"private");
    let mut p = Pool::open(SimDisk::from_image(img), Mode::ReadWrite).unwrap();
    let photos = p.lookup(v, ROOT_OBJ, b"photos").unwrap().unwrap();
    // Search-only owner mode permits lookup by name but not enumeration.
    p.set_mode(v, photos, 0o177, T).unwrap();
    p.create(v, ROOT_OBJ, b"other", ObjKind::File, owner(1001, 0o777), T)
        .unwrap();
    p.create(
        v,
        ROOT_OBJ,
        b"blocked",
        ObjKind::File,
        owner(1000, 0o077),
        T,
    )
    .unwrap();
    let parent = p
        .create(v, ROOT_OBJ, b"sealed", ObjKind::Dir, owner(1000, 0o477), T)
        .unwrap();
    p.create(v, parent, b"leaf", ObjKind::File, owner(1000, 0o777), T)
        .unwrap();
    let foreign = p
        .create(v, ROOT_OBJ, b"foreign", ObjKind::Dir, owner(1001, 0o777), T)
        .unwrap();
    p.create(v, foreign, b"leaf", ObjKind::File, owner(1000, 0o777), T)
        .unwrap();
    p.commit(T).unwrap();
    assert!(export::Selection::for_owner(&mut p, "test", 1000, [4; 16], "").is_err());
    let mut p = Pool::open(p.into_disk(), Mode::ReadOnly).unwrap();
    let mut choose = |path| export::Selection::for_owner(&mut p, "test", 1000, [4; 16], path);
    for path in ["photos", "other", "blocked", "sealed/leaf", "foreign/leaf"] {
        assert!(choose(path).is_err(), "{path}");
    }
    assert_eq!(choose("photos/b.jpg").unwrap().1.files.len(), 1);
    let (_, sel) = choose("").unwrap();
    assert_eq!(sel.files.len(), 1);
    assert_eq!(sel.files[0].path, vec![b"notes.txt".to_vec()]);
    assert_eq!(sel.skipped.len(), 5);
    assert!(
        sel.skipped
            .iter()
            .all(|s| s.path.is_empty() && s.why == SkipReason::Private)
    );
}

#[test]
fn owner_selection_refuses_a_home_pending_removal() {
    let (img, v) = pool_image(b"private");
    let mut p = Pool::open(SimDisk::from_image(img), Mode::ReadWrite).unwrap();
    p.prepare_home(v, 1000, T).unwrap();
    let mut p = Pool::open(p.into_disk(), Mode::ReadOnly).unwrap();
    assert!(export::Selection::owner_home(&mut p, "test", 1000).is_err());
}

#[test]
fn rescue_charges_each_ancestor_and_refuses_a_partial_selection() {
    let (img, v) = pool_image(b"private");
    let mut p = Pool::open(SimDisk::from_image(img), Mode::ReadWrite).unwrap();
    p.set_mode(v, ROOT_OBJ, 0o755, T).unwrap();
    let parent = "x".repeat(160);
    let mut d = ROOT_OBJ;
    for _ in 0..64 {
        d = p
            .create(v, d, parent.as_bytes(), ObjKind::Dir, owner(1000, 0o755), T)
            .unwrap();
    }
    // The 52 leaf paths alone hold 3,380 components. Ancestor names
    // repeated in a path count, including each component's Vec storage.
    for i in 0..52 {
        p.create(
            v,
            d,
            i.to_string().as_bytes(),
            ObjKind::File,
            owner(1000, 0o644),
            T,
        )
        .unwrap();
    }
    p.commit(T).unwrap();
    let mut p = Pool::open(p.into_disk(), Mode::ReadOnly).unwrap();
    for result in [
        export::Selection::for_owner(&mut p, "test", 1000, [4; 16], "")
            .map(|(_, selection)| selection),
        export::select_public(&mut p, View::Live, v, ROOT_OBJ, true),
    ] {
        assert_eq!(result, Err(export::SourceFault::SelectionTooLarge));
    }
    let smaller = [parent.as_str(); 6].join("/");
    let (_, sel) = export::Selection::for_owner(&mut p, "test", 1000, [4; 16], &smaller).unwrap();
    assert_eq!(sel.files.len(), 52);
    assert_eq!(
        select(&mut p, View::Live, v, ROOT_OBJ, true)
            .unwrap()
            .files
            .len(),
        55
    );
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
    assert!(sel.skipped.is_empty());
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

/// 6K-6a: the recovery console exports only what everyone may read. `home/test` (0700) is
/// not listed at all; below a public root, a 0644 file is taken, a 0640 one, a 0700
/// directory and a 0711 directory (searchable, not listable) are skipped as private and
/// never listed (their files are named nowhere); a 0755 directory is walked. Not reachable,
/// the start is skipped whole. `select` still takes everything, marking privacy.
#[test]
fn the_public_selection_takes_only_what_everyone_may_read() {
    use export::select_public;
    let (img, home) = pool_image(&pattern(2, 1000));
    let mut pool = Pool::open(SimDisk::from_image(img), Mode::ReadOnly).unwrap();
    let sel = select_public(&mut pool, View::Live, home, ROOT_OBJ, true).unwrap();
    assert!(sel.files.is_empty());
    assert_eq!(sel.skipped.len(), 1);
    assert_eq!(sel.skipped[0].path, Vec::<Vec<u8>>::new());
    assert_eq!(sel.skipped[0].why, SkipReason::Private);

    let mut p = Pool::format(
        SimDisk::new(64 << 20),
        &FormatOptions {
            pool_uuid: SOURCE.pool,
            device_uuid: [2; 16],
            install_uuid: [3; 16],
            now_ns: T,
        },
    )
    .unwrap();
    let v = p
        .create_volume("data/pub", [5; 16], VolumeKind::File, owner(1000, 0o755), T)
        .unwrap();
    let mk = |p: &mut Pool<SimDisk>, dir, name: &[u8], kind, mode| {
        p.create(v, dir, name, kind, owner(1000, mode), T).unwrap()
    };
    let open = mk(&mut p, ROOT_OBJ, b"open.txt", ObjKind::File, 0o644);
    p.write(v, open, 0, b"open", T).unwrap();
    mk(&mut p, ROOT_OBJ, b"group.txt", ObjKind::File, 0o640);
    let closed = mk(&mut p, ROOT_OBJ, b"closed", ObjKind::Dir, 0o700);
    mk(&mut p, closed, b"inside.txt", ObjKind::File, 0o644);
    let blind = mk(&mut p, ROOT_OBJ, b"blind", ObjKind::Dir, 0o711);
    mk(&mut p, blind, b"hidden.txt", ObjKind::File, 0o644);
    // Others may list `peek` but not search it: not open to them.
    let peek = mk(&mut p, ROOT_OBJ, b"peek", ObjKind::Dir, 0o754);
    mk(&mut p, peek, b"seen.txt", ObjKind::File, 0o644);
    let sub = mk(&mut p, ROOT_OBJ, b"sub", ObjKind::Dir, 0o755);
    mk(&mut p, sub, b"deep.txt", ObjKind::File, 0o604);
    p.commit(T).unwrap();
    let img = p.into_disk().image().to_vec();
    let mut pool = Pool::open(SimDisk::from_image(img), Mode::ReadOnly).unwrap();

    let sel = select_public(&mut pool, View::Live, v, ROOT_OBJ, true).unwrap();
    let mut taken: Vec<_> = sel.files.iter().map(|f| f.path.concat()).collect();
    taken.sort();
    assert_eq!(taken, [b"open.txt".to_vec(), b"subdeep.txt".to_vec()]);
    assert!(sel.files.iter().all(|f| !f.private));
    assert!(sel.skipped.iter().all(|s| s.why == SkipReason::Private));
    let mut private: Vec<_> = sel.skipped.iter().map(|s| s.path.concat()).collect();
    private.sort();
    assert_eq!(
        private,
        [
            b"blind".to_vec(),
            b"closed".to_vec(),
            b"group.txt".to_vec(),
            b"peek".to_vec()
        ]
    );
    // Not reachable: nothing listed.
    let sel = select_public(&mut pool, View::Live, v, ROOT_OBJ, false).unwrap();
    assert!(sel.files.is_empty());
    assert_eq!(sel.skipped.len(), 1);
    // `select` lists everything, marking what others may not read (`group.txt`, `inside.txt`
    // below a 0700 directory and `seen.txt` below a 0754 one; `hidden.txt` below a 0711 one
    // others may reach by name is not private to it, though no one but its owner may list
    // it).
    let all = select(&mut pool, View::Live, v, ROOT_OBJ, true).unwrap();
    assert_eq!(all.files.len(), 6);
    let mut private: Vec<_> = all
        .files
        .iter()
        .filter(|f| f.private)
        .map(|f| f.path.concat())
        .collect();
    private.sort();
    assert_eq!(
        private,
        [
            b"closedinside.txt".to_vec(),
            b"group.txt".to_vec(),
            b"peekseen.txt".to_vec()
        ]
    );
}

/// S02. A source may carry set-id and sticky bits. They survive selection
/// on an otherwise public file but grant no rights, even to its owner.
/// The current engine rejects symlink creation, so also exercise the same
/// classifier on a symlink inode instead of silently omitting this case.
#[test]
fn public_selection_uses_the_inode_kind_and_rejects_service_storage() {
    use export::{PublicAccess, select_public};
    use sumi_ramfs::Who;
    let mut p = Pool::format(
        SimDisk::new(64 << 20),
        &FormatOptions {
            pool_uuid: SOURCE.pool,
            device_uuid: [2; 16],
            install_uuid: [3; 16],
            now_ns: T,
        },
    )
    .unwrap();
    let dir = owner(90, 0o1777);
    let v = p
        .create_volume("etc", [4; 16], VolumeKind::File, dir, T)
        .unwrap();
    let file = p
        .create(v, ROOT_OBJ, b"visible", ObjKind::File, owner(90, 0o7755), T)
        .unwrap();
    p.create(v, ROOT_OBJ, b"hidden", ObjKind::File, owner(90, 0o7700), T)
        .unwrap();
    let service = p
        .create_volume("var", [5; 16], VolumeKind::Service, dir, T)
        .unwrap();
    let named = p
        .create_volume("service/data", [6; 16], VolumeKind::File, dir, T)
        .unwrap();
    p.commit(T).unwrap();
    let mut p = Pool::open(p.into_disk(), Mode::ReadOnly).unwrap();
    let who = Who::new(90, 90, &[]);
    let access = PublicAccess::new(&who);
    let mut inode = p.stat(v, file).unwrap();
    assert!(access.read(&inode));
    inode.kind = ObjKind::Symlink;
    assert!(!access.read(&inode) && !access.search(&inode) && !access.list(&inode));
    let sel = select_public(&mut p, View::Live, v, ROOT_OBJ, true).unwrap();
    assert_eq!(sel.files.len(), 1);
    assert_eq!((sel.files[0].file.obj, sel.files[0].mode), (file, 0o7755));
    assert_eq!(sel.skipped.len(), 1);
    assert_eq!(sel.skipped[0].why, SkipReason::Private);
    for (vol, reachable) in [(service, true), (named, true), (v, false)] {
        let sel = access
            .select(&mut p, View::Live, vol, ROOT_OBJ, reachable)
            .unwrap();
        assert!(sel.files.is_empty());
        assert_eq!(sel.skipped.len(), 1);
        assert_eq!(sel.skipped[0].why, SkipReason::Private);
        assert!(sel.skipped[0].path.is_empty());
    }
}

/// The legacy preview ID (6K-6a) binds the pool, commit, directory and
/// target. Only the v2 resume ID can identify a copy across a rewind.
#[test]
fn the_job_id_names_the_export() {
    use export::{FileRef, job_id};
    let src = SourceId {
        pool: [7; 16],
        commit: 9,
    };
    let dir = FileRef {
        vol: VolId(3),
        obj: ROOT_OBJ,
    };
    let t = vec!["Recovered".to_string()];
    let id = job_id(src, dir, &t);
    // Independent v1 vector. After the pool UUID come five little-endian
    // u64s (9, 3, 1, 1, 9) and the nine bytes of "Recovered".
    assert_eq!(
        id,
        [
            196, 116, 147, 195, 224, 148, 166, 255, 111, 6, 186, 108, 167, 227, 20, 123
        ]
    );
    assert_eq!(id, job_id(src, dir, &t));
    let others = [
        job_id(SourceId { commit: 10, ..src }, dir, &t),
        job_id(
            SourceId {
                pool: [8; 16],
                ..src
            },
            dir,
            &t,
        ),
        job_id(
            src,
            FileRef {
                vol: VolId(4),
                ..dir
            },
            &t,
        ),
        job_id(
            src,
            FileRef {
                obj: ObjId(ROOT_OBJ.0 + 1),
                ..dir
            },
            &t,
        ),
        job_id(src, dir, &[]),
        job_id(src, dir, &["Recovered".into(), "x".into()]),
        job_id(src, dir, &["Recoveredx".into()]),
        job_id(src, dir, &["Recov".into(), "ered".into()]),
    ];
    for (i, o) in others.iter().enumerate() {
        assert_ne!(*o, id, "{i}");
    }
    // Names are length-prefixed: the same bytes split otherwise are another target.
    assert_ne!(
        job_id(src, dir, &["ab".into(), "c".into()]),
        job_id(src, dir, &["a".into(), "bc".into()])
    );
    assert_eq!(export::JOB_ID_CONTEXT, "org.sumi.kurafs.export.job.v1");
}
