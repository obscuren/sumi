//! The rewind preview on disposable pools: which retained roots are
//! eligible and why the rest are not (provisioning, the default system, a
//! purge, retention, a damaged root and a damaged twin), the preview
//! agreeing with the writable open on every root, exact change counts and
//! an explicit unknown, the trial and maintenance effects matching what a
//! rewind writes, stale confirmations refused, identity across recurring
//! commit numbers, and nothing written by any of it.
use super::*;
use crate::pool::compat::{put_manifest, this_manifest};
use crate::ring::{recent_pos, slot_block};
use crate::sim::{Attempt, SimDisk};
use crate::{
    BLOCK, FormatOptions, MIN_POOL_BYTES, NAMED_SYSTEM, ObjId, ObjKind, Owner, ROOT_OBJ,
    SystemRole, staged_system_name,
};
use alloc::format;
use alloc::vec;

const PAGE: u64 = BLOCK as u64;
const POOL: Guid = [0x11; 16];
const OTHER: Guid = [0x12; 16];
const SYS: Guid = [0xA1; 16];
const TRY: Guid = [0xB2; 16];
const NEXT: Guid = [0xC3; 16];
const ALICE: Guid = [0xA7; 16];
const BOB: Guid = [0xB0; 16];
const ACCOUNTS: Guid = [0xAC; 16];
const ROOT: Owner = Owner {
    uid: 0,
    gid: 0,
    mode: 0o755,
};
const S: u64 = 1_000_000_000;
type P = Pool<SimDisk>;

fn fresh_as(pool: Guid) -> P {
    let opts = FormatOptions {
        pool_uuid: pool,
        device_uuid: [0x22; 16],
        install_uuid: [0x49; 16],
        now_ns: 1,
    };
    Pool::format(SimDisk::new(MIN_POOL_BYTES), &opts).unwrap()
}

fn vol<D: Disk>(p: &mut Pool<D>, name: &str) -> VolId {
    p.volume(name).unwrap().unwrap()
}

fn file<D: Disk>(p: &mut Pool<D>, v: VolId, name: &str, body: &[u8]) -> ObjId {
    let o = p
        .create(v, ROOT_OBJ, name.as_bytes(), ObjKind::File, ROOT, S)
        .unwrap();
    p.write(v, o, 0, body, S).unwrap();
    o
}

/// Commit 1: `sys` (the default) and a staged system TRY, `home/alice`
/// with one file, `home/bob` and `service/accountd`. Commit 2: provisioned.
fn installed_as(pool: Guid) -> P {
    let mut p = fresh_as(pool);
    p.create_volume(NAMED_SYSTEM, SYS, VolumeKind::Sealed, ROOT, S)
        .unwrap();
    let tried = p
        .create_volume(&staged_system_name(&TRY), TRY, VolumeKind::Sealed, ROOT, S)
        .unwrap();
    // 6L-3b: a system made for this one, so it can be tried.
    put_manifest(&mut p, tried, this_manifest().encode().as_bytes());
    let alice = p
        .create_volume("home/alice", ALICE, VolumeKind::File, ROOT, S)
        .unwrap();
    file(&mut p, alice, "notes", b"first");
    p.create_volume("home/bob", BOB, VolumeKind::File, ROOT, S)
        .unwrap();
    let storage = p
        .create_volume(
            "service/accountd",
            ACCOUNTS,
            VolumeKind::Service,
            Owner {
                mode: 0o700,
                ..ROOT
            },
            S,
        )
        .unwrap();
    crate::pool::compat::put_account_files(&mut p, storage);
    assert_eq!(p.commit(S), Ok(1));
    p.set_default_system(SYS).unwrap();
    let alice = vol(&mut p, "home/alice");
    file(&mut p, alice, "setup", b"done");
    assert_eq!(p.commit(2 * S), Ok(2));
    assert_eq!(p.mark_provisioned(), Ok(2));
    p
}

/// `installed_as(pool)` and commits 3..=last, each writing
/// `home/alice/cN`, so no two roots name the same trees.
fn grown_as(pool: Guid, last: u64) -> P {
    let mut p = installed_as(pool);
    for c in 3..=last {
        let alice = vol(&mut p, "home/alice");
        file(&mut p, alice, &format!("c{c}"), b"more");
        assert_eq!(p.commit(c * S), Ok(c));
    }
    p
}

fn grown(last: u64) -> P {
    grown_as(POOL, last)
}

fn writes(d: &mut SimDisk) -> usize {
    d.take_attempts()
        .iter()
        .filter(|a| !matches!(a, Attempt::Read(..)))
        .count()
}

/// `rewind_targets` on `d`, which must write nothing.
fn targets(d: &mut SimDisk) -> RewindTargets {
    d.start_attempts();
    let t = rewind_targets(&mut *d).unwrap();
    assert_eq!(writes(d), 0);
    t
}

fn target_of(t: &RewindTargets, commit: u64) -> &RewindTarget {
    t.targets.iter().find(|t| t.root.commit == commit).unwrap()
}

fn root_of(t: &RewindTargets, commit: u64) -> RootId {
    target_of(t, commit).root
}

/// `preview_rewind` of `commit` as listed on `d`, which must write nothing.
fn preview(d: &mut SimDisk, commit: u64) -> Result<RewindPreview, RewindError> {
    let t = targets(d);
    let root = if commit == t.head.commit {
        t.head
    } else {
        root_of(&t, commit)
    };
    preview_of(d, &root)
}

/// `preview_rewind` of `root` on `d`, which must write nothing.
fn preview_of(d: &mut SimDisk, root: &RootId) -> Result<RewindPreview, RewindError> {
    d.start_attempts();
    let p = preview_rewind(&mut *d, root);
    assert_eq!(writes(d), 0);
    p
}

fn confirm(
    d: &mut SimDisk,
    token: &RewindToken,
    typed: &str,
) -> Result<RewindPreview, RewindError> {
    d.start_attempts();
    let r = confirm_rewind(&mut *d, token, typed);
    assert_eq!(writes(d), 0);
    r
}

fn copy(d: &SimDisk) -> SimDisk {
    SimDisk::from_image(d.image().to_vec())
}

/// Substitute another valid image for exactly one read-only open or
/// ring survey. Each starts by reading the primary label at offset 0.
/// Restoring the original before the next open catches implementations
/// that trust a final check alone after reading the wrong target.
struct Swapped<'a> {
    original: &'a mut SimDisk,
    other: &'a mut SimDisk,
    replace: usize,
    pass: usize,
}

