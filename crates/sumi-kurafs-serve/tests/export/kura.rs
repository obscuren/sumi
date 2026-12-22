//! The Kura export disk (KuraFS 6K-4b, invariant K-E4): a second, separately opened writable
//! pool holding one volume `export`. What files keep (owner, mode, exact times), names,
//! admission (only a pool shown to be an export disk; installation media, system disks,
//! other pools and the source refused), sessions, power cuts and damage. On `sumi-fat`'s
//! in-memory device holding real pool images.

use std::collections::BTreeSet;

use super::*;
use export::{
    Access, AdmitRefusal, Consent, Context, EXPORT_NODE, ExportOwner, Format, KuraDestination,
    Layout, OpenRefusal, Outcome, SessionError, Stale, Stop,
};
use fat::cut_image;
use sumi_fat::{Device, DeviceError};
use sumi_kurafs::gpt::{KURA_POOL_TYPE, write_one};
use sumi_kurafs::sim::SimDisk;
use sumi_kurafs::{FormatOptions, Mode, ObjKind, Owner, Pool, ROOT_OBJ, Stat, VolumeKind};

const POOL: [u8; 16] = [0x51; 16];
const DEST: [u8; 16] = [0xd5; 16];
const CTX: Context<'static> = Context {
    source_node: "/dev/blk0",
    source_pool: POOL,
};
const OURS: ExportOwner = ExportOwner {
    uid: 4242,
    gid: 4343,
};
const T0: u64 = 5_000_000_000_000;
const SIZE: u64 = 40 << 20;

fn opts(uuid: [u8; 16]) -> FormatOptions {
    FormatOptions {
        pool_uuid: uuid,
        device_uuid: [2; 16],
        install_uuid: [3; 16],
        now_ns: NOW,
    }
}

fn root_owner() -> Owner {
    Owner {
        uid: 0,
        gid: 0,
        mode: 0o755,
    }
}

/// A pool of `size` bytes with `uuid` and these volumes, committed.
fn pool_with(uuid: [u8; 16], size: u64, vols: &[(&str, VolumeKind)]) -> Vec<u8> {
    let mut p = Pool::format(SimDisk::new(size), &opts(uuid)).unwrap();
    for (i, (name, kind)) in vols.iter().enumerate() {
        p.create_volume(name, [0x10 + i as u8; 16], *kind, root_owner(), NOW)
            .unwrap();
    }
    p.commit(NOW).unwrap();
    p.into_disk().image().to_vec()
}

/// A raw Kura export disk: one file volume `export`.
fn export_disk(uuid: [u8; 16]) -> MemDevice {
    MemDevice::new(pool_with(uuid, SIZE, &[("export", VolumeKind::File)]))
}

/// A GPT disk whose only partition holds the pool `vols` make.
fn gpt_disk(uuid: [u8; 16], vols: &[(&str, VolumeKind)]) -> MemDevice {
    let mut sd = SimDisk::new(64 << 20);
    let (start, len) = write_one(&mut sd, &KURA_POOL_TYPE, [1; 16], [2; 16]).unwrap();
    let mut img = sd.image().to_vec();
    let pool = pool_with(uuid, len, vols);
    img[start as usize..(start + len) as usize].copy_from_slice(&pool);
    MemDevice::new(img)
}

fn open_kura(dev: &mut MemDevice) -> KuraDestination<&mut MemDevice> {
    KuraDestination::open(dev, OURS, NOW).expect("open the Kura export disk")
}

/// The pool on a raw export disk image, read-only, and its export volume.
fn reopen(img: &[u8]) -> (Pool<SimDisk>, sumi_kurafs::VolId) {
    let mut p = Pool::open(SimDisk::from_image(img.to_vec()), Mode::ReadOnly).unwrap();
    let v = p.volume("export").unwrap().unwrap();
    (p, v)
}

/// The object at `path` (from the export volume's root), and its stat.
fn at(p: &mut Pool<SimDisk>, v: sumi_kurafs::VolId, path: &str) -> (sumi_kurafs::ObjId, Stat) {
    let mut o = ROOT_OBJ;
    for c in path.split('/') {
        o = p
            .lookup(v, o, c.as_bytes())
            .unwrap()
            .unwrap_or_else(|| panic!("{path}: no {c}"));
    }
    let st = p.stat(v, o).unwrap();
    (o, st)
}

fn read(p: &mut Pool<SimDisk>, v: sumi_kurafs::VolId, path: &str) -> Vec<u8> {
    let (o, st) = at(p, v, path);
    let mut b = vec![0u8; st.size as usize];
    let mut off = 0;
    while off < b.len() {
        let n = p.read(v, o, off as u64, &mut b[off..]).unwrap();
        assert!(n > 0);
        off += n;
    }
    b
}

/// Owner, group, mode and modification time.
type Attrs = (u32, u32, u32, u64);

/// Every file below `/Recovered` on the pool, by path, the job folder's included: its bytes
/// and attributes.
fn kura_tree(img: &[u8]) -> BTreeMap<String, (Vec<u8>, Attrs)> {
    let (mut p, v) = reopen(img);
    let mut out = BTreeMap::new();
    let Some(top) = p.lookup(v, ROOT_OBJ, b"Recovered").unwrap() else {
        return out;
    };
    let mut stack = vec![(top, String::from("/Recovered"))];
    while let Some((d, path)) = stack.pop() {
        let page = p.read_dir(v, d, 0, 4096).unwrap();
        for e in page.entries {
            let name = String::from_utf8_lossy(&e.name).into_owned();
            let full = format!("{path}/{name}");
            match e.kind {
                ObjKind::Dir => stack.push((e.obj, full)),
                _ => {
                    let rel = full.trim_start_matches('/').to_string();
                    let body = read(&mut p, v, rel.as_str());
                    let st = p.stat(v, e.obj).unwrap();
                    out.insert(full, (body, (st.uid, st.gid, st.mode, st.mtime_ns)));
                }
            }
        }
    }
    out
}

/// Every file below `/Recovered` but the job folder's, by path.
fn kura_files(img: &[u8]) -> BTreeMap<String, Vec<u8>> {
    kura_tree(img)
        .into_iter()
        .filter(|(k, _)| !k.contains(&format!("/{FOLDER}/")))
        .map(|(k, (b, _))| (k, b))
        .collect()
}

/// The attributes of every file below `/Recovered` but the job folder's.
fn kura_attrs(img: &[u8]) -> BTreeMap<String, Attrs> {
    kura_tree(img)
        .into_iter()
        .filter(|(k, _)| !k.contains(&format!("/{FOLDER}/")))
        .map(|(k, (_, a))| (k, a))
        .collect()
}

/// Every file in the job folder that is not a record (a staging copy), with its mode.
fn staging_modes(img: &[u8]) -> Vec<(String, u32)> {
    kura_tree(img)
        .into_iter()
        .filter(|(k, _)| k.contains(&format!("/{FOLDER}/")) && !k.ends_with(".REC"))
        .map(|(k, (_, a))| (k, a.2))
        .collect()
}

fn kura_export(dev: &mut MemDevice, src: &mut FakeSource, job: &Job) -> Report {
    let mut d = open_kura(dev);
    let p = export::prepare(&mut d, job).expect("prepare");
    export::execute(src, d, job, p)
}

#[test]
fn recovery_resume_rechecks_permissions_despite_matching_bytes() {
    let mut dev = export_disk(DEST);
    let (mut src, sels) = world(&[("a", pattern(1, 100))]);
    let j = job(sels);
    assert!(kura_export(&mut dev, &mut src, &j).complete());
    let mut pool = Pool::open(SimDisk::from_image(dev.data), Mode::ReadWrite).unwrap();
    let vol = pool.volume("export").unwrap().unwrap();
    let (obj, _) = at(&mut pool, vol, "Recovered/a");
    pool.set_mode(vol, obj, 0o777, NOW).unwrap();
    pool.commit(NOW).unwrap();
    let mut dev = MemDevice::new(pool.into_disk().image().to_vec());
    let mut d = open_kura(&mut dev);
    let p = export::prepare_verified(&mut d, &j, &mut src).unwrap();
    assert!(p.kept.is_empty());
    assert_eq!(p.lost.len(), 1);
    assert!(p.plan[0].renamed);
}

#[test]
fn files_keep_their_owner_mode_and_exact_times() {
    let mut dev = export_disk(DEST);
    let (mut src, mut sels) = world(&[
        ("notes.txt", pattern(1, 5000)),
        ("private/key", pattern(2, 300)),
        ("bin/tool", pattern(3, 70_000)),
        ("empty", Vec::new()),
    ]);
    // Owners, groups, modes and times of every kind, to the nanosecond.
    sels[0].mtime_ns = NOW - 123_456_789;
    sels[1].uid = 1001;
    sels[1].gid = 1002;
    sels[1].mode = 0o600;
    sels[1].mtime_ns = 1_000_000_001;
    sels[1].private = true;
    sels[2].mode = 0o4755;
    sels[2].mtime_ns = 7;
    sels[3].uid = 0;
    sels[3].mode = 0o1777;
    let j = job(sels.clone());
    let r = kura_export(&mut dev, &mut src, &j);
    assert!(r.complete(), "{r:#?}");
    assert!(r.mapping().next().is_none());
    let (mut p, v) = reopen(&dev.data);
    for s in &sels {
        let path = format!(
            "Recovered/{}",
            s.path
                .iter()
                .map(|c| String::from_utf8_lossy(c).into_owned())
                .collect::<Vec<_>>()
                .join("/")
        );
        let (_, st) = at(&mut p, v, &path);
        assert_eq!(st.kind, ObjKind::File, "{path}");
        assert_eq!((st.uid, st.gid, st.mode), (s.uid, s.gid, s.mode), "{path}");
        assert_eq!(st.mtime_ns, s.mtime_ns, "{path}");
        assert_eq!(st.size, s.len, "{path}");
        assert_eq!(
            read(&mut p, v, &path),
            src.files[&s.file.obj.0].data,
            "{path}"
        );
    }
    // What the export made for itself belongs to the account it was opened for.
    for d in ["Recovered", "Recovered/private", "Recovered/bin"] {
        let (_, st) = at(&mut p, v, d);
        assert_eq!(
            (st.kind, st.uid, st.gid, st.mode),
            (ObjKind::Dir, OURS.uid, OURS.gid, 0o700),
            "{d}"
        );
    }
    let folder = format!("Recovered/{FOLDER}");
    let (jd, st) = at(&mut p, v, &folder);
    assert_eq!((st.uid, st.gid, st.mode), (OURS.uid, OURS.gid, 0o700));
    let recs = p.read_dir(v, jd, 0, 100).unwrap().entries;
    assert_eq!(recs.len(), 1, "one record, no staging file left");
    let rec = format!("{folder}/{}", String::from_utf8_lossy(&recs[0].name));
    assert!(rec.ends_with(".REC"));
    let (_, st) = at(&mut p, v, &rec);
    assert_eq!((st.uid, st.gid, st.mode), (OURS.uid, OURS.gid, 0o600));
}

