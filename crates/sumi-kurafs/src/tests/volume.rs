//! Volumes (Task 6): names and ids across reopens, removal and the background freeing of a dead
//! volume's tree, and the wipe of a service volume's released blocks. Pools of 64 MiB.

use super::pool::{MIB, S, allocation_matches, copies, opts, verify_kept_roots};
use crate::format::BlockPtr;
use crate::pool::Pool;
use crate::sim::SimDisk;
use crate::{
    BLOCK, DamageKind, DamagedItem, Disk, Error, Event, Mode, ObjId, ObjKind, Owner, ROOT_OBJ,
    Stat, VolId, VolumeInfo, VolumeKind,
};
use std::collections::BTreeSet;
use std::format;
use std::string::String;
use std::vec;
use std::vec::Vec;

const POOL: u64 = 64 * MIB;

pub(super) const ROOT: Owner = Owner {
    uid: 0,
    gid: 0,
    mode: 0o755,
};

fn reopen(p: Pool<SimDisk>) -> Pool<SimDisk> {
    Pool::open(p.into_disk(), Mode::ReadWrite).unwrap()
}

/// Verifies every kept root of the pool's disk and that the allocator holds exactly what they
/// need, then gives the pool back reopened.
fn checked(p: Pool<SimDisk>, what: &str) -> Pool<SimDisk> {
    let mut disk = p.into_disk();
    let reached = verify_kept_roots(&mut disk);
    let q = Pool::open(disk, Mode::ReadWrite).unwrap();
    allocation_matches(&q, &reached, what);
    q
}

fn name(i: u64) -> Vec<u8> {
    format!("entry-{i:05}").into_bytes()
}

#[test]
fn volumes_round_trip() {
    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    let jeff = Owner {
        uid: 1000,
        gid: 1000,
        mode: 0o700,
    };
    let sys = p
        .create_volume("sys", [1; 16], VolumeKind::Sealed, ROOT, S)
        .unwrap();
    let home = p
        .create_volume("home/jeff", [2; 16], VolumeKind::File, jeff, 2 * S)
        .unwrap();
    let svc = p
        .create_volume(
            "service/accountd",
            [3; 16],
            VolumeKind::Service,
            ROOT,
            3 * S,
        )
        .unwrap();
    assert!(sys != home && home != svc && sys != svc);
    assert_eq!(
        p.create_volume("home/jeff", [4; 16], VolumeKind::File, jeff, 4 * S),
        Err(Error::Exists)
    );
    let long = "x".repeat(65);
    for bad in [
        "Home",
        "/x",
        "a//b",
        "x/",
        "",
        "/",
        "a b",
        "caf\u{e9}",
        "a\0",
        &long,
    ] {
        assert_eq!(
            p.create_volume(bad, [5; 16], VolumeKind::File, ROOT, 5 * S),
            Err(Error::InvalidName),
            "{bad:?}"
        );
    }
    // 64 bytes of every allowed character is a name.
    let edge = format!("a-b_c.d/{}", "z9".repeat(28));
    assert_eq!(edge.len(), 64);
    let edge_vol = p
        .create_volume(&edge, [6; 16], VolumeKind::File, ROOT, 6 * S)
        .unwrap();
    // Refused calls leave the pool able to commit.
    let c = p.commit(10 * S).unwrap();
    assert_eq!(c, 1);

    let info = |id, uuid, name: &str, kind| VolumeInfo {
        id,
        uuid,
        name: String::from(name),
        kind,
        created_commit: c,
    };
    let want = std::vec![
        info(sys, [1; 16], "sys", VolumeKind::Sealed),
        info(home, [2; 16], "home/jeff", VolumeKind::File),
        info(svc, [3; 16], "service/accountd", VolumeKind::Service),
        info(edge_vol, [6; 16], &edge, VolumeKind::File),
    ];
    let mut p = checked(p, "after the first commit");
    for _ in 0..2 {
        assert_eq!(p.volumes().unwrap(), want);
        assert_eq!(p.volume("home/jeff").unwrap(), Some(home));
        assert_eq!(p.volume("service/accountd").unwrap(), Some(svc));
        assert_eq!(p.volume("home").unwrap(), None);
        assert_eq!(p.volume("Home"), Err(Error::InvalidName));
        assert_eq!(
            p.stat(home, ROOT_OBJ).unwrap(),
            Stat {
                kind: ObjKind::Dir,
                size: 0,
                nlink: 2,
                uid: 1000,
                gid: 1000,
                mode: 0o700,
                mtime_ns: 2 * S,
                ctime_ns: 2 * S,
                btime_ns: 2 * S,
                data_gen: 0,
            }
        );
        assert_eq!(p.stat(sys, ROOT_OBJ).unwrap().mode, 0o755);
        assert_eq!(
            p.create_volume("sys", [7; 16], VolumeKind::File, ROOT, 7 * S),
            Err(Error::Exists)
        );
        p.commit(20 * S).unwrap();
        p = reopen(p);
    }
    // A volume made later is listed with the commit that made it.
    let late = p
        .create_volume("late", [8; 16], VolumeKind::File, ROOT, 30 * S)
        .unwrap();
    let c2 = p.commit(31 * S).unwrap();
    let mut p = reopen(p);
    let last = p.volumes().unwrap().pop().unwrap();
    assert_eq!((last.id, last.created_commit), (late, c2));
    assert!(late.0 > edge_vol.0);
}

/// The volume ids the pool holds as dead (removed, not yet freed).
fn dead(p: &Pool<SimDisk>) -> Vec<VolId> {
    p.dead_volumes()
}

