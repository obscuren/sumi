//! The installation record on disposable pools: format, refusal of pools
//! from before 6L-1, copy damage and repair, cuts and torn sectors during a
//! change, the trial selector and the provisioning boundary of rewind.
use super::*;
use crate::format::Slot;
use crate::format::history::fence_blocks;
use crate::format::install::INSTALL_INCOMPAT;
use crate::ring::{COPIES, RING_SLOTS, slot_block};
use crate::sim::{Attempt, Rng, SimDisk};
use crate::{FormatOptions, MIN_POOL_BYTES, Mode, Owner, VolumeKind};
use alloc::{format, vec::Vec};

const PAGE: u64 = BLOCK as u64;
const N: u64 = MIN_POOL_BYTES / PAGE;
const POOL: Guid = [0x11; 16];
const INSTALL: Guid = [0x49; 16];
const SYS: Guid = [0xA1; 16];
const TRY: Guid = [0xB2; 16];
const HOME: Guid = [0xC3; 16];
const PLACE: Place = Place {
    pool: POOL,
    blocks: N,
};
const ROOT: Owner = Owner {
    uid: 0,
    gid: 0,
    mode: 0o755,
};
const S: u64 = 1_000_000_000;
type P = Pool<SimDisk>;
type Copies = [Result<InstallRecord, DamageKind>; 2];

fn options(install_uuid: Guid) -> FormatOptions {
    FormatOptions {
        pool_uuid: POOL,
        device_uuid: [0x22; 16],
        install_uuid,
        now_ns: 1,
    }
}

/// A sealed system volume holding a manifest this system can try (6L-3b).
fn sealed(p: &mut P, name: &str, uuid: Guid) {
    let vol = p
        .create_volume(name, uuid, VolumeKind::Sealed, ROOT, 1)
        .unwrap();
    crate::pool::compat::put_manifest(
        p,
        vol,
        crate::pool::compat::this_manifest().encode().as_bytes(),
    );
}

fn fresh() -> P {
    Pool::format(SimDisk::new(MIN_POOL_BYTES), &options(INSTALL)).unwrap()
}

/// Two committed sealed systems (commit 1), `SYS` the default (generation 2).
fn systems() -> P {
    let mut p = fresh();
    sealed(&mut p, "sys", SYS);
    sealed(&mut p, "sys-next", TRY);
    assert_eq!(p.commit(S), Ok(1));
    p.set_default_system(SYS).unwrap();
    p
}

/// `consume_trial`'s answer as the trial's uuid.
fn consume<D: Disk>(p: &mut Pool<D>) -> Result<Option<Guid>, Error> {
    p.consume_trial().map(|t| t.map(|t| t.uuid()))
}

fn copies() -> [u64; 2] {
    PLACE.copies().unwrap()
}

fn on_disk(d: &mut SimDisk) -> Copies {
    copies().map(|at| {
        let mut b = [0; BLOCK];
        d.read(at * PAGE, &mut b)
            .map_err(|_| DamageKind::Unreadable)?;
        InstallRecord::decode(PLACE, at, &b)
    })
}

fn put(d: &mut SimDisk, at: u64, r: &InstallRecord) {
    d.write(at * PAGE, &r.encode(PLACE, at).unwrap()).unwrap();
    d.flush().unwrap();
}

fn writes(d: &mut SimDisk) -> usize {
    d.take_attempts()
        .iter()
        .filter(|a| !matches!(a, Attempt::Read(..)))
        .count()
}

fn only_reads(d: &mut SimDisk) {
    assert_eq!(writes(d), 0);
}

fn damaged(addr: u64, what: DamageKind) -> Option<OpenError> {
    Some(OpenError::Damaged(Damage {
        addr,
        what,
        vol: None,
        obj: None,
    }))
}