#[test]
fn a_partial_copy_keeps_the_owner_but_never_set_id_bits_and_its_report_drops_execute() {
    let mut dev = export_disk(DEST);
    let mut src = FakeSource::default();
    let mut f = FakeFile::new(pattern(9, 20_000));
    f.unreadable = vec![4096..8192];
    src.files.insert(10, f);
    let mut s = sel("photo.jpg", 10, 20_000);
    s.uid = 1007;
    s.gid = 1008;
    s.mode = 0o6751;
    s.mtime_ns = 99;
    let mut j = job(vec![s]);
    j.options.best_effort = true;
    let r = kura_export(&mut dev, &mut src, &j);
    assert!(r.complete(), "{r:#?}");
    assert!(matches!(r.files[0].outcome, Outcome::Partial { .. }));
    let (mut p, v) = reopen(&dev.data);
    let (_, st) = at(&mut p, v, "Recovered/photo.jpg.partial");
    assert_eq!(
        (st.uid, st.gid, st.mode, st.mtime_ns),
        (1007, 1008, 0o751, 99)
    );
    let (_, st) = at(&mut p, v, "Recovered/photo.jpg.damage.txt");
    assert_eq!((st.uid, st.gid, st.mode), (1007, 1008, 0o640));
    assert!(p.lookup(v, ROOT_OBJ, b"photo.jpg").unwrap().is_none());
}

#[test]
fn a_kura_disk_says_what_it_keeps_and_still_warns_about_private_data() {
    let mut dev = export_disk(DEST);
    let mut d = open_kura(&mut dev);
    let f = d.fidelity();
    assert!(f.owner && f.mode && f.name_bytes && !f.local_time);
    assert_eq!((f.time_step_ns, f.max_file, f.max_name), (1, 1 << 44, 255));
    let mut a = sel("a", 10, 10);
    a.private = true;
    let mut b = sel("b", 11, 10);
    b.uid = 1001;
    let c = sel("c", 12, 10);
    let p = export::prepare(&mut d, &job(vec![a, b, c.clone()])).unwrap();
    let w = p.warnings;
    assert!(!w.unprotected && !w.coarse_times);
    assert_eq!((w.private_files, w.other_owners), (1, 1));
    assert!(w.private_data());
    let t = w.text();
    assert!(t.contains("keeps owners and permissions"), "{t}");
    assert!(t.contains("with other tools"), "{t}");
    assert!(t.contains("1 of the files are private"), "{t}");
    assert!(t.contains("1 of the files belong to other accounts"), "{t}");
    assert!(!t.contains("two-second"), "{t}");
    let p = export::prepare(&mut d, &job(vec![c])).unwrap();
    assert!(!p.warnings.private_data());
    assert_eq!(p.warnings.text(), "");
    // A file over FAT's 4 GiB is planned, not refused; this small disk has no room for it.
    let mut src = FakeSource::default();
    let mut big = FakeFile::new(Vec::new());
    big.never_read = true;
    src.files.insert(20, big);
    let j = job(vec![sel("big.img", 20, 5 << 30)]);
    let p = export::prepare(&mut d, &j).unwrap();
    assert_eq!(p.plan[0].refused, None);
    let r = export::execute(&mut src, d, &j, p);
    assert_eq!(r.files[0].outcome, Outcome::NoSpace);
    assert_eq!(r.stopped, None);
}

#[test]
fn names_are_bytes_with_only_unsafe_ones_changed() {
    let mut dev = export_disk(DEST);
    let long = "é".repeat(127); // 254 bytes, 127 UTF-16 units
    let raw: Vec<(Vec<u8>, &str, bool)> = vec![
        (b"Readme".to_vec(), "Readme", false),
        (b"readme".to_vec(), "readme", false),
        (b"a\\b".to_vec(), "a_b", true),
        (b"tab\there".to_vec(), "tab_here", true),
        (vec![b'x', 0xff, b'y'], "x_y", true),
        (b".versions".to_vec(), "_.versions", true),
        (b"CON".to_vec(), "CON", false),
        (b"trailing. ".to_vec(), "trailing. ", false),
    ];
    let mut src = FakeSource::default();
    let mut sels = Vec::new();
    for (i, (n, _, _)) in raw.iter().enumerate() {
        let obj = 10 + i as u64;
        src.files.insert(obj, FakeFile::new(pattern(obj, 50)));
        let mut s = sel("x", obj, 50);
        s.path = vec![n.clone()];
        sels.push(s);
    }
    // Two files whose 254-byte name is taken: the second is numbered within 255 bytes.
    for k in 0..2 {
        let obj = 40 + k;
        src.files.insert(obj, FakeFile::new(pattern(obj, 10)));
        let mut s = sel("x", obj, 10);
        s.path = vec![format!("d{k}").into_bytes(), long.clone().into_bytes()];
        sels.push(s);
    }
    {
        // An earlier file holds the long name in d1.
        let mut d = open_kura(&mut dev);
        let root = d.root();
        let rec = d.create_dir(root, "Recovered", NOW).unwrap();
        let d1 = d.create_dir(rec, "d1", NOW).unwrap();
        let new = export::NewFile {
            mtime_ns: NOW,
            owner: None,
        };
        let w = d.create(d1, &long, new).unwrap();
        d.finish(w).unwrap();
        d.close().unwrap();
    }
    let j = job(sels);
    let r = kura_export(&mut dev, &mut src, &j);
    assert!(r.complete(), "{r:#?}");
    for (i, (_, want, changed)) in raw.iter().enumerate() {
        assert_eq!(r.files[i].name, *want);
        assert_eq!(r.files[i].name_changes != 0, *changed, "{want}");
    }
    let n = &r.files[raw.len()];
    assert_eq!(n.name, long);
    let n = &r.files[raw.len() + 1];
    assert!(n.renamed && n.name.len() <= 255, "{} bytes", n.name.len());
    assert!(n.name.ends_with(" (2)"), "{}", n.name);
    let files = kura_files(&dev.data);
    assert_eq!(files.len(), raw.len() + 3);
}

#[test]
fn a_kura_rename_never_replaces_and_removal_takes_files_only() {
    let mut dev = export_disk(DEST);
    let mut d = open_kura(&mut dev);
    let root = d.root();
    let new = export::NewFile {
        mtime_ns: NOW,
        owner: None,
    };
    for n in ["a", "b"] {
        let mut w = d.create(root, n, new).unwrap();
        d.write(&mut w, n.as_bytes()).unwrap();
        d.finish(w).unwrap();
    }
    d.create_dir(root, "dir", NOW).unwrap();
    assert_eq!(
        d.rename(root, "a", root, "b"),
        Err(export::DestFault::Exists)
    );
    assert_eq!(
        d.rename(root, "dir", root, "c"),
        Err(export::DestFault::IsDir)
    );
    assert_eq!(d.remove(root, "dir"), Err(export::DestFault::IsDir));
    let mut back = Vec::new();
    d.read_file(root, "b", &mut |x| back.extend_from_slice(x))
        .unwrap();
    assert_eq!(back, b"b");
    // A flush with a writer open is refused, as on FAT.
    let w = d.create(root, "c", new).unwrap();
    assert_eq!(d.flush(), Err(export::DestFault::WritersOpen));
    d.abort(w).unwrap();
    d.flush().unwrap();
}

/// The script of an export on a recording device, for cuts.
struct Script {
    base: Vec<u8>,
    ops: Vec<fat::Op>,
    job: Job,
    src: FakeSource,
    files: BTreeMap<String, Vec<u8>>,
    attrs: BTreeMap<String, Attrs>,
    /// The published paths of files with set-id bits, and their modes.
    set_id: Vec<(String, u32)>,
}

/// Records an export of `files` (path, length, mode), a damaged photo among them, best effort
/// in batches of two, to a raw export disk of `size` bytes.
fn script(size: u64, files: &[(&str, usize, u32)]) -> Script {
    let base = MemDevice::new(pool_with(DEST, size, &[("export", VolumeKind::File)])).data;
    let mut damaged = FakeFile::new(pattern(50, 9000));
    damaged.unreadable = vec![1024..3072];
    let mut src = FakeSource::default();
    let mut sels = Vec::new();
    let mut set_id = Vec::new();
    for (i, (p, n, mode)) in files.iter().enumerate() {
        let obj = 10 + i as u64;
        src.files.insert(obj, FakeFile::new(pattern(obj, *n)));
        let mut s = sel(p, obj, *n as u64);
        s.uid = 1000 + i as u32;
        s.gid = 2000 + i as u32;
        s.mode = *mode;
        s.mtime_ns = 1000 + i as u64;
        if mode & 0o6000 != 0 {
            set_id.push((format!("/Recovered/{p}"), *mode));
        }
        sels.push(s);
    }
    src.files.insert(30, damaged);
    let mut photo = sel("photo.jpg", 30, 9000);
    photo.mode = 0o4755;
    sels.insert(2, photo);
    let mut j = job(sels);
    j.options.best_effort = true;
    j.options.batch_files = 2;
    let (mut dev, log) = MemDevice::recording(base.clone());
    let r = kura_export(&mut dev, &mut src.clone(), &j);
    assert!(r.complete(), "{r:#?}");
    let files = kura_files(&dev.data);
    let attrs = kura_attrs(&dev.data);
    assert_eq!(
        attrs["/Recovered/photo.jpg.partial"].2, 0o755,
        "a partial copy has no set-id bits"
    );
    for (path, mode) in &set_id {
        assert_eq!(attrs[path].2, *mode, "{path}");
    }
    let ops = log.borrow().clone();
    Script {
        base,
        ops,
        job: j,
        src,
        files,
        attrs,
        set_id,
    }
}

