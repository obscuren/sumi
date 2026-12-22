//! Stage 7D–7G guest fixtures. Run only in a fresh private directory with a copy of
//! a stopped synthetic guest's disk.img. All output uses create_new.
//! No host filesystem mount, personal seed or disk path argument.
//!
//! prepare rewind builds two commits with the same account and home
//! bindings. Export /pool/etc/sample before the rewind. After check rewind,
//! recommit creates reused.img with the same number but different bytes.
//! Export the same folder to the same disk again, then check-fat.
//! For the Kura variant, attach the blank kura.img from the companion
//! export_disks example on both starts and use check-kura instead.
//! prepare armed or prepare consumed also stages a copy of the sealed
//! system. Use check keep or check discard on the stopped guest image.

//! For reinstall, run `prepare reinstall` or `prepare broken`. See
//! [`reinstall`] for the independent stopped-disk checks. For the complete
//! installation exercise use `prepare journey` and [`reinstall::journey`].
//! For the two-console alert check use `prepare alert` on a stopped
//! `normal-firstboot` copy. Only `source.img` contains the damaged file.

#[path = "../../sumi-fat/tests/support/mod.rs"]
mod fat;
#[path = "recovery_actions/reinstall.rs"]
mod reinstall;
use std::fs::{File, read};
use std::io::Write;
use sumi_accounts::files::{parse_passwd, with_homes};
use sumi_kurafs::{sim::SimDisk, *};

type Image = Pool<Partition<SimDisk>>;
const NOW: u64 = 1_798_000_000_000_000_000;
const ROOT: Owner = Owner {
    uid: 0,
    gid: 0,
    mode: 0o755,
};
const TRIAL: Guid = [0x72; 16];

fn save(name: &str, bytes: &[u8]) {
    File::create_new(name).unwrap().write_all(bytes).unwrap();
}

fn open(name: &str, mode: Mode) -> Image {
    let mut disk = SimDisk::from_image(read(name).unwrap());
    let part = gpt::recovery_partition(&mut disk).unwrap();
    Pool::open(Partition::new(disk, part.start, part.len).unwrap(), mode).unwrap()
}

fn read_file(p: &mut Image, v: VolId, obj: ObjId) -> Vec<u8> {
    let mut data = vec![0; p.stat(v, obj).unwrap().size as usize];
    let mut at = 0;
    while at < data.len() {
        let n = p.read(v, obj, at as u64, &mut data[at..]).unwrap();
        assert_ne!(n, 0);
        at += n;
    }
    data
}

fn write_file(p: &mut Image, v: VolId, id: ObjId, bytes: &[u8]) {
    if !bytes.is_empty() {
        assert_eq!(p.write(v, id, 0, bytes, NOW).unwrap(), bytes.len());
    }
}

fn lookup(p: &mut Image, v: VolId, parent: ObjId, name: &[u8]) -> ObjId {
    p.lookup(v, parent, name).unwrap().unwrap()
}

/// The guest must actually be able to boot the resulting system. Preserve
/// the architecture of every file, including the guest's own etc/system.
fn copy_volume(origin: &mut Image, p: &mut Image, src: VolId, dst: VolId) {
    let mut dirs = vec![(ROOT_OBJ, ROOT_OBJ)];
    while let Some((from, to)) = dirs.pop() {
        let mut start = 0;
        loop {
            let page = origin.read_dir(src, from, start, 64).unwrap();
            for entry in page.entries {
                let stat = origin.stat(src, entry.obj).unwrap();
                let owner = Owner {
                    uid: stat.uid,
                    gid: stat.gid,
                    mode: stat.mode,
                };
                let item = p
                    .create(dst, to, &entry.name, entry.kind, owner, NOW)
                    .unwrap();
                match entry.kind {
                    ObjKind::Dir => dirs.push((entry.obj, item)),
                    ObjKind::File => {
                        let bytes = read_file(origin, src, entry.obj);
                        write_file(p, dst, item, &bytes);
                        assert!(read_file(p, dst, item) == bytes);
                        if bytes.len() > 256 * 1024 {
                            p.commit(NOW).unwrap();
                        }
                    }
                    _ => panic!("unexpected entry in synthetic system"),
                }
            }
            let Some(next) = page.next else {
                break;
            };
            start = next;
        }
    }
}

