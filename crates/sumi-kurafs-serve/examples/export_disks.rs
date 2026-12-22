//! Disposable Stage 7C boot fixtures. Run from a new test directory with a
//! copy of `kura-boot graphical-recovery`'s synthetic `disk.img`. Never
//! attach personal media. `prepare` writes three new, separate images.
//! Boot `source.img` with either destination at slot 8. Copy the contents
//! of `/pool/etc/sample` or test account shelltest's home to the root.
//! `check-fat` / `check-kura` take `public` or `private` and read the
//! result with the independent FAT oracle or the read-only pool API.
//! For best effort, `prepare-damaged` adds a damaged file. Enable B,
//! then use `check-fat partial` or `check-kura partial` to check the
//! companion report and all bytes against independently generated data.
//! None of these commands overwrites a file or mounts a host device.

#[path = "../../sumi-fat/tests/support/mod.rs"]
mod fat;
use std::fs::{File, read};
use std::io::Write;
use sumi_kurafs::{sim::SimDisk, *};
use sumi_kurafs_serve::export::EXPORT_VOLUME;

const NOW: u64 = 1_798_000_000_000_000_000;
const ROOT: Owner = Owner {
    uid: 0,
    gid: 0,
    mode: 0o755,
};
const USER: Owner = Owner {
    uid: 1002,
    gid: 1002,
    mode: 0o700,
};
const NOTE: &[u8] = b"Stage 7C private document.\n";
const GUIDE: &[u8] = b"Stage 7C public document.\n";

fn save(name: &str, bytes: &[u8]) {
    File::create_new(name).unwrap().write_all(bytes).unwrap();
}

/// Same deterministic, distinct blocks as the host pool salvage case.
fn picture() -> Vec<u8> {
    (0..65_536u32)
        .flat_map(|i| (i.wrapping_mul(2_654_435_761) ^ 0x5a5a_0000 ^ (i >> 10)).to_le_bytes())
        .collect()
}

fn prepare(damaged: bool) {
    let mut disk = SimDisk::from_image(read("disk.img").unwrap());
    let (a, n) = gpt::find(&mut disk, &gpt::KURA_POOL_TYPE).unwrap().unwrap();
    let mut p = Pool::open(Partition::new(disk, a, n).unwrap(), Mode::ReadWrite).unwrap();
    let etc = p.volume("etc").unwrap().unwrap();
    let dir = p
        .create(etc, ROOT_OBJ, b"sample", ObjKind::Dir, ROOT, NOW)
        .unwrap();
    let guide = p
        .create(
            etc,
            dir,
            b"guide.txt",
            ObjKind::File,
            Owner {
                mode: 0o644,
                ..ROOT
            },
            NOW,
        )
        .unwrap();
    p.write(etc, guide, 0, GUIDE, NOW).unwrap();
    // A readable directory does not confer permission to read this file.
    p.create(
        etc,
        dir,
        b"excluded",
        ObjKind::File,
        Owner {
            mode: 0o600,
            ..ROOT
        },
        NOW,
    )
    .unwrap();
    let home = match p.volume("home/shelltest").unwrap() {
        Some(v) => v,
        None => p
            .create_volume("home/shelltest", [0x72; 16], VolumeKind::File, USER, NOW)
            .unwrap(),
    };
    assert_eq!(p.stat(home, ROOT_OBJ).unwrap().uid, USER.uid);
    let note = p
        .create(
            home,
            ROOT_OBJ,
            b"note.txt",
            ObjKind::File,
            Owner {
                mode: 0o600,
                ..USER
            },
            NOW,
        )
        .unwrap();
    p.write(home, note, 0, NOTE, NOW).unwrap();
    let picture_id = damaged.then(|| {
        let id = p
            .create(
                etc,
                dir,
                b"photo",
                ObjKind::File,
                Owner {
                    mode: 0o644,
                    ..ROOT
                },
                NOW,
            )
            .unwrap();
        p.write(etc, id, 0, &picture(), NOW).unwrap();
        id
    });
    p.commit(NOW).unwrap();
    let mut image = p.into_disk().into_inner().image().to_vec();
    if let Some(id) = picture_id {
        let bytes = picture();
        // Damage only the known data pattern. Refuse an unexpected
        // layout, including an alternate good copy after the fault.
        let mut at = 0;
        while let Some(i) = image[at..]
            .windows(64)
            .position(|w| w == &bytes[8192..8256])
        {
            at += i;
            image[at + 100] ^= 0xff;
            at += 64;
        }
        let mut disk = SimDisk::from_image(image);
        let mut p = Pool::open(Partition::new(&mut disk, a, n).unwrap(), Mode::ReadOnly).unwrap();
        let salvage = p
            .read_salvage(etc, id, 0, &mut vec![0; bytes.len()])
            .unwrap();
        println!("Unreadable offsets {:?}", salvage.unreadable);
        // The entire first 128 KiB extent fails its checksum. The
        // second extent remains independently verifiable.
        assert_eq!(salvage.unreadable.as_slice(), &[0..131072]);
        drop(p);
        image = disk.image().to_vec();
    }
    save("source.img", &image);

    save("fat.img", &fat::mkfs::image(fat::SMALL, 1));
    let mut p = Pool::format(
        SimDisk::new(fat::SMALL),
        &FormatOptions {
            pool_uuid: [0xd5; 16],
            device_uuid: [2; 16],
            install_uuid: [3; 16],
            now_ns: NOW,
        },
    )
    .unwrap();
    p.create_volume(EXPORT_VOLUME, [0x10; 16], VolumeKind::File, ROOT, NOW)
        .unwrap();
    p.commit(NOW).unwrap();
    save("kura.img", p.into_disk().image());
}

