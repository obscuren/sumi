//! Owner-only evidence, service refusal, candidates under current rights, and pages bound to
//! one binding. Clock, restart and rewind are in `durable.rs`.
use super::super::{ObjId, VolId};
use super::*;
use crate::tests::{DENIED, NOW, World, guest, put, root, test, world};
use sumi_kurafs::{
    Owner, ROOT_OBJ, SnapshotId, SnapshotKind, SnapshotRequest, VolumeKind, sim::SimDisk,
};

mod durable;
mod read_only;

pub(super) fn save(fs: &mut Fs<SimDisk>, vol: VolId, number: u8) -> SnapshotId {
    fs.pool_mut()
        .create_snapshot_set(
            SnapshotRequest {
                principal: 1000,
                set: [number; 16],
                members: &[vol],
                label: b"",
                kind: SnapshotKind::Manual,
                utc_ns: None,
                bucket: 0,
            },
            NOW,
            || Ok([number + 100; 16]),
        )
        .unwrap()
        .members[0]
}

pub(super) fn parts(node: Node) -> (VolId, ObjId) {
    let Node::In { vol, obj } = node else {
        unreachable!()
    };
    (vol, obj)
}

pub(super) fn first<D: Disk>(fs: &mut Fs<D>, node: Node, who: &Who) -> Result<Page, Status> {
    fs.integrity(node, who, Some("note"), &Request::default())
}

fn query(fs: &mut Fs<SimDisk>, node: Node) -> Page {
    first(fs, node, &test()).unwrap()
}

pub(super) fn round_trip(page: &Page) {
    let mut buffer = [0; sumi_proto::kura::MAX];
    let used = page.encode(&mut buffer).unwrap();
    assert_eq!(Page::decode(&buffer[..used]).unwrap(), *page);
}

#[test]
fn evidence_and_candidates_are_the_owners_alone() {
    let World { mut fs, tmp, .. } = world();
    let node = put(&mut fs, tmp, "note", &test(), b"data").unwrap();
    let (vol, obj) = parts(node);
    // Group 10 may read it; anyone else may not.
    fs.pool_mut().set_owner(vol, obj, 1000, 10, NOW).unwrap();
    fs.pool_mut().set_mode(vol, obj, 0o640, NOW).unwrap();
    fs.pool_mut().commit(NOW).unwrap();
    let point = save(&mut fs, vol, 21);
    let own = query(&mut fs, node);
    assert_eq!(own.state, State::NeverVerified);
    assert_eq!(
        own.details,
        [Detail::Candidate {
            snapshot: point.guid
        }]
    );
    round_trip(&own);
    let reader = Who::new(1002, 1002, &[1002, 10]);
    let admin = Who::new(0, 0, &[0, 10]);
    for other in [&reader, &admin] {
        assert!(fs.open(tmp, "note", 0, 0, other, NOW).unwrap().read);
    }
    for other in [guest(), reader, admin, root()] {
        assert_eq!(first(&mut fs, node, &other), Err(DENIED));
        assert_eq!(
            fs.integrity(node, &other, None, &Request::default()),
            Err(DENIED)
        );
    }
    // The owner needs read now, too.
    fs.pool_mut().set_mode(vol, obj, 0o040, NOW).unwrap();
    assert_eq!(first(&mut fs, node, &test()), Err(DENIED));
}