fn sample(p: &mut Image) -> (VolId, ObjId) {
    let etc = p.volume("etc").unwrap().unwrap();
    let dir = lookup(p, etc, ROOT_OBJ, b"sample");
    (etc, lookup(p, etc, dir, b"note.txt"))
}

/// The boot test disk has room for only one system. Build a larger
/// disposable pool for trials. Preserve every file and system identity.
/// No change to the image generator or existing storage is necessary.
fn trial_disk() -> Image {
    let mut origin = open("disk.img", Mode::ReadOnly);
    let initial = origin.install_record().unwrap();
    let mut disk = SimDisk::new(320 << 20);
    let (a, n) = gpt::write_one(&mut disk, &gpt::KURA_POOL_TYPE, [1; 16], [2; 16]).unwrap();
    let mut p = Pool::format(
        Partition::new(disk, a, n).unwrap(),
        &FormatOptions {
            pool_uuid: [0x60; 16],
            device_uuid: [0x61; 16],
            install_uuid: initial.install,
            now_ns: NOW,
        },
    )
    .unwrap();
    for v in origin.volumes().unwrap() {
        let st = origin.stat(v.id, ROOT_OBJ).unwrap();
        let other = p
            .create_volume(
                &v.name,
                v.uuid,
                v.kind,
                Owner {
                    uid: st.uid,
                    gid: st.gid,
                    mode: st.mode,
                },
                NOW,
            )
            .unwrap();
        copy_volume(&mut origin, &mut p, v.id, other);
    }
    p.commit(NOW).unwrap();
    p.set_default_system(initial.default_system.unwrap())
        .unwrap();
    p.mark_provisioned().unwrap();
    p
}

/// Give a normal guest one unreadable file without first recording a
/// finding in its pool. A foreground read can then reveal the fault while
/// the other console is waiting for approval (S06). Never edit the input.
fn prepare_alert() {
    let mut p = open("disk.img", Mode::ReadWrite);
    let vol = p.volume("home/carol").unwrap().unwrap();
    let home = p.stat(vol, ROOT_OBJ).unwrap();
    let owner = Owner {
        uid: home.uid,
        gid: home.gid,
        mode: 0o600,
    };
    let obj = p
        .create(vol, ROOT_OBJ, b"sample", ObjKind::File, owner, NOW)
        .unwrap();
    let mut data = [0x93; BLOCK];
    data[..16].copy_from_slice(b"S06 fixture v001");
    write_file(&mut p, vol, obj, &data);
    p.commit(NOW).unwrap();
    let mut bytes = p.into_disk().into_inner().image().to_vec();
    // Locate the freshly written block by its entire payload. This
    // fixture requires one physical copy. Reject ambiguous layouts.
    let (blocks, tail) = bytes.as_chunks_mut::<BLOCK>();
    assert!(tail.is_empty(), "expected a block-aligned disk");
    let mut hits = blocks.iter_mut().filter(|b| **b == data);
    hits.next().expect("missing sample block")[111] ^= 1;
    assert!(hits.next().is_none(), "expected a single copy");
    save("source.img", &bytes);

    // A cold reader must attribute the checksum failure to this object.
    // Drop its in-memory diagnosis before the guest sees the disk.
    let mut reader = open("source.img", Mode::ReadOnly);
    let Err(Error::Damaged(damage)) = reader.read(vol, obj, 0, &mut data) else {
        panic!("expected a damaged sample");
    };
    assert_eq!(damage.what, DamageKind::Checksum);
    assert_eq!((damage.vol, damage.obj), (Some(vol), Some(obj)));
}