/// Cuts the script's export at each of `cuts`, keeping none (mode 0), all (1) or a random
/// half (2) of the unflushed writes, and checks each image and its resumed run.
fn run_cuts(s: &Script, cuts: &[usize], modes: &[u8]) {
    let mut rng = fat::Rng::new(7);
    let mut last_kept: BTreeSet<Vec<Vec<u8>>> = BTreeSet::new();
    for &cut in cuts {
        for &mode in modes {
            let img = match mode {
                0 => cut_image(&s.base, &s.ops, cut, &mut || false).to_vec(),
                1 => cut_image(&s.base, &s.ops, cut, &mut || true).to_vec(),
                _ => cut_image(&s.base, &s.ops, cut, &mut || rng.below(2) == 0).to_vec(),
            };
            // No staging copy ever carries set-id bits; a published set-id file has them all.
            for (k, m) in staging_modes(&img) {
                assert_eq!(m & 0o6000, 0, "cut {cut}: {k} has {m:o}");
            }
            let on_disk = kura_files(&img);
            let attrs = kura_attrs(&img);
            for (path, m) in &s.set_id {
                if let Some(a) = attrs.get(path) {
                    assert_eq!(a.2, *m, "cut {cut}: {path}");
                }
            }
            let mut dev = MemDevice::new(img);
            let mut d = open_kura(&mut dev);
            let p = export::prepare(&mut d, &s.job).unwrap_or_else(|e| panic!("cut {cut}: {e:?}"));
            // Truthful: each source at most once, each counted file the source's bytes there.
            let mut seen = BTreeSet::new();
            for k in &p.kept {
                assert!(seen.insert(k.source.clone()), "cut {cut}: twice");
                let f = s.job.files.iter().find(|f| f.path == k.source).unwrap();
                let want = s.src.files[&f.file.obj.0].exported();
                let name = match &k.outcome {
                    Outcome::AlreadyExported => k.name.clone(),
                    Outcome::AlreadyPartial { partial, .. } => partial.clone(),
                    o => panic!("cut {cut}: kept as {o:?}"),
                };
                let mut path = String::from("/Recovered/");
                for c in &k.dir {
                    path.push_str(c);
                    path.push('/');
                }
                path.push_str(&name);
                assert_eq!(on_disk.get(&path), Some(&want), "cut {cut}: {path}");
                assert_eq!(attrs.get(&path), s.attrs.get(&path), "cut {cut}: {path}");
            }
            if mode == 0 {
                // A published file stays counted: what a returned commit holds never goes.
                assert!(
                    seen.is_superset(&last_kept),
                    "cut {cut}: lost a published file"
                );
                last_kept = seen;
            }
            let mut src = s.src.clone();
            src.reads = Rc::default();
            let rep = export::execute(&mut src, d, &s.job, p);
            assert!(rep.complete(), "cut {cut} mode {mode}: {rep:#?}");
            assert!(rep.left.is_empty(), "cut {cut}: {:?}", rep.left);
            assert_eq!(kura_files(&dev.data), s.files, "cut {cut} mode {mode}");
            assert_eq!(kura_attrs(&dev.data), s.attrs, "cut {cut} mode {mode}");
        }
    }
    if modes.contains(&0) && cuts.last() == Some(&s.ops.len()) {
        assert_eq!(last_kept.len(), s.job.files.len());
    }
}

#[test]
fn every_cut_keeps_published_files_and_resumes_truthfully() {
    let s = script(
        SIZE,
        &[
            ("a", 700, 0o600),
            ("d/b", 0, 0o601),
            ("d/c", 1500, 0o2750),
            ("e", 6000, 0o4755),
            ("f", 333, 0o1777),
        ],
    );
    assert!(s.ops.iter().filter(|o| matches!(o, fat::Op::Flush)).count() > 8);
    let cuts: Vec<usize> = (0..=s.ops.len()).collect();
    run_cuts(&s, &cuts, &[0, 1, 2]);
}

#[test]
fn a_long_file_commits_on_its_own_and_its_cuts_resume_truthfully() {
    // Over `DIRTY_COMMIT_BLOCKS` (8 MiB): the pool commits inside the file's write.
    let big = 9 << 20;
    let s = script(
        64 << 20,
        &[
            ("a", 700, 0o600),
            ("big.img", big, 0o4750),
            ("f", 333, 0o644),
        ],
    );
    // Cuts around every flush (a commit's barriers among them) and a stride through the rest.
    let mut cuts: BTreeSet<usize> = BTreeSet::new();
    for (i, o) in s.ops.iter().enumerate() {
        if matches!(o, fat::Op::Flush) {
            cuts.extend([i.saturating_sub(1), i, i + 1]);
        }
    }
    cuts.extend((0..=s.ops.len()).step_by((s.ops.len() / 24).max(1)));
    cuts.insert(s.ops.len());
    let cuts: Vec<usize> = cuts.into_iter().filter(|&c| c <= s.ops.len()).collect();
    run_cuts(&s, &cuts, &[0, 2]);
}

#[test]
fn a_long_write_keeps_the_pools_dirty_blocks_bounded() {
    let mut dev = MemDevice::new(pool_with(DEST, 64 << 20, &[("export", VolumeKind::File)]));
    let mut d = open_kura(&mut dev);
    let root = d.root();
    let new = export::NewFile {
        mtime_ns: 77,
        owner: Some(export::FileOwner {
            uid: 1,
            gid: 2,
            mode: 0o640,
        }),
    };
    let mut w = d.create(root, "big", new).unwrap();
    // Chunks of 1 MiB: twelve calls, far below the call bound, so the dirty bound commits.
    let chunk = pattern(5, 1 << 20);
    let mut most = 0;
    for _ in 0..(12 << 20) / chunk.len() {
        d.write(&mut w, &chunk).unwrap();
        most = most.max(d.dirty_blocks());
        // At most one chunk past the bound: the next call commits first.
        assert!(d.dirty_blocks() < sumi_kurafs_serve::DIRTY_COMMIT_BLOCKS + 300);
    }
    assert!(most > sumi_kurafs_serve::DIRTY_COMMIT_BLOCKS / 2, "{most}");
    d.finish(w).unwrap();
    drop(d);
    // The pool committed with the writer open: the device was flushed, and a cut now keeps
    // the file's first part.
    assert!(dev.flushes > 0);
    let (mut p, v) = reopen(&dev.data);
    let (_, st) = at(&mut p, v, "big");
    assert!(st.size >= 8 << 20 && st.size < 12 << 20, "{}", st.size);
}

/// Inspects `dev` as the export disk.
fn inspect(dev: &mut MemDevice) -> Result<export::Candidate, AdmitRefusal> {
    let before = dev.writes;
    let r = export::inspect(EXPORT_NODE, &mut *dev, &CTX);
    assert_eq!(dev.writes, before, "inspection wrote");
    r
}

#[test]
fn recovery_repeated_commit_numbers_keep_both_versions_and_a_fresh_copy() {
    // Two read-only fixtures agree on every selected attribute, including
    // the object numbers, time, size and commit. Only the data changed.
    let fixture = |contents: &[u8]| {
        let owner = Owner {
            uid: 1000,
            gid: 1000,
            mode: 0o700,
        };
        let mut pool = Pool::format(SimDisk::new(SIZE), &opts(POOL)).unwrap();
        let v = pool
            .create_volume("home/test", [4; 16], VolumeKind::File, owner, NOW)
            .unwrap();
        let file = pool
            .create(
                v,
                ROOT_OBJ,
                b"notes.txt",
                ObjKind::File,
                Owner {
                    mode: 0o600,
                    ..owner
                },
                NOW,
            )
            .unwrap();
        pool.write(v, file, 0, contents, NOW).unwrap();
        pool.commit(NOW).unwrap();
        pool.into_disk()
    };
    let mut disk = fresh();
    let mut copy = |image: &SimDisk, attempt, kept| {
        let mut pool =
            Pool::open(SimDisk::from_image(image.image().to_vec()), Mode::ReadOnly).unwrap();
        let (_, root) = pool.recovery_head().unwrap();
        let (dir, selection) =
            export::Selection::for_owner(&mut pool, "test", 1000, [4; 16], "").unwrap();
        let mut j = job(selection.files);
        j.source = SourceId {
            pool: pool.uuid(),
            commit: root.commit,
        };
        let candidate = inspect(&mut disk).unwrap();
        j.id = export::resume_id(
            &j,
            dir,
            root,
            [3; 16],
            Some([4; 16]),
            candidate.identity(),
            attempt,
        );
        let mut src = export::PoolSource {
            pool: &mut pool,
            view: export::View::Live,
        };
        let mut d = open(&mut disk);
        let p = export::prepare_verified(&mut d, &j, &mut src).unwrap();
        assert_eq!(p.kept.len(), kept);
        assert_eq!(p.plan.len(), 1 - kept);
        let r = export::execute(&mut src, d, &j, p);
        assert!(r.complete(), "{r:?}");
        assert_eq!(pool.into_disk().image(), image.image());
        (root, j)
    };
    let before = fixture(b"old");
    let after = fixture(b"new");
    let (a, first) = copy(&before, None, 0);
    let (b, second) = copy(&after, None, 0);
    assert_eq!(a.commit, b.commit);
    assert_ne!(a.digest, b.digest);
    assert_eq!(first.files, second.files);
    assert_ne!(first.id, second.id);
    assert_eq!(copy(&after, None, 1).1.id, second.id);
    assert_ne!(copy(&after, Some([5; 16]), 0).1.id, second.id);
    let got = files_below(&oracle(&disk), "/Recovered");
    assert_eq!(got["/Recovered/notes.txt"], b"old");
    assert_eq!(got["/Recovered/notes (2).txt"], b"new");
    assert_eq!(got["/Recovered/notes (3).txt"], b"new");
}

