//! Exercise the real record and ring protocol over disposable disks.
//! Count *attempts*, including failed writes and empty flushes. The
//! reader used for verification has no connection to the writer's cache.
use super::*;
use crate::{
    BLOCK, FormatOptions, Guid, MIN_POOL_BYTES, NAMED_SYSTEM, ObjKind, Owner, ROOT_OBJ,
    RewindError, RewindIneligible, RewindPreview, VolumeKind,
    format::{
        history::fence_blocks,
        install::Place,
        ledger::{Device, Exclusion, Reason, publish},
    },
    pool::compat::{put_accounts, put_manifest, this_manifest},
    ring::{recent_pos, slot_block},
    sim::{Attempt, Rng, SimDisk},
    staged_system_name,
};
use alloc::vec::Vec;

const PAGE: u64 = BLOCK as u64;
const BLOCKS: u64 = MIN_POOL_BYTES / PAGE;
const DEFAULT: Guid = [1; 16];
const TRIAL: Guid = [2; 16];
const OPTIONS: FormatOptions = FormatOptions {
    pool_uuid: [3; 16],
    device_uuid: [4; 16],
    install_uuid: [5; 16],
    now_ns: 1,
};
const ROOT: Owner = Owner {
    uid: 0,
    gid: 0,
    mode: 0o755,
};

/// The first commit is provisioned. The second commit has a file
/// whose contents change at commit 3. Both systems exist throughout.
fn installed() -> Pool<SimDisk> {
    let mut p = Pool::format(SimDisk::new(MIN_POOL_BYTES), &OPTIONS).unwrap();
    put_accounts(&mut p);
    p.create_volume(NAMED_SYSTEM, DEFAULT, VolumeKind::Sealed, ROOT, 1)
        .unwrap();
    let trial = p
        .create_volume(
            &staged_system_name(&TRIAL),
            TRIAL,
            VolumeKind::Sealed,
            ROOT,
            1,
        )
        .unwrap();
    put_manifest(&mut p, trial, this_manifest().encode().as_bytes());
    assert_eq!(p.commit(1), Ok(1));
    p.set_default_system(DEFAULT).unwrap();
    assert_eq!(p.mark_provisioned(), Ok(1));
    let home = p.volume("home/alice").unwrap().unwrap();
    let note = p
        .create(home, ROOT_OBJ, b"note", ObjKind::File, ROOT, 2)
        .unwrap();
    p.write(home, note, 0, b"earlier", 2).unwrap();
    assert_eq!(p.commit(2), Ok(2));
    p.write(home, note, 0, b"current", 3).unwrap();
    assert_eq!(p.commit(3), Ok(3));
    p
}

fn copy(d: &SimDisk) -> SimDisk {
    SimDisk::from_image(d.image().to_vec())
}

fn reader(disk: &SimDisk) -> Pool<SimDisk> {
    Pool::open(copy(disk), Mode::ReadOnly).unwrap()
}

fn mutations(disk: &mut SimDisk) -> Vec<Attempt> {
    disk.take_attempts()
        .into_iter()
        .filter(|a| !matches!(a, Attempt::Read(..)))
        .collect()
}

fn propose(disk: &mut SimDisk) -> (RecoveryPlan, RewindPreview) {
    let mount = reader(disk);
    disk.start_attempts();
    let list = mount.rewind_targets_for_mount(disk).unwrap();
    let target = list.targets.iter().find(|t| t.root.commit == 2).unwrap();
    assert!(target.eligible(), "{:?}", target.refusals);
    let shown = mount.preview_rewind_for_mount(disk, &target.root).unwrap();
    let plan = mount.prepare_recovery_rewind(disk, &shown.token).unwrap();
    assert!(mutations(disk).is_empty());
    (plan, shown)
}

fn selection(d: &mut SimDisk, choice: TrialChoice) -> Result<RecoveryPlan, RecoveryError> {
    reader(d).prepare_recovery_trial(d, choice)
}

fn pages() -> [u64; 2] {
    Place {
        pool: OPTIONS.pool_uuid,
        blocks: BLOCKS,
    }
    .copies()
    .unwrap()
}