fn check_partial(mut get: impl FnMut(&str) -> Option<Vec<u8>>) {
    let mut bytes = picture();
    bytes[0..131072].fill(0);
    assert!(get("photo").is_none());
    assert!(get("photo.partial").unwrap() == bytes);
    let text = String::from_utf8(get("photo.damage.txt").unwrap()).unwrap();
    for detail in [
        "photo.partial",
        "262144 bytes",
        "131072 bytes, written as zeros",
        "  0-131072\r\n",
        "  131072-262144\r\n",
    ] {
        assert!(text.contains(detail), "missing {detail} in report");
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let action = args.next().unwrap();
    if matches!(action.as_str(), "prepare" | "prepare-damaged") {
        return prepare(action == "prepare-damaged");
    }
    let selection = args.next().unwrap();
    let (name, data, uid, mode) = match selection.as_str() {
        "public" | "partial" => ("guide.txt", GUIDE, 0, 0o644),
        "private" => ("note.txt", NOTE, USER.uid, 0o600),
        _ => panic!("expected public, partial or private"),
    };
    match action.as_str() {
        "check-fat" => {
            let r = fat::check(&fat::MemDevice::new(read("fat.img").unwrap()));
            r.assert_clean();
            assert!(!r.tree.contains_key("/excluded"));
            let path = format!("/{name}");
            assert_eq!(r.file(&path).as_deref(), Some(data));
            assert_ne!(r.meta[&path].wdate, 0);
            if selection == "partial" {
                check_partial(|name| r.file(&format!("/{name}")));
            }
        }
        "check-kura" => {
            let disk = SimDisk::from_image(read("kura.img").unwrap());
            let mut p = Pool::open(disk, Mode::ReadOnly).unwrap();
            let v = p.volume(EXPORT_VOLUME).unwrap().unwrap();
            assert!(p.lookup(v, ROOT_OBJ, b"excluded").unwrap().is_none());
            let id = p.lookup(v, ROOT_OBJ, name.as_bytes()).unwrap().unwrap();
            let st = p.stat(v, id).unwrap();
            assert_eq!(
                (st.uid, st.gid, st.mode, st.size, st.mtime_ns),
                (uid, uid, mode, data.len() as u64, NOW)
            );
            let mut buf = vec![0; data.len()];
            assert_eq!(p.read(v, id, 0, &mut buf).unwrap(), data.len());
            assert_eq!(buf, data);
            if selection == "partial" {
                check_partial(|name| {
                    let obj = p.lookup(v, ROOT_OBJ, name.as_bytes()).unwrap()?;
                    let st = p.stat(v, obj).unwrap();
                    assert_eq!((st.uid, st.gid, st.mode), (0, 0, 0o644));
                    assert!(st.size <= 262144);
                    let mut buf = vec![0; st.size as usize];
                    assert_eq!(p.read(v, obj, 0, &mut buf).unwrap(), buf.len());
                    Some(buf)
                });
            }
        }
        _ => panic!("expected prepare, check-fat or check-kura"),
    }
}