#[test]
fn recovery_binds_the_export_volume_inside_a_kura_pool() {
    let first = inspect(&mut export_disk(DEST)).unwrap();
    // Same device and pool UUIDs and the same volume number and name.
    let mut p = Pool::format(SimDisk::new(SIZE), &opts(DEST)).unwrap();
    p.create_volume("export", [0x21; 16], VolumeKind::File, root_owner(), NOW)
        .unwrap();
    p.commit(NOW).unwrap();
    let mut disk = MemDevice::new(p.into_disk().image().to_vec());
    let second = inspect(&mut disk).unwrap();
    assert_ne!(first.identity().stable, second.identity().stable);
    assert_ne!(first.identity().digest, second.identity().digest);
}

#[test]
fn a_kura_export_disk_is_admitted_whole_or_on_gpt() {
    let mut dev = export_disk(DEST);
    let c = inspect(&mut dev).unwrap();
    let id = c.identity();
    assert_eq!(
        (id.format, id.layout, id.offset),
        (Format::Kura, Layout::Whole, 0)
    );
    assert_eq!(id.pool, DEST);
    assert_eq!(c.access(), Access::Write);
    assert_eq!(c.check_only(), None);
    assert_eq!(id.alias(), "D5D5-D5D5");
    let line = id.describe();
    assert!(
        line.starts_with("Kura export pool D5D5-D5D5, volume \"export\""),
        "{line}"
    );
    assert!(line.contains("keep their owners and permissions"), "{line}");
    let mut g = gpt_disk(DEST, &[("export", VolumeKind::File)]);
    let c = inspect(&mut g).unwrap();
    assert_eq!(c.identity().layout, Layout::Gpt);
    assert_eq!(c.identity().offset, 1 << 20);
    // The same pool on another layout is another disk.
    assert_ne!(
        c.identity().digest,
        inspect(&mut dev).unwrap().identity().digest
    );
}

#[test]
fn media_system_disks_other_pools_and_the_source_stay_refused() {
    let refused = AdmitRefusal::Volume(OpenRefusal::KuraPool);
    // Installation media (Q15): a pool with the volume `install`.
    let mut media = MemDevice::new(pool_with(DEST, SIZE, &[("install", VolumeKind::File)]));
    let e = inspect(&mut media).unwrap_err();
    assert_eq!(e, refused);
    assert!(
        e.message().contains("installation media"),
        "{}",
        e.message()
    );
    let mut media = gpt_disk(DEST, &[("install", VolumeKind::File)]);
    assert_eq!(inspect(&mut media), Err(refused));
    // A system disk's shape, an export volume beside another, the wrong kind, none at all.
    for vols in [
        &[
            ("export", VolumeKind::File),
            ("home/jeff", VolumeKind::File),
        ][..],
        &[
            ("home/jeff", VolumeKind::File),
            ("export", VolumeKind::File),
        ][..],
        &[("export", VolumeKind::File), ("install", VolumeKind::File)][..],
        &[("export", VolumeKind::Service)][..],
        &[("exports", VolumeKind::File)][..],
        &[][..],
    ] {
        let mut dev = MemDevice::new(pool_with(DEST, SIZE, vols));
        assert_eq!(inspect(&mut dev), Err(refused), "{vols:?}");
    }
    // A home being removed is a live volume, though `Pool::volumes` leaves it out.
    let mut p = Pool::format(SimDisk::new(SIZE), &opts(DEST)).unwrap();
    p.create_volume("export", [9; 16], VolumeKind::File, root_owner(), NOW)
        .unwrap();
    let alice = Owner {
        uid: 1000,
        gid: 1000,
        mode: 0o700,
    };
    let home = p
        .create_volume("home/alice", [8; 16], VolumeKind::File, alice, NOW)
        .unwrap();
    p.commit(NOW).unwrap();
    p.prepare_home(home, 1000, NOW).unwrap();
    assert_eq!(p.volumes().unwrap().len(), 1);
    assert_eq!(p.pending_homes().unwrap().len(), 1);
    let mut dev = MemDevice::new(p.into_disk().image().to_vec());
    assert_eq!(inspect(&mut dev), Err(refused));
    assert_eq!(
        KuraDestination::open(&mut dev, OURS, NOW).err(),
        Some(OpenRefusal::KuraPool)
    );
    assert_eq!((dev.writes, dev.flushes), (0, 0));
    // A provisioned pool is a system's, even with the export volume alone.
    let mut p = Pool::format(SimDisk::new(SIZE), &opts(DEST)).unwrap();
    p.create_volume("export", [9; 16], VolumeKind::File, root_owner(), NOW)
        .unwrap();
    p.commit(NOW).unwrap();
    p.mark_provisioned().unwrap();
    let mut dev = MemDevice::new(p.into_disk().image().to_vec());
    assert_eq!(inspect(&mut dev), Err(refused));
    // So is a fresh installation, waiting for its first administrator (KuraFS 6M-3a), even
    // with the export volume alone: neither the check nor the open writes it.
    let mut p = Pool::format_fresh_install(SimDisk::new(SIZE), &opts(DEST)).unwrap();
    p.create_volume("export", [9; 16], VolumeKind::File, root_owner(), NOW)
        .unwrap();
    p.commit(NOW).unwrap();
    let mut dev = MemDevice::new(p.into_disk().image().to_vec());
    assert_eq!(inspect(&mut dev), Err(refused));
    assert_eq!(
        KuraDestination::open(&mut dev, OURS, NOW).err(),
        Some(OpenRefusal::KuraPool)
    );
    assert_eq!((dev.writes, dev.flushes), (0, 0));
    // The source pool, shaped as an export disk: it is the pool's own disk.
    let mut dev = export_disk(POOL);
    assert_eq!(inspect(&mut dev), Err(AdmitRefusal::SourceDisk));
    let mut dev = gpt_disk(POOL, &[("export", VolumeKind::File)]);
    assert_eq!(inspect(&mut dev), Err(AdmitRefusal::SourceDisk));
    // A GPT with another partition beside the pool.
    let mut dev = gpt_disk(DEST, &[("export", VolumeKind::File)]);
    let e = 1024 + 128;
    dev.data[e..e + 16].copy_from_slice(&BASIC);
    dev.data[e + 32..e + 40].copy_from_slice(&40u64.to_le_bytes());
    dev.data[e + 40..e + 48].copy_from_slice(&41u64.to_le_bytes());
    fix_gpt(&mut dev.data);
    assert_eq!(inspect(&mut dev), Err(refused));
    // The only partition is not of the Kura type (a basic data partition holding the pool).
    let mut dev = gpt_disk(DEST, &[("export", VolumeKind::File)]);
    dev.data[1024..1024 + 16].copy_from_slice(&BASIC);
    fix_gpt(&mut dev.data);
    assert_eq!(inspect(&mut dev), Err(refused));
    // A raw pool with a GPT backup header at the device's end.
    let mut img = pool_with(DEST, SIZE, &[("export", VolumeKind::File)]);
    img.extend(vec![0u8; 512]);
    let n = img.len();
    img[n - 512..n - 504].copy_from_slice(b"EFI PART");
    let mut dev = MemDevice::new(img);
    assert_eq!(inspect(&mut dev), Err(refused));
    // A pool whose first label does not read (its backup alone): not shown to be one.
    let mut dev = export_disk(DEST);
    dev.data[100] ^= 1;
    assert_eq!(inspect(&mut dev), Err(refused));
    let mut dev = gpt_disk(DEST, &[("export", VolumeKind::File)]);
    dev.data[(1 << 20) + 100] ^= 1;
    assert_eq!(inspect(&mut dev), Err(refused));
    // Unchanged, both open.
    assert!(inspect(&mut export_disk(DEST)).is_ok());
}

/// Recomputes the primary GPT's entry and header checksums after a test edited its entries.
fn fix_gpt(img: &mut [u8]) {
    let entries = u32::from_le_bytes(img[512 + 80..512 + 84].try_into().unwrap()) as usize;
    let size = u32::from_le_bytes(img[512 + 84..512 + 88].try_into().unwrap()) as usize;
    let crc = crc32(&img[1024..1024 + entries * size]);
    img[512 + 88..512 + 92].copy_from_slice(&crc.to_le_bytes());
    let hs = u32::from_le_bytes(img[512 + 12..512 + 16].try_into().unwrap()) as usize;
    img[512 + 16..512 + 20].fill(0);
    let h = crc32(&img[512..512 + hs]);
    img[512 + 16..512 + 20].copy_from_slice(&h.to_le_bytes());
}

/// A shared device a test can change under a session.
#[derive(Clone)]
struct Bay(Rc<RefCell<MemDevice>>);