/// Rewrite every decodable slot of the given ring copies without `bit`.
fn strip(d: &mut SimDisk, bit: u64, rings: &[usize]) {
    for &copy in rings {
        for pos in 0..RING_SLOTS {
            let at = slot_block(N, copy, pos) * PAGE;
            let mut b = [0; BLOCK];
            d.read(at, &mut b).unwrap();
            if let Ok(mut slot) = Slot::decode(&b) {
                slot.incompat &= !bit;
                d.write(at, &slot.encode().unwrap()).unwrap();
            }
        }
    }
    d.flush().unwrap();
}

#[test]
fn format_sets_the_bit_and_seals_both_copies() {
    assert_eq!(
        Pool::format(SimDisk::new(MIN_POOL_BYTES), &options([0; 16])).err(),
        Some(Error::Invalid)
    );
    let mut p = fresh();
    let first = InstallRecord::initial(INSTALL);
    assert_eq!(p.install_record(), Some(first));
    assert_eq!(p.commit(S), Ok(1));
    let mut d = p.into_disk();
    assert_eq!(on_disk(&mut d), [Ok(first), Ok(first)]);
    let found = crate::ring::read_ring(&mut d, N).unwrap();
    assert_eq!(found.common_incompat & INSTALL_INCOMPAT, INSTALL_INCOMPAT);
    for copy in 0..COPIES {
        let mut b = [0; BLOCK];
        d.read(slot_block(N, copy, 1) * PAGE, &mut b).unwrap();
        assert_eq!(Slot::decode(&b).unwrap().incompat, 3);
    }
    d.start_attempts();
    let ro = Pool::open(&mut d, Mode::ReadOnly).unwrap();
    assert_eq!(ro.install_record(), Some(first));
    drop(ro);
    only_reads(&mut d);
    assert_eq!(
        Pool::open(&mut d, Mode::ReadWrite)
            .unwrap()
            .install_record(),
        Some(first)
    );
}

#[test]
fn a_pool_from_before_the_record_is_refused_untouched() {
    let mut p = fresh();
    assert_eq!(p.commit(S), Ok(1));
    let image = p.into_disk().image().to_vec();
    // As a pre-6L pool: no bit and nothing at either copy.
    let mut old = SimDisk::from_image(image.clone());
    strip(&mut old, INSTALL_INCOMPAT, &[0, 1]);
    for at in copies() {
        old.write(at * PAGE, &[0; BLOCK]).unwrap();
    }
    old.flush().unwrap();
    // The bit decides, not the record: a valid record without it is refused too.
    let mut stripped = SimDisk::from_image(image.clone());
    strip(&mut stripped, INSTALL_INCOMPAT, &[0, 1]);
    for d in [&mut old, &mut stripped] {
        let before = d.image().to_vec();
        d.start_attempts();
        for mode in [Mode::ReadOnly, Mode::ReadWrite] {
            assert_eq!(
                Pool::open(&mut *d, mode).err(),
                Some(OpenError::PredatesInstallRecord)
            );
            assert_eq!(
                Pool::open_at(&mut *d, 0, mode).err(),
                Some(OpenError::PredatesInstallRecord)
            );
        }
        only_reads(d);
        assert_eq!(d.image(), &before[..]);
    }
    let text = format!("{}", OpenError::PredatesInstallRecord);
    assert!(text.contains("predates the installation record"), "{text}");
    assert!(text.contains("must be recreated"), "{text}");
    assert!(text.contains("left untouched"), "{text}");
    // One ring without the bit is a contradiction, not an old pool.
    let mut mixed = SimDisk::from_image(image);
    strip(&mut mixed, INSTALL_INCOMPAT, &[1]);
    for mode in [Mode::ReadOnly, Mode::ReadWrite] {
        assert_eq!(
            Pool::open(&mut mixed, mode).err(),
            Some(OpenError::Unsupported)
        );
    }
}

#[test]
fn both_copies_bad_is_typed_damage_and_writes_nothing() {
    let mut d = systems().into_disk();
    let [a, b] = copies();
    d.corrupt(a * PAGE + 100, &[1]);
    d.fail_reads(b * PAGE, PAGE);
    d.start_attempts();
    for mode in [Mode::ReadOnly, Mode::ReadWrite] {
        assert_eq!(
            Pool::open(&mut d, mode).err(),
            damaged(a, DamageKind::Checksum)
        );
    }
    only_reads(&mut d);
}