fn quarantine(disk: &mut SimDisk) {
    let device = Device {
        pool: OPTIONS.pool_uuid,
        device: OPTIONS.device_uuid,
        blocks: BLOCKS,
    };
    let old = State::read(disk).unwrap().ledger;
    publish::append(
        disk,
        device,
        &old,
        Exclusion {
            start: BLOCKS - crate::chunks::DATA_TAIL - 1,
            blocks: 1,
            incident: 19,
            occurrences: 2,
            reason: Reason::Io,
        },
    )
    .unwrap();
}

#[test]
fn keep_and_discard_touch_only_the_record_and_survive_another_boot() {
    for (choice, started) in [
        (TrialChoice::Keep, true),
        (TrialChoice::Discard, false),
        (TrialChoice::Discard, true),
    ] {
        let mut p = installed();
        p.arm_trial(TRIAL).unwrap();
        if started {
            let trial = p.consume_trial().unwrap().unwrap();
            assert_eq!(p.system_to_serve(Some(&trial)).unwrap().uuid, TRIAL);
            assert_eq!(p.system_to_serve_again(TRIAL).unwrap().uuid, TRIAL);
        }
        let mut d = p.into_disk();
        d.start_attempts();
        assert_eq!(
            selection(&mut d, TrialChoice::Try(TRIAL)).err(),
            Some(Refused)
        );
        if !started {
            assert_eq!(
                selection(&mut d, TrialChoice::Keep).err(),
                Some(RecoveryError::Trial(TrialRefusal::NotStarted(TRIAL)))
            );
        }
        let plan = selection(&mut d, choice).unwrap();
        assert!(mutations(&mut d).is_empty());
        d.start_attempts();
        let receipt = plan.execute(&mut d, None).unwrap();
        let [a, b] = pages();
        assert_eq!(
            mutations(&mut d),
            [
                Attempt::Write(a * PAGE, BLOCK),
                Attempt::Flush,
                Attempt::Write(b * PAGE, BLOCK),
                Attempt::Flush,
            ]
        );
        let mut reopened = copy(&d);
        reopened.start_attempts();
        receipt.verify(&mut reopened).unwrap();
        assert!(mutations(&mut reopened).is_empty());
        let next = if choice == TrialChoice::Keep {
            TRIAL
        } else {
            DEFAULT
        };
        for _ in 0..2 {
            let mut p = Pool::open(&mut reopened, Mode::ReadWrite).unwrap();
            assert!(p.consume_trial().unwrap().is_none());
            assert_eq!(p.system_to_serve(None).unwrap().uuid, next);
        }
        assert_eq!(
            selection(&mut reopened, choice).err(),
            Some(RecoveryError::Trial(TrialRefusal::NoTrial))
        );
    }
}

#[test]
fn rewind_disarms_first_drops_the_newer_checkpoint_and_preserves_quarantine() {
    let mut p = installed();
    p.start_scrub([8; 16], 4).unwrap();
    assert_eq!(p.last_commit(), 4);
    p.arm_trial(TRIAL).unwrap();
    let mut d = p.into_disk();
    quarantine(&mut d);
    let (plan, shown) = propose(&mut d);
    assert_eq!(shown.maintenance, [crate::Maintenance::Scrub]);
    let phrase = shown.token.confirmation();
    let (also, _) = propose(&mut d);
    assert!(plan == also);
    d.start_attempts();
    let receipt = plan.execute(&mut d, Some(&phrase)).unwrap();
    let writes = mutations(&mut d);
    let [a, b] = pages();
    assert_eq!(
        writes[..4],
        [
            Attempt::Write(a * PAGE, BLOCK),
            Attempt::Flush,
            Attempt::Write(b * PAGE, BLOCK),
            Attempt::Flush,
        ]
    );
    // Both copies of 3 must be flushed away while 4 is still the head.
    // No cleanup writes or slot changes outside those two commits.
    let slot =
        |copy, commit| Attempt::Write(slot_block(BLOCKS, copy, recent_pos(commit)) * PAGE, BLOCK);
    assert_eq!(
        writes[4..],
        [
            slot(0, 3),
            slot(1, 3),
            Attempt::Flush,
            slot(0, 4),
            slot(1, 4),
            Attempt::Flush
        ]
    );
    let mut after = copy(&d);
    after.start_attempts();
    receipt.verify(&mut after).unwrap();
    assert!(mutations(&mut after).is_empty());
    let mut p = Pool::open(&mut after, Mode::ReadWrite).unwrap();
    assert_eq!(p.scrub_status(), None);
    assert_eq!(p.quarantined_regions(), 1);
    assert_eq!(p.install_record().unwrap().trial, TrialState::None);
    assert_eq!(p.system_to_serve(None).unwrap().uuid, DEFAULT);
    let home = p.volume("home/alice").unwrap().unwrap();
    let note = p.lookup(home, ROOT_OBJ, b"note").unwrap().unwrap();
    let mut bytes = [0; 7];
    p.read(home, note, 0, &mut bytes).unwrap();
    assert_eq!(&bytes, b"earlier");
    p.write(home, note, 0, b"another", 5).unwrap();
    assert_eq!(p.commit(5), Ok(3));
    drop(p);
    let mut fresh = reader(&after);
    assert_eq!(fresh.last_commit(), 3);
    fresh.read(home, note, 0, &mut bytes).unwrap();
    assert_eq!(&bytes, b"another");
    assert_eq!(fresh.quarantined_regions(), 1);
    after.start_attempts();
    assert_eq!(also.execute(&mut after, Some(&phrase)).err(), Some(Refused));
    assert!(mutations(&mut after).is_empty());
}