impl Device for Bay {
    fn size(&self) -> u64 {
        self.0.borrow().size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DeviceError> {
        self.0.borrow_mut().read(off, buf)
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DeviceError> {
        self.0.borrow_mut().write(off, buf)
    }
    fn flush(&mut self) -> Result<(), DeviceError> {
        self.0.borrow_mut().flush()
    }
}

fn bay(dev: MemDevice) -> Bay {
    Bay(Rc::new(RefCell::new(dev)))
}

fn admitted(b: &Bay, access: Access) -> export::Session<Bay> {
    let c = export::inspect(EXPORT_NODE, b.clone(), &CTX).expect("inspect");
    let k = Consent::confirmed(c.identity(), access, T0);
    let b2 = b.clone();
    c.admit(k, move || Ok(b2), &CTX, 7, T0 + 1).expect("admit")
}

#[test]
fn guarded_kura_rechecks_a_closed_resume_before_accepting_it() {
    let mut disk = export_disk(DEST);
    let (mut src, files) = world(&[("a", vec![1])]);
    let j = job(files);
    assert!(kura_export(&mut disk, &mut src, &j).complete());
    let b = bay(disk);
    let mut s = admitted(&b, Access::Write);
    let mut d = s.open_kura(OURS, T0 + 2).unwrap();
    let p = export::prepare_verified(&mut d, &j, &mut src).unwrap();
    assert_eq!(p.kept.len(), 1);
    assert!(p.plan.is_empty());
    *b.0.borrow_mut() = export_disk([6; 16]);
    let r = export::execute(&mut src, d, &j, p);
    assert_eq!(r.recovered(), 0);
    assert_eq!(
        r.stopped,
        Some(Stop::DestinationLost(export::DestFault::Lost))
    );
    assert_eq!(s.state(), export::SessionState::Stale(Stale::Changed));
    assert_eq!(b.0.borrow().writes, 0);
}

#[test]
fn bounded_kura_listing_checks_the_next_page_before_retaining_it() {
    let mut p = Pool::format(SimDisk::new(SIZE), &opts(DEST)).unwrap();
    let v = p
        .create_volume("export", [4; 16], VolumeKind::File, root_owner(), NOW)
        .unwrap();
    for i in 0..257 {
        p.create(
            v,
            ROOT_OBJ,
            format!("f{i}").as_bytes(),
            ObjKind::File,
            root_owner(),
            NOW,
        )
        .unwrap();
        if i % 64 == 63 {
            p.commit(NOW).unwrap();
        }
    }
    p.commit(NOW).unwrap();
    let mut disk = MemDevice::new(p.into_disk().image().to_vec());
    let mut d = open_kura(&mut disk);
    d.limit_directory_entries(Some(256));
    assert_eq!(
        d.list(ROOT_OBJ).err(),
        Some(export::DestFault::DirectoryLimit)
    );
    assert!(!d.damaged());
    d.limit_directory_entries(Some(257));
    assert_eq!(d.list(ROOT_OBJ).unwrap().len(), 257);
    drop(d);
    assert_eq!(disk.writes, 0);
}

#[test]
fn a_kura_session_exports_through_the_guarded_device() {
    let b = bay(export_disk(DEST));
    let mut s = admitted(&b, Access::Write);
    // The other format's open refuses and leaves the session as it was.
    assert_eq!(
        s.open(sumi_tz::Rule::UTC, T0 + 2).err(),
        Some(SessionError::Format)
    );
    let before = b.0.borrow().data[..4096].to_vec();
    let d = s.open_kura(OURS, T0 + 2).expect("open_kura");
    assert_eq!(b.0.borrow().writes, 0, "nothing written before the run");
    let (mut src, sels) = world(&[("a", pattern(1, 3000)), ("b/c", pattern(2, 9000))]);
    let j = job(sels);
    let mut d = d;
    let p = export::prepare(&mut d, &j).unwrap();
    let r = export::execute(&mut src, d, &j, p);
    assert!(r.complete(), "{r:#?}");
    assert!(s.checks() >= 1);
    assert_eq!(s.state(), export::SessionState::Done);
    assert_eq!(
        b.0.borrow().data[..4096],
        before[..],
        "the label is never written"
    );
    assert_eq!(kura_files(&b.0.borrow().data).len(), 2);
    // A FAT session refuses the Kura open the same way.
    let mut fat_dev = fresh();
    let c = export::inspect(EXPORT_NODE, &mut fat_dev, &CTX).unwrap();
    let k = Consent::confirmed(c.identity(), Access::Write, T0);
    let mut s = c.admit(k, || Ok(&mut fat_dev), &CTX, 7, T0 + 1).unwrap();
    assert_eq!(s.open_kura(OURS, T0 + 2).err(), Some(SessionError::Format));
    assert!(s.open(sumi_tz::Rule::UTC, T0 + 2).is_ok());
}

#[test]
fn a_kura_check_session_writes_nothing() {
    let b = bay(export_disk(DEST));
    let mut s = admitted(&b, Access::Check);
    let mut d = s.open_kura(OURS, T0 + 2).unwrap();
    assert!(d.read_only());
    let (mut src, sels) = world(&[("a", pattern(1, 3000))]);
    let j = job(sels);
    let p = export::prepare(&mut d, &j).unwrap();
    let r = export::execute(&mut src, d, &j, p);
    assert_eq!(r.stopped, Some(Stop::ReadOnly));
    assert_eq!(b.0.borrow().writes, 0);
    // Opened to check, its close commits nothing and is not a failure.
    let mut dev = export_disk(DEST);
    let d = KuraDestination::open_to_check(&mut dev, OURS, NOW).unwrap();
    assert!(d.read_only());
    assert_eq!(d.close(), Ok(()));
    assert_eq!((dev.writes, dev.flushes), (0, 0));
}

#[test]
fn a_kura_disk_changed_after_it_was_shown_is_refused_or_stale() {
    // Another export pool in its place before admission: another identity.
    let b = bay(export_disk(DEST));
    let c = export::inspect(EXPORT_NODE, b.clone(), &CTX).unwrap();
    let k = Consent::confirmed(c.identity(), Access::Write, T0);
    *b.0.borrow_mut() = export_disk([0xe6; 16]);
    let b2 = b.clone();
    assert_eq!(
        c.admit(k, move || Ok(b2), &CTX, 7, T0 + 1).err(),
        Some(AdmitRefusal::Changed)
    );
    // The same pool given a second volume elsewhere (its label unchanged): no longer an
    // export disk, refused at admission's second look.
    let b = bay(export_disk(DEST));
    let c = export::inspect(EXPORT_NODE, b.clone(), &CTX).unwrap();
    let k = Consent::confirmed(c.identity(), Access::Write, T0);
    add_volume(&b, "home/x");
    let b2 = b.clone();
    assert_eq!(
        c.admit(k, move || Ok(b2), &CTX, 7, T0 + 1).err(),
        Some(AdmitRefusal::Volume(OpenRefusal::KuraPool))
    );
    // The same, after admission and before the open: stale, nothing written.
    let b = bay(export_disk(DEST));
    let mut s = admitted(&b, Access::Write);
    add_volume(&b, "home/x");
    b.0.borrow_mut().writes = 0;
    assert_eq!(
        s.open_kura(OURS, T0 + 2).err(),
        Some(SessionError::Stale(Stale::Changed))
    );
    assert_eq!(b.0.borrow().writes, 0);
    // Swapped for another export pool after admission: the identity read at the open.
    let b = bay(export_disk(DEST));
    let mut s = admitted(&b, Access::Write);
    *b.0.borrow_mut() = export_disk([0xe6; 16]);
    assert_eq!(
        s.open_kura(OURS, T0 + 2).err(),
        Some(SessionError::Stale(Stale::Changed))
    );
    assert_eq!(b.0.borrow().writes, 0);
    // Swapped after the destination opened: the first write phase is refused, the new disk
    // never written.
    let b = bay(export_disk(DEST));
    let mut s = admitted(&b, Access::Write);
    let mut d = s.open_kura(OURS, T0 + 2).unwrap();
    let (mut src, sels) = world(&[("a", pattern(1, 3000))]);
    let j = job(sels);
    let p = export::prepare(&mut d, &j).unwrap();
    let other = export_disk([0xe6; 16]);
    let snapshot = other.data.clone();
    *b.0.borrow_mut() = other;
    let r = export::execute(&mut src, d, &j, p);
    assert!(
        matches!(r.stopped, Some(Stop::DestinationLost(_))),
        "{r:#?}"
    );
    assert_eq!(b.0.borrow().writes, 0);
    assert_eq!(b.0.borrow().data, snapshot);
    assert_eq!(s.state(), export::SessionState::Stale(Stale::Changed));
}

/// Adds a volume to the pool in `b` (as another system would), its label unchanged.
fn add_volume(b: &Bay, name: &str) {
    let img = b.0.borrow().data.clone();
    let mut p = Pool::open(SimDisk::from_image(img), Mode::ReadWrite).unwrap();
    p.create_volume(name, [0x77; 16], VolumeKind::File, root_owner(), NOW)
        .unwrap();
    p.commit(NOW).unwrap();
    b.0.borrow_mut().data = p.into_disk().image().to_vec();
}

#[test]
fn damage_on_the_destination_pool_stops_every_write() {
    let mut dev = export_disk(DEST);
    let body = pattern(77, 40_000);
    let (mut src, sels) = world(&[("a", body.clone()), ("b", pattern(78, 5000))]);
    let r = kura_export(&mut dev, &mut src, &job(sels.clone()));
    assert!(r.complete(), "{r:#?}");
    // Every copy of `a`'s first data block goes bad.
    let probe = &body[..64];
    let mut hits = 0;
    for at in (0..dev.data.len() - 64).step_by(512) {
        if dev.data[at..at + 64] == *probe {
            dev.data[at] ^= 0xFF;
            hits += 1;
        }
    }
    assert!(hits >= 1);
    // A second run of the job, with more files, validates the first's record and meets the
    // damage when it reads `a` back.
    let mut more = sels.clone();
    for (i, n) in ["x", "y", "z"].iter().enumerate() {
        let obj = 100 + i as u64;
        src.files.insert(obj, FakeFile::new(pattern(obj, 10)));
        more.push(sel(n, obj, 10));
    }
    let j2 = job(more);
    let b = bay(dev);
    let mut d = KuraDestination::open(b.clone(), OURS, NOW).unwrap();
    let p = export::prepare(&mut d, &j2).unwrap();
    assert!(p.damaged);
    assert!(d.damaged());
    assert!(p.left.iter().any(|l| l.name == "a"), "{:?}", p.left);
    let writes = b.0.borrow().writes;
    // Every change is refused from then on, and nothing more is committed.
    let new = export::NewFile {
        mtime_ns: NOW,
        owner: None,
    };
    let root = d.root();
    assert_eq!(
        d.create(root, "q", new).err(),
        Some(export::DestFault::Damaged)
    );
    assert_eq!(
        d.create_dir(root, "q", NOW).err(),
        Some(export::DestFault::Damaged)
    );
    assert_eq!(d.remove(root, "Recovered"), Err(export::DestFault::Damaged));
    assert_eq!(d.flush(), Err(export::DestFault::Damaged));
    let r = export::execute(&mut src, d, &j2, p);
    assert_eq!(r.stopped, Some(Stop::DestinationDamaged));
    assert!(r.files.iter().all(|f| f.outcome != Outcome::Exported));
    assert_eq!(b.0.borrow().writes, writes, "a damaged pool was written");
    // Its close commits nothing either.
    let mut d = KuraDestination::open(b.clone(), OURS, NOW).unwrap();
    let mut sink = |_: &[u8]| {};
    let rec = d.lookup(d.root(), "Recovered").unwrap().unwrap();
    assert!(rec.is_dir);
    let top = d.open_dir(d.root(), "Recovered").unwrap();
    assert_eq!(
        d.read_file(top, "a", &mut sink),
        Err(export::DestFault::Damaged)
    );
    let writes = b.0.borrow().writes;
    assert_eq!(d.close(), Err(export::DestFault::Damaged));
    assert_eq!(b.0.borrow().writes, writes);
}

#[test]
fn the_destination_refuses_a_pool_that_is_not_an_export_disk_before_writing() {
    // Opened directly (as 6K-6's tests may), a pool that is not an export disk is refused
    // by the read-only look before the writable open could settle anything on it.
    for vols in [
        &[("install", VolumeKind::File)][..],
        &[("export", VolumeKind::File), ("home/x", VolumeKind::File)][..],
    ] {
        // One copy of its installation record bad: a writable open would repair it.
        let mut dev = MemDevice::new(with_bad_record_copy(pool_with(DEST, SIZE, vols)));
        let e = KuraDestination::open(&mut dev, OURS, NOW).err();
        assert_eq!(e, Some(OpenRefusal::KuraPool), "{vols:?}");
        assert_eq!((dev.writes, dev.flushes), (0, 0), "{vols:?}");
        // Inspection opens it read-only too: the bad copy stays bad.
        assert_eq!(
            inspect(&mut dev).err(),
            Some(AdmitRefusal::Volume(OpenRefusal::KuraPool))
        );
    }
    // An export disk with a bad record copy is admitted without a write.
    let mut dev = MemDevice::new(with_bad_record_copy(export_disk(DEST).data));
    assert!(inspect(&mut dev).is_ok());
}

/// The pool image with the first copy of its installation record corrupted, which only a
/// writable open repairs.
fn with_bad_record_copy(mut img: Vec<u8>) -> Vec<u8> {
    let place = sumi_kurafs::format::install::Place {
        pool: DEST,
        blocks: img.len() as u64 / sumi_kurafs::BLOCK as u64,
    };
    let at = place.copies().unwrap()[0] as usize * sumi_kurafs::BLOCK;
    img[at + 200] ^= 0x80;
    // It still opens, read-only and writable alike.
    assert!(Pool::open(SimDisk::from_image(img.clone()), Mode::ReadOnly).is_ok());
    img
}

#[test]
fn a_raw_pool_smaller_than_its_device_is_shown_and_used_at_its_own_size() {
    let mut img = pool_with(DEST, SIZE, &[("export", VolumeKind::File)]);
    img.extend(vec![0u8; 3 << 20]);
    let mut dev = MemDevice::new(img);
    let c = inspect(&mut dev).unwrap();
    let id = c.identity();
    assert_eq!((id.offset, id.len, id.size), (0, SIZE, SIZE + (3 << 20)));
    assert!(id.describe().contains("40.0 MiB"), "{}", id.describe());
    let (mut src, sels) = world(&[("a", pattern(1, 3000))]);
    let r = kura_export(&mut dev, &mut src, &job(sels));
    assert!(r.complete(), "{r:#?}");
    assert!(
        dev.data[SIZE as usize..].iter().all(|&b| b == 0),
        "past the pool"
    );
    assert_eq!(kura_files(&dev.data[..SIZE as usize]).len(), 1);
}

#[test]
fn a_batch_of_many_small_files_commits_as_it_goes() {
    // More changing calls in one batch than the pool reserves metadata for between commits.
    let dev = export_disk(DEST);
    let names: Vec<String> = (0..120).map(|i| format!("d{}/f{i}", i % 3)).collect();
    let files: Vec<(&str, Vec<u8>)> = names
        .iter()
        .enumerate()
        .map(|(i, n)| (n.as_str(), pattern(i as u64, 100 + i)))
        .collect();
    let (mut src, mut sels) = world(&files);
    for s in &mut sels {
        s.mode = 0o4711;
    }
    let mut j = job(sels);
    j.options.batch_files = 1000;
    let base = dev.data.clone();
    let (mut dev, log) = MemDevice::recording(base.clone());
    let r = kura_export(&mut dev, &mut src, &j);
    assert!(r.complete(), "{r:#?}");
    assert!(r.files.iter().all(|f| f.outcome == Outcome::Exported));
    let attrs = kura_attrs(&dev.data);
    assert_eq!(attrs.len(), 120);
    assert!(attrs.values().all(|a| a.2 == 0o4711));
    // At every commit the run made (a cut after each flush), no published file lacks its
    // set-id bits and no staging copy has them: a commit never falls between a rename and
    // its mode.
    let ops = log.borrow().clone();
    let mut commits = 0;
    for (i, o) in ops.iter().enumerate() {
        if !matches!(o, fat::Op::Flush) {
            continue;
        }
        let img = cut_image(&base, &ops, i + 1, &mut || false).to_vec();
        let Ok(mut p) = Pool::open(SimDisk::from_image(img.clone()), Mode::ReadOnly) else {
            continue;
        };
        if p.volume("export").unwrap().is_none() {
            continue;
        }
        drop(p);
        commits += 1;
        for (k, a) in kura_attrs(&img) {
            assert_eq!(a.2, 0o4711, "after flush {i}: {k}");
        }
        for (k, m) in staging_modes(&img) {
            assert_eq!(m & 0o6000, 0, "after flush {i}: {k}");
        }
    }
    assert!(commits > 4, "{commits}");
}

/// A raw export disk holding as many 256 KiB fillers as fit (found on a scratch copy, a
/// commit after each), less `room`, and how many fit.
fn nearly_full(room: usize) -> (MemDevice, usize) {
    let fill = |img: &[u8], most: usize| -> (Vec<u8>, usize) {
        let mut p = Pool::open(SimDisk::from_image(img.to_vec()), Mode::ReadWrite).unwrap();
        let v = p.volume("export").unwrap().unwrap();
        let chunk = vec![1u8; 1 << 18];
        let mut k = 0;
        while k < most {
            let name = format!("filler{k}");
            let o = p
                .create(
                    v,
                    ROOT_OBJ,
                    name.as_bytes(),
                    ObjKind::File,
                    root_owner(),
                    NOW,
                )
                .unwrap();
            if p.write(v, o, 0, &chunk, NOW).is_err() {
                break;
            }
            p.commit(NOW).unwrap();
            k += 1;
        }
        (p.into_disk().image().to_vec(), k)
    };
    let base = export_disk(DEST).data;
    let (_, fits) = fill(&base, usize::MAX);
    assert!(fits > 20, "{fits}");
    (MemDevice::new(fill(&base, fits - room).0), fits)
}

/// Eight files of `kib` KiB each, by path `f0` to `f7`.
fn eight(kib: usize) -> Vec<(String, Vec<u8>)> {
    (0..8)
        .map(|i| (format!("f{i}"), pattern(i, kib << 10)))
        .collect()
}

/// Every exported file is on the disk with its data, nothing else is, and no staging file
/// is left.
fn exported_match(dev: &MemDevice, r: &Report, files: &[(String, Vec<u8>)]) -> usize {
    let got = kura_files(&dev.data);
    let mut exported = 0;
    for f in r.files.iter().filter(|f| f.outcome == Outcome::Exported) {
        let i: usize = f.name[1..].parse().unwrap();
        assert_eq!(got[&format!("/Recovered/{}", f.name)], files[i].1);
        exported += 1;
    }
    assert_eq!(got.len(), exported, "{:?}", got.keys());
    assert!(staging_modes(&dev.data).is_empty(), "a staging file left");
    exported
}

#[test]
fn only_the_export_destination_shortens_history_under_cross_kind_pressure() {
    // Deleting SINGLE data leaves whole chunks pending. Until they
    // return, another data write would consume protected DUP room.
    let (dev, _) = nearly_full(0);
    let mut p = Pool::open(SimDisk::from_image(dev.data), Mode::ReadWrite).unwrap();
    let v = p.volume("export").unwrap().unwrap();
    let before = p.last_commit();
    for i in 0..8 {
        p.unlink(v, ROOT_OBJ, format!("filler{i}").as_bytes(), NOW)
            .unwrap();
    }
    for _ in 0..4 {
        p.commit(NOW).unwrap();
    }
    let data = pattern(7, 1 << 20);
    let mut dev = MemDevice::new(p.into_disk().image().to_vec());

    // The volume name alone is no opt-in. The ordinary caller still
    // cannot reserve this write after a commit and retry.
    let mut p = Pool::open(SimDisk::from_image(dev.data.clone()), Mode::ReadWrite).unwrap();
    let f = p
        .create(v, ROOT_OBJ, b"again", ObjKind::File, root_owner(), NOW)
        .unwrap();
    for _ in 0..2 {
        assert_eq!(
            p.write(v, f, 0, &data, NOW),
            Err(sumi_kurafs::Error::NoSpace)
        );
        p.commit(NOW).unwrap();
        assert!(p.kept_roots().iter().any(|r| r.commit == before));
    }
    drop(p);

    // From identical bytes, the destination's retry can release those
    // older roots. Closing makes the new file durable.
    let mut d = open_kura(&mut dev);
    let mut w = d
        .create(
            d.root(),
            "again",
            export::NewFile {
                mtime_ns: NOW,
                owner: None,
            },
        )
        .unwrap();
    d.write(&mut w, &data).unwrap();
    d.finish(w).unwrap();
    d.close().unwrap();
    let (mut p, v) = reopen(&dev.data);
    assert!(p.kept_roots().iter().all(|r| r.commit > before));
    assert_eq!(read(&mut p, v, "again"), data);
}

#[test]
fn a_nearly_full_kura_disk_takes_every_file_a_commit_makes_room_for() {
    // Room for about nine fillers: the eight files fit, but only because a call refused for
    // the room the calls since the last commit hold is retried after a commit (pool.rs
    // "Space"); without the retry some are refused.
    let (mut dev, _) = nearly_full(9);
    let files = eight(256);
    let refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(p, d)| (p.as_str(), d.clone())).collect();
    let (mut src, sels) = world(&refs);
    let mut j = job(sels);
    j.options.batch_files = 1000;
    let r = kura_export(&mut dev, &mut src, &j);
    assert!(r.complete(), "{r:#?}");
    assert_eq!(exported_match(&dev, &r, &files), 8);
}

#[test]
fn a_full_kura_disk_mid_job_keeps_what_it_published_and_goes_on_file_by_file() {
    // Room for about ten fillers, eight files of 384 KiB in batches of one: the first fit and
    // are published; then the disk is full. Each later file is refused whole before it is
    // written (`NoSpace`), the record naming each batch has its room, and the job ends
    // closed. Nothing published is lost, nothing is left staged, and no file is claimed that
    // is not there.
    let (mut dev, _) = nearly_full(10);
    let files = eight(384);
    let refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(p, d)| (p.as_str(), d.clone())).collect();
    let (mut src, sels) = world(&refs);
    let mut j = job(sels);
    j.options.batch_files = 1;
    let r = kura_export(&mut dev, &mut src, &j);
    let count = |o: Outcome| r.files.iter().filter(|f| f.outcome == o).count();
    let (exported, nospace) = (count(Outcome::Exported), count(Outcome::NoSpace));
    assert!(exported >= 4 && nospace >= 1, "{r:#?}");
    assert_eq!(exported + nospace, 8, "{r:#?}");
    assert_eq!(r.stopped, None, "{r:#?}");
    assert_eq!(exported_match(&dev, &r, &files), exported);
    // What was published survives a restart's validation, and the job is closed.
    let mut d = open_kura(&mut dev);
    let c = export::check(&mut d, &j).unwrap();
    assert!(c.closed, "{c:?}");
    assert_eq!(c.kept.len(), exported);
}

