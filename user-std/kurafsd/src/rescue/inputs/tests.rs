//! Synthetic storage only. No account data comes from a host or a live pool.

use super::*;
use crate::rescue::ReadOnlyDisk;
use sumi_kurafs::sim::SimDisk;
use sumi_kurafs::{FormatOptions, Mode, Owner};
use sumi_rescue::Access;

const NOW: u64 = 1_700_000_000_000_000_000;
const ROOT: Owner = Owner {
    uid: 0,
    gid: 0,
    mode: 0o700,
};
const PRIVATE: Owner = Owner {
    mode: 0o600,
    ..ROOT
};

fn fixture() -> (Pool<SimDisk>, VolId) {
    let opts = FormatOptions {
        pool_uuid: [1; 16],
        device_uuid: [2; 16],
        install_uuid: [3; 16],
        now_ns: NOW,
    };
    let mut pool = Pool::format_fresh_install(SimDisk::new(40 << 20), &opts).unwrap();
    let vol = pool
        .create_volume("service/accountd", [4; 16], VolumeKind::Service, ROOT, NOW)
        .unwrap();
    for (i, name) in RECORD_FILES.iter().enumerate() {
        let obj = pool
            .create(vol, ROOT_OBJ, name.as_bytes(), ObjKind::File, PRIVATE, NOW)
            .unwrap();
        pool.write(vol, obj, 0, &[i as u8; 8], NOW).unwrap();
    }
    pool.commit(NOW).unwrap();
    (pool, vol)
}

fn reopen(mut pool: Pool<SimDisk>, provision: bool) -> (Pool<ReadOnlyDisk<SimDisk>>, Source) {
    pool.commit(NOW).unwrap();
    if provision {
        pool.mark_provisioned().unwrap();
    }
    let disk = ReadOnlyDisk::new(pool.into_disk());
    let pool = Pool::open(disk, Mode::ReadOnly).unwrap();
    let source = Source {
        mount: 1,
        access: Access::Admitted,
        device: [2; 16],
        media_generation: 0,
        pool: [1; 16],
        installation: [3; 16],
        install_generation: pool.install_record().unwrap().generation,
        root: pool.committed_root().unwrap().1,
    };
    (pool, source)
}

#[test]
fn only_the_four_pinned_inputs_are_read_without_serving_a_tree() {
    let (mut pool, vol) = fixture();
    // A discarded save has no marker. No private client can request
    // this stray as a fifth file or substitute it for the old record.
    pool.create(vol, ROOT_OBJ, b"hashes.new", ObjKind::File, PRIVATE, NOW)
        .unwrap();
    let (mut pool, source) = reopen(pool, true);
    let mut inputs = Inputs::open(&mut pool, source).unwrap();
    assert_eq!(inputs.lengths(), [8; 4]);
    for i in 0..4 {
        let mut out = [0xff; 12];
        assert_eq!(inputs.read(source, i, 3, &mut out), Some(5));
        assert_eq!(out[..5], [i as u8; 5]);
        assert_eq!(out[5..], [0; 7]);
        assert_eq!(inputs.read(source, i, 8, &mut out), Some(0));
        assert_eq!(out, [0; 12]);
    }
    let mut out = [0xff; 12];
    assert_eq!(inputs.read(source, 4, 0, &mut out), None);
    assert_eq!(out, [0; 12]);
    assert_eq!(pool.into_disk().denied(), 0);
}