#[test]
fn credentials_and_home_ownership_block_the_list_preview_and_publication() {
    for change in 0..3 {
        let mut p = installed();
        let home = p.volume("home/alice").unwrap().unwrap();
        if change == 0 {
            p.set_owner(home, ROOT_OBJ, 1000, 1001, 4).unwrap();
        } else {
            let accounts = p.volume("service/accountd").unwrap().unwrap();
            let name = if change == 1 {
                b"retired".as_slice()
            } else {
                b"hashes"
            };
            let file = p.lookup(accounts, ROOT_OBJ, name).unwrap().unwrap();
            let bytes = if change == 1 {
                b"1001\n".as_slice()
            } else {
                b"invalid"
            };
            p.write(accounts, file, 0, bytes, 4).unwrap();
        }
        p.commit(4).unwrap();
        let mut d = p.into_disk();
        let mount = reader(&d);
        d.start_attempts();
        let list = mount.rewind_targets_for_mount(&mut d).unwrap();
        let target = list.targets.first().unwrap();
        assert_eq!(target.refusals, [RewindIneligible::AccountState]);
        assert!(
            matches!(mount.preview_rewind_for_mount(&mut d, &target.root),
            Err(RewindError::Ineligible(why)) if why == [RewindIneligible::AccountState])
        );
        // An offline structural preview can still describe these roots.
        // It cannot make the unsafe operation eligible.
        let token = crate::preview_rewind(&mut d, &target.root).unwrap().token;
        assert_eq!(
            mount.prepare_recovery_rewind(&mut d, &token).err(),
            Some(Refused)
        );
        assert!(mutations(&mut d).is_empty());
    }
}

#[test]
fn stale_selector_changed_ledger_bad_guards_and_unread_slots_refuse_before_write() {
    let mut p = installed();
    p.arm_trial(TRIAL).unwrap();
    let mut d = p.into_disk();
    for change in 0..7 {
        let trial = selection(&mut d, TrialChoice::Discard).unwrap();
        let (rewind, preview) = propose(&mut d);
        let mut changed = copy(&d);
        match change {
            0 | 1 => changed.corrupt(fence_blocks(BLOCKS)[change] * PAGE, &[1]),
            2 => changed.corrupt(pages()[0] * PAGE, &[1]),
            3 => quarantine(&mut changed),
            4 => {
                let mut p = Pool::open(&mut changed, Mode::ReadWrite).unwrap();
                p.discard_trial().unwrap();
                p.arm_trial(TRIAL).unwrap();
            }
            5 => changed.fail_reads(slot_block(BLOCKS, 1, recent_pos(3)) * PAGE, PAGE),
            _ => {
                for copy in 0..2 {
                    changed.fail_reads(slot_block(BLOCKS, copy, recent_pos(1)) * PAGE, PAGE);
                }
            }
        }
        changed.start_attempts();
        assert!(trial.execute(&mut changed, None).is_err());
        assert_eq!(
            rewind
                .execute(&mut changed, Some(&preview.token.confirmation()))
                .err(),
            Some(Refused)
        );
        assert!(mutations(&mut changed).is_empty());
    }
}