fn prepare(state: &str) {
    if state == "alert" {
        return prepare_alert();
    }
    if state == "journey" {
        // Keep the installed pool and the homes created in Sumi. The
        // earlier fixtures below build a larger pool or fill missing homes.
        return reinstall::seed(open("disk.img", Mode::ReadWrite), state);
    }
    let mut p = if state == "rewind" {
        open("disk.img", Mode::ReadWrite)
    } else {
        trial_disk()
    };
    let etc = p.volume("etc").unwrap().unwrap();
    let passwd = lookup(&mut p, etc, ROOT_OBJ, b"passwd");
    let bytes = read_file(&mut p, etc, passwd);
    let users = parse_passwd(std::str::from_utf8(&bytes).unwrap()).unwrap();
    for (i, u) in with_homes(&users).enumerate() {
        let name = format!("home/{}", u.name);
        let id = p.volume(&name).unwrap().unwrap_or_else(|| {
            p.create_volume(
                &name,
                [0x40 + u8::try_from(i).unwrap(); 16],
                VolumeKind::File,
                Owner {
                    uid: u.uid,
                    gid: u.gid,
                    mode: 0o700,
                },
                NOW,
            )
            .unwrap()
        });
        let st = p.stat(id, ROOT_OBJ).unwrap();
        assert_eq!((st.uid, st.gid), (u.uid, u.gid));
    }
    if matches!(state, "reinstall" | "broken") {
        reinstall::seed(p, state);
        return;
    }
    if state != "rewind" {
        assert!(matches!(state, "armed" | "consumed"));
        let mut origin = open("disk.img", Mode::ReadOnly);
        let sys = origin.volume("sys").unwrap().unwrap();
        let other = p
            .create_volume(
                &staged_system_name(&TRIAL),
                TRIAL,
                VolumeKind::Sealed,
                ROOT,
                NOW,
            )
            .unwrap();
        copy_volume(&mut origin, &mut p, sys, other);
    }
    let dir = p
        .create(etc, ROOT_OBJ, b"sample", ObjKind::Dir, ROOT, NOW)
        .unwrap();
    let note = p
        .create(
            etc,
            dir,
            b"note.txt",
            ObjKind::File,
            Owner {
                mode: 0o644,
                ..ROOT
            },
            NOW,
        )
        .unwrap();
    write_file(&mut p, etc, note, b"earlier");
    let target = p.commit(NOW).unwrap();
    write_file(&mut p, etc, note, b"current");
    assert_eq!(p.commit(NOW + 1).unwrap(), target + 1);
    let mut record = p.install_record().unwrap();
    let pool = p.uuid();
    let mut part = p.into_disk();
    let place = format::install::Place {
        pool,
        blocks: part.size() / BLOCK as u64,
    };
    if state != "rewind" {
        // Only the synthetic fixture selects a starting state directly.
        // The build host cannot judge a different guest architecture.
        // The tested boot and all recovery writes use the production path.
        assert_eq!(record.trial, TrialState::None);
        record.trial = if state == "armed" {
            TrialState::Armed(TRIAL)
        } else {
            TrialState::Consumed(TRIAL)
        };
        record.generation += if state == "armed" { 1 } else { 2 };
        for block in place.copies().unwrap() {
            part.write(block * BLOCK as u64, &record.encode(place, block).unwrap())
                .unwrap();
            part.flush().unwrap();
        }
    }
    save("boundary", &record.provisioned.unwrap().to_le_bytes());
    save("source.img", part.into_inner().image());
    let p = open("source.img", Mode::ReadOnly);
    assert_eq!(p.install_record(), Some(record));
    let mut disk = open("source.img", Mode::ReadOnly).into_disk();
    let root = p
        .rewind_targets_for_mount(&mut disk)
        .unwrap()
        .targets
        .remove(0);
    assert!(root.eligible(), "{:?}", root.refusals);
    assert_eq!(root.root.commit, target);
    let preview = p.preview_rewind_for_mount(&mut disk, &root.root).unwrap();
    println!("{}", preview.token.confirmation());
    save("fat.img", &fat::mkfs::image(fat::SMALL, 1));
}

