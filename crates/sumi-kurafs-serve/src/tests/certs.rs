//! The certificate folders `kurafsd` makes at its start (phase 12 part B): made where they are
//! missing, root's and 0755, and nothing that is there is changed, whatever it is.

use std::format;
use std::vec;
use std::vec::Vec;

use sumi_kurafs::sim::SimDisk;
use sumi_kurafs::{FormatOptions, Mode, Pool, VolumeKind};
use sumi_proto::homes::Installation;
use sumi_proto::{NO_SPACE, NOT_FOUND, kind};

use super::*;
use crate::{Fs, Node, Stat};

const FOLDERS: [&str; 3] = ["certs", "certs/trusted", "certs/blocked"];

fn options() -> FormatOptions {
    FormatOptions {
        pool_uuid: POOL_UUID,
        device_uuid: [7; 16],
        install_uuid: [0x49; 16],
        now_ns: NOW,
    }
}

/// What `path` in the `etc` volume is, if it is there.
fn stat(fs: &mut Fs<SimDisk>, path: &str) -> Option<Stat> {
    let etc = fs.volume_root("etc").unwrap();
    match fs.lookup(etc, path, &root()) {
        Ok(node) => Some(fs.stat(node).unwrap()),
        Err(s) => {
            assert_eq!(s, NOT_FOUND, "{path}");
            None
        }
    }
}

/// Which of [`FOLDERS`] are there.
fn names(fs: &mut Fs<SimDisk>) -> Vec<bool> {
    FOLDERS.iter().map(|f| stat(fs, f).is_some()).collect()
}

fn assert_folder(st: &Stat, path: &str) {
    assert_eq!(
        (st.uid, st.gid, st.mode, st.kind),
        (0, 0, 0o755, kind::DIR),
        "{path}"
    );
}

/// On a disk from before them all three are made, root's and 0755, and stay. A start that finds
/// them makes none, and is no change: nothing for a commit to write.
#[test]
fn the_folders_are_made_once() {
    let World { mut fs, .. } = world();
    assert_eq!(names(&mut fs), [false; 3]);
    assert_eq!(fs.certificate_folders(NOW), Ok(3));
    assert_eq!(fs.changed_calls(), 3, "each is a change to commit");
    let mut fs = reopen(fs);
    for path in FOLDERS {
        let st = stat(&mut fs, path).unwrap();
        assert_folder(&st, path);
        assert_eq!(st.mtime_ns, NOW, "{path}");
    }
    assert_eq!(fs.certificate_folders(NOW + 5), Ok(0));
    assert_eq!((fs.changed_calls(), fs.next_commit_at()), (0, None));
    assert!(!fs.pool().dirty());
}

/// Only what is missing is made. The admin's own mode and owner stay, on the folders and on
/// what is in them.
#[test]
fn what_is_there_keeps_its_mode_and_owner() {
    let World { mut fs, .. } = world();
    fs.certificate_folders(NOW).unwrap();
    let etc = fs.volume_root("etc").unwrap();
    put(&mut fs, etc, "certs/blocked/a.pem", &root(), b"mine").unwrap();
    fs.set_mode(etc, "certs/blocked/a.pem", 0o600, &root(), NOW)
        .unwrap();
    fs.set_mode(etc, "certs/blocked", 0o700, &root(), NOW)
        .unwrap();
    let kept = ["certs/blocked", "certs/blocked/a.pem"];
    let before = kept.map(|p| stat(&mut fs, p).unwrap());
    fs.unlink(etc, "certs/trusted", &root(), NOW).unwrap();
    fs.set_mode(etc, "certs", 0o750, &root(), NOW).unwrap();

    assert_eq!(fs.certificate_folders(NOW + 5), Ok(1));
    assert_folder(&stat(&mut fs, "certs/trusted").unwrap(), "trusted");
    assert_eq!(kept.map(|p| stat(&mut fs, p).unwrap()), before);
    assert_eq!(stat(&mut fs, "certs").unwrap().mode, 0o750);
}

/// A file where a folder belongs is left as it is, and is no failure: `sumi-tls` says what is
/// wrong with it.
#[test]
fn a_file_of_that_name_is_left_alone() {
    let World { mut fs, .. } = world();
    let etc = fs.volume_root("etc").unwrap();
    let file = put(&mut fs, etc, "certs", &root(), b"notes").unwrap();
    let before = fs.stat(file).unwrap();
    assert_eq!(fs.certificate_folders(NOW + 5), Ok(0));
    assert_eq!(stat(&mut fs, "certs"), Some(before));
    assert_eq!(read_all(&mut fs, file), b"notes");

    fs.unlink(etc, "certs", &root(), NOW).unwrap();
    fs.mkdir(etc, "certs", 0o755, &root(), NOW).unwrap();
    let file = put(&mut fs, etc, "certs/trusted", &root(), b"notes").unwrap();
    let before = fs.stat(file).unwrap();
    assert_eq!(fs.certificate_folders(NOW + 5), Ok(1));
    assert_eq!(stat(&mut fs, "certs/trusted"), Some(before));
    assert_folder(&stat(&mut fs, "certs/blocked").unwrap(), "blocked");
}