#[test]
fn one_bad_copy_is_repaired_only_by_a_writable_open() {
    for which in 0..2 {
        for damage in 0..3 {
            let p = systems();
            let want = p.install_record().unwrap();
            let mut d = p.into_disk();
            let at = copies()[which];
            match damage {
                0 => d.corrupt(at * PAGE + 200, &[0x80]),
                1 => d.fail_reads(at * PAGE, PAGE),
                _ => put(&mut d, at, &InstallRecord::initial(INSTALL)),
            }
            d.start_attempts();
            let ro = Pool::open(&mut d, Mode::ReadOnly).unwrap();
            assert_eq!(ro.install_record(), Some(want));
            drop(ro);
            only_reads(&mut d);
            assert_ne!(on_disk(&mut d)[which], Ok(want));
            let mut rw = Pool::open(&mut d, Mode::ReadWrite).unwrap();
            assert_eq!(rw.install_record(), Some(want));
            let repaired: Vec<_> = rw
                .take_events()
                .into_iter()
                .filter(|e| matches!(e, Event::Repaired { addr } if copies().contains(addr)))
                .collect();
            assert_eq!(repaired, [Event::Repaired { addr: at }]);
            drop(rw);
            assert_eq!(on_disk(&mut d), [Ok(want), Ok(want)]);
        }
    }
}

#[test]
fn contradictory_copies_and_an_impossible_boundary_stop_every_open() {
    let p = systems();
    let want = p.install_record().unwrap();
    let image = p.into_disk().image().to_vec();
    let [a, b] = copies();
    let twin = InstallRecord {
        default_system: Some(TRY),
        ..want
    };
    let gap = InstallRecord {
        generation: want.generation + 2,
        ..want
    };
    for (other, what) in [(twin, DamageKind::Decode), (gap, DamageKind::Decode)] {
        let mut d = SimDisk::from_image(image.clone());
        put(&mut d, b, &other);
        d.start_attempts();
        for mode in [Mode::ReadOnly, Mode::ReadWrite] {
            assert_eq!(Pool::open(&mut d, mode).err(), damaged(a, what));
        }
        only_reads(&mut d);
    }
    // A provisioning boundary beyond the newest root contradicts the ring.
    let ahead = InstallRecord {
        provisioned: Some(2),
        ..want
    };
    let mut d = SimDisk::from_image(image);
    put(&mut d, a, &ahead);
    put(&mut d, b, &ahead);
    for mode in [Mode::ReadOnly, Mode::ReadWrite] {
        assert_eq!(
            Pool::open(&mut d, mode).err(),
            damaged(a, DamageKind::Decode)
        );
    }
}

#[test]
fn armed_to_consumed_survives_a_crash_and_never_starts_twice() {
    let mut p = systems();
    p.arm_trial(TRY).unwrap();
    assert_eq!(p.install_record().unwrap().trial, TrialState::Armed(TRY));
    assert_eq!(consume(&mut p), Ok(Some(TRY)));
    let d = p.into_disk();
    for seed in 0..8 {
        let mut q = Pool::open(d.power_cut(&mut Rng::new(seed)), Mode::ReadWrite).unwrap();
        let r = q.install_record().unwrap();
        assert_eq!(r.trial, TrialState::Consumed(TRY));
        assert_eq!(r.default_system, Some(SYS));
        q.disk_mut().start_attempts();
        assert_eq!(consume(&mut q), Ok(None));
        assert_eq!(writes(q.disk_mut()), 0);
    }
}

/// The armed pool's image, the armed record and what consuming it writes.
fn armed() -> (Vec<u8>, InstallRecord, InstallRecord) {
    let mut p = systems();
    p.arm_trial(TRY).unwrap();
    let armed = p.install_record().unwrap();
    let consumed = InstallRecord {
        generation: armed.generation + 1,
        trial: TrialState::Consumed(TRY),
        ..armed
    };
    (p.into_disk().image().to_vec(), armed, consumed)
}