#[test]
fn historical_handles_directories_and_service_storage_are_refused() {
    let mut fs = world().fs;
    let node = put(&mut fs, Node::Homes, "test/note", &test(), b"data").unwrap();
    let (vol, obj) = parts(node);
    fs.pool_mut().commit(NOW).unwrap();
    let point = save(&mut fs, vol, 21);
    for other in [
        Node::Homes,
        Node::In { vol, obj: ROOT_OBJ },
        Node::History { vol, dir: ROOT_OBJ },
        Node::Saved { point, obj },
    ] {
        assert_eq!(first(&mut fs, other, &test()), Err(DENIED));
    }
    let owner = Owner {
        uid: 1000,
        gid: 1000,
        mode: 0o700,
    };
    let vol = fs
        .pool_mut()
        .create_volume("service/private", [79; 16], VolumeKind::Service, owner, NOW)
        .unwrap();
    let obj = fs
        .pool_mut()
        .create(vol, ROOT_OBJ, b"note", ObjKind::File, owner, NOW)
        .unwrap();
    fs.pool_mut().commit(NOW).unwrap();
    // The owner, holding every right, still learns nothing.
    assert_eq!(first(&mut fs, Node::In { vol, obj }, &test()), Err(DENIED));
    let open = fs.pool_mut().file_evidence(vol, obj, None, |_, _| true);
    assert_eq!(open, Ok(None));
}

#[test]
fn candidates_need_same_object_owner_and_both_directory_paths() {
    let mut fs = world().fs;
    let dir = fs
        .mkdir(Node::Homes, "test/d", 0o700, &test(), NOW)
        .unwrap();
    let (_, parent) = parts(dir);
    let node = put(&mut fs, dir, "note", &test(), b"data").unwrap();
    let (vol, obj) = parts(node);
    put(&mut fs, dir, "other", &test(), b"data").unwrap();
    fs.pool_mut().commit(NOW).unwrap();
    let visible = save(&mut fs, vol, 21);
    // Saved under another owner: never a candidate for this one.
    fs.pool_mut()
        .set_owner(vol, obj, guest().uid, guest().gid(), NOW)
        .unwrap();
    fs.pool_mut().set_mode(vol, obj, 0o644, NOW).unwrap();
    fs.pool_mut().commit(NOW).unwrap();
    save(&mut fs, vol, 22);
    // Saved without the owner's read right.
    fs.pool_mut()
        .set_owner(vol, obj, test().uid, test().gid(), NOW)
        .unwrap();
    fs.pool_mut().set_mode(vol, obj, 0o044, NOW).unwrap();
    fs.pool_mut().commit(NOW).unwrap();
    save(&mut fs, vol, 23);
    // Saved behind a directory the owner could not search.
    fs.pool_mut().set_mode(vol, obj, 0o600, NOW).unwrap();
    fs.pool_mut().set_mode(vol, parent, 0o400, NOW).unwrap();
    fs.pool_mut().commit(NOW).unwrap();
    save(&mut fs, vol, 24);
    let list = |fs: &mut Fs<SimDisk>, hint| {
        fs.integrity(node, &test(), hint, &Request::default())
            .unwrap()
            .details
    };
    // The live path is checked under current rights as well.
    assert!(list(&mut fs, Some("d/note")).is_empty());
    fs.pool_mut().set_mode(vol, parent, 0o700, NOW).unwrap();
    assert_eq!(
        list(&mut fs, Some("d/note")),
        [Detail::Candidate {
            snapshot: visible.guid
        }]
    );
    for invalid in [
        None,
        Some("d/other"),
        Some("d/missing"),
        Some("../d/note"),
        Some(".versions/d/note"),
        Some("d/./note"),
    ] {
        assert!(list(&mut fs, invalid).is_empty());
    }
    fs.rename(dir, "note", "old", &test(), NOW).unwrap();
    fs.rename(dir, "other", "note", &test(), NOW).unwrap();
    assert!(list(&mut fs, Some("d/note")).is_empty());
    assert!(list(&mut fs, Some("d/old")).is_empty());
    // The replacement is owned and readable too. It must not inherit the old object's
    // history simply because the path matches.
    let replacement = fs.lookup(dir, "note", &test()).unwrap();
    let page = fs.integrity(replacement, &test(), Some("d/note"), &Request::default());
    assert!(page.unwrap().details.is_empty());
}