/// A read-only pool gets none, and nothing to commit.
#[test]
fn a_read_only_pool_gets_none() {
    let disk = world().fs.into_pool().into_disk();
    let pool = Pool::open(disk, Mode::ReadOnly).unwrap();
    let mut fs = Fs::new(pool, POOL_UUID, test_uuid);
    assert_eq!(fs.certificate_folders(NOW), Ok(0));
    assert_eq!(fs.changed_calls(), 0);
    assert_eq!(names(&mut fs), [false; 3]);
    assert!(!fs.pool().is_failed());
}

/// The smallest pool, 32 MiB, as full as clients can make it: 1 MiB files, then empty folders,
/// until neither fits. Its `etc` volume.
fn full_world() -> (Fs<SimDisk>, Node) {
    let mut pool = Pool::format(SimDisk::new(32 << 20), &options()).unwrap();
    pool.create_volume("etc", [1; 16], VolumeKind::File, owner(0, 0, 0o755), NOW)
        .unwrap();
    pool.commit(NOW).unwrap();
    let mut fs = Fs::new(pool, POOL_UUID, test_uuid);
    let etc = fs.volume_root("etc").unwrap();
    let data = vec![9u8; 1 << 20];
    fill(|n| {
        fs.with_room(NOW, |fs| {
            put(fs, etc, &format!("f{n}"), &root(), &data).map(|_| ())
        })
    });
    // Each refusal commits, which can free a little: until eight in a row freed nothing.
    let (mut n, mut refused) = (0, 0);
    while refused < 8 {
        let made = fill(|_| {
            n += 1;
            fs.with_room(NOW, |fs| {
                fs.mkdir(etc, &format!("d{n}"), 0o755, &root(), NOW)
                    .map(|_| ())
            })
        });
        refused = if made == 0 { refused + 1 } else { 0 };
    }
    (fs, etc)
}

/// Calls `f` with 0, 1, … until it answers `NO_SPACE`: how many it answered `Ok`.
fn fill(mut f: impl FnMut(usize) -> Result<(), Status>) -> usize {
    for n in 0..100_000 {
        if let Err(s) = f(n) {
            assert_eq!(s, NO_SPACE);
            return n;
        }
    }
    panic!("never full");
}

/// With no room in `etc` the answer is `NO_SPACE`, and the pool stays sound, with what was in it.
#[test]
fn a_full_etc_is_an_error_and_the_pool_stays_sound() {
    let (mut fs, etc) = full_world();
    assert_eq!(fs.certificate_folders(NOW), Err(NO_SPACE));
    assert!(!fs.pool().is_failed());
    assert_eq!(names(&mut fs), [false; 3]);
    let mut fs = reopen(fs);
    let first = fs.lookup(etc, "f0", &root()).unwrap();
    assert_eq!(read_all(&mut fs, first), vec![9u8; 1 << 20]);
}

/// A pool with no `etc` volume has no place for them.
#[test]
fn a_pool_without_etc_is_an_error() {
    let World { mut fs, .. } = world();
    let Node::In { vol, .. } = fs.volume_root("etc").unwrap() else {
        panic!("etc is a volume");
    };
    fs.pool_mut().remove_volume(vol).unwrap();
    fs.commit(NOW).unwrap();
    assert_eq!(fs.certificate_folders(NOW), Err(NOT_FOUND));
    assert_eq!(fs.changed_calls(), 0);
    assert!(!fs.pool().is_failed());
}

/// A new installation that waits for its first administrator gets them too. It stays fresh, and
/// what marks it provisioned commits them first.
#[test]
fn a_fresh_installation_gets_them_and_stays_fresh() {
    let mut pool = Pool::format_fresh_install(SimDisk::new(64 << 20), &options()).unwrap();
    pool.create_volume("etc", [1; 16], VolumeKind::File, owner(0, 0, 0o755), NOW)
        .unwrap();
    pool.commit(NOW).unwrap();
    let mut fs = Fs::new(pool, POOL_UUID, test_uuid);
    assert_eq!(fs.certificate_folders(NOW), Ok(3));
    let mut fs = reopen(fs);
    assert_eq!(
        fs.install_state().unwrap().installation,
        Installation::Fresh
    );
    let etc = fs.volume_root("etc").unwrap();
    fs.unlink(etc, "certs/blocked", &root(), NOW).unwrap();
    fs.commit(NOW).unwrap();
    assert_eq!(fs.certificate_folders(NOW), Ok(1));
    assert!(fs.provision(NOW).unwrap().is_some());
    assert!(!fs.pool().dirty());
    assert_eq!(names(&mut fs), [true; 3]);
}