/// Even an apparently valid root on a replacement of the same pool is
/// insufficient. No old handle can be revived by reconnecting.
#[test]
fn the_view_ends_on_a_generation_change_and_rejects_stale_evidence() {
    let (pool, _) = fixture();
    let (mut pool, source) = reopen(pool, true);
    let mut other_root = source;
    other_root.root.digest[0] ^= 1;
    let mut other_install = source;
    other_install.install_generation += 1;
    for denied in [
        Source {
            access: Access::Stopped,
            ..source
        },
        Source {
            device: [9; 16],
            ..source
        },
        Source {
            pool: [9; 16],
            ..source
        },
        Source {
            installation: [9; 16],
            ..source
        },
        Source {
            install_generation: 0,
            ..source
        },
        Source { mount: 0, ..source },
        other_root,
        other_install,
    ] {
        assert!(Inputs::open(&mut pool, denied).is_none());
    }
    for change in [
        Source {
            media_generation: 1,
            ..source
        },
        Source {
            access: Access::Stopped,
            ..source
        },
        Source { mount: 2, ..source },
        other_root,
        other_install,
    ] {
        let mut inputs = Inputs::open(&mut pool, source).unwrap();
        let mut out = [0xff; 8];
        assert_eq!(inputs.read(source, 2, 0, &mut out), Some(8));
        assert_eq!(inputs.read(change, 2, 0, &mut out), None);
        assert_eq!(out, [0; 8]);
        assert_eq!(inputs.read(source, 2, 0, &mut out), None);
    }
    assert_eq!(pool.into_disk().denied(), 0);
}

#[test]
fn only_a_settled_provisioned_read_only_record_can_be_opened() {
    let (pool, _) = fixture();
    let (mut pool, source) = reopen(pool, false);
    assert!(Inputs::open(&mut pool, source).is_none());
    assert_eq!(pool.into_disk().denied(), 0);
    let (pool, _) = fixture();
    let (pool, source) = reopen(pool, true);
    let disk = pool.into_disk();
    let disk = std::sync::Arc::into_inner(disk.inner)
        .unwrap()
        .into_inner()
        .unwrap();
    let mut writable = Pool::open(disk, Mode::ReadWrite).unwrap();
    assert!(Inputs::open(&mut writable, source).is_none());

    for change in [
        "save marker",
        "missing",
        "directory",
        "root mode",
        "file mode",
        "size",
    ] {
        let (mut pool, vol) = fixture();
        let hashes = pool.lookup(vol, ROOT_OBJ, b"hashes").unwrap().unwrap();
        match change {
            "save marker" => {
                // Refuse the directory entry itself, even when it could
                // never be opened as an ordinary marker file.
                pool.create(
                    vol,
                    ROOT_OBJ,
                    SAVE_MARKER.as_bytes(),
                    ObjKind::Dir,
                    ROOT,
                    NOW,
                )
                .unwrap();
            }
            "missing" => pool.unlink(vol, ROOT_OBJ, b"hashes", NOW).unwrap(),
            "directory" => {
                pool.unlink(vol, ROOT_OBJ, b"hashes", NOW).unwrap();
                pool.create(vol, ROOT_OBJ, b"hashes", ObjKind::Dir, PRIVATE, NOW)
                    .unwrap();
            }
            "root mode" => pool.set_mode(vol, ROOT_OBJ, 0o755, NOW).unwrap(),
            "file mode" => pool.set_mode(vol, hashes, 0o640, NOW).unwrap(),
            // The individual file fits. The combined record does not.
            "size" => pool
                .set_size(vol, hashes, RECORD_BYTES_MAX - 23, NOW)
                .unwrap(),
            _ => unreachable!(),
        }
        let (mut pool, source) = reopen(pool, true);
        assert!(Inputs::open(&mut pool, source).is_none(), "{change}");
        assert_eq!(pool.into_disk().denied(), 0);
    }
}

#[test]
fn the_exact_size_limit_is_inclusive_and_out_of_bounds_reads_end_the_view() {
    let (mut pool, vol) = fixture();
    let hashes = pool.lookup(vol, ROOT_OBJ, b"hashes").unwrap().unwrap();
    pool.set_size(vol, hashes, RECORD_BYTES_MAX - 24, NOW)
        .unwrap();
    let (mut pool, source) = reopen(pool, true);
    for (offset, len) in [(u64::MAX, 1), (0, sumi_proto::file::READ_MAX + 1)] {
        let mut inputs = Inputs::open(&mut pool, source).unwrap();
        assert_eq!(inputs.lengths().iter().sum::<u64>(), RECORD_BYTES_MAX);
        let mut out = vec![0x55; len];
        assert_eq!(inputs.read(source, 2, offset, &mut out), None);
        assert!(out.iter().all(|&b| b == 0));
        assert_eq!(inputs.read(source, 2, 0, &mut out[..1]), None);
    }
    assert_eq!(pool.into_disk().denied(), 0);
}