#[test]
fn a_cut_at_any_write_of_a_change_leaves_one_whole_answer() {
    let (image, armed, consumed) = armed();
    // 0..=2: the disk goes at each write; 3: the first flush fails and the
    // power cut keeps the cached first copy whole, torn or not at all.
    for case in 0..=3u64 {
        for seed in 0..8 {
            let mut q = Pool::open(SimDisk::from_image(image.clone()), Mode::ReadWrite).unwrap();
            if case == 3 {
                q.disk_mut().fail_flush_after(0);
            } else {
                q.disk_mut().arm_cut_after(case);
            }
            let result = consume(&mut q);
            assert_eq!(result.is_ok(), case == 2, "case {case}");
            assert_eq!(q.is_failed(), result.is_err());
            if result.is_err() {
                assert_eq!(q.install_record(), Some(armed));
            }
            let cut = q.into_disk().power_cut(&mut Rng::new(seed));
            let mut r = Pool::open(cut, Mode::ReadWrite).unwrap();
            let got = r.install_record().unwrap();
            match case {
                0 => assert_eq!(got, armed),
                1 | 2 => assert_eq!(got, consumed),
                _ => assert!(got == armed || got == consumed),
            }
            assert_eq!(on_disk(r.disk_mut()), [Ok(got), Ok(got)]);
        }
    }
}

#[test]
fn every_torn_sector_subset_of_either_copy_converges() {
    let (image, armed, consumed) = armed();
    let [a, b] = copies();
    let mut first_new = SimDisk::from_image(image.clone());
    put(&mut first_new, a, &consumed);
    let first_new = first_new.image().to_vec();
    for (base, at, before) in [(&image, a, armed), (&first_new, b, consumed)] {
        let mut seen = [false; 2];
        for mask in 0..256u64 {
            let mut d = SimDisk::from_image(base.clone());
            d.write(at * PAGE, &consumed.encode(PLACE, at).unwrap())
                .unwrap();
            let torn = d.cut_single_write(mask);
            let mut q = Pool::open(torn, Mode::ReadWrite).unwrap();
            let got = q.install_record().unwrap();
            assert!(got == before || got == consumed, "mask {mask:#x}");
            if mask == 255 {
                assert_eq!(got, consumed);
            }
            seen[usize::from(got == consumed)] = true;
            assert_eq!(on_disk(q.disk_mut()), [Ok(got), Ok(got)]);
        }
        assert_eq!(seen, [before == armed, true]);
    }
}

#[test]
fn a_change_checks_then_writes_each_copy_in_order_and_reads_it_back() {
    let (image, _, consumed) = armed();
    let [a, b] = copies().map(|at| at * PAGE);
    let mut q = Pool::open(SimDisk::from_image(image), Mode::ReadWrite).unwrap();
    q.disk_mut().start_attempts();
    assert_eq!(consume(&mut q), Ok(Some(TRY)));
    let attempts = q.disk_mut().take_attempts();
    // The label and guards first (reads only), then exactly this.
    let first_copy = attempts
        .iter()
        .position(|op| *op == Attempt::Read(a, BLOCK))
        .unwrap();
    assert!(
        attempts[..first_copy]
            .iter()
            .all(|op| matches!(op, Attempt::Read(..)))
    );
    assert_eq!(
        attempts[first_copy..],
        [
            Attempt::Read(a, BLOCK),
            Attempt::Read(b, BLOCK),
            Attempt::Write(a, BLOCK),
            Attempt::Flush,
            Attempt::Read(a, BLOCK),
            Attempt::Write(b, BLOCK),
            Attempt::Flush,
            Attempt::Read(b, BLOCK),
            Attempt::Read(a, BLOCK),
        ]
    );
    let guards = fence_blocks(N).map(|at| Attempt::Read(at * PAGE, BLOCK));
    assert!(guards.iter().all(|g| attempts[..first_copy].contains(g)));
    assert_eq!(on_disk(q.disk_mut()), [Ok(consumed), Ok(consumed)]);
}