/// `count` entries in `vol`'s root: every fourth a directory with one file in it. A commit after
/// every 100 (each call reserves metadata for the next commit: Task 8).
fn fill(p: &mut Pool<SimDisk>, vol: VolId, count: u64, now: u64) {
    for i in 0..count {
        if i % 100 == 99 {
            p.commit(now).unwrap();
        }
        let kind = if i % 4 == 0 {
            ObjKind::Dir
        } else {
            ObjKind::File
        };
        let o = p.create(vol, ROOT_OBJ, &name(i), kind, ROOT, now).unwrap();
        if kind == ObjKind::Dir {
            p.create(vol, o, b"inner", ObjKind::File, ROOT, now)
                .unwrap();
        }
    }
}

/// Idle commits `gap` seconds apart from `t`: returns the next time.
fn idle(p: &mut Pool<SimDisk>, mut t: u64, count: u64, gap: u64) -> u64 {
    for _ in 0..count {
        p.commit(t).unwrap();
        t += gap * S;
    }
    t
}

#[test]
fn removed_volume_is_freed() {
    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    // A steady state first: every commit releases about as much as it keeps.
    let mut t = idle(&mut p, 10 * S, 80, 10);
    let before = p.usage().free_blocks;

    let v = p
        .create_volume("doomed", [9; 16], VolumeKind::File, ROOT, t)
        .unwrap();
    fill(&mut p, v, 300, t);
    p.commit(t).unwrap();
    t += 10 * S;
    let held = p.vol_blocks(v).unwrap();
    assert!(held.len() > 10, "{} blocks", held.len());

    p.remove_volume(v).unwrap();
    assert_eq!(p.volume("doomed").unwrap(), None);
    assert!(p.volumes().unwrap().iter().all(|i| i.id != v));
    assert_eq!(p.stat(v, ROOT_OBJ), Err(Error::NotFound));
    assert_eq!(p.remove_volume(v), Err(Error::NotFound));
    assert_eq!(dead(&p), std::vec![v]);
    // The name is free at once; the new volume gets a new id. Removed before any commit, it
    // leaves nothing to free.
    let again = p
        .create_volume("doomed", [10; 16], VolumeKind::File, ROOT, t)
        .unwrap();
    assert!(again.0 > v.0);
    assert_eq!(p.volume("doomed").unwrap(), Some(again));
    p.remove_volume(again).unwrap();
    assert_eq!(dead(&p), std::vec![v]);

    // The commit that removes it frees nothing yet; the item is on disk.
    p.commit(t).unwrap();
    t += 10 * S;
    let mut p = checked(p, "after the removal");
    assert_eq!(dead(&p), std::vec![v]);
    assert_eq!(p.volume("doomed").unwrap(), None);
    assert_eq!(p.dead_blocks(v).unwrap().len(), held.len());

    // The next commit releases every block (far fewer than VOLUME_FREE_PER_COMMIT) and drops
    // the item.
    p.commit(t).unwrap();
    t += 10 * S;
    assert_eq!(dead(&p), Vec::<VolId>::new());
    let mut p = checked(p, "after the release");
    assert_eq!(dead(&p), Vec::<VolId>::new());

    idle(&mut p, t, 80, 10);
    let p = checked(p, "after the wait");
    let after = p.usage().free_blocks;
    assert!(
        after.abs_diff(before) <= 64,
        "free blocks before the volume {before}, after it was freed {after}"
    );
}

/// The blocks dead volume `v` still holds (0 once it is gone).
fn left(p: &mut Pool<SimDisk>, v: VolId) -> u64 {
    if dead(p).contains(&v) {
        p.dead_blocks(v).unwrap().len() as u64
    } else {
        0
    }
}