impl Disk for Swapped<'_> {
    fn size(&self) -> u64 {
        self.original.size()
    }

    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), crate::DiskError> {
        if off == 0 {
            self.pass += 1;
        }
        if self.pass == self.replace {
            self.other.read(off, buf)
        } else {
            self.original.read(off, buf)
        }
    }

    fn write(&mut self, _: u64, _: &[u8]) -> Result<(), crate::DiskError> {
        panic!("rewind inspection attempted a write")
    }

    fn flush(&mut self) -> Result<(), crate::DiskError> {
        panic!("rewind inspection attempted a flush")
    }
}

fn changed_roots() -> SimDisk {
    let mut p = grown(2);
    for c in 3..=4 {
        let home = vol(&mut p, "home/alice");
        file(&mut p, home, &format!("other{c}"), b"another value");
        assert_eq!(p.commit(c * S), Ok(c));
    }
    p.into_disk()
}

#[test]
fn a_list_never_mixes_the_survey_and_another_slots_eligibility() {
    let mut original = grown(4).into_disk();
    let mut other = changed_roots();
    let expected = targets(&mut original);
    let changed = targets(&mut other);
    assert_eq!(expected.head.commit, changed.head.commit);
    assert_ne!(expected.head, changed.head);
    assert_ne!(root_of(&expected, 3), root_of(&changed, 3));
    // Held head, independent ring survey and first reopened target.
    for replace in 1..=3 {
        let mut disk = Swapped {
            original: &mut original,
            other: &mut other,
            replace,
            pass: 0,
        };
        assert!(
            rewind_targets(&mut disk).is_err(),
            "accepted pass {replace}"
        );
        assert!(disk.pass >= replace);
    }
}

#[test]
fn a_preview_rechecks_each_open_even_when_commit_numbers_match() {
    let mut original = grown(4).into_disk();
    let target = root_of(&targets(&mut original), 3);
    let mut other = changed_roots();
    // Check the reopened target and count's head as well as both parts
    // of the survey. Neither a partial preview nor Unknown is safe.
    for replace in [3, 4, 1, 2] {
        let mut disk = Swapped {
            original: &mut original,
            other: &mut other,
            replace,
            pass: 0,
        };
        assert!(
            preview_rewind(&mut disk, &target).is_err(),
            "accepted pass {replace}"
        );
        assert!(disk.pass >= replace);
    }
}

#[test]
fn an_unchanged_target_cannot_hide_a_different_head_during_eligibility() {
    let mut original = grown(4).into_disk();
    let target = root_of(&targets(&mut original), 3);
    // Both alternatives still have exactly the slot that was requested.
    // In one it has become newest. In the other, head number and time
    // still match, but the selected system history could be different.
    let prefix = grown(3).into_disk();
    let mut changed = grown(3);
    let home = vol(&mut changed, "home/alice");
    file(&mut changed, home, "different", b"four");
    assert_eq!(changed.commit(4 * S), Ok(4));
    for mut other in [prefix, changed.into_disk()] {
        let list = targets(&mut other);
        assert!(list.head == target || root_of(&list, 3) == target);
        let mut disk = Swapped {
            original: &mut original,
            other: &mut other,
            replace: 3,
            pass: 0,
        };
        assert!(preview_rewind(&mut disk, &target).is_err());
        assert!(disk.pass >= 3);
    }
}

#[test]
fn a_changed_installation_record_alone_invalidates_each_reopen() {
    let mut original = grown(4).into_disk();
    let target = root_of(&targets(&mut original), 3);
    let mut updated = grown(4);
    updated.arm_trial(TRY).unwrap();
    let mut other = updated.into_disk();
    assert_eq!(targets(&mut original), targets(&mut other));
    for replace in 1..=4 {
        let mut disk = Swapped {
            original: &mut original,
            other: &mut other,
            replace,
            pass: 0,
        };
        assert!(
            preview_rewind(&mut disk, &target).is_err(),
            "accepted pass {replace}"
        );
        assert!(disk.pass >= replace);
    }
}

#[test]
fn a_missing_target_during_the_survey_is_not_a_damaged_tree() {
    let mut original = grown(4).into_disk();
    let mut other = grown(2).into_disk();
    // The survey listed commit 3. Its disappearance invalidates the
    // list even if the original image comes back on the next read.
    let mut disk = Swapped {
        original: &mut original,
        other: &mut other,
        replace: 3,
        pass: 0,
    };
    assert!(rewind_targets(&mut disk).is_err());
    assert!(disk.pass >= 3);
}

/// A writable open of `commit` on a copy of `d`, and the copy after it.
fn rewinds(d: &SimDisk, commit: u64) -> (Result<(), OpenError>, SimDisk) {
    let mut c = copy(d);
    let r = Pool::open_at(&mut c, commit, Mode::ReadWrite).map(|_| ());
    (r, c)
}

#[test]
fn targets_list_every_retained_root_newest_first_with_every_reason() {
    let mut p = fresh_as(POOL);
    assert_eq!(p.commit(S), Ok(1)); // no system yet
    p.create_volume(NAMED_SYSTEM, SYS, VolumeKind::Sealed, ROOT, S)
        .unwrap();
    assert_eq!(p.commit(2 * S), Ok(2));
    p.set_default_system(SYS).unwrap();
    let home = p
        .create_volume("home/alice", ALICE, VolumeKind::File, ROOT, S)
        .unwrap();
    file(&mut p, home, "a", b"a");
    assert_eq!(p.commit(3 * S), Ok(3));
    assert_eq!(p.mark_provisioned(), Ok(3));
    for c in 4..=5 {
        file(&mut p, home, &format!("f{c}"), b"x");
        assert_eq!(p.commit(c * S), Ok(c));
    }
    let mut d = p.into_disk();
    let t = targets(&mut d);
    assert_eq!(t.pool, POOL);
    assert_eq!(t.head.commit, 5);
    assert_eq!(t.head_time_ns, 5 * S);
    let listed: Vec<(u64, u64)> = t
        .targets
        .iter()
        .map(|t| (t.root.commit, t.time_ns))
        .collect();
    assert_eq!(listed, [(4, 4 * S), (3, 3 * S), (2, 2 * S), (1, S), (0, 1)]);
    let before = RewindIneligible::BeforeProvisioning { boundary: 3 };
    let no_sys = RewindIneligible::DefaultSystem(SystemError::Missing {
        role: SystemRole::Default,
        uuid: SYS,
    });
    let reasons: Vec<&[RewindIneligible]> =
        t.targets.iter().map(|t| t.refusals.as_slice()).collect();
    assert_eq!(
        reasons,
        [
            &[][..],
            &[][..],
            &[before][..],
            &[before, no_sys][..],
            &[before, no_sys][..]
        ]
    );
    let eligible: Vec<u64> = t.eligible().map(|t| t.root.commit).collect();
    assert_eq!(eligible, [4, 3]);
    // Every root's listing agrees with the writable open of it.
    for target in &t.targets {
        let (open, _) = rewinds(&d, target.root.commit);
        let expect = if target.eligible() {
            Ok(())
        } else {
            Err(OpenError::Ineligible)
        };
        assert_eq!(open, expect, "commit {}", target.root.commit);
    }
    // Each eligible root previews; each refused one is refused with its reasons.
    for target in &t.targets {
        let p = preview(&mut d, target.root.commit);
        match p {
            Ok(p) => {
                assert!(target.eligible());
                assert_eq!(p.target, target.root);
                assert_eq!(p.head, t.head);
                assert_eq!(p.target_time_ns, target.time_ns);
                assert_eq!(p.head_time_ns, t.head_time_ns);
                assert_eq!(p.pool, POOL);
            }
            Err(e) => assert_eq!(e, RewindError::Ineligible(target.refusals.clone())),
        }
    }
    // The head itself is refused as Current; an unknown number is not retained.
    assert_eq!(
        preview(&mut d, 5).err(),
        Some(RewindError::Ineligible(vec![RewindIneligible::Current]))
    );
    let missing = RootId {
        commit: 99,
        digest: [0; 32],
    };
    assert_eq!(
        preview_of(&mut d, &missing).err(),
        Some(RewindError::NotRetained(99))
    );
    // Distinct roots, distinct identities.
    let mut digests: Vec<[u8; 32]> = t.targets.iter().map(|t| t.root.digest).collect();
    digests.push(t.head.digest);
    digests.sort();
    digests.dedup();
    assert_eq!(digests.len(), 6);
}