#[test]
fn a_refused_write_fails_the_pool_and_the_next_open_decides() {
    let (image, armed, consumed) = armed();
    for (which, want) in [(0, armed), (1, consumed)] {
        let mut q = Pool::open(SimDisk::from_image(image.clone()), Mode::ReadWrite).unwrap();
        q.disk_mut().fail_writes(copies()[which] * PAGE, PAGE);
        assert_eq!(consume(&mut q), Err(Error::Disk(DiskError::Io)));
        assert!(q.is_failed());
        assert_eq!(q.arm_trial(TRY), Err(Error::Failed));
        let durable = q.into_disk().image().to_vec();
        let mut r = Pool::open(SimDisk::from_image(durable), Mode::ReadWrite).unwrap();
        assert_eq!(r.install_record(), Some(want));
        assert_eq!(on_disk(r.disk_mut()), [Ok(want), Ok(want)]);
    }
}

#[test]
fn a_changed_copy_guard_or_exhausted_generation_refuses_before_writing() {
    let (image, armed, _) = armed();
    let [a, b] = copies();
    for case in 0..3 {
        let mut q = Pool::open(SimDisk::from_image(image.clone()), Mode::ReadWrite).unwrap();
        let d = q.disk_mut();
        match case {
            0 => put(d, b, &InstallRecord::initial(INSTALL)),
            1 => {
                d.write(fence_blocks(N)[1] * PAGE, &[7; BLOCK]).unwrap();
                d.flush().unwrap();
            }
            _ => {
                let top = InstallRecord {
                    generation: u64::MAX,
                    ..armed
                };
                put(d, a, &top);
                put(d, b, &top);
                q.install = Some(top);
            }
        }
        q.disk_mut().start_attempts();
        assert_eq!(consume(&mut q), Err(Error::ReadOnly), "case {case}");
        assert_eq!(writes(q.disk_mut()), 0);
        assert!(!q.is_failed());
    }
}

#[test]
fn trial_and_default_rules_refuse_without_writing() {
    let mut p = fresh();
    sealed(&mut p, "sys", SYS);
    p.create_volume("home", HOME, VolumeKind::File, ROOT, 1)
        .unwrap();
    assert_eq!(p.set_default_system(SYS), Err(Error::Busy));
    assert_eq!(p.mark_provisioned(), Err(Error::Busy));
    p.commit(S).unwrap();
    p.disk_mut().start_attempts();
    assert_eq!(p.set_default_system(HOME), Err(Error::Invalid));
    assert_eq!(p.set_default_system(TRY), Err(Error::NotFound));
    assert_eq!(p.arm_trial(SYS), Err(Error::NotFound));
    assert_eq!(p.promote_trial(), Err(Error::Invalid));
    assert_eq!(consume(&mut p), Ok(None));
    assert_eq!(writes(p.disk_mut()), 0);
    sealed(&mut p, "sys-next", TRY);
    p.commit(2 * S).unwrap();
    p.set_default_system(SYS).unwrap();
    p.disk_mut().start_attempts();
    assert_eq!(p.arm_trial(SYS), Err(Error::Invalid));
    assert_eq!(writes(p.disk_mut()), 0);
    p.arm_trial(TRY).unwrap();
    p.disk_mut().start_attempts();
    assert_eq!(p.arm_trial(TRY), Err(Error::Busy));
    assert_eq!(p.set_default_system(SYS), Err(Error::Busy));
    assert_eq!(p.promote_trial(), Err(Error::Invalid));
    assert_eq!(writes(p.disk_mut()), 0);
    assert_eq!(consume(&mut p), Ok(Some(TRY)));
    assert_eq!(p.set_default_system(TRY), Err(Error::Busy));
    assert_eq!(p.promote_trial(), Ok(TRY));
    let r = p.install_record().unwrap();
    assert_eq!(r.default_system, Some(TRY));
    assert_eq!(r.trial, TrialState::None);
    // Five publications from generation one; no refusal counted.
    assert_eq!(r.generation, 5);
    assert_eq!(r.install, INSTALL);
    // A consumed trial can be replaced by a new one.
    p.arm_trial(SYS).unwrap();
    assert_eq!(consume(&mut p), Ok(Some(SYS)));
    p.arm_trial(SYS).unwrap();
    assert_eq!(p.install_record().unwrap().trial, TrialState::Armed(SYS));
    let mut ro = Pool::open(p.into_disk(), Mode::ReadOnly).unwrap();
    assert_eq!(consume(&mut ro), Err(Error::ReadOnly));
    assert_eq!(ro.promote_trial(), Err(Error::ReadOnly));
    assert_eq!(ro.arm_trial(TRY), Err(Error::ReadOnly));
    assert_eq!(ro.set_default_system(SYS), Err(Error::ReadOnly));
    assert_eq!(ro.mark_provisioned(), Err(Error::ReadOnly));
}