#[test]
fn exact_phrase_only_and_a_silent_slot_loss_cannot_be_reported_as_success() {
    let mut d = installed().into_disk();
    for typed in [None, Some("rewind"), Some("REWIND 0000-0000 ")] {
        let (plan, _) = propose(&mut d);
        d.start_attempts();
        assert_eq!(plan.execute(&mut d, typed).err(), Some(Refused));
        assert!(d.take_attempts().is_empty());
    }
    let (plan, shown) = propose(&mut d);
    d.lose_next_write_at = Some(slot_block(BLOCKS, 1, recent_pos(3)) * PAGE);
    let receipt = plan
        .execute(&mut d, Some(&shown.token.confirmation()))
        .unwrap();
    assert_eq!(receipt.verify(&mut copy(&d)), Err(Uncertain));
}

#[test]
fn cuts_and_lost_replies_never_rearm_a_rewound_installation() {
    let mut p = installed();
    p.arm_trial(TRIAL).unwrap();
    let mut d = p.into_disk();
    let mut replay = copy(&d);
    let (plan, shown) = propose(&mut d);
    d.start_trace();
    // Simulate losing the successful reply, then reopen without retrying.
    drop(
        plan.execute(&mut d, Some(&shown.token.confirmation()))
            .unwrap(),
    );
    assert_eq!(reader(&d).last_commit(), 2);
    for step in d.take_trace() {
        replay.replay(&step);
        let mut cut = replay.power_cut(&mut Rng::new(47));
        let current = reader(&cut);
        let record = current.install_record().unwrap();
        assert_eq!(record.provisioned, Some(1));
        assert!(!record.fresh);
        if current.last_commit() == 2 {
            assert_eq!(record.trial, TrialState::None);
        } else {
            assert_eq!(current.last_commit(), 3);
        }
        // A second interruption during ordinary stale-selector repair
        // cannot restore the selector on a rewound root either.
        cut.arm_cut_after(1);
        drop(Pool::open(&mut cut, Mode::ReadWrite));
        let again = reader(&cut.power_cut(&mut Rng::new(27)));
        assert_eq!(again.last_commit(), current.last_commit());
        assert_eq!(again.install_record(), Some(record));
    }
}

#[test]
fn a_failed_flush_or_slot_write_stops_the_writer() {
    let mut p = installed();
    p.arm_trial(TRIAL).unwrap();
    let mut d = p.into_disk();
    for failed in 0..4 {
        let (plan, shown) = propose(&mut d);
        let mut target = copy(&d);
        if failed < 3 {
            target.fail_flush_after(failed);
        } else {
            target.fail_writes(slot_block(BLOCKS, 0, recent_pos(3)) * PAGE, PAGE);
        }
        target.start_attempts();
        assert_eq!(
            plan.execute(&mut target, Some(&shown.token.confirmation()))
                .err(),
            Some(Uncertain)
        );
        let writes = mutations(&mut target);
        if failed < 3 {
            assert_eq!(
                writes.iter().filter(|a| **a == Attempt::Flush).count() as u64,
                failed + 1
            );
            assert_eq!(writes.last(), Some(&Attempt::Flush));
        } else {
            assert_eq!(writes.len(), 5);
            assert!(matches!(writes.last(), Some(Attempt::Write(..))));
        }
    }
}

#[test]
fn the_same_commit_number_cannot_reuse_permission_after_a_new_branch() {
    let mut d = installed().into_disk();
    let (a, preview) = propose(&mut d);
    let (b, _) = propose(&mut d);
    let phrase = preview.token.confirmation();
    a.execute(&mut d, Some(&phrase))
        .unwrap()
        .verify(&mut copy(&d))
        .unwrap();
    let mut live = Pool::open(&mut d, Mode::ReadWrite).unwrap();
    let home = live.volume("home/alice").unwrap().unwrap();
    let note = live.lookup(home, ROOT_OBJ, b"note").unwrap().unwrap();
    live.write(home, note, 0, b"another", 3).unwrap();
    assert_eq!(live.commit(3), Ok(3));
    drop(live);
    let (fresh, next) = propose(&mut d);
    assert_eq!(preview.token.record(), next.token.record());
    assert_eq!(preview.target, next.target);
    assert_eq!(preview.head.commit, next.head.commit);
    assert_ne!(preview.head.digest, next.head.digest);
    assert!(fresh != b);
    d.start_attempts();
    assert_eq!(b.execute(&mut d, Some(&phrase)).err(), Some(Refused));
    assert!(mutations(&mut d).is_empty());
}