/// Exports `n` files of `len` bytes each, the `i`th at `f{i}` (or `path(i)`), to a raw export
/// disk of `size` bytes with the default options, and checks the overflow rule: the job ends
/// closed and never stops, every file is exported or refused `NoSpace` whole, what is
/// exported is on the disk with its data, and nothing staged is left. Returns how many
/// were exported.
fn overflow(size: u64, n: usize, len: usize, path: impl Fn(usize) -> String) -> usize {
    let mut dev = MemDevice::new(pool_with(DEST, size, &[("export", VolumeKind::File)]));
    let files: Vec<(String, Vec<u8>)> = (0..n).map(|i| (path(i), pattern(i as u64, len))).collect();
    let refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(p, d)| (p.as_str(), d.clone())).collect();
    let (mut src, sels) = world(&refs);
    let j = job(sels);
    let r = kura_export(&mut dev, &mut src, &j);
    let count = |o: Outcome| r.files.iter().filter(|f| f.outcome == o).count();
    let (exported, nospace) = (count(Outcome::Exported), count(Outcome::NoSpace));
    let at = format!("{}M, {n} x {len}", size >> 20);
    assert_eq!(r.stopped, None, "{at}: {r:#?}");
    assert_eq!(exported + nospace, n, "{at}: {r:#?}");
    let got = kura_files(&dev.data);
    assert_eq!(got.len(), exported, "{at}");
    for (f, (p, d)) in r.files.iter().zip(&files) {
        if f.outcome == Outcome::Exported {
            assert_eq!(&got[&format!("/Recovered/{p}")], d, "{at}: {p}");
        }
    }
    assert!(
        staging_modes(&dev.data).is_empty(),
        "{at}: a staging file left"
    );
    let mut d = open_kura(&mut dev);
    let c = export::check(&mut d, &j).unwrap();
    assert!(c.closed, "{at}: {c:?}");
    assert_eq!(c.kept.len(), exported, "{at}");
    exported
}