#[test]
fn a_rewind_never_selects_a_root_older_than_provisioning() {
    let mut p = fresh();
    for i in 1..=4u8 {
        p.create_volume(&format!("v{i}"), [i; 16], VolumeKind::File, ROOT, 1)
            .unwrap();
        assert_eq!(p.commit(u64::from(i) * S), Ok(u64::from(i)));
        if i == 2 {
            assert!(p.rewind_eligible(0));
            assert_eq!(p.mark_provisioned(), Ok(2));
            assert_eq!(p.mark_provisioned(), Err(Error::Exists));
        }
    }
    assert!(!p.rewind_eligible(1) && p.rewind_eligible(2) && p.rewind_eligible(4));
    let mut d = p.into_disk();
    let before = d.image().to_vec();
    d.start_attempts();
    for commit in [0, 1] {
        assert_eq!(
            Pool::open_at(&mut d, commit, Mode::ReadWrite).err(),
            Some(OpenError::Ineligible)
        );
    }
    only_reads(&mut d);
    assert_eq!(d.image(), &before[..]);
    // Inspecting an older root is not a rewind.
    let mut old = Pool::open_at(&mut d, 1, Mode::ReadOnly).unwrap();
    assert!(old.volume("v2").unwrap().is_none());
    drop(old);
    // The boundary itself is eligible and survives the rewind.
    let mut at = Pool::open_at(&mut d, 2, Mode::ReadWrite).unwrap();
    assert_eq!(at.last_commit(), 2);
    assert!(at.volume("v3").unwrap().is_none());
    assert_eq!(at.install_record().unwrap().provisioned, Some(2));
    drop(at);
    assert_eq!(
        Pool::open_at(&mut d, 1, Mode::ReadWrite).err(),
        Some(OpenError::Ineligible)
    );
}

#[test]
fn a_rewind_cannot_revive_a_consumed_trial() {
    let mut p = systems();
    p.create_volume("v", HOME, VolumeKind::File, ROOT, 1)
        .unwrap();
    assert_eq!(p.commit(2 * S), Ok(2));
    p.arm_trial(TRY).unwrap();
    assert_eq!(consume(&mut p), Ok(Some(TRY)));
    p.create_volume("w", [0xD4; 16], VolumeKind::File, ROOT, 1)
        .unwrap();
    assert_eq!(p.commit(3 * S), Ok(3));
    let mut q = Pool::open_at(p.into_disk(), 1, Mode::ReadWrite).unwrap();
    assert_eq!(q.last_commit(), 1);
    assert_eq!(q.install_record().unwrap().trial, TrialState::Consumed(TRY));
    assert_eq!(consume(&mut q), Ok(None));
}

// 6M-3: the fresh-install state.

fn fresh_install() -> P {
    Pool::format_fresh_install(SimDisk::new(MIN_POOL_BYTES), &options(INSTALL)).unwrap()
}