/// 6M-3: a fresh installation, waiting for its first administrator, has no
/// rewind target at all, and the writable open agrees on every root.
#[test]
fn a_fresh_installation_is_never_a_rewind_target() {
    let opts = FormatOptions {
        pool_uuid: POOL,
        device_uuid: [0x22; 16],
        install_uuid: [0x49; 16],
        now_ns: 1,
    };
    let mut p = Pool::format_fresh_install(SimDisk::new(MIN_POOL_BYTES), &opts).unwrap();
    p.create_volume(NAMED_SYSTEM, SYS, VolumeKind::Sealed, ROOT, S)
        .unwrap();
    assert_eq!(p.commit(S), Ok(1));
    p.set_default_system(SYS).unwrap();
    let home = p
        .create_volume("home/alice", ALICE, VolumeKind::File, ROOT, S)
        .unwrap();
    for c in 2..=3 {
        file(&mut p, home, &format!("f{c}"), b"x");
        assert_eq!(p.commit(c * S), Ok(c));
    }
    let mut d = p.into_disk();
    let t = targets(&mut d);
    let fresh = RewindIneligible::AwaitingFirstAdministrator;
    let no_sys = RewindIneligible::DefaultSystem(SystemError::Missing {
        role: SystemRole::Default,
        uuid: SYS,
    });
    let reasons: Vec<(u64, &[RewindIneligible])> = t
        .targets
        .iter()
        .map(|t| (t.root.commit, t.refusals.as_slice()))
        .collect();
    assert_eq!(
        reasons,
        [
            (2, &[fresh][..]),
            (1, &[fresh][..]),
            (0, &[fresh, no_sys][..])
        ]
    );
    assert_eq!(t.eligible().count(), 0);
    for target in &t.targets {
        let (open, _) = rewinds(&d, target.root.commit);
        let commit = target.root.commit;
        assert_eq!(open, Err(OpenError::Ineligible), "commit {commit}");
        assert_eq!(
            preview(&mut d, target.root.commit).err(),
            Some(RewindError::Ineligible(target.refusals.clone()))
        );
    }
    assert!(format!("{fresh}").contains("no first administrator yet"));
    // A root that does not read still names the fresh state.
    let mut damaged = copy(&d);
    for at in pool_root_copies(&mut damaged, 1) {
        damaged.corrupt(at * PAGE + 100, &[0x5A; 16]);
    }
    let t = targets(&mut damaged);
    assert!(matches!(
        target_of(&t, 1).refusals.as_slice(),
        [
            RewindIneligible::AwaitingFirstAdministrator,
            RewindIneligible::Unreadable(_)
        ]
    ));
    // Once provisioned, the newer roots are eligible again, the older not.
    let mut q = Pool::open(&mut d, Mode::ReadWrite).unwrap();
    assert_eq!(q.mark_provisioned(), Ok(3));
    drop(q);
    let mut q = Pool::open(&mut d, Mode::ReadWrite).unwrap();
    let alice = vol(&mut q, "home/alice");
    file(&mut q, alice, "f4", b"x");
    assert_eq!(q.commit(4 * S), Ok(4));
    drop(q);
    let t = targets(&mut d);
    assert!(target_of(&t, 3).eligible());
    assert_eq!(
        target_of(&t, 2).refusals,
        [RewindIneligible::BeforeProvisioning { boundary: 3 }]
    );
}

#[test]
fn a_root_that_fell_out_of_the_ring_is_not_retained() {
    let mut p = installed_as(POOL);
    let home = vol(&mut p, "home/alice");
    for c in 3..=80u64 {
        file(&mut p, home, &format!("c{c}"), b"x");
        assert_eq!(p.commit(c * S), Ok(c));
    }
    let kept: Vec<u64> = p.kept_roots().iter().map(|r| r.commit).collect();
    let gone = (1..80).find(|c| !kept.contains(c)).unwrap();
    let mut d = p.into_disk();
    let t = targets(&mut d);
    let mut listed: Vec<u64> = t.targets.iter().map(|t| t.root.commit).collect();
    listed.push(t.head.commit);
    listed.sort();
    assert_eq!(listed, kept);
    let root = RootId {
        commit: gone,
        digest: [0; 32],
    };
    assert_eq!(
        preview_of(&mut d, &root).err(),
        Some(RewindError::NotRetained(gone))
    );
}

/// Where the copies of retained root `commit`'s pool tree root are.
fn pool_root_copies(d: &mut SimDisk, commit: u64) -> Vec<u64> {
    let p = Pool::open_at(&mut *d, commit, Mode::ReadOnly).unwrap();
    let crate::btree::NodeRef::Disk(ptr) = p.pool_tree.root else {
        panic!("a clean root");
    };
    p.store
        .chunks()
        .locate(ptr.addr, ptr.blocks)
        .unwrap()
        .into_iter()
        .flatten()
        .collect()
}

