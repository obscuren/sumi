//! A read-only mount that keeps findings in memory (6I-10; owner ruling 2026-12-19 (b),
//! design Q10) serves them as a writable mount does: to the file's owner alone. Reading
//! and serving them writes nothing, and unmounting forgets them.
use super::*;
use sumi_kurafs::{BLOCK, Mode, Pool};

/// `note` in a shared directory, one block the group may read, made unreadable on disk.
fn damaged() -> (SimDisk, Node, Node) {
    let World { mut fs, tmp, .. } = world();
    let node = put(&mut fs, tmp, "note", &test(), &[0x47; BLOCK]).unwrap();
    let (vol, obj) = parts(node);
    fs.pool_mut().set_owner(vol, obj, 1000, 10, NOW).unwrap();
    fs.pool_mut().set_mode(vol, obj, 0o640, NOW).unwrap();
    fs.pool_mut().commit(NOW).unwrap();
    let mut disk = fs.into_pool().into_disk();
    let block = disk
        .image()
        .as_chunks::<BLOCK>()
        .0
        .iter()
        .position(|b| b == &[0x47; BLOCK])
        .unwrap();
    disk.corrupt((block * BLOCK) as u64, &[1]);
    (disk, tmp, node)
}

fn read_only(disk: SimDisk, observing: bool) -> Fs<SimDisk> {
    let mut fs = Fs::new(
        Pool::open(disk, Mode::ReadOnly).unwrap(),
        crate::tests::POOL_UUID,
        || Ok([90; 16]),
    );
    if observing {
        fs.observe_read_only_mount().unwrap();
    }
    fs
}

fn unknown(fs: &mut Fs<SimDisk>, node: Node) {
    let page = first(fs, node, &test()).unwrap();
    assert_eq!((page.state, page.details.len()), (State::Unknown, 0));
}

#[test]
fn the_owner_alone_sees_findings_of_a_read_only_mount() {
    let (disk, tmp, node) = damaged();
    let writes = disk.writes();
    // Without the opt-in the mount records nothing.
    let mut fs = read_only(disk, false);
    assert_eq!(fs.read_at_time(node, 0, 1, NOW), Err(sumi_proto::IO));
    unknown(&mut fs, node);
    let mut fs = read_only(fs.into_pool().into_disk(), true);
    unknown(&mut fs, node);
    assert_eq!(fs.read_at_time(node, 0, 1, NOW), Err(sumi_proto::IO));
    let page = first(&mut fs, node, &test()).unwrap();
    assert_eq!(
        (page.state, page.replicas),
        (State::Damaged, Replicas::Unavailable)
    );
    let range = Detail::Range {
        offset: 0,
        length: BLOCK as u64,
        issue: Issue::Damaged,
    };
    assert_eq!(page.details, [range]);
    round_trip(&page);
    // A group reader and an administrator may read the file, yet learn nothing of it.
    let reader = Who::new(1002, 1002, &[1002, 10]);
    let admin = Who::new(0, 0, &[0, 10]);
    for other in [&reader, &admin] {
        assert!(fs.open(tmp, "note", 0, 0, other, NOW).unwrap().read);
    }
    for other in [guest(), reader, admin, root()] {
        assert_eq!(first(&mut fs, node, &other), Err(DENIED));
    }
    assert_eq!(fs.pool().repair_status().pending, 0, "nothing is queued");
    let disk = fs.into_pool().into_disk();
    assert_eq!(disk.writes(), writes, "nothing is written");
    // Lost at unmount.
    unknown(&mut read_only(disk, true), node);
}