#[test]
fn pages_are_bounded_and_a_changed_binding_restarts() {
    let mut fs = world().fs;
    let node = put(&mut fs, Node::Homes, "test/note", &test(), b"data").unwrap();
    let (vol, obj) = parts(node);
    let other = put(&mut fs, Node::Homes, "test/other", &test(), b"data").unwrap();
    fs.pool_mut().commit(NOW).unwrap();
    for n in 21..=54 {
        save(&mut fs, vol, n);
    }
    // Count the path checks even when the caller cannot browse a single saved file. Do not
    // walk older points to fill that gap.
    let checks = core::cell::Cell::new(0);
    let hidden = fs
        .pool_mut()
        .file_evidence(vol, obj, Some("note"), |_, access| {
            if access == Access::ListAndSearch {
                checks.set(checks.get() + 1);
                return checks.get() == 1;
            }
            true
        })
        .unwrap()
        .unwrap();
    assert!(hidden.candidates.is_empty());
    assert_eq!(checks.get(), 1 + engine::RECENT);
    let next = |page: &Page| page.next(&Request::default()).unwrap().unwrap();
    let page = query(&mut fs, node);
    round_trip(&page);
    let request = next(&page);
    let second = fs.integrity(node, &test(), Some("note"), &request).unwrap();
    round_trip(&second);
    assert_eq!(second.next(&request), Ok(None));
    let rows = page.details.iter().chain(&second.details);
    let recent = (23..=54).rev().map(|n| Detail::Candidate {
        snapshot: [n + 100; 16],
    });
    assert!(rows.copied().eq(recent));
    assert_eq!(page.details.len(), PAGE_ROWS);
    for cursor in [0, 1, 15, 32, u16::MAX] {
        let q = Request { cursor, ..request };
        assert_eq!(
            fs.integrity(node, &test(), Some("note"), &q),
            Err(BAD_MESSAGE)
        );
    }
    // Another file, or the same one without the opener's path, is another binding.
    assert_eq!(
        fs.integrity(other, &test(), Some("other"), &request),
        Err(RESTART)
    );
    assert_eq!(fs.integrity(node, &test(), None, &request), Err(RESTART));
    let resume = |fs: &mut Fs<SimDisk>, q: Request| fs.integrity(node, &test(), Some("note"), &q);
    // A new candidate, new coverage, a new policy and a write between pages each restart.
    save(&mut fs, vol, 55);
    assert_eq!(resume(&mut fs, request), Err(RESTART));
    let request = next(&query(&mut fs, node));
    fs.read_at_time(node, 0, 2, NOW).unwrap();
    assert_eq!(resume(&mut fs, request), Err(RESTART));
    let changed = query(&mut fs, node);
    assert_eq!(changed.state, State::PartiallyVerified);
    let policy = fs.pool().copy_policy(vol).unwrap();
    fs.pool_mut()
        .set_copy_policy(vol, policy, 2, false, NOW)
        .unwrap();
    assert_eq!(resume(&mut fs, next(&changed)), Err(RESTART));
    let changed = query(&mut fs, node);
    assert_eq!(changed.expected_copies, 2);
    fs.write(node, 0, b"new!", NOW).unwrap();
    assert_eq!(resume(&mut fs, next(&changed)), Err(RESTART));
    let fresh = query(&mut fs, node);
    assert_ne!(fresh.binding, changed.binding);
    assert_eq!(resume(&mut fs, next(&fresh)).unwrap().cursor, 16);
    // Authority is rechecked on every page and comes before staleness.
    let request = next(&fresh);
    fs.pool_mut().set_mode(vol, obj, 0o000, NOW).unwrap();
    assert_eq!(resume(&mut fs, request), Err(DENIED));
    fs.pool_mut().set_mode(vol, obj, 0o644, NOW).unwrap();
    fs.pool_mut()
        .set_owner(vol, obj, guest().uid, guest().gid(), NOW)
        .unwrap();
    assert_eq!(resume(&mut fs, request), Err(DENIED));
    // The new owner cannot continue the old owner's pages either.
    let theirs = fs.integrity(node, &guest(), Some("note"), &request);
    assert_eq!(theirs, Err(RESTART));
}