#[test]
fn format_fresh_install_sets_only_the_flag() {
    assert_eq!(
        Pool::format_fresh_install(SimDisk::new(MIN_POOL_BYTES), &options([0; 16])).err(),
        Some(Error::Invalid)
    );
    let mut p = fresh_install();
    let first = InstallRecord::initial_fresh(INSTALL);
    assert_eq!(
        first,
        InstallRecord {
            fresh: true,
            ..InstallRecord::initial(INSTALL)
        }
    );
    assert_eq!(p.install_record(), Some(first));
    assert!(p.awaiting_first_administrator());
    assert_eq!(p.commit(S), Ok(1));
    let mut d = p.into_disk();
    assert_eq!(on_disk(&mut d), [Ok(first), Ok(first)]);
    for mode in [Mode::ReadOnly, Mode::ReadWrite] {
        let q = Pool::open(&mut d, mode).unwrap();
        assert_eq!(q.install_record(), Some(first));
        assert!(q.awaiting_first_administrator());
    }
    // A plain format is never fresh.
    let plain = fresh();
    assert!(!plain.install_record().unwrap().fresh);
    assert!(!plain.awaiting_first_administrator());
}

#[test]
fn mark_provisioned_clears_fresh_in_one_change() {
    let mut p = fresh_install();
    sealed(&mut p, "sys", SYS);
    assert_eq!(p.commit(S), Ok(1));
    p.set_default_system(SYS).unwrap();
    // Setting the default keeps the fresh state.
    assert!(p.awaiting_first_administrator());
    let before = p.install_record().unwrap();
    let mut d = p.into_disk();
    d.start_attempts();
    let mut p = Pool::open(&mut d, Mode::ReadWrite).unwrap();
    assert_eq!(p.mark_provisioned(), Ok(1));
    let after = p.install_record().unwrap();
    assert_eq!(
        after,
        InstallRecord {
            generation: before.generation + 1,
            provisioned: Some(1),
            fresh: false,
            ..before
        }
    );
    assert!(!p.awaiting_first_administrator());
    assert_eq!(p.mark_provisioned(), Err(Error::Exists));
    drop(p);
    assert_eq!(on_disk(&mut d), [Ok(after), Ok(after)]);
}

#[test]
fn a_cut_while_marking_a_fresh_pool_leaves_fresh_or_provisioned() {
    let mut p = fresh_install();
    sealed(&mut p, "sys", SYS);
    assert_eq!(p.commit(S), Ok(1));
    p.set_default_system(SYS).unwrap();
    let before = p.install_record().unwrap();
    let after = InstallRecord {
        generation: before.generation + 1,
        provisioned: Some(1),
        fresh: false,
        ..before
    };
    let image = p.into_disk().image().to_vec();
    // Cases 0–2: a cut after that many writes; 3: the first flush fails; 4: the first copy is
    // flushed (durable) and the second copy's flush fails, so the cut leaves it unflushed or
    // torn.
    for case in 0..=4u64 {
        for seed in 0..8 {
            let mut q = Pool::open(SimDisk::from_image(image.clone()), Mode::ReadWrite).unwrap();
            if case == 3 {
                q.disk_mut().fail_flush_after(0);
            } else if case == 4 {
                q.disk_mut().fail_flush_after(1);
            } else {
                q.disk_mut().arm_cut_after(case);
            }
            let result = q.mark_provisioned();
            assert_eq!(result.is_ok(), case == 2, "case {case}");
            if result.is_err() {
                assert_eq!(q.install_record(), Some(before));
            }
            let cut = q.into_disk().power_cut(&mut Rng::new(seed));
            let mut r = Pool::open(cut, Mode::ReadWrite).unwrap();
            let got = r.install_record().unwrap();
            match case {
                0 => assert_eq!(got, before),
                1 | 2 | 4 => assert_eq!(got, after, "case {case} seed {seed}"),
                _ => assert!(got == before || got == after),
            }
            // Never both, never neither.
            assert_ne!(
                got.fresh,
                got.provisioned.is_some(),
                "case {case} seed {seed}"
            );
            assert_eq!(on_disk(r.disk_mut()), [Ok(got), Ok(got)]);
        }
    }
}