#[test]
fn removed_volume_is_freed_in_steps() {
    // Four blocks a commit (two leaves), one dead volume a commit. Volume `u` is removed first
    // and walked for nine commits; then `v`, made before it (a lower id, so walked first), is
    // removed too: `u`'s walk waits, its cursor kept on disk, until `v`'s is done, then goes on
    // where it stopped. The walks outlast the release wait (64 commits, 300 s), so released
    // blocks are reused while they go on; another volume churns to reuse them, and the pool is
    // reopened (the cursors come back from disk) every 10 commits.
    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    let v = p
        .create_volume("first", [1; 16], VolumeKind::Service, ROOT, S)
        .unwrap();
    let u = p
        .create_volume("second", [3; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    let w = p
        .create_volume("churn", [2; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    assert!(v.0 < u.0);
    fill(&mut p, v, 1500, S);
    fill(&mut p, u, 1500, S);
    p.commit(10 * S).unwrap();
    let held = p.vol_blocks(v).unwrap().len() + p.vol_blocks(u).unwrap().len();
    assert!(held > 200, "{held} blocks");
    p.remove_volume(u).unwrap();
    p.commit(20 * S).unwrap();

    let budget = 4;
    let mut remaining = held as u64;
    let mut c = 0u64;
    while remaining > 0 {
        c += 1;
        assert!(c < 300, "the walk does not end");
        p.set_free_budget(budget);
        if c == 10 {
            p.remove_volume(v).unwrap();
        }
        for i in 0..5 {
            let n = format!("c{c}-{i}").into_bytes();
            p.create(w, ROOT_OBJ, &n, ObjKind::File, ROOT, c * S)
                .unwrap();
        }
        if c > 2 {
            let n = format!("c{}-0", c - 2).into_bytes();
            p.unlink(w, ROOT_OBJ, &n, c * S).unwrap();
        }
        p.commit((20 + 10 * c) * S).unwrap();
        let live_v = if c < 10 {
            p.vol_blocks(v).unwrap().len() as u64
        } else {
            left(&mut p, v)
        };
        let now = live_v + left(&mut p, u);
        let freed = remaining
            .checked_sub(now)
            .unwrap_or_else(|| panic!("commit {c}: {now} blocks held, {remaining} before"));
        assert!(
            (1..=budget).contains(&freed),
            "commit {c}: released {freed} blocks"
        );
        remaining = now;
        if c.is_multiple_of(10) {
            p = if c.is_multiple_of(30) {
                checked(p, &format!("walk commit {c}"))
            } else {
                reopen(p)
            };
        }
    }
    assert!(c > 64, "the walk took only {c} commits");
    let p = checked(p, "after the walk");
    assert_eq!(dead(&p), Vec::<VolId>::new());
}

/// Revision 6 blocks a new writer on unresolved ownership. Continue the
/// original session to test how the removed volume retires and what leaks.
fn after_damaged_removal(mut p: Pool<SimDisk>) -> Pool<SimDisk> {
    if crate::format::STAGE6 {
        super::pool::assert_ownership_refused(p.disk_mut());
        p
    } else {
        reopen(p)
    }
}

#[test]
fn a_damaged_dead_volume_is_still_freed() {
    // A node of a dead volume's tree that no copy of reads is skipped (`DeadSkipped`), not
    // released: a node that does not read as the dead tree's own may be another tree's (item
    // 88, R33). It and what is below it leak, for Task 9's check to find; the walk ends and the
    // pool goes on committing.
    use crate::Event;
    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    let v = p
        .create_volume("bad", [1; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    fill(&mut p, v, 300, S);
    p.commit(10 * S).unwrap();
    let blocks = p.vol_blocks(v).unwrap();
    let interior: Vec<&BlockPtr> = blocks.iter().filter(|b| b.level > 0).collect();
    assert_eq!(interior.len(), 1, "one interior node over the leaves");
    let leaf = blocks.iter().find(|b| b.level == 0).unwrap();
    for at in copies(&p, leaf) {
        p.disk_mut().corrupt(at * BLOCK as u64 + 100, &[0xFF; 8]);
    }
    p.remove_volume(v).unwrap();
    p.commit(20 * S).unwrap();
    p.take_events();
    p.commit(30 * S).unwrap();
    assert_eq!(dead(&p), Vec::<VolId>::new());
    let events = p.take_events();
    assert!(
        events.contains(&Event::DeadSkipped { addr: leaf.addr }),
        "{events:?}"
    );
    let mut p = after_damaged_removal(p);
    p.commit(40 * S).unwrap();
    assert_eq!(dead(&p), Vec::<VolId>::new());
}

/// R27 (I-4): a hostile dead tree whose root has two entries pointing at one leaf. Releasing
/// that leaf twice is refused, which before R27 failed every commit for good (the cursor never
/// moved). The walk skips what it cannot release (`DeadSkipped`) and goes on: commits keep
/// succeeding, the walk finishes and the dead item goes; the check reports what leaked (the
/// leaf the second entry stood for, and the old root).
#[test]
fn a_dead_tree_that_reaches_a_node_twice_is_still_freed() {
    use crate::btree::{Tree, decode_node};
    use crate::chunks::ChunkKind;
    use crate::format::{KIND_NODE, Node};
    use crate::volume::tree_id;
    use crate::{Event, allocator::Purpose};
    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    let v = p
        .create_volume("twice", [1; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    fill(&mut p, v, 300, S);
    p.commit(10 * S).unwrap();
    let tree = tree_id(v.0).unwrap();
    let root = p.vols.live[&v.0].disk_root.unwrap();
    let bytes = p.store.read(&root).unwrap();
    let Ok(Node::Interior {
        level, mut items, ..
    }) = decode_node(&bytes, &root, tree, None, None)
    else {
        panic!("the root is one interior node over the leaves");
    };
    assert!(items.len() > 2);
    let twice = items[0].1;
    items[1].1 = twice;
    let birth = p.next_commit().unwrap();
    let hostile = Node::Interior {
        tree,
        birth,
        level,
        items,
    };
    let hostile = p
        .store
        .write_new(
            ChunkKind::Meta,
            &hostile.encode().unwrap(),
            birth,
            level,
            KIND_NODE,
            Purpose::Normal,
        )
        .unwrap();
    let vol = p.vols.live.get_mut(&v.0).unwrap();
    vol.tree = Tree::open(tree, hostile);
    vol.disk_root = Some(hostile);
    p.remove_volume(v).unwrap();
    p.commit(20 * S).unwrap();
    assert_eq!(dead(&p), std::vec![v]);
    // The hostile root reaches the leaf twice and both reads are good: the check counts it.
    let r = p.check().unwrap();
    assert!(
        r.doubly_used == 1 && r.damaged.is_empty() && r.leaked == 0,
        "{r:?}"
    );
    p.take_events();
    // The walk (one commit with the default budget): the second reach of the leaf is skipped.
    let mut t = 30 * S;
    for _ in 0..3 {
        p.commit(t).unwrap();
        t += 10 * S;
    }
    assert_eq!(dead(&p), Vec::<VolId>::new());
    let events = p.take_events();
    assert!(
        events.contains(&Event::DeadSkipped { addr: twice.addr }),
        "{events:?}"
    );
    // A retained root still has conflicting ownership. A fresh writer
    // must refuse it. Continue the existing session to test retirement.
    assert!(matches!(
        Pool::open(p.disk_mut(), Mode::ReadWrite),
        Err(crate::OpenError::Damaged(_))
    ));
    assert_eq!(dead(&p), Vec::<VolId>::new());
    // Once the roots that held the volume are gone, the two blocks only they reached leak.
    let t = idle(&mut p, t, 80, 10);
    let mut p = after_damaged_removal(p);
    let r = p.check().unwrap();
    assert!(
        r.damaged.is_empty() && r.doubly_used == 0 && r.leaked == 2,
        "{r:?}"
    );
    p.commit(t).unwrap();
}

/// A volume whose tree has three levels (A4): 600 entries with 200-byte names, every 50th a file
/// of one block. Returns the volume, one level-1 node of its tree with file data below it, and
/// the number of blocks only that node reaches (its leaves and the file data they hold).
fn tall(p: &mut Pool<SimDisk>) -> (VolId, BlockPtr, u64) {
    use crate::btree::decode_node;
    use crate::data::leaf_extents;
    use crate::format::Node;
    use crate::volume::tree_id;
    let v = p
        .create_volume("tall", [1; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    let long = |i: u64| format!("{i:05}-{}", "t".repeat(194)).into_bytes();
    for i in 0..600 {
        let o = p
            .create(v, ROOT_OBJ, &long(i), ObjKind::File, ROOT, S)
            .unwrap();
        if i % 50 == 0 {
            p.write(v, o, 0, &[0x5A; BLOCK], S).unwrap();
        }
        // Every call reserves metadata for the next commit (Task 8): commit now and then.
        if i % 100 == 99 {
            p.commit(S).unwrap();
        }
    }
    p.commit(10 * S).unwrap();
    let blocks = p.vol_blocks(v).unwrap();
    let at = |level| blocks.iter().filter(|b| b.level == level).count();
    assert!(at(2) == 1 && at(3) == 0, "one node at level 2, the root");
    assert!(at(1) >= 2, "{} nodes at level 1", at(1));
    let tree = tree_id(v.0).unwrap();
    let mut read = |ptr: &BlockPtr| {
        let bytes = p.store.read(ptr).unwrap();
        decode_node(&bytes, ptr, tree, None, None).unwrap()
    };
    // For each level-1 node: its leaves, and the blocks of the file data they hold.
    let mut reach = Vec::new();
    for node in blocks.iter().filter(|b| b.level == 1) {
        let Node::Interior { items, .. } = read(node) else {
            panic!("a level-1 node is interior");
        };
        let data: u64 = items
            .iter()
            .flat_map(|(_, leaf)| leaf_extents(&read(leaf)))
            .map(|e| u64::from(e.blocks))
            .sum();
        reach.push((*node, items.len() as u64, data));
    }
    let &(node, leaves, data) = reach
        .iter()
        .find(|r| r.2 > 0)
        .expect("a level-1 node with file data below it");
    (v, node, leaves + data)
}

/// Commits from `t`, 10 s apart, until no volume is dead (at most `most`): returns the next time.
fn walk_out(p: &mut Pool<SimDisk>, mut t: u64, most: u32) -> u64 {
    let mut c = 0;
    while !dead(p).is_empty() {
        c += 1;
        assert!(c <= most, "the walk does not end");
        p.commit(t).unwrap();
        t += 10 * S;
    }
    t
}

#[test]
fn a_damaged_dead_interior_node_leaks_what_is_below() {
    // Item 41: a level-1 node of a three-level dead tree that no copy of reads is skipped
    // (`DeadSkipped`), with everything below it: it and what only it reaches leak, for the
    // check to report once no kept root holds the volume.
    use crate::Event;
    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    let (v, node, below) = tall(&mut p);
    for at in copies(&p, &node) {
        p.disk_mut().corrupt(at * BLOCK as u64 + 100, &[0xFF; 8]);
    }
    p.remove_volume(v).unwrap();
    p.commit(20 * S).unwrap();
    p.take_events();
    let t = walk_out(&mut p, 30 * S, 10);
    let events = p.take_events();
    assert!(
        events.contains(&Event::DeadSkipped { addr: node.addr }),
        "{events:?}"
    );
    let mut p = after_damaged_removal(p);
    let t = idle(&mut p, t, 80, 10);
    let r = p.check().unwrap();
    assert!(
        r.damaged.is_empty() && r.doubly_used == 0 && r.leaked == 1 + below,
        "{r:?}, {below} blocks below the node"
    );
    p.commit(t).unwrap();
}

#[test]
fn a_dead_node_reading_io_is_tried_again() {
    // Item 40: a node of a dead tree that reads the disk's `Io` stops the walk before it, the
    // cursor not past it, and is tried again at each commit; once it reads, the walk goes on
    // and frees all of the volume. (Before, it was released unread and what was below it
    // leaked.)
    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    let (v, node, below) = tall(&mut p);
    let saved: Vec<(u64, Vec<u8>)> = copies(&p, &node)
        .into_iter()
        .map(|at| {
            let off = at * BLOCK as u64;
            let bytes = &p.store.disk().image()[off as usize..][..BLOCK];
            (off, bytes.to_vec())
        })
        .collect();
    assert_eq!(saved.len(), 2, "both copies of the node");
    for (off, _) in &saved {
        p.disk_mut().fail_reads(*off, BLOCK as u64);
    }
    p.remove_volume(v).unwrap();
    // The commit that removes it, then one that frees what comes before the node and stops
    // before it, then one that stops before it at once and records the unreadable node as a
    // known fault (K-I2), then one that stops before it at once.
    let mut t = 20 * S;
    for c in 1..=4 {
        let w0 = p.disk_mut().writes();
        p.commit(t).unwrap();
        t += 10 * S;
        if c == 3 {
            assert_eq!(p.fault_recorded(), crate::format::STAGE6);
        }
        if c == 4 {
            // That stop released nothing and moved nothing, so the commit wrote only its slot:
            // both copies, and both of a timed one when one was due (R32).
            let w = p.disk_mut().writes() - w0;
            assert!(w <= 4, "a stopped walk's commit wrote {w} blocks");
        }
    }
    assert_eq!(dead(&p), std::vec![v]);
    // The same bytes written back: the sectors read again.
    for (off, bytes) in &saved {
        p.disk_mut().write(*off, bytes).unwrap();
    }
    let t = walk_out(&mut p, t, 10);
    let t = idle(&mut p, t, 80, 10);
    let r = p.check().unwrap();
    assert!(r.is_clean(), "{r:?}, {below} blocks below the node");
    p.commit(t).unwrap();
}

#[test]
fn a_dead_node_that_never_reads_is_given_up() {
    // Item 40: a node of a dead tree that keeps reading `Io` is tried at 8 commits
    // (`DEAD_IO_TRIES`), then skipped as damage (`DeadSkipped`): the walk ends, and the node and
    // what only it reaches leak, for the check to report.
    use crate::Event;
    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    let (v, node, below) = tall(&mut p);
    for at in copies(&p, &node) {
        p.disk_mut().fail_reads(at * BLOCK as u64, BLOCK as u64);
    }
    p.remove_volume(v).unwrap();
    p.take_events();
    // The commit that removes it, 8 that try the node, and the one that gives it up.
    let mut t = 20 * S;
    for c in 1..=10 {
        assert_eq!(dead(&p), std::vec![v], "before commit {c}");
        p.commit(t).unwrap();
        t += 10 * S;
    }
    assert_eq!(dead(&p), Vec::<VolId>::new());
    let events = p.take_events();
    assert!(
        events.contains(&Event::DeadSkipped { addr: node.addr }),
        "{events:?}"
    );
    let t = idle(&mut p, t, 80, 10);
    let r = p.check().unwrap();
    assert!(
        r.damaged.is_empty() && r.doubly_used == 0 && r.leaked == 1 + below,
        "{r:?}, {below} blocks below the node"
    );
    p.commit(t).unwrap();
}

#[test]
fn giving_up_skips_only_the_node_given_up() {
    // Item 20: the commit that gives up a node reading `Io` gives up that node only. Another
    // node reading `Io` there (here the root, met first) still stops the walk, is not skipped,
    // and gets tries of its own; the node given up keeps its count, so once the root reads
    // again the next commit gives the node up at once.
    use crate::Event;
    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    let (v, node, below) = tall(&mut p);
    let root = p.vols.live[&v.0].disk_root.unwrap();
    let saved: Vec<(u64, Vec<u8>)> = copies(&p, &root)
        .into_iter()
        .map(|at| {
            let off = at * BLOCK as u64;
            let bytes = &p.store.disk().image()[off as usize..][..BLOCK];
            (off, bytes.to_vec())
        })
        .collect();
    assert_eq!(saved.len(), 2, "both copies of the root");
    for at in copies(&p, &node) {
        p.disk_mut().fail_reads(at * BLOCK as u64, BLOCK as u64);
    }
    p.remove_volume(v).unwrap();
    p.take_events();
    // The commit that removes it and 8 that try the node: the next one would give it up.
    let mut t = 20 * S;
    for _ in 1..=9 {
        p.commit(t).unwrap();
        t += 10 * S;
    }
    assert_eq!(dead(&p), std::vec![v]);
    // From here the root reads `Io` too: three commits stop before it, the first of them the
    // one that gives up the node.
    for (off, _) in &saved {
        p.disk_mut().fail_reads(*off, BLOCK as u64);
    }
    for c in 1..=3 {
        p.commit(t).unwrap();
        t += 10 * S;
        assert_eq!(dead(&p), std::vec![v], "after the root's try {c}");
    }
    let events = p.take_events();
    assert!(
        !events.contains(&Event::DeadSkipped { addr: root.addr })
            && !events.contains(&Event::DeadSkipped { addr: node.addr }),
        "{events:?}"
    );
    // The root reads again: the next commit meets the node and gives it up at once.
    for (off, bytes) in &saved {
        p.disk_mut().write(*off, bytes).unwrap();
    }
    let t = walk_out(&mut p, t, 10);
    let events = p.take_events();
    assert!(
        events.contains(&Event::DeadSkipped { addr: node.addr })
            && !events.contains(&Event::DeadSkipped { addr: root.addr }),
        "{events:?}"
    );
    // Only the node and what only it reaches leak; the root was released.
    let t = idle(&mut p, t, 80, 10);
    let r = p.check().unwrap();
    assert!(
        r.damaged.is_empty() && r.doubly_used == 0 && r.leaked == 1 + below,
        "{r:?}, {below} blocks below the node"
    );
    p.commit(t).unwrap();
}

/// Item 88 (R33): a hostile dead tree whose root names a node of a live volume's tree. That
/// node fails the dead tree's tree-id check, so it does not read as the dead tree's own: it is
/// skipped (`DeadSkipped`), never released, and the live volume keeps every entry. The check
/// reports what leaked (the dead leaf the entry stood for, and the old root).
#[test]
fn a_dead_tree_naming_a_live_node_frees_none_of_it() {
    use crate::btree::{Tree, decode_node};
    use crate::chunks::ChunkKind;
    use crate::format::{KIND_NODE, Node};
    use crate::volume::tree_id;
    use crate::{Event, allocator::Purpose};
    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    let u = p
        .create_volume("kept", [1; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    let v = p
        .create_volume("hostile", [2; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    fill(&mut p, u, 300, S);
    fill(&mut p, v, 300, S);
    p.commit(10 * S).unwrap();
    let interior = |p: &mut Pool<SimDisk>, vol: VolId| {
        let tree = tree_id(vol.0).unwrap();
        let root = p.vols.live[&vol.0].disk_root.unwrap();
        let bytes = p.store.read(&root).unwrap();
        let Ok(Node::Interior { level, items, .. }) = decode_node(&bytes, &root, tree, None, None)
        else {
            panic!("the root is one interior node over the leaves");
        };
        (tree, level, items)
    };
    let (_, _, u_items) = interior(&mut p, u);
    let u_leaf = u_items[0].1;
    assert_eq!(u_leaf.level, 0);
    let (tree, level, mut items) = interior(&mut p, v);
    assert!(items.len() > 2);
    items[1].1 = u_leaf;
    let birth = p.next_commit().unwrap();
    let hostile = Node::Interior {
        tree,
        birth,
        level,
        items,
    };
    let hostile = p
        .store
        .write_new(
            ChunkKind::Meta,
            &hostile.encode().unwrap(),
            birth,
            level,
            KIND_NODE,
            Purpose::Normal,
        )
        .unwrap();
    let vol = p.vols.live.get_mut(&v.0).unwrap();
    vol.tree = Tree::open(tree, hostile);
    vol.disk_root = Some(hostile);
    p.remove_volume(v).unwrap();
    p.commit(20 * S).unwrap();
    assert_eq!(dead(&p), std::vec![v]);
    p.take_events();
    let mut t = 30 * S;
    for _ in 0..3 {
        p.commit(t).unwrap();
        t += 10 * S;
    }
    assert_eq!(dead(&p), Vec::<VolId>::new());
    let events = p.take_events();
    assert!(
        events.contains(&Event::DeadSkipped { addr: u_leaf.addr }),
        "{events:?}"
    );
    // A retained root still has conflicting ownership. A fresh writer
    // must refuse it. Continue the existing session to test retirement.
    assert!(matches!(
        Pool::open(p.disk_mut(), Mode::ReadWrite),
        Err(crate::OpenError::Damaged(_))
    ));
    let t = idle(&mut p, t, 80, 10);
    let mut p = after_damaged_removal(p);
    let r = p.check().unwrap();
    assert!(
        r.damaged.is_empty() && r.doubly_used == 0 && r.leaked == 2,
        "{r:?}"
    );
    let mut listed = BTreeSet::new();
    let mut start = Some(0);
    while let Some(at) = start {
        let page = p.read_dir(u, ROOT_OBJ, at, 64).unwrap();
        listed.extend(page.entries.into_iter().map(|e| e.name));
        start = page.next;
    }
    let want: BTreeSet<Vec<u8>> = (0..300).map(name).collect();
    assert_eq!(listed, want);
    p.commit(t).unwrap();
}

/// Runs the node-wipe scenario on a volume of `kind`; returns how many released blocks it
/// checked.
fn node_wipe(kind: VolumeKind) -> usize {
    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    let v = p.create_volume("vol", [1; 16], kind, ROOT, S).unwrap();
    // 300 entries with 200-byte names: about a dozen to a leaf, some 25 leaves.
    let long = |i: u64| format!("{i:05}-{}", "s".repeat(194)).into_bytes();
    for i in 0..300 {
        p.create(v, ROOT_OBJ, &long(i), ObjKind::File, ROOT, S)
            .unwrap();
        // Every call reserves metadata for the next commit (Task 8): commit now and then.
        if i % 100 == 99 {
            p.commit(S).unwrap();
        }
    }
    p.commit(10 * S).unwrap();
    let old = p.vol_blocks(v).unwrap();
    // Rewrite every leaf: unlink the even entries, rename the odd ones.
    for i in 0..300 {
        if i % 2 == 0 {
            p.unlink(v, ROOT_OBJ, &long(i), 11 * S).unwrap();
        } else {
            let to = format!("r{i}").into_bytes();
            p.rename(v, ROOT_OBJ, &long(i), ROOT_OBJ, &to, 11 * S)
                .unwrap();
        }
        if i % 100 == 99 {
            p.commit(11 * S).unwrap();
        }
    }
    p.commit(20 * S).unwrap();
    let new: BTreeSet<u64> = p.vol_blocks(v).unwrap().iter().map(|b| b.addr).collect();
    // Each with where its copies are now: its chunk may be given back once it is empty.
    let mut released: Vec<(BlockPtr, Vec<u64>)> = old
        .into_iter()
        .filter(|b| !new.contains(&b.addr))
        .map(|b| (b, copies(&p, &b)))
        .collect();
    assert!(released.len() >= 20, "{} released", released.len());
    let total = released.len();

    let mut t = 30 * S;
    for c in 0..120 {
        if c == 30 {
            // The wipe flags come back from disk.
            p = reopen(p);
            check_freed(&mut p, &mut released, kind);
        }
        p.commit(t).unwrap();
        t += 10 * S;
        check_freed(&mut p, &mut released, kind);
        if released.is_empty() {
            return total;
        }
    }
    panic!("{} released blocks never became free", released.len());
}

/// For every block of `released` that is free now (just made free: nothing has been written
/// since), checks each copy on the durable image: zeros for a service volume, the old bytes
/// otherwise; drops the checked ones from `released`.
fn check_freed(p: &mut Pool<SimDisk>, released: &mut Vec<(BlockPtr, Vec<u64>)>, kind: VolumeKind) {
    let pending: BTreeSet<u64> = p.store.space().pending().keys().map(|&(_, a)| a).collect();
    let mut left = Vec::new();
    for (b, at_copies) in released.drain(..) {
        if pending.contains(&b.addr) || is_allocated(p, b.addr) {
            left.push((b, at_copies));
            continue;
        }
        for &at in &at_copies {
            let off = (at * BLOCK as u64) as usize;
            let bytes = &p.store.disk().image()[off..off + BLOCK];
            if kind == VolumeKind::Service {
                assert!(
                    bytes.iter().all(|&x| x == 0),
                    "block {} (pool block {at}) was freed unwiped",
                    b.addr
                );
            } else {
                assert_eq!(
                    blake3::hash(bytes).as_bytes(),
                    &b.checksum,
                    "block {} (pool block {at}) was written",
                    b.addr
                );
            }
        }
    }
    *released = left;
}

fn is_allocated<D: Disk>(p: &Pool<D>, addr: u64) -> bool {
    let cb = p.store.chunks().chunk_blocks();
    match p.store.space().bitmap(addr / cb) {
        Some(bits) => {
            let b = addr % cb;
            bits[(b / 8) as usize] & (1 << (b % 8)) != 0
        }
        None => false,
    }
}

#[test]
fn service_node_blocks_are_zeroed_on_release() {
    let wiped = node_wipe(VolumeKind::Service);
    let kept = node_wipe(VolumeKind::File);
    assert!(wiped >= 20 && kept >= 20, "{wiped} {kept}");
}

#[test]
fn objects_of_a_removed_volume_are_gone() {
    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    let v = p
        .create_volume("v", [1; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    let f = p.create(v, ROOT_OBJ, b"f", ObjKind::File, ROOT, S).unwrap();
    p.remove_volume(v).unwrap();
    assert_eq!(p.lookup(v, ROOT_OBJ, b"f"), Err(Error::NotFound));
    assert_eq!(p.stat(v, f), Err(Error::NotFound));
    assert_eq!(
        p.create(v, ROOT_OBJ, b"g", ObjKind::File, ROOT, S),
        Err(Error::NotFound)
    );
    assert_eq!(p.read_dir(v, ROOT_OBJ, 0, 10), Err(Error::NotFound));
    let _: ObjId = f;
    p.commit(2 * S).unwrap();
    assert_eq!(dead(&p), Vec::<VolId>::new());
}

#[test]
fn a_bad_volume_id_counter_is_named_by_the_check() {
    use crate::format::{Key, TY_VOLUME};
    // The counter (`TY_VOLUME` obj 0) is 8 bytes. A 7-byte one in an older root is named by the
    // check, which decodes it as `Volumes::load` does (items 44, 87); the newest root is right
    // again, but revision 6 requires proof for every retained root before a writable open.
    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    p.create_volume("v", [1; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    let mut t = 10 * S;
    p.commit(t).unwrap();
    let key = Key {
        obj: 0,
        ty: TY_VOLUME,
        off: 0,
    };
    let good = p.test_get(&key).unwrap().unwrap();
    assert_eq!(good.len(), 8);
    p.test_put(key, &good[..7]).unwrap();
    t += 10 * S;
    p.commit(t).unwrap();
    p.test_put(key, &good).unwrap();
    t += 10 * S;
    p.commit(t).unwrap();
    let r = p.check().unwrap();
    assert_eq!(
        r.damaged,
        vec![DamagedItem {
            volume: String::new(),
            path: None,
            obj: None,
            what: DamageKind::Decode,
        }]
    );
    let mut view = if crate::format::STAGE6 {
        let mut disk = p.into_disk();
        super::pool::assert_ownership_refused(&mut disk);
        Pool::open(disk, Mode::ReadOnly).unwrap()
    } else {
        reopen(p)
    };
    assert_eq!(view.test_get(&key).unwrap().unwrap(), good);
    assert_eq!(view.check().unwrap().damaged, r.damaged);
}

#[test]
fn volume_policy_layout_and_reopen() {
    use crate::format::{Key, STAGE6, TY_VOLUME};
    use crate::volume::decode_volume_item;

    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    let key = |obj| Key {
        obj,
        ty: TY_VOLUME,
        off: 0,
    };
    for (name, kind, expected) in [
        ("sys", VolumeKind::Sealed, 1),
        ("home/user", VolumeKind::File, 1),
        ("service/accountd", VolumeKind::Service, 2),
        ("service/other", VolumeKind::Service, 2),
    ] {
        let v = p
            .create_volume(name, [name.len() as u8; 16], kind, ROOT, S)
            .unwrap();
        p.commit(2 * S).unwrap();
        p = reopen(p);
        let item = p.test_read(&key(v.0)).unwrap().unwrap();
        let base = 306 + name.len();
        let suffix = [expected, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0];
        let room = &p.vol(v).unwrap().room;
        assert_eq!(room.policy_generation, 1);
        assert_eq!(room.copies, if STAGE6 { expected } else { 1 });
        if STAGE6 {
            assert_eq!(item[base..], suffix);
            assert!(decode_volume_item(&key(v.0), &item[..base]).is_err());
        } else {
            assert_eq!(item.len(), base);
            let mut extended = item;
            extended.extend_from_slice(&suffix);
            assert!(decode_volume_item(&key(v.0), &extended).is_err());
        }
    }
    assert_eq!(p.test_read(&key(0)).unwrap().unwrap(), 5u64.to_le_bytes());
}

#[test]
#[cfg(feature = "stage6-fixtures")]
fn volume_policy_rejects_malformed_and_preserves_nondefault() {
    use crate::format::{Key, TY_VOLUME};
    use crate::volume::decode_volume_item;

    let (mut p, v) = two_files();
    let key = Key {
        obj: v.0,
        ty: TY_VOLUME,
        off: 0,
    };
    let mut item = p.test_read(&key).unwrap().unwrap();
    let base = 306 + "home/test".len();
    for (at, byte) in [(0, 0), (0, 3), (1, 1), (7, 1), (8, 0)] {
        let mut bad = item.clone();
        bad[base + at] = byte;
        assert!(matches!(
            decode_volume_item(&key, &bad),
            Err(DamageKind::Decode)
        ));
    }
    let generation = 0x0102_0304_0506_0708_u64;
    item[base] = 2;
    item[base + 8..].copy_from_slice(&generation.to_le_bytes());
    let vol = p.vol_mut(v).unwrap();
    vol.room.copies = 2;
    vol.room.policy_generation = generation;
    vol.dirty = true;
    p.commit(5 * S).unwrap();
    let mut p = reopen(p);
    let room = &p.vol(v).unwrap().room;
    assert_eq!((room.copies, room.policy_generation), (2, generation));
    p.create(v, ROOT_OBJ, b"c", ObjKind::File, ROOT, 6 * S)
        .unwrap();
    p.commit(7 * S).unwrap();
    let mut p = reopen(p);
    assert_eq!(p.test_read(&key).unwrap().unwrap()[base..], item[base..]);
}

#[test]
fn named_tree_agrees_with_load() {
    use crate::format::{Key, TY_DEAD_VOLUME, TY_VOLUME};
    use crate::volume::{Volumes, named_tree};
    // A real live value and dead value to cut up.
    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    let v = p
        .create_volume("v", [1; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    p.commit(2 * S).unwrap();
    let get =
        |p: &mut Pool<SimDisk>, ty, obj| p.test_read(&Key { obj, ty, off: 0 }).unwrap().unwrap();
    let live = get(&mut p, TY_VOLUME, v.0);
    let counter = get(&mut p, TY_VOLUME, 0);
    p.remove_volume(v).unwrap();
    p.commit(3 * S).unwrap();
    let dead_v = get(&mut p, TY_DEAD_VOLUME, v.0);
    let key = |ty, obj, off| Key { obj, ty, off };
    let mut seven = counter.clone();
    seven.truncate(7);
    let mut nine = counter.clone();
    nine.push(0);
    let mut cases: Vec<(Key, Vec<u8>)> = vec![
        (key(TY_VOLUME, 0, 0), counter.clone()),
        (key(TY_VOLUME, 0, 0), seven),
        (key(TY_VOLUME, 0, 0), nine),
        (key(TY_VOLUME, 0, 1), counter),
        (key(TY_VOLUME, v.0, 0), live.clone()),
        (key(TY_VOLUME, v.0, 0), live[..live.len() - 1].to_vec()),
        (key(TY_VOLUME, v.0, 1), live.clone()),
        (key(TY_VOLUME, u64::MAX, 0), live.clone()),
        (key(TY_DEAD_VOLUME, v.0, 0), dead_v.clone()),
        (
            key(TY_DEAD_VOLUME, v.0, 0),
            dead_v[..dead_v.len() - 1].to_vec(),
        ),
        (key(TY_DEAD_VOLUME, 0, 0), dead_v.clone()),
        (key(TY_DEAD_VOLUME, u64::MAX, 0), dead_v),
    ];
    cases.push((key(TY_VOLUME, 5, 0), Vec::new()));
    for (k, val) in cases {
        let named = named_tree(&k, &val).is_err();
        let loaded = Volumes::load(&[(k, val.clone(), 0)]).is_err();
        assert_eq!(named, loaded, "{k:?} ({} bytes)", val.len());
    }
}

/// A pool with volume `v` holding objects 2 and 3, committed.
fn two_files() -> (Pool<SimDisk>, VolId) {
    let mut p = Pool::format(SimDisk::new(POOL), &opts(0)).unwrap();
    let v = p
        .create_volume("home/test", [7; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    for (i, n) in [b"a", b"b"].into_iter().enumerate() {
        let now = (2 + i as u64) * S;
        p.create(v, ROOT_OBJ, n, ObjKind::File, ROOT, now).unwrap();
    }
    p.commit(4 * S).unwrap();
    (p, v)
}

#[test]
fn a_refused_create_moves_next_obj() {
    // An item sits at `next_obj` (as in the occupied-id test of stage 2): the create is refused,
    // the counter moves past the highest object, the next create works and the check is clean
    // (item 30).
    let (mut p, v) = two_files();
    p.vol_mut(v).unwrap().next_obj = 2;
    let _ = p.take_events();
    assert_eq!(
        p.create(v, ROOT_OBJ, b"c", ObjKind::File, ROOT, 5 * S),
        Err(Error::Damaged(crate::Damage {
            addr: 0,
            what: DamageKind::Tree,
            vol: Some(v),
            obj: Some(ObjId(2)),
        }))
    );
    assert_eq!(
        p.take_events(),
        vec![Event::NextObjMoved {
            vol: v.0,
            from: 2,
            to: 4
        }]
    );
    assert_eq!(
        p.create(v, ROOT_OBJ, b"c", ObjKind::File, ROOT, 6 * S),
        Ok(ObjId(4))
    );
    p.commit(7 * S).unwrap();
    assert!(p.check().unwrap().is_clean());
    let mut p = reopen(p);
    assert_eq!(
        p.create(v, ROOT_OBJ, b"d", ObjKind::File, ROOT, 8 * S),
        Ok(ObjId(5))
    );
}

#[test]
fn check_reports_next_obj_behind() {
    let (mut p, v) = two_files();
    assert_eq!(p.check().unwrap().next_obj_behind, 0);
    let vol = p.vol_mut(v).unwrap();
    vol.next_obj = 3;
    vol.dirty = true;
    p.commit(5 * S).unwrap();
    let r = p.check().unwrap();
    assert_eq!(r.next_obj_behind, 1);
    assert!(!r.is_clean());
}