#[test]
fn an_overflowing_job_exports_what_fits_and_refuses_the_rest_file_by_file() {
    // Default batches, more data than the disk takes: no stop, no batch lost (round 3, I1).
    // A Kura disk takes less file data than its size (module docs of `kura`, "Room").
    let flat = |i: usize| format!("f{i}");
    for (size, n, len, least) in [
        (32u64 << 20, 48, 1 << 20, 12),
        (32 << 20, 20, 4 << 20, 2),
        (256 << 20, 80, 5 << 20, 36),
    ] {
        let exported = overflow(size, n, len, flat);
        assert!(
            exported >= least && exported < n,
            "{}M: {exported}",
            size >> 20
        );
    }
}

#[test]
fn a_thousand_tiny_files_on_deep_paths_fit_a_small_disk() {
    // Seven levels of new directories, default batches: every file and the closing record.
    let n = 1000;
    let exported = overflow(32 << 20, n, 50, |i| {
        format!(
            "a{}/b{}/c{}/d{}/e{}/f{}/g{i}",
            i % 2,
            i % 3,
            i % 4,
            i % 5,
            i % 6,
            i % 7
        )
    });
    assert_eq!(exported, n);
}

#[test]
fn set_id_files_fill_a_small_disk_without_a_spurious_refusal() {
    // 300 small set-id files, flat and in new directories, on 32 MiB: every one is exported
    // with its mode (round 3, D1: the mode and the rename each retry after a commit).
    for deep in [false, true] {
        let mut dev = MemDevice::new(pool_with(DEST, 32 << 20, &[("export", VolumeKind::File)]));
        let files: Vec<(String, Vec<u8>)> = (0..300)
            .map(|i| {
                let p = if deep {
                    format!("d{}/e{}/s{i}", i % 17, i % 5)
                } else {
                    format!("s{i}")
                };
                (p, pattern(i, 60))
            })
            .collect();
        let refs: Vec<(&str, Vec<u8>)> =
            files.iter().map(|(p, d)| (p.as_str(), d.clone())).collect();
        let (mut src, mut sels) = world(&refs);
        for s in &mut sels {
            s.mode = 0o6755;
        }
        let r = kura_export(&mut dev, &mut src, &job(sels));
        assert!(r.complete(), "{deep}: {r:#?}");
        let attrs = kura_attrs(&dev.data);
        assert_eq!(attrs.len(), 300, "{deep}");
        for (k, a) in attrs {
            assert_eq!(a.2, 0o6755, "{deep}: {k}");
        }
    }
}

/// Exports `n` files of a few hundred bytes each, the `i`th at the path `path(i)`, to a raw
/// export disk of `size` bytes, in one batch; every file must be exported.
fn export_paths(size: u64, n: usize, path: impl Fn(usize) -> String) {
    let mut dev = MemDevice::new(pool_with(DEST, size, &[("export", VolumeKind::File)]));
    let files: Vec<(String, Vec<u8>)> = (0..n)
        .map(|i| (path(i), pattern(i as u64, 100 + i * 7)))
        .collect();
    let refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(p, d)| (p.as_str(), d.clone())).collect();
    let (mut src, sels) = world(&refs);
    let mut j = job(sels);
    j.options.batch_files = 1000;
    let r = kura_export(&mut dev, &mut src, &j);
    assert!(r.complete(), "{size}: {r:#?}");
    assert!(
        r.files.iter().all(|f| f.outcome == Outcome::Exported),
        "{size}: {r:#?}"
    );
    let got = kura_files(&dev.data);
    assert_eq!(got.len(), n);
    for (p, d) in &files {
        assert_eq!(&got[&format!("/Recovered/{p}")], d, "{p}");
    }
}

#[test]
fn a_small_kura_disk_takes_many_new_directories() {
    // Each file in a directory of its own: every directory is two reserving calls (the
    // directory and its time), each counted toward the commit bound.
    for size in [32 << 20, 40 << 20] {
        export_paths(size, 50, |i| format!("d{i}/f{i}"));
    }
}

#[test]
fn a_small_kura_disk_takes_deep_paths() {
    // Seven levels: most files make several new directories on their way.
    for size in [32 << 20, 40 << 20] {
        export_paths(size, 120, |i| {
            format!(
                "a{}/b{}/c{}/d{}/e{}/f{}/g{i}",
                i % 2,
                i % 3,
                i % 4,
                i % 5,
                i % 6,
                i % 7
            )
        });
    }
}

#[test]
fn a_lost_disk_stays_lost() {
    let mut dev = export_disk(DEST);
    let faults = dev.faults.clone();
    let mut d = open_kura(&mut dev);
    let root = d.root();
    let new = export::NewFile {
        mtime_ns: NOW,
        owner: None,
    };
    let mut w = d.create(root, "a", new).unwrap();
    d.write(&mut w, b"abc").unwrap();
    d.finish(w).unwrap();
    // The commit meets a device that is gone: the pool fails, and that latches.
    faults.gone.set(true);
    assert_eq!(d.flush(), Err(export::DestFault::Lost));
    faults.gone.set(false);
    assert_eq!(
        d.create(root, "b", new).err(),
        Some(export::DestFault::Lost)
    );
    assert_eq!(
        d.create_dir(root, "c", NOW).err(),
        Some(export::DestFault::Lost)
    );
    assert_eq!(d.flush(), Err(export::DestFault::Lost));
    assert_eq!(d.close(), Err(export::DestFault::Lost));
    // A read that meets a gone device latches the loss too, though the pool itself goes on.
    let mut dev = export_disk(DEST);
    let (mut src, sels) = world(&[("a", pattern(1, 20_000))]);
    assert!(kura_export(&mut dev, &mut src, &job(sels)).complete());
    let faults = dev.faults.clone();
    let mut d = open_kura(&mut dev);
    let top = d.open_dir(d.root(), "Recovered").unwrap();
    faults.gone.set(true);
    let mut sink = |_: &[u8]| {};
    assert_eq!(
        d.read_file(top, "a", &mut sink),
        Err(export::DestFault::Lost)
    );
    faults.gone.set(false);
    assert_eq!(d.create(top, "b", new).err(), Some(export::DestFault::Lost));
    assert_eq!(d.flush(), Err(export::DestFault::Lost));
}

#[test]
fn long_names_with_a_multibyte_extension_stay_within_255_bytes() {
    let mut dev = export_disk(DEST);
    let d = open_kura(&mut dev);
    for raw in [
        format!("{}.日本語", "a".repeat(250)),
        format!("{}.日本語", "é".repeat(126)),
        format!("{}.日本語", "€".repeat(90)),
    ] {
        let (name, changes) = d.map_name(raw.as_bytes());
        assert!(name.len() <= 255, "{} bytes", name.len());
        assert!(name.len() > 245, "cut too far: {} bytes", name.len());
        assert!(name.ends_with(".日本語"), "{name}");
        assert_ne!(changes & sumi_fat::name::change::SHORTENED, 0);
        assert!(d.valid(&name));
    }
    drop(d);
    // A 252-byte name already taken: the file is numbered within 255 bytes.
    let long = format!("{}.日本語", "é".repeat(121));
    assert_eq!(long.len(), 252);
    {
        let mut d = open_kura(&mut dev);
        let root = d.root();
        let rec = d.create_dir(root, "Recovered", NOW).unwrap();
        let new = export::NewFile {
            mtime_ns: NOW,
            owner: None,
        };
        let w = d.create(rec, &long, new).unwrap();
        d.finish(w).unwrap();
        d.close().unwrap();
    }
    let mut src = FakeSource::default();
    src.files.insert(10, FakeFile::new(pattern(1, 10)));
    let mut s = sel("x", 10, 10);
    s.path = vec![long.clone().into_bytes()];
    let r = kura_export(&mut dev, &mut src, &job(vec![s]));
    assert!(r.complete(), "{r:#?}");
    let n = &r.files[0];
    assert!(n.renamed, "{n:?}");
    assert!(
        n.name.len() <= 255 && n.name.len() > 245,
        "{} bytes",
        n.name.len()
    );
    assert!(n.name.ends_with(" (2).日本語"), "{}", n.name);
    assert_eq!(kura_files(&dev.data).len(), 2);
}