#[test]
fn consumed_trial_survives_only_with_its_system_and_never_arms_again() {
    for late in [false, true] {
        let mut p = installed();
        let trial = if late {
            let id = [41; 16];
            let volume = p
                .create_volume(&staged_system_name(&id), id, VolumeKind::Sealed, ROOT, 4)
                .unwrap();
            put_manifest(&mut p, volume, this_manifest().encode().as_bytes());
            assert_eq!(p.commit(4), Ok(4));
            id
        } else {
            TRIAL
        };
        p.arm_trial(trial).unwrap();
        p.consume_trial().unwrap().unwrap();
        let mut d = p.into_disk();
        let (plan, preview) = propose(&mut d);
        plan.execute(&mut d, Some(&preview.token.confirmation()))
            .unwrap()
            .verify(&mut copy(&d))
            .unwrap();
        let mut p = Pool::open(&mut d, Mode::ReadWrite).unwrap();
        let selector = if late {
            TrialState::None
        } else {
            TrialState::Consumed(trial)
        };
        assert_eq!(p.install_record().unwrap().trial, selector);
        assert!(p.consume_trial().unwrap().is_none());
        assert_eq!(p.system_to_serve(None).unwrap().uuid, DEFAULT);
    }
}

#[test]
fn trial_publication_failure_never_repairs_a_stale_page_in_rescue() {
    let mut p = installed();
    p.arm_trial(TRIAL).unwrap();
    p.consume_trial().unwrap().unwrap();
    let mut d = p.into_disk();
    for choice in [TrialChoice::Keep, TrialChoice::Discard] {
        let plan = selection(&mut d, choice).unwrap();
        let mut interrupted = copy(&d);
        interrupted.fail_flush_after(1);
        assert_eq!(plan.execute(&mut interrupted, None).err(), Some(Uncertain));
        // Only the first page was flushed. Recover from the durable bytes
        // alone. A second rescue action must not opportunistically complete
        // the first one, even when both pages decode.
        let mut cut = copy(&interrupted);
        cut.start_attempts();
        assert_eq!(selection(&mut cut, choice).err(), Some(Refused));
        assert!(mutations(&mut cut).is_empty());
        let next = if choice == TrialChoice::Keep {
            TRIAL
        } else {
            DEFAULT
        };
        for _ in 0..2 {
            let mut p = Pool::open(&mut cut, Mode::ReadWrite).unwrap();
            assert!(p.consume_trial().unwrap().is_none());
            assert_eq!(p.system_to_serve(None).unwrap().uuid, next);
        }
    }
}

#[test]
fn an_intermediate_slot_lost_between_preview_and_preparation_invalidates_the_review() {
    let mut p = installed();
    p.start_scrub([8; 16], 4).unwrap();
    let mut d = p.into_disk();
    let (_, shown) = propose(&mut d);
    let pool = reader(&d);
    // Keep both the shown head (4) and the target (2), but change the
    // history in between. The discarded count in the preview is stale.
    for copy in 0..2 {
        d.write(slot_block(BLOCKS, copy, recent_pos(3)) * PAGE, &[0; BLOCK])
            .unwrap();
    }
    d.flush().unwrap();
    let current = crate::preview_rewind(&mut d, &shown.target).unwrap();
    assert_eq!(current.head, shown.head);
    assert_eq!(current.target, shown.target);
    assert_ne!(current.discarded, shown.discarded);
    assert_eq!(current.token.confirmation(), shown.token.confirmation());
    assert_ne!(current.token, shown.token);
    d.start_attempts();
    assert_eq!(
        crate::confirm_rewind(&mut d, &shown.token, &shown.token.confirmation()).err(),
        Some(RewindError::Stale)
    );
    assert_eq!(
        pool.prepare_recovery_rewind(&mut d, &shown.token).err(),
        Some(Refused)
    );
    assert!(mutations(&mut d).is_empty());
}