#[test]
fn nothing_sets_fresh_again() {
    // Every record change after provisioning, and every rewind, keeps it clear.
    let mut p = fresh_install();
    sealed(&mut p, "sys", SYS);
    sealed(&mut p, "sys-next", TRY);
    crate::pool::compat::put_accounts(&mut p);
    assert_eq!(p.commit(S), Ok(1));
    p.set_default_system(SYS).unwrap();
    assert_eq!(p.mark_provisioned(), Ok(1));
    fn clear<D: Disk>(p: &Pool<D>) {
        assert!(!p.install_record().unwrap().fresh);
    }
    p.create_volume("v", HOME, VolumeKind::File, ROOT, 1)
        .unwrap();
    assert_eq!(p.commit(2 * S), Ok(2));
    p.arm_trial(TRY).unwrap();
    clear(&p);
    assert_eq!(consume(&mut p), Ok(Some(TRY)));
    clear(&p);
    p.promote_trial().unwrap();
    clear(&p);
    p.arm_trial(SYS).unwrap();
    clear(&p);
    p.discard_trial().unwrap();
    clear(&p);
    p.set_default_system(SYS).unwrap();
    clear(&p);
    assert_eq!(p.mark_provisioned(), Err(Error::Exists));
    clear(&p);
    let mut d = p.into_disk();
    // A read-only look at the root from before provisioning shows the
    // record as it is now: the record is in no tree.
    let old = Pool::open_at(&mut d, 0, Mode::ReadOnly).unwrap();
    assert_eq!(old.install_record().unwrap().provisioned, Some(1));
    clear(&old);
    drop(old);
    // A writable rewind to the boundary keeps the record as it is.
    let at = Pool::open_at(&mut d, 1, Mode::ReadWrite).unwrap();
    clear(&at);
    assert_eq!(at.install_record().unwrap().provisioned, Some(1));
}

#[test]
fn a_fresh_pool_refuses_every_writable_rewind() {
    let mut p = fresh_install();
    for i in 1..=3u8 {
        p.create_volume(&format!("v{i}"), [i; 16], VolumeKind::File, ROOT, 1)
            .unwrap();
        assert_eq!(p.commit(u64::from(i) * S), Ok(u64::from(i)));
    }
    let mut d = p.into_disk();
    let before = d.image().to_vec();
    d.start_attempts();
    for commit in [0, 1, 2] {
        assert_eq!(
            Pool::open_at(&mut d, commit, Mode::ReadWrite).err(),
            Some(OpenError::Ineligible),
            "commit {commit}"
        );
    }
    only_reads(&mut d);
    assert_eq!(d.image(), &before[..]);
    // Reading an older root is no rewind, and the newest opens writable.
    let mut old = Pool::open_at(&mut d, 1, Mode::ReadOnly).unwrap();
    assert!(old.volume("v2").unwrap().is_none());
    assert_eq!(
        old.rewind_refusal().map(|r| r.awaiting_first_administrator),
        Some(true)
    );
    drop(old);
    let newest = Pool::open_at(&mut d, 3, Mode::ReadWrite).unwrap();
    assert!(newest.awaiting_first_administrator());
    assert_eq!(newest.rewind_refusal(), None);
    drop(newest);
    // Once provisioned, the boundary alone decides.
    let mut q = Pool::open(&mut d, Mode::ReadWrite).unwrap();
    assert_eq!(q.mark_provisioned(), Ok(3));
    drop(q);
    assert_eq!(
        Pool::open_at(&mut d, 2, Mode::ReadWrite).err(),
        Some(OpenError::Ineligible)
    );
    // A plain pool, never fresh, with no boundary rewinds as before.
    let mut plain = fresh();
    plain
        .create_volume("v1", [1; 16], VolumeKind::File, ROOT, 1)
        .unwrap();
    assert_eq!(plain.commit(S), Ok(1));
    plain
        .create_volume("v2", [2; 16], VolumeKind::File, ROOT, 1)
        .unwrap();
    assert_eq!(plain.commit(2 * S), Ok(2));
    let at = Pool::open_at(plain.into_disk(), 1, Mode::ReadWrite).unwrap();
    assert_eq!(at.last_commit(), 1);
}