/// Losing the only complete copy of a recent slot can make an older
/// password record look current. Public recovery must still be able to
/// mount the older readable root, without trusting it for authentication.
#[test]
fn a_hidden_account_update_cannot_authorize_recovery() {
    let mut p = installed_as(POOL);
    let account = vol(&mut p, "service/accountd");
    let hashes = p.lookup(account, ROOT_OBJ, b"hashes").unwrap().unwrap();
    p.write(account, hashes, 0, b"first", 3 * S).unwrap();
    assert_eq!(p.commit(3 * S), Ok(3));
    p.write(account, hashes, 0, b"later", 4 * S).unwrap();
    assert_eq!(p.commit(4 * S), Ok(4));
    let image = p.into_disk();
    for failures in [2, 0, 1, 3] {
        let mut disk = SimDisk::from_image(image.image().to_vec());
        let n = disk.size() / PAGE;
        if failures > 0 {
            let at = slot_block(n, 0, recent_pos(4)) * PAGE;
            if failures == 3 {
                disk.corrupt(at + 64, &[1]);
            } else {
                disk.fail_reads(at, PAGE);
            }
            if failures >= 2 {
                let at = slot_block(n, 1, recent_pos(4)) * PAGE;
                disk.fail_reads(at, PAGE);
            }
        }
        disk.start_attempts();
        for _ in 0..2 {
            let mut view = Pool::open(&mut disk, Mode::ReadOnly).unwrap();
            let mut bytes = [0; 5];
            assert_eq!(view.read(account, hashes, 0, &mut bytes), Ok(5));
            assert_eq!(&bytes, if failures >= 2 { b"first" } else { b"later" });
            assert_eq!(view.recovery_head().is_some(), failures == 0);
        }
        let earlier = Pool::open_at(&mut disk, 3, Mode::ReadOnly).unwrap();
        assert!(earlier.committed_root().is_some());
        assert!(earlier.recovery_head().is_none());
        drop(earlier);
        assert_eq!(writes(&mut disk), 0);
    }
}

#[test]
fn a_damaged_root_is_unreadable_and_a_damaged_twin_changes_nothing() {
    let mut d = grown(5).into_disk();
    let before = targets(&mut d);
    let n = d.size() / PAGE;
    // One ring copy of commit 4's slot goes bad: the twin still counts, and
    // the root keeps its identity and its eligibility.
    d.corrupt(slot_block(n, 1, recent_pos(4)) * PAGE + 64, &[0x5A; 8]);
    let t = targets(&mut d);
    assert_eq!(t, before);
    assert!(preview(&mut d, 4).is_ok());
    // Both copies of commit 3's pool tree root go bad: listed, unreadable.
    let three = root_of(&before, 3);
    for at in pool_root_copies(&mut d, 3) {
        d.corrupt(at * PAGE + 100, &[0x5A; 16]);
    }
    assert!(Pool::open_at(&mut d, 3, Mode::ReadOnly).is_err());
    let t = targets(&mut d);
    assert_eq!(target_of(&t, 3).root, three);
    assert!(matches!(
        target_of(&t, 3).refusals.as_slice(),
        [RewindIneligible::Unreadable(OpenError::Damaged(_))]
    ));
    assert!(target_of(&t, 4).eligible());
    assert!(matches!(
        preview_of(&mut d, &three),
        Err(RewindError::Ineligible(r))
            if matches!(r.as_slice(), [RewindIneligible::Unreadable(_)])
    ));
    // A damaged root below the boundary names both reasons.
    for at in pool_root_copies(&mut d, 1) {
        d.corrupt(at * PAGE + 100, &[0x5A; 16]);
    }
    let t = targets(&mut d);
    assert!(matches!(
        target_of(&t, 1).refusals.as_slice(),
        [
            RewindIneligible::BeforeProvisioning { boundary: 2 },
            RewindIneligible::Unreadable(_)
        ]
    ));
}

#[test]
fn a_root_older_than_a_purge_is_never_a_target() {
    // The real boundary: a purge keeps only its own final root.
    let mut p = installed_as(POOL);
    let alice = vol(&mut p, "home/alice");
    file(&mut p, alice, "secret", &[0x77; BLOCK]);
    assert_eq!(p.commit(3 * S), Ok(3));
    file(&mut p, alice, "other", b"x");
    assert_eq!(p.commit(4 * S), Ok(4));
    let mut d = p.into_disk();
    let r = crate::purge::inspect(&mut d, "home/alice", "secret").unwrap();
    let mut p = Pool::open(d, Mode::ReadWrite).unwrap();
    let mut op = [37; 16];
    op[..8].copy_from_slice(&p.last_commit().to_le_bytes());
    let generation = p
        .purge_authorized(crate::purge::Authorized {
            volume: "home/alice",
            path: "secret",
            review: &r,
            actor: 501,
            op,
            now: 5 * S,
            request_hash: [39; 32],
        })
        .unwrap();
    let mut p = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
    let alice = vol(&mut p, "home/alice");
    file(&mut p, alice, "after", b"y");
    let after = p.commit(6 * S).unwrap();
    let mut d = p.into_disk();
    let t = targets(&mut d);
    assert_eq!(t.head.commit, after);
    let listed: Vec<u64> = t.targets.iter().map(|t| t.root.commit).collect();
    assert_eq!(listed, [generation]);
    for old in 0..generation {
        let root = RootId {
            commit: old,
            digest: [0; 32],
        };
        assert_eq!(
            preview_of(&mut d, &root).err(),
            Some(RewindError::NotRetained(old))
        );
    }
}

/// Puts a raw pool tree item (any type), as only a test does.
fn put(p: &mut P, key: Key, value: &[u8]) {
    p.pool_tree
        .insert(&mut p.cache, &mut p.store, key, value)
        .unwrap();
}