/// The medium vanishes after one slot write, before the next write or
/// flush. A fresh driver generation cannot continue an old operation.
#[test]
fn a_device_change_during_publication_closes_the_write_window() {
    struct Changed(SimDisk);
    impl Disk for Changed {
        fn size(&self) -> u64 {
            self.0.size()
        }
        fn revalidate(&mut self) -> Result<(), DiskError> {
            if self.0.writes() == 0 {
                Ok(())
            } else {
                Err(DiskError::Gone)
            }
        }
        fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
            self.0.read(off, buf)
        }
        fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
            self.0.write(off, buf)
        }
        fn flush(&mut self) -> Result<(), DiskError> {
            self.0.flush()
        }
    }
    let mut d = installed().into_disk();
    let (plan, preview) = propose(&mut d);
    let mut writer = Changed(copy(&d));
    writer.0.start_attempts();
    assert_eq!(
        plan.execute(&mut writer, Some(&preview.token.confirmation()))
            .err(),
        Some(Uncertain)
    );
    let calls = mutations(&mut writer.0);
    assert!(matches!(calls.as_slice(), [Attempt::Write(_, BLOCK)]));
}

/// Alice is an administrator at 62 and 64. Commit 63 instead grants
/// that membership to Carol. The rollback is allowed only because
/// 62 and 64 agree. Cut tests must never expose 63 as the current root.
fn wrapped() -> SimDisk {
    use sumi_accounts::{Accounts, ROOT_SHELL, User, dummy_hash};
    let mut p = installed();
    let mut db = Accounts::first_admin("alice", "Alice", dummy_hash()).unwrap();
    db.add_user(User {
        name: "carol".into(),
        uid: 1001,
        gid: 1001,
        full_name: "Carol".into(),
        home: "/home/carol".into(),
        shell: ROOT_SHELL.into(),
    })
    .unwrap();
    db.set_hash("carol", dummy_hash()).unwrap();
    p.create_volume(
        "home/carol",
        [0x54; 16],
        VolumeKind::File,
        Owner {
            uid: 1001,
            gid: 1001,
            mode: 0o700,
        },
        4,
    )
    .unwrap();
    let v = p.volume("service/accountd").unwrap().unwrap();
    let usual = db.record();
    for (name, body) in [
        (b"passwd".as_slice(), &usual.passwd),
        (b"group", &usual.group),
        (b"hashes", &usual.hashes),
    ] {
        let obj = p.lookup(v, ROOT_OBJ, name).unwrap().unwrap();
        p.write(v, obj, 0, body.as_bytes(), 4).unwrap();
    }
    for n in 4..=62 {
        assert_eq!(p.commit(n), Ok(n));
    }
    let identity = p.data_identity().unwrap();
    db.set_groups("alice", &[]).unwrap();
    db.set_groups("carol", &["admin"]).unwrap();
    let group = p.lookup(v, ROOT_OBJ, b"group").unwrap().unwrap();
    p.write(v, group, 0, db.record().group.as_bytes(), 63)
        .unwrap();
    assert_eq!(p.commit(63), Ok(63));
    assert!(p.data_identity().unwrap() != identity);
    p.write(v, group, 0, usual.group.as_bytes(), 64).unwrap();
    assert_eq!(p.commit(64), Ok(64));
    assert!(p.data_identity().unwrap() == identity);
    p.into_disk()
}

fn rewind_62(d: &mut SimDisk) -> Result<RecoveryReceipt, RecoveryError> {
    let target = Pool::open_at(&mut *d, 62, Mode::ReadOnly)
        .unwrap()
        .committed_root()
        .unwrap()
        .1;
    let mount = reader(d);
    let shown = mount.preview_rewind_for_mount(d, &target).unwrap();
    let plan = mount.prepare_recovery_rewind(d, &shown.token).unwrap();
    plan.execute(d, Some(&shown.token.confirmation()))
}