#[test]
fn a_versions_target_is_refused() {
    let mut dev = export_disk(DEST);
    let mut d = open_kura(&mut dev);
    for t in [".versions", "a\\b"] {
        let mut j = job(vec![]);
        j.target = vec![t.into()];
        assert_eq!(
            export::prepare(&mut d, &j).err(),
            Some(Stop::BadTarget),
            "{t}"
        );
    }
}

#[test]
fn a_finish_on_a_full_pool_commits_and_retries() {
    // The pool refuses writes (even after a commit and a retry); setting the time is then
    // refused for the room the calls since the last commit hold, and after a commit it fits:
    // the file is complete, with its time.
    let mut dev = MemDevice::new(pool_with(DEST, SIZE, &[("export", VolumeKind::File)]));
    let mut d = open_kura(&mut dev);
    let root = d.root();
    let new = export::NewFile {
        mtime_ns: 5,
        owner: None,
    };
    let mut w = d.create(root, "big", new).unwrap();
    let chunk = vec![7u8; 1 << 16];
    let mut wrote = 0u64;
    let last = loop {
        match d.write(&mut w, &chunk) {
            Ok(()) => wrote += 1,
            Err(f) => break f,
        }
        assert!(wrote < 4096);
    };
    assert_eq!(last, export::DestFault::NoSpace);
    assert!(wrote > 10, "{wrote}");
    assert_eq!(d.finish(w), Ok(()));
    d.close().unwrap();
    let (mut p, v) = reopen(&dev.data);
    let obj = p.lookup(v, ROOT_OBJ, b"big").unwrap().unwrap();
    let st = p.stat(v, obj).unwrap();
    assert_eq!(st.size, wrote << 16);
    assert_eq!(st.mtime_ns, 5);
}

#[test]
fn a_failed_finish_answers_its_own_fault() {
    // The time cannot be set (the file was removed under the writer), and neither can the
    // file be unlinked: the answer is the first fault, and the disk goes on.
    let mut dev = export_disk(DEST);
    let mut d = open_kura(&mut dev);
    let root = d.root();
    let new = export::NewFile {
        mtime_ns: 5,
        owner: None,
    };
    let mut w = d.create(root, "a", new).unwrap();
    d.write(&mut w, b"abc").unwrap();
    d.remove(root, "a").unwrap();
    assert_eq!(d.finish(w), Err(export::DestFault::NotFound));
    let w = d.create(root, "b", new).unwrap();
    d.finish(w).unwrap();
    d.close().unwrap();
    let (mut p, v) = reopen(&dev.data);
    assert!(p.lookup(v, ROOT_OBJ, b"a").unwrap().is_none());
    assert!(p.lookup(v, ROOT_OBJ, b"b").unwrap().is_some());
    // Removed and replaced by a directory that is not empty: the unlink is refused with what
    // the export never expects, which latches the disk as lost; the answer is still the
    // time's own fault.
    let mut dev = export_disk(DEST);
    let mut d = open_kura(&mut dev);
    let root = d.root();
    let w = d.create(root, "a", new).unwrap();
    d.remove(root, "a").unwrap();
    let a = d.create_dir(root, "a", NOW).unwrap();
    let x = d.create(a, "x", new).unwrap();
    d.finish(x).unwrap();
    assert_eq!(d.finish(w), Err(export::DestFault::NotFound));
    assert_eq!(
        d.create(root, "c", new).err(),
        Some(export::DestFault::Lost)
    );
}

#[test]
fn a_set_id_file_never_has_its_name_without_its_mode() {
    // A pool whose room is nearly gone, so the destination commits on its own, refusals
    // included, some between a publish's mode and its rename. At every commit: each
    // published file has its set-id bits, and a staging copy has them only when it is
    // complete and its data is the source's (its readback matched and it is in its publish
    // step, 6K-4b ruling 19).
    let (full, _) = nearly_full(1);
    let base = full.data;
    let files: Vec<(String, Vec<u8>)> =
        (0..40).map(|i| (format!("s{i}"), pattern(i, 50))).collect();
    let refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(p, d)| (p.as_str(), d.clone())).collect();
    let (mut src, mut sels) = world(&refs);
    for s in &mut sels {
        s.mode = 0o4711;
    }
    let mut j = job(sels);
    j.options.batch_files = 1000;
    let (mut dev, log) = MemDevice::recording(base.clone());
    let r = kura_export(&mut dev, &mut src, &j);
    let count = |o: Outcome| r.files.iter().filter(|f| f.outcome == o).count();
    let (exported, nospace) = (count(Outcome::Exported), count(Outcome::NoSpace));
    assert!(exported >= 30, "{r:#?}");
    assert_eq!(exported + nospace, 40, "{r:#?}");
    assert_eq!(r.stopped, None, "{r:#?}");
    let got = kura_files(&dev.data);
    assert_eq!(got.len(), exported);
    for (k, a) in kura_attrs(&dev.data) {
        assert_eq!(a.2, 0o4711, "{k}");
    }
    let data: Vec<Vec<u8>> = files.iter().map(|(_, d)| d.clone()).collect();
    let ops = log.borrow().clone();
    let (mut commits, mut verified) = (0, 0);
    for (i, o) in ops.iter().enumerate() {
        if !matches!(o, fat::Op::Flush) {
            continue;
        }
        let img = cut_image(&base, &ops, i + 1, &mut || false).to_vec();
        if Pool::open(SimDisk::from_image(img.clone()), Mode::ReadOnly).is_err() {
            continue;
        }
        commits += 1;
        for (k, (body, a)) in kura_tree(&img) {
            if !k.contains(&format!("/{FOLDER}/")) {
                assert_eq!(a.2, 0o4711, "after flush {i}: {k}");
            } else if !k.ends_with(".REC") && a.2 & 0o6000 != 0 {
                assert!(
                    data.contains(&body),
                    "after flush {i}: {k} has set-id unverified"
                );
                verified += 1;
            }
        }
    }
    assert!(commits > 4, "{commits}");
    // The room is tight enough that a commit falls inside a publish step.
    assert!(verified > 0);
}

#[test]
fn a_batch_commits_by_the_call_bound_before_anything_is_refused() {
    // A pool with room to spare (128 MiB), so nothing is refused and no retry commits: 120
    // small files in one batch make at least four reserving calls each (create, write, time,
    // rename), so the call bound alone commits at least 480 / 64 times.
    let mut dev = MemDevice::new(pool_with(DEST, 128 << 20, &[("export", VolumeKind::File)]));
    let before = reopen(&dev.data).0.last_commit();
    let files: Vec<(String, Vec<u8>)> = (0..120)
        .map(|i| (format!("f{i}"), pattern(i, 40)))
        .collect();
    let refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(p, d)| (p.as_str(), d.clone())).collect();
    let (mut src, sels) = world(&refs);
    let mut j = job(sels);
    j.options.batch_files = 1000;
    let r = kura_export(&mut dev, &mut src, &j);
    assert!(r.complete(), "{r:#?}");
    let commits = reopen(&dev.data).0.last_commit() - before;
    assert!(commits >= 480 / crate_batch_ops(), "{commits}");
}

/// `kurafsd`'s call bound, as the destination uses it.
fn crate_batch_ops() -> u64 {
    u64::from(sumi_kurafs_serve::BATCH_OPS)
}
#[test]
fn kura_disks_of_several_sizes_never_stop_for_a_record() {
    // Default batches, files of one size in two levels of directories, more than the disk
    // takes: each case once stopped for its record (a commit opening a chunk moved the data
    // room by a chunk, metadata pending for 64 commits took the places file data needed, or
    // the room kept for the next calls ran out under the closing record).
    for (size, len) in [
        (32u64 << 20, 100usize << 10),
        (32 << 20, 300 << 10),
        (36 << 20, 30 << 10),
        (40 << 20, 100 << 10),
        (48 << 20, 300 << 10),
        (64 << 20, 5 << 20),
    ] {
        let n = (size as usize / len).min(400) + 4;
        overflow(size, n, len, |i| format!("d{}/e{}/f{i}", i % 3, i % 7));
    }
}

/// 6K-6a: `open_kura_at` keeps the consent's clock apart from the wall clock the export
/// disk's pool takes: a UTC time far past the consent's end opens (the consent's age is
/// judged on its own clock), where `open_kura`, given that one value for both, finds the
/// consent expired; what the export makes is dated with the wall clock.
#[test]
fn a_kura_open_takes_the_consents_clock_and_the_wall_clock_apart() {
    use sumi_kurafs_serve::export::CONSENT_TTL_NS;
    let wall = T0 + 10 * CONSENT_TTL_NS;
    let b = bay(export_disk(DEST));
    let mut s = admitted(&b, Access::Write);
    assert_eq!(s.open_kura(OURS, wall).err(), Some(SessionError::Expired));
    let b = bay(export_disk(DEST));
    let mut s = admitted(&b, Access::Write);
    let mut d = s.open_kura_at(OURS, T0 + 2, wall).expect("open_kura_at");
    assert_eq!(b.0.borrow().writes, 0, "nothing written by the open");
    assert_eq!(s.state(), export::SessionState::Open);
    // What the export makes is dated on the wall clock.
    let root = d.root();
    d.create_dir(root, "made", NOW).unwrap();
    d.close().unwrap();
    let (mut p, v) = reopen(&b.0.borrow().data);
    let (_, st) = at(&mut p, v, "made");
    assert_eq!((st.btime_ns, st.ctime_ns, st.mtime_ns), (wall, wall, NOW));
}