#[test]
fn a_root_missing_a_purge_trace_the_newest_root_holds_is_refused() {
    // Evidence of a purge after a retained root (only possible if older
    // slots came back): a trace in the newest root that the root lacks.
    let mut p = grown(3);
    let alice = vol(&mut p, "home/alice");
    let saved = p
        .create_snapshot_set(
            crate::SnapshotRequest {
                members: &[alice],
                principal: 501,
                set: [0x5E; 16],
                kind: crate::SnapshotKind::Manual,
                utc_ns: Some(S),
                bucket: 0,
                label: b"",
            },
            S,
            || Ok([0x5F; 16]),
        )
        .unwrap()
        .members[0];
    let trace = |count: u32| {
        let mut v = vec![0u8; 80];
        v[..16].copy_from_slice(&saved.guid);
        v[28..44].copy_from_slice(&[0x0B; 16]);
        v[44..76].copy_from_slice(&[0xD1; 32]);
        v[76..].copy_from_slice(&count.to_le_bytes());
        v
    };
    let key = Key {
        obj: saved.volume.0,
        ty: crate::snapshot::spans::TY_TRACE,
        off: saved.number,
    };
    assert_eq!(p.last_commit(), 4);
    put(&mut p, key, &trace(1));
    p.ro_compat |= crate::snapshot::spans::PURGE_RO;
    assert_eq!(p.commit(5 * S), Ok(5));
    let alice = vol(&mut p, "home/alice");
    file(&mut p, alice, "later", b"z");
    assert_eq!(p.commit(6 * S), Ok(6));
    let mut d = p.into_disk();
    let t = targets(&mut d);
    // Commit 5 holds the same trace; 4 (the snapshot, no trace) and older
    // do not (1 is refused for the boundary too).
    assert!(target_of(&t, 5).eligible());
    for c in 2..=4 {
        assert_eq!(target_of(&t, c).refusals, [RewindIneligible::PastPurge]);
    }
    assert_eq!(
        target_of(&t, 1).refusals,
        [
            RewindIneligible::BeforeProvisioning { boundary: 2 },
            RewindIneligible::PastPurge
        ]
    );
    assert_eq!(
        preview(&mut d, 4).err(),
        Some(RewindError::Ineligible(vec![RewindIneligible::PastPurge]))
    );
    // The writable open does not look at traces; the preview is stricter.
    assert_eq!(rewinds(&d, 4).0, Ok(()));
    // A trace counted up since is evidence too.
    let mut p = Pool::open(d, Mode::ReadWrite).unwrap();
    put(&mut p, key, &trace(2));
    assert_eq!(p.commit(7 * S), Ok(7));
    let mut d = p.into_disk();
    let t = targets(&mut d);
    assert_eq!(target_of(&t, 6).refusals, [RewindIneligible::PastPurge]);
    assert_eq!(target_of(&t, 5).refusals, [RewindIneligible::PastPurge]);
}