/// Replay each prefix with all writes persisted. Also sample sector
/// tears and reordering before each flush. Ring position 0 (64) is
/// before 63, so erasing both in physical order exposes Carol's grant.
fn every_cut_selects_an_authorized_root(mut d: SimDisk) {
    let mut replay = copy(&d);
    d.start_trace();
    rewind_62(&mut d).unwrap().verify(&mut copy(&d)).unwrap();
    let mut rng = Rng::new(73);
    for step in d.take_trace() {
        replay.replay(&step);
        let mut persisted = replay.power_cut(&mut rng);
        let cut = Pool::open(&mut persisted, Mode::ReadOnly)
            .unwrap()
            .last_commit();
        assert!(matches!(cut, 62 | 64), "torn cut selected {cut}");
        let cut = Pool::open(&mut replay, Mode::ReadOnly)
            .unwrap()
            .last_commit();
        assert!(matches!(cut, 62 | 64), "ordered cut selected {cut}");
    }
    assert_eq!(reader(&d).last_commit(), 62);
}

#[test]
fn rewind_keeps_the_head_across_a_wrapped_ring_until_revoked_grants_are_gone() {
    every_cut_selects_an_authorized_root(wrapped());
}

/// Model refused recent writes and a single timed head. Its twin is
/// a stale slot left by the same refusal (R40 if older than target).
fn timed_head(twin: u64) -> SimDisk {
    let mut d = wrapped();
    let t = crate::ring::RECENT_SLOTS + 1;
    for (copy, commit) in [(0, twin), (1, 64)] {
        let mut bytes = [0; BLOCK];
        d.read(
            slot_block(BLOCKS, copy, recent_pos(commit)) * PAGE,
            &mut bytes,
        )
        .unwrap();
        d.write(slot_block(BLOCKS, copy, t) * PAGE, &bytes).unwrap();
        d.write(slot_block(BLOCKS, copy, recent_pos(64)) * PAGE, &[0; BLOCK])
            .unwrap();
    }
    d.flush().unwrap();
    d
}

#[test]
fn rewind_defers_the_only_timed_head_even_when_it_must_cover_a_stale_twin() {
    every_cut_selects_an_authorized_root(timed_head(61));
}

#[test]
fn rewind_verifies_hidden_intermediate_slots_before_dropping_the_head() {
    let mut d = timed_head(63);
    // This copy of 63 does not count until its twin disappears. Even
    // a successful flush cannot establish its removal without readback.
    let t = crate::ring::RECENT_SLOTS + 1;
    d.lose_next_write_at = Some(slot_block(BLOCKS, 0, t) * PAGE);
    assert_eq!(rewind_62(&mut d).err(), Some(Uncertain));
    assert_eq!(reader(&d).last_commit(), 64);
}

#[test]
fn rewind_requires_the_same_target_identity_when_a_hidden_timed_copy_would_tie() {
    // When the sole head is superseded with 62, its twin also counts.
    // Accept an exact duplicate. A sealed, different slot under 62
    // must not be able to join the selection after this overwrite.
    let mut d = timed_head(62);
    every_cut_selects_an_authorized_root(copy(&d));
    let t = crate::ring::RECENT_SLOTS + 1;
    let off = slot_block(BLOCKS, 0, t) * PAGE;
    let mut bytes = [0; BLOCK];
    d.read(off, &mut bytes).unwrap();
    let mut slot = crate::format::Slot::decode(&bytes).unwrap();
    slot.time_ns += 1;
    d.write(off, &slot.encode().unwrap()).unwrap();
    d.flush().unwrap();
    assert_eq!(rewind_62(&mut d).err(), Some(Uncertain));
    assert_eq!(reader(&d).last_commit(), 64);
}

#[test]
fn rewind_never_attempts_the_head_when_the_intermediate_flush_fails() {
    let mut d = wrapped();
    d.fail_flush_after(0);
    d.start_attempts();
    assert_eq!(rewind_62(&mut d).err(), Some(Uncertain));
    let slot = |copy| Attempt::Write(slot_block(BLOCKS, copy, recent_pos(63)) * PAGE, BLOCK);
    assert_eq!(mutations(&mut d), [slot(0), slot(1), Attempt::Flush]);
    assert_eq!(reader(&d).last_commit(), 64);
}