fn check(state: &str) {
    let mut p = open(
        if state == "reused" {
            "reused.img"
        } else {
            "source.img"
        },
        Mode::ReadOnly,
    );
    let rec = p.install_record().unwrap();
    let original = open("disk.img", Mode::ReadOnly).install_record().unwrap();
    assert_eq!(rec.install, original.install);
    assert_eq!(
        rec.provisioned.unwrap().to_le_bytes().as_slice(),
        read("boundary").unwrap()
    );
    assert!(!rec.fresh);
    let (etc, id) = sample(&mut p);
    let data = read_file(&mut p, etc, id);
    let note = match state {
        "rewind" => b"earlier",
        "reused" => b"renewed",
        "keep" | "discard" | "consumed" => b"current",
        _ => panic!("unknown action"),
    };
    assert_eq!(data, note);
    assert_eq!(
        rec.default_system,
        if state == "keep" {
            Some(TRIAL)
        } else {
            original.default_system
        }
    );
    assert_eq!(
        rec.trial,
        if state == "consumed" {
            TrialState::Consumed(TRIAL)
        } else {
            TrialState::None
        }
    );
    let head = p.committed_root().unwrap().1;
    let mut part = p.into_disk();
    let labels = format::install::Place {
        pool: open("source.img", Mode::ReadOnly).uuid(),
        blocks: part.size() / BLOCK as u64,
    };
    for block in labels.copies().unwrap() {
        let mut page = [0; BLOCK];
        part.read(block * BLOCK as u64, &mut page).unwrap();
        assert_eq!(
            format::install::InstallRecord::decode(labels, block, &page).unwrap(),
            rec
        );
    }
    println!(
        "Verified {state}, commit {}, root {:02x?}, generation {}",
        head.commit, head.digest, rec.generation
    );
}

fn main() {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("prepare") => prepare(&args.next().unwrap()),
        Some("check") => check(&args.next().unwrap()),
        Some("installed") => reinstall::check(&args.next().unwrap(), args.next().as_deref()),
        Some("journey") => reinstall::check_journey(&args.next().unwrap()),
        Some("break-trial") => reinstall::break_trial(),
        Some("recommit") => {
            check("rewind");
            let mut p = open("source.img", Mode::ReadWrite);
            let (etc, note) = sample(&mut p);
            let before = p.last_commit();
            write_file(&mut p, etc, note, b"renewed");
            assert_eq!(p.commit(NOW + 1).unwrap(), before + 1);
            save("reused.img", p.into_disk().into_inner().image());
            check("reused");
        }
        Some("check-fat") => {
            let r = fat::check(&fat::MemDevice::new(read("fat.img").unwrap()));
            r.assert_clean();
            assert_eq!(r.file("/note.txt").unwrap(), b"current");
            assert_eq!(r.file("/note (2).txt").unwrap(), b"renewed");
            assert!(r.file("/note (3).txt").is_none());
        }
        Some("check-kura") => {
            let disk = SimDisk::from_image(read("kura.img").unwrap());
            let mut p = Pool::open(disk, Mode::ReadOnly).unwrap();
            let v = p
                .volume(sumi_kurafs_serve::export::EXPORT_VOLUME)
                .unwrap()
                .unwrap();
            for (name, expected) in [
                (b"note.txt".as_slice(), b"current"),
                (b"note (2).txt", b"renewed"),
            ] {
                let id = p.lookup(v, ROOT_OBJ, name).unwrap().unwrap();
                let st = p.stat(v, id).unwrap();
                assert_eq!((st.uid, st.gid, st.mode, st.size), (0, 0, 0o644, 7));
                let mut bytes = [0; 7];
                assert_eq!(p.read(v, id, 0, &mut bytes).unwrap(), bytes.len());
                assert_eq!(&bytes, expected);
            }
            assert!(p.lookup(v, ROOT_OBJ, b"note (3).txt").unwrap().is_none());
        }
        _ => panic!(
            "expected prepare, installed, journey, break-trial, check, recommit, check-fat or check-kura"
        ),
    }
}