#[test]
fn change_counts_are_exact_and_name_accounts_and_credentials() {
    let mut p = grown(3);
    let gone = p
        .create_volume("home/gone", [0x60; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    file(&mut p, gone, "g1", b"g");
    file(&mut p, gone, "g2", b"g");
    assert_eq!(p.commit(4 * S), Ok(4));
    // After the target: alice gets two files and one changed, bob stays,
    // accountd changes, a volume is made and one is removed.
    let alice = vol(&mut p, "home/alice");
    file(&mut p, alice, "n1", b"new");
    file(&mut p, alice, "n2", b"new");
    let notes = p.lookup(alice, ROOT_OBJ, b"notes").unwrap().unwrap();
    p.write(alice, notes, 0, b"changed", 5 * S).unwrap();
    let accounts = vol(&mut p, "service/accountd");
    file(&mut p, accounts, "shadow", b"hash");
    let made = p
        .create_volume("home/made", [0x61; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    file(&mut p, made, "m1", b"m");
    let gone = vol(&mut p, "home/gone");
    p.remove_volume(gone).unwrap();
    assert_eq!(p.commit(5 * S), Ok(5));
    for c in 6..=7u64 {
        let alice = vol(&mut p, "home/alice");
        p.set_mode(alice, ROOT_OBJ, 0o750, c * S).unwrap();
        assert_eq!(p.commit(c * S), Ok(c));
    }
    let mut d = p.into_disk();
    let preview = preview(&mut d, 4).unwrap();
    assert_eq!(preview.head.commit, 7);
    assert_eq!(preview.target.commit, 4);
    let discarded: Vec<u64> = preview.discarded.iter().map(|r| r.commit).collect();
    assert_eq!(discarded, [5, 6, 7]);
    let seen: Vec<(&str, VolumeKind, VolumeEffect, ChangeCount)> = preview
        .volumes
        .iter()
        .map(|v| (v.name.as_str(), v.kind, v.effect, v.objects))
        .collect();
    assert_eq!(
        seen,
        [
            // The root directory, n1, n2 and notes.
            (
                "home/alice",
                VolumeKind::File,
                VolumeEffect::Reverts,
                ChangeCount::Known(4)
            ),
            // The root directory, g1 and g2 come back.
            (
                "home/gone",
                VolumeKind::File,
                VolumeEffect::Restored,
                ChangeCount::Known(3)
            ),
            // The root directory and m1 go.
            (
                "home/made",
                VolumeKind::File,
                VolumeEffect::Removed,
                ChangeCount::Known(2)
            ),
            // The root directory and shadow.
            (
                "service/accountd",
                VolumeKind::Service,
                VolumeEffect::Reverts,
                ChangeCount::Known(2)
            ),
        ]
    );
    assert!(preview.volumes.iter().all(|v| !v.settings));
    assert_eq!(preview.volumes[0].uuid, ALICE);
    assert_eq!(preview.accounts, ["alice", "gone", "made"]);
    assert!(preview.credentials);
    assert_eq!(preview.trial, TrialEffect::Unchanged);
    assert_eq!(preview.snapshots_lost, 0);
    assert_eq!(preview.snapshots_restored, 0);
    assert_eq!(preview.maintenance, []);
    // The rewind itself selects exactly that root.
    let (open, mut after) = rewinds(&d, 4);
    open.unwrap();
    let mut q = Pool::open(&mut after, Mode::ReadOnly).unwrap();
    assert_eq!(q.last_commit(), 4);
    assert!(q.volume("home/made").unwrap().is_none());
    assert!(q.volume("home/gone").unwrap().is_some());
    // A preview of the newer root 6 sees only alice's root directory.
    let six = self::preview(&mut d, 6).unwrap();
    let seen: Vec<(&str, ChangeCount)> = six
        .volumes
        .iter()
        .map(|v| (v.name.as_str(), v.objects))
        .collect();
    assert_eq!(seen, [("home/alice", ChangeCount::Known(1))]);
    assert_eq!(six.accounts, ["alice"]);
    assert!(!six.credentials);
}

#[test]
fn a_confirmation_is_refused_once_anything_it_was_shown_changed() {
    let mut d = grown(4).into_disk();
    let shown = preview(&mut d, 3).unwrap();
    let token = shown.token.clone();
    assert_eq!(token.pool(), POOL);
    assert_eq!(token.head(), shown.head);
    assert_eq!(token.target(), shown.target);
    let phrase = token.confirmation();
    let id = token.identifier();
    assert_eq!(phrase, format!("REWIND {id}"));
    assert_eq!(id.len(), 9);
    assert_eq!(id.as_bytes()[4], b'-');
    assert!(
        id.bytes()
            .enumerate()
            .all(|(i, c)| i == 4 || c.is_ascii_digit() || c.is_ascii_uppercase())
    );
    let hex: String = token.digest()[..4]
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect();
    assert_eq!(id.replace('-', ""), hex);
    // A wrong phrase is refused before anything is read.
    for typed in [
        String::new(),
        phrase.to_lowercase(),
        format!("{phrase} "),
        format!("REWIND {}", "0000-0000"),
        id.clone(),
        format!("ERASE {id}"),
    ] {
        if typed == phrase {
            continue;
        }
        d.start_attempts();
        assert_eq!(
            confirm_rewind(&mut d, &token, &typed).err(),
            Some(RewindError::Unconfirmed),
            "{typed:?}"
        );
        assert!(d.take_attempts().is_empty());
    }
    // Nothing changed: accepted, the same preview again.
    assert_eq!(confirm(&mut d, &token, &phrase), Ok(shown.clone()));
    // A commit since: stale, and the fresh preview has another phrase.
    let mut p = Pool::open(copy(&d), Mode::ReadWrite).unwrap();
    let alice = vol(&mut p, "home/alice");
    file(&mut p, alice, "since", b"s");
    assert_eq!(p.commit(5 * S), Ok(5));
    let mut moved = p.into_disk();
    assert_eq!(
        confirm(&mut moved, &token, &phrase),
        Err(RewindError::Stale)
    );
    let again = preview(&mut moved, 3).unwrap();
    assert_eq!(again.target, shown.target);
    assert_ne!(again.head, shown.head);
    assert_ne!(again.token.confirmation(), phrase);
    // A record that changed only in its generation: stale.
    let mut p = Pool::open(copy(&d), Mode::ReadWrite).unwrap();
    let before = p.install_record().unwrap();
    p.arm_trial(TRY).unwrap();
    assert_eq!(p.discard_trial(), Ok(TRY));
    let after = p.install_record().unwrap();
    assert_eq!(
        after,
        InstallRecord {
            generation: before.generation + 2,
            ..before
        }
    );
    let mut rerecorded = p.into_disk();
    assert_eq!(
        confirm(&mut rerecorded, &token, &phrase),
        Err(RewindError::Stale)
    );
    assert_ne!(
        preview(&mut rerecorded, 3).unwrap().token.confirmation(),
        phrase
    );
    // Another pool with the same history (a replug of another disk): stale.
    let mut other = grown_as(OTHER, 4).into_disk();
    assert_eq!(
        confirm(&mut other, &token, &phrase),
        Err(RewindError::Stale)
    );
    // The target gone from the ring: stale.
    let (open, mut rewound) = rewinds(&d, 2);
    open.unwrap();
    assert_eq!(
        confirm(&mut rewound, &token, &phrase),
        Err(RewindError::Stale)
    );
    // Another default the target holds: stale.
    let mut p = Pool::open(copy(&d), Mode::ReadWrite).unwrap();
    p.set_default_system(TRY).unwrap();
    let mut redefaulted = p.into_disk();
    assert_eq!(
        confirm(&mut redefaulted, &token, &phrase),
        Err(RewindError::Stale)
    );
    // A default the target lacks, so it is ineligible now too: stale first.
    let mut p = Pool::open(copy(&d), Mode::ReadWrite).unwrap();
    p.create_volume(
        &staged_system_name(&NEXT),
        NEXT,
        VolumeKind::Sealed,
        ROOT,
        S,
    )
    .unwrap();
    assert_eq!(p.commit(5 * S), Ok(5));
    p.set_default_system(NEXT).unwrap();
    let mut lacking = p.into_disk();
    assert!(matches!(
        preview(&mut lacking, 3),
        Err(RewindError::Ineligible(r))
            if matches!(r.as_slice(), [RewindIneligible::DefaultSystem(_)])
    ));
    assert_eq!(
        confirm(&mut lacking, &token, &phrase),
        Err(RewindError::Stale)
    );
    // The target's trees damaged since, its identity the same (the slot is
    // untouched): not stale, but no longer eligible.
    let mut damaged = copy(&d);
    for at in pool_root_copies(&mut damaged, 3) {
        damaged.corrupt(at * PAGE + 100, &[0x5A; 16]);
    }
    assert!(matches!(
        confirm(&mut damaged, &token, &phrase),
        Err(RewindError::Ineligible(r))
            if matches!(r.as_slice(), [RewindIneligible::Unreadable(_)])
    ));
    // The pool no longer opening: its own error.
    let mut blank = SimDisk::new(MIN_POOL_BYTES);
    assert!(matches!(
        confirm(&mut blank, &token, &phrase),
        Err(RewindError::Pool(_))
    ));
}

#[test]
fn commit_numbers_recur_after_a_rewind_and_identity_tells_them_apart() {
    let mut d = grown(4).into_disk();
    let first = targets(&mut d);
    let old_three = root_of(&first, 3);
    let shown = preview(&mut d, 3).unwrap();
    let phrase = shown.token.confirmation();
    // Rewind to 2, then commit 3 and 4 again with other contents. The
    // times never go back, so the new 4 records the old 4's time: only the
    // trees tell the two apart.
    let mut p = Pool::open_at(&mut d, 2, Mode::ReadWrite).unwrap();
    for c in 3..=4u64 {
        let alice = vol(&mut p, "home/alice");
        file(&mut p, alice, &format!("again{c}"), b"other");
        assert_eq!(p.commit(c * S), Ok(c));
    }
    drop(p);
    let t = targets(&mut d);
    assert_eq!(t.head.commit, 4);
    assert_eq!(t.head_time_ns, first.head_time_ns);
    assert_ne!(t.head, first.head);
    let new_three = root_of(&t, 3);
    assert_eq!(new_three.commit, 3);
    assert_ne!(new_three, old_three);
    // The root shown before is refused by its identity, not its number.
    assert_eq!(
        preview_of(&mut d, &old_three).err(),
        Some(RewindError::Stale)
    );
    assert_eq!(
        confirm(&mut d, &shown.token, &phrase),
        Err(RewindError::Stale)
    );
    let fresh = preview_of(&mut d, &new_three).unwrap();
    assert_eq!(fresh.token.target(), new_three);
    assert_ne!(fresh.token, shown.token);
    assert_eq!(
        confirm(&mut d, &fresh.token, &fresh.token.confirmation()),
        Ok(fresh.clone())
    );
}

#[test]
fn the_trial_effect_is_what_the_rewind_writes() {
    // Armed at the newest root: disarmed, whatever the target holds.
    let mut p = grown(4);
    p.arm_trial(TRY).unwrap();
    let mut d = p.into_disk();
    let shown = preview(&mut d, 3).unwrap();
    assert_eq!(shown.trial, TrialEffect::Disarmed(TRY));
    let (open, mut after) = rewinds(&d, 3);
    open.unwrap();
    let q = Pool::open(&mut after, Mode::ReadOnly).unwrap();
    assert_eq!(q.install_record().unwrap().trial, TrialState::None);
    drop(q);
    // Consumed, and the target holds it: unchanged, and kept.
    let mut p = grown(4);
    p.arm_trial(TRY).unwrap();
    assert_eq!(p.consume_trial().unwrap().map(|t| t.uuid()), Some(TRY));
    let mut d = p.into_disk();
    assert_eq!(preview(&mut d, 3).unwrap().trial, TrialEffect::Unchanged);
    let (open, mut after) = rewinds(&d, 3);
    open.unwrap();
    let q = Pool::open(&mut after, Mode::ReadOnly).unwrap();
    assert_eq!(q.install_record().unwrap().trial, TrialState::Consumed(TRY));
    drop(q);
    // Consumed, and the target lacks it: cleared.
    let mut p = grown(4);
    let next = p
        .create_volume(
            &staged_system_name(&NEXT),
            NEXT,
            VolumeKind::Sealed,
            ROOT,
            S,
        )
        .unwrap();
    put_manifest(&mut p, next, this_manifest().encode().as_bytes());
    assert_eq!(p.commit(5 * S), Ok(5));
    p.arm_trial(NEXT).unwrap();
    assert_eq!(p.consume_trial().unwrap().map(|t| t.uuid()), Some(NEXT));
    let mut d = p.into_disk();
    let shown = preview(&mut d, 4).unwrap();
    assert_eq!(shown.trial, TrialEffect::Cleared(NEXT));
    let sealed: Vec<(&str, VolumeEffect)> = shown
        .volumes
        .iter()
        .filter(|v| v.kind == VolumeKind::Sealed)
        .map(|v| (v.name.as_str(), v.effect))
        .collect();
    let next = staged_system_name(&NEXT);
    assert_eq!(sealed, [(next.as_str(), VolumeEffect::Removed)]);
    assert!(shown.accounts.is_empty());
    let (open, mut after) = rewinds(&d, 4);
    open.unwrap();
    let q = Pool::open(&mut after, Mode::ReadOnly).unwrap();
    assert_eq!(q.install_record().unwrap().trial, TrialState::None);
}

#[test]
fn snapshots_and_maintenance_records_that_revert_are_named() {
    let mut p = grown(3);
    let alice = vol(&mut p, "home/alice");
    let request = |set: u8| crate::SnapshotRequest {
        members: core::slice::from_ref(&alice),
        principal: 501,
        set: [set; 16],
        kind: crate::SnapshotKind::Manual,
        utc_ns: Some(S),
        bucket: 0,
        label: b"",
    };
    let early = p
        .create_snapshot_set(request(1), 4 * S, || Ok([0x71; 16]))
        .unwrap()
        .members[0];
    assert_eq!(p.last_commit(), 4);
    let late = p
        .create_snapshot_set(request(2), 5 * S, || Ok([0x72; 16]))
        .unwrap()
        .members[0];
    assert_eq!(p.last_commit(), 5);
    let mut d = p.into_disk();
    let shown = preview(&mut d, 4).unwrap();
    assert_eq!((shown.snapshots_lost, shown.snapshots_restored), (1, 0));
    assert_eq!(shown.maintenance, []);
    // The snapshot moved alice's snapshot numbering, which is no setting:
    // nothing else changed, so no volume and no account is named.
    assert_eq!(shown.volumes, []);
    assert!(shown.accounts.is_empty());
    assert!(!shown.credentials);
    let shown = preview(&mut d, 3).unwrap();
    assert_eq!((shown.snapshots_lost, shown.snapshots_restored), (2, 0));
    // The earlier snapshot is removed: the rewind brings it back.
    let mut p = Pool::open(d, Mode::ReadWrite).unwrap();
    p.remove_snapshot(early, 501, [0x73; 16], 6 * S).unwrap();
    assert_eq!(p.last_commit(), 6);
    assert_eq!(p.snapshots(alice).unwrap().len(), 1);
    let mut d = p.into_disk();
    let shown = preview(&mut d, 5).unwrap();
    assert_eq!((shown.snapshots_lost, shown.snapshots_restored), (0, 1));
    let shown = preview(&mut d, 4).unwrap();
    assert_eq!((shown.snapshots_lost, shown.snapshots_restored), (1, 1));
    let _ = late;
    // A scrub started since: its record reverts. A copy policy changed
    // since: the volume's settings revert.
    let mut p = Pool::open(d, Mode::ReadWrite).unwrap();
    p.start_scrub([0x31; 16], 7 * S).unwrap();
    assert_eq!(p.last_commit(), 7);
    let policy = p.copy_policy(alice).unwrap();
    p.set_copy_policy(alice, policy, 2, false, 8 * S).unwrap();
    assert_eq!(p.last_commit(), 8);
    let mut d = p.into_disk();
    let shown = preview(&mut d, 7).unwrap();
    assert_eq!(shown.maintenance, []);
    let seen: Vec<(&str, bool, ChangeCount)> = shown
        .volumes
        .iter()
        .map(|v| (v.name.as_str(), v.settings, v.objects))
        .collect();
    assert_eq!(seen, [("home/alice", true, ChangeCount::Known(0))]);
    assert_eq!(shown.accounts, ["alice"]);
    assert!(!shown.credentials);
    let shown = preview(&mut d, 6).unwrap();
    assert_eq!(shown.maintenance, [Maintenance::Scrub]);
}

#[test]
fn a_count_that_cannot_be_made_is_unknown_never_a_guess() {
    let mut p = grown(4);
    let alice = vol(&mut p, "home/alice");
    file(&mut p, alice, "late", b"l");
    let accounts = vol(&mut p, "service/accountd");
    file(&mut p, accounts, "shadow", b"h");
    assert_eq!(p.commit(5 * S), Ok(5));
    let mut d = p.into_disk();
    // Both copies of the target's alice tree root go bad.
    let q = Pool::open_at(&mut d, 3, Mode::ReadOnly).unwrap();
    let root = q
        .vols
        .live
        .values()
        .find(|v| v.name == "home/alice")
        .unwrap()
        .disk_root
        .unwrap();
    let copies: Vec<u64> = q
        .store
        .chunks()
        .locate(root.addr, root.blocks)
        .unwrap()
        .into_iter()
        .flatten()
        .collect();
    drop(q);
    for at in copies {
        d.corrupt(at * PAGE + 100, &[0x5A; 16]);
    }
    let shown = preview(&mut d, 3).unwrap();
    let seen: Vec<(&str, ChangeCount)> = shown
        .volumes
        .iter()
        .map(|v| (v.name.as_str(), v.objects))
        .collect();
    assert_eq!(
        seen,
        [
            ("home/alice", ChangeCount::Unknown),
            ("service/accountd", ChangeCount::Known(2)),
        ]
    );
}

/// Clean-up wave A: the count budget goes to every volume that is not a
/// sealed system first, so a large change to a system image (here `sys`,
/// the lowest volume id) cannot leave the homes and the credentials
/// `Unknown`; the system's own count is the one that runs out.
#[test]
fn the_budget_goes_to_homes_and_services_before_sealed_systems() {
    let mut p = grown(3);
    let sys = vol(&mut p, NAMED_SYSTEM);
    for f in 0..400u64 {
        file(&mut p, sys, &format!("s{f:03}"), b"s");
        if f % 10 == 9 {
            p.commit(4 * S).unwrap();
        }
    }
    let alice = vol(&mut p, "home/alice");
    file(&mut p, alice, "late", b"l");
    let accounts = vol(&mut p, "service/accountd");
    file(&mut p, accounts, "shadow", b"h");
    p.commit(5 * S).unwrap();
    let mut d = p.into_disk();
    let root = root_of(&targets(&mut d), 3);
    d.start_attempts();
    let s = survey(&mut d, &root, Scope::Offline).unwrap();
    assert!(s.refusals.is_empty());
    let shown = details_within(&mut d, s, 16).unwrap();
    assert_eq!(writes(&mut d), 0);
    let seen: Vec<(&str, ChangeCount)> = shown
        .volumes
        .iter()
        .map(|v| (v.name.as_str(), v.objects))
        .collect();
    assert_eq!(
        seen,
        [
            ("home/alice", ChangeCount::Known(2)),
            ("service/accountd", ChangeCount::Known(2)),
            ("sys", ChangeCount::Unknown),
        ]
    );
    // With the full budget `sys` is counted too: its root directory and the
    // 400 files.
    let shown = preview(&mut d, 3).unwrap();
    let sys = shown.volumes.iter().find(|v| v.name == "sys").unwrap();
    assert_eq!(sys.objects, ChangeCount::Known(401));
}

/// The comparison itself, on the in-memory pool that made the trees (its
/// own store, not the newest root's read-only one that `preview_rewind`
/// counts through; the budget and the sharing are the same either way).
#[test]
fn the_comparison_stops_at_its_budget_and_skips_what_both_trees_share() {
    let mut p = grown(2);
    let alice = vol(&mut p, "home/alice");
    for f in 0..400 {
        file(&mut p, alice, &format!("f{f:03}"), b"x");
        if f % 10 == 9 {
            p.commit(3 * S).unwrap();
        }
    }
    let before = p.vols.live[&alice.0].disk_root;
    let one = p.lookup(alice, ROOT_OBJ, b"f200").unwrap().unwrap();
    p.write(alice, one, 0, b"y", 4 * S).unwrap();
    p.commit(4 * S).unwrap();
    let after = p.vols.live[&alice.0].disk_root;
    let tree = tree_id(alice.0).unwrap();
    assert!(after.unwrap().level > 0, "a tree of more than one node");
    // One file changed: only the path to it is read on either side.
    let mut budget = CHANGE_NODES;
    assert_eq!(
        changed_objects(&mut p, tree, after, before, &mut budget),
        Some(1)
    );
    let read = CHANGE_NODES - budget;
    assert!(
        read <= 2 * (usize::from(after.unwrap().level) + 1),
        "{read}"
    );
    // The same tree twice reads nothing.
    let mut budget = 0;
    assert_eq!(
        changed_objects(&mut p, tree, after, after, &mut budget),
        Some(0)
    );
    // A whole tree against nothing counts every object, unless the budget
    // ends first.
    let mut budget = CHANGE_NODES;
    assert_eq!(
        changed_objects(&mut p, tree, after, None, &mut budget),
        Some(403)
    );
    let whole = CHANGE_NODES - budget;
    let mut budget = whole - 1;
    assert_eq!(
        changed_objects(&mut p, tree, after, None, &mut budget),
        None
    );
    let mut budget = whole;
    assert_eq!(
        changed_objects(&mut p, tree, None, after, &mut budget),
        Some(403)
    );
    assert_eq!(budget, 0);
}

#[test]
fn a_feature_this_build_cannot_write_refuses_every_target() {
    let mut p = grown(3);
    p.ro_compat |= 1 << 62;
    let alice = vol(&mut p, "home/alice");
    file(&mut p, alice, "later", b"l");
    assert_eq!(p.commit(4 * S), Ok(4));
    let mut d = p.into_disk();
    let t = targets(&mut d);
    assert_eq!(t.eligible().count(), 0);
    for target in &t.targets {
        assert_eq!(
            target.refusals.first(),
            Some(&RewindIneligible::Unsupported),
            "commit {}",
            target.root.commit
        );
        assert_eq!(
            rewinds(&d, target.root.commit).0,
            Err(OpenError::Unsupported)
        );
    }
    assert_eq!(target_of(&t, 3).refusals, [RewindIneligible::Unsupported]);
}

#[test]
fn every_refusal_says_what_it_means() {
    let reasons = [
        RewindIneligible::Current,
        RewindIneligible::Unsupported,
        RewindIneligible::BeforeProvisioning { boundary: 9 },
        RewindIneligible::Unreadable(OpenError::NoSuchRoot),
        RewindIneligible::DefaultSystem(SystemError::Missing {
            role: SystemRole::Default,
            uuid: SYS,
        }),
        RewindIneligible::PastPurge,
        RewindIneligible::AccountState,
    ];
    let mut texts: Vec<String> = reasons.iter().map(|r| format!("{r}")).collect();
    assert!(texts[2].contains("commit 9"));
    for e in [
        RewindError::Pool(OpenError::NotKura),
        RewindError::NotRetained(4),
        RewindError::Stale,
        RewindError::Ineligible(vec![RewindIneligible::PastPurge]),
        RewindError::Unconfirmed,
    ] {
        texts.push(format!("{e}"));
    }
    let n = texts.len();
    texts.sort();
    texts.dedup();
    assert_eq!(texts.len(), n);
    assert!(texts.iter().all(|t| !t.is_empty()));
    assert!(REWIND_WARNING.contains("passwords") && REWIND_WARNING.contains("external disk"));
}
