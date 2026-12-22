//! Real, provisioned revision-6 disks and a synthetic pinned payload.
//! The default is sealed and attached but deliberately lacks boot files.

use super::*;
use crate::{
    FormatOptions, MIN_POOL_BYTES, NAMED_SYSTEM, SystemArch, TrialState,
    pool::compat::{put_accounts, this_manifest},
    sim::{Attempt, Rng, SimDisk},
};
use sumi_install::{Arch, Identity};

const DEFAULT: Guid = [1; 16];
const NEW: Guid = [2; 16];
const OPTIONS: FormatOptions = FormatOptions {
    pool_uuid: [3; 16],
    device_uuid: [4; 16],
    install_uuid: [5; 16],
    now_ns: 1,
};

fn installed() -> Pool<SimDisk> {
    installed_at(MIN_POOL_BYTES)
}

fn installed_at(bytes: u64) -> Pool<SimDisk> {
    let mut p = Pool::format(SimDisk::new(bytes), &OPTIONS).unwrap();
    put_accounts(&mut p);
    p.create_volume(NAMED_SYSTEM, DEFAULT, VolumeKind::Sealed, DIR, 1)
        .unwrap();
    let home = p.volume("home/alice").unwrap().unwrap();
    let note = p
        .create(home, ROOT_OBJ, b"note", ObjKind::File, DIR, 1)
        .unwrap();
    p.write(home, note, 0, b"before", 1).unwrap();
    p.commit(1).unwrap();
    p.set_default_system(DEFAULT).unwrap();
    p.mark_provisioned().unwrap();
    p
}

fn media(system: &[u8]) -> Manifest {
    let identity = Identity {
        arch: Arch::from_name(SystemArch::this().unwrap().name()).unwrap(),
        label: "recovery test".into(),
    };
    Manifest::new(
        identity,
        alloc::vec![
            Entry::of("bin/program", 0o755, &alloc::vec![3; WINDOW+17]),
            Entry::of("bin/tool", 0o755, b""),
            Entry::of("etc/system", 0o644, system),
        ],
    )
    .unwrap()
}

fn read(entry: &Entry, offset: u64, out: &mut [u8]) -> bool {
    if out.is_empty() {
        return entry.size == offset;
    }
    if entry.path == "etc/system" {
        out.copy_from_slice(this_manifest().encode().as_bytes());
    } else {
        out.fill(3);
    }
    true
}

fn copy(d: &SimDisk) -> SimDisk {
    SimDisk::from_image(d.image().to_vec())
}

fn plan(d: &mut SimDisk, m: &Manifest) -> Result<ReinstallPlan, ReinstallError> {
    let p = Pool::open(copy(d), Mode::ReadOnly).unwrap();
    p.prepare_reinstall(d, m, this_manifest().encode().as_bytes(), NEW)
}

#[test]
fn one_verified_sealed_volume_and_only_an_armed_trial() {
    let mut d = installed().into_disk();
    let m = media(this_manifest().encode().as_bytes());
    let receipt = plan(&mut d, &m)
        .unwrap()
        .execute(&mut d, &m, 2, read)
        .unwrap();
    receipt.verify(&mut copy(&d), &m).unwrap();
    let mut p = Pool::open(d, Mode::ReadWrite).unwrap();
    let record = p.install_record().unwrap();
    assert_eq!(record.default_system, Some(DEFAULT));
    assert_eq!(record.trial, TrialState::Armed(NEW));
    assert_eq!(record.provisioned, Some(1));
    assert_eq!(p.system_to_serve(None).unwrap().uuid, DEFAULT);
    let active = p.consume_trial().unwrap().unwrap();
    assert_eq!(p.system_to_serve(Some(&active)).unwrap().uuid, NEW);
    assert!(p.consume_trial().unwrap().is_none());
    assert_eq!(p.system_to_serve(None).unwrap().uuid, DEFAULT);
    assert_eq!(p.promote_trial(), Ok(NEW));
    assert_eq!(p.system_to_serve(None).unwrap().uuid, NEW);
}

fn mutations(disk: &mut SimDisk) -> alloc::vec::Vec<Attempt> {
    disk.take_attempts()
        .into_iter()
        .filter(|a| !matches!(a, Attempt::Read(..)))
        .collect()
}

#[test]
fn no_write_on_unsupported_schema_wrong_arch_or_unknown_data() {
    let mut system = this_manifest();
    let mut d = installed().into_disk();
    let p = Pool::open(copy(&d), Mode::ReadOnly).unwrap();
    d.start_attempts();
    system.data += 1;
    let bad = system.encode();
    for bytes in [bad.as_bytes(), b"sumi system manifest 3\n"] {
        let m = media(bytes);
        assert_eq!(
            p.prepare_reinstall(&mut d, &m, bytes, NEW).err(),
            Some(Incompatible)
        );
    }
    let bytes = this_manifest().encode();
    let m = media(bytes.as_bytes());
    assert_eq!(
        p.prepare_reinstall(&mut d, &m, bad.as_bytes(), NEW).err(),
        Some(Media)
    );
    let mut identity = m.identity().clone();
    identity.arch = match identity.arch {
        Arch::Aarch64 => Arch::X86_64,
        Arch::X86_64 => Arch::Aarch64,
    };
    let other = Manifest::new(identity, m.entries().to_vec()).unwrap();
    assert_eq!(plan(&mut d, &other).err(), Some(Incompatible));
    let q = plan(&mut d, &m).unwrap();
    assert_eq!(q.execute(&mut d, &other, 2, read).err(), Some(Media));
    assert!(mutations(&mut d).is_empty());

    for change in 0..3 {
        let mut p = installed();
        match change {
            0 => {
                let v = p.volume("service/accountd").unwrap().unwrap();
                p.unlink(v, ROOT_OBJ, b"group", 2).unwrap();
            }
            1 => {
                p.create_volume(
                    "service/future",
                    [9; 16],
                    VolumeKind::Service,
                    Owner { mode: 0o700, ..DIR },
                    2,
                )
                .unwrap();
            }
            _ => {
                let home = p.volume("home/alice").unwrap().unwrap();
                p.remove_volume(home).unwrap();
            }
        }
        p.commit(2).unwrap();
        let mut d = p.into_disk();
        d.start_attempts();
        assert!(plan(&mut d, &m).is_err());
        assert!(mutations(&mut d).is_empty());
    }
}

#[test]
fn refuses_missing_or_ambiguous_defaults_and_unresolved_trials() {
    let m = media(this_manifest().encode().as_bytes());
    for change in 0..5 {
        let mut p = installed();
        match change {
            0 => {
                p.publish_install(|r| {
                    Ok(crate::InstallRecord {
                        default_system: None,
                        ..*r
                    })
                })
                .unwrap();
            }
            1 => {
                p.publish_install(|r| {
                    Ok(crate::InstallRecord {
                        default_system: Some([10; 16]),
                        ..*r
                    })
                })
                .unwrap();
            }
            2 => {
                p.create_volume("duplicate", DEFAULT, VolumeKind::Sealed, DIR, 2)
                    .unwrap();
                p.commit(2).unwrap();
            }
            3 | 4 => {
                let id = [10; 16];
                let v = p
                    .create_volume(&staged_system_name(&id), id, VolumeKind::Sealed, DIR, 2)
                    .unwrap();
                crate::pool::compat::put_manifest(&mut p, v, this_manifest().encode().as_bytes());
                p.commit(2).unwrap();
                p.arm_trial(id).unwrap();
                if change == 4 {
                    p.consume_trial().unwrap().unwrap();
                }
            }
            _ => unreachable!(),
        }
        let mut d = p.into_disk();
        d.start_attempts();
        assert_eq!(plan(&mut d, &m).err(), Some(Refused));
        assert!(mutations(&mut d).is_empty());
    }
}

#[test]
fn stale_exclusive_open_or_a_damaged_payload_never_mutates_the_disk() {
    let m = media(this_manifest().encode().as_bytes());
    let mut d = installed().into_disk();
    for change in 0..4 {
        let q = plan(&mut d, &m).unwrap();
        let mut target = copy(&d);
        if change == 0 {
            let mut p = Pool::open(&mut target, Mode::ReadWrite).unwrap();
            p.commit(2).unwrap();
        } else if change == 1 {
            target.corrupt(77 * BLOCK as u64, &[1]);
        }
        target.start_attempts();
        let result = q.execute(&mut target, &m, 3, |entry, at, buf| {
            assert!(change >= 2);
            if change == 2 && at == 0 {
                buf.fill(0);
                return true;
            }
            if change == 3 && at > 0 {
                return false;
            }
            read(entry, at, buf)
        });
        assert_eq!(result.err(), Some(if change < 2 { Refused } else { Media }));
        assert!(mutations(&mut target).is_empty());
    }
}

#[test]
fn room_includes_ordinary_reserves_without_spending_protected_capacity() {
    let mut p = installed();
    let home = p.volume("home/alice").unwrap().unwrap();
    let m = media(this_manifest().encode().as_bytes());
    // Find a claim that fits now, but would spend this home's guarantee.
    let mut bare = copy(p.store.disk_mut());
    p.set_limits(
        home,
        crate::quota::Limits {
            reserve: 4 << 20,
            ..Default::default()
        },
        2,
    )
    .unwrap();
    let mut d = p.into_disk();
    d.start_attempts();
    let mut refused = false;
    for mib in 1..32 {
        let mut entries = m.entries().to_vec();
        entries[0].size = mib << 20;
        let candidate = Manifest::new(m.identity().clone(), entries).unwrap();
        if plan(&mut bare, &candidate).is_ok() && plan(&mut d, &candidate).err() == Some(NoSpace) {
            refused = true;
            break;
        }
    }
    assert!(refused);
    let mut entries = m.entries().to_vec();
    entries[0].size = u64::MAX - 512;
    let huge = Manifest::new(m.identity().clone(), entries).unwrap();
    assert_eq!(plan(&mut d, &huge).err(), Some(NoSpace));
    assert!(mutations(&mut d).is_empty());
}

#[test]
fn a_medium_change_before_each_publication_phase_stops_at_that_boundary() {
    let m = media(this_manifest().encode().as_bytes());
    for phase in 0..3 {
        let mut d = installed().into_disk();
        let q = plan(&mut d, &m).unwrap();
        d.start_attempts();
        let mut checks = 0;
        let result = q.execute(&mut d, &m, 2, |entry, at, buf| {
            if buf.is_empty() {
                checks += 1;
                return checks <= phase;
            }
            read(entry, at, buf)
        });
        assert_eq!(
            result.err(),
            Some(match phase {
                0 => Media,
                1 => Uncertain(ReinstallStep::Blocks),
                _ => Uncertain(ReinstallStep::System),
            })
        );
        assert_eq!(checks, phase + 1);
        let writes = mutations(&mut d);
        assert_eq!(writes.is_empty(), phase == 0);
        let p = Pool::open(d, Mode::ReadOnly).unwrap();
        assert_eq!(p.last_commit(), if phase == 2 { 2 } else { 1 });
        assert_eq!(p.install_record().unwrap().trial, TrialState::None);
    }
}

#[test]
fn cuts_expose_only_the_original_or_a_complete_system_and_never_promote() {
    let m = media(this_manifest().encode().as_bytes());
    let mut disk = installed().into_disk();
    let mut replay = copy(&disk);
    let q = plan(&mut disk, &m).unwrap();
    disk.start_trace();
    drop(q.execute(&mut disk, &m, 2, read).unwrap());
    let mut seen = [false; 3];
    for step in disk.take_trace() {
        replay.replay(&step);
        let mut cut = replay.power_cut(&mut Rng::new(73));
        let mut p = Pool::open(&mut cut, Mode::ReadOnly).unwrap();
        let r = p.install_record().unwrap();
        assert_eq!(r.default_system, Some(DEFAULT));
        assert_eq!(r.provisioned, Some(1));
        assert_eq!(p.system_to_serve(None).unwrap().uuid, DEFAULT);
        let v = p.volume(&staged_system_name(&NEW)).unwrap();
        match (p.last_commit(), v, r.trial) {
            (1, None, TrialState::None) => seen[0] = true,
            (2, Some(vol), trial) => {
                match trial {
                    TrialState::None => seen[1] = true,
                    TrialState::Armed(NEW) => seen[2] = true,
                    _ => panic!("unexpected trial {trial:?}"),
                }
                assert_eq!(p.system_volume(NEW).unwrap(), vol);
                assert!(p.compatibility(vol).is_ok());
                let bin = p.lookup(vol, ROOT_OBJ, b"bin").unwrap().unwrap();
                let file = p.lookup(vol, bin, b"program").unwrap().unwrap();
                let mut bytes = alloc::vec![0;WINDOW+17];
                assert_eq!(p.read(vol, file, 0, &mut bytes).unwrap(), bytes.len());
                assert!(bytes.iter().all(|b| *b == 3));
            }
            other => panic!("unexpected selection {other:?}"),
        }
        drop(p);
        // Another interruption during normal stale-selector repair can
        // never arm a missing volume or discard the original default.
        cut.arm_cut_after(1);
        drop(Pool::open(&mut cut, Mode::ReadWrite));
        let again = Pool::open(cut.power_cut(&mut Rng::new(17)), Mode::ReadOnly).unwrap();
        assert_eq!(again.install_record(), Some(r));
    }
    assert!(seen.into_iter().all(|yes| yes));
}

/// Model an extent becoming unreadable between slot publication
/// (the second flush) and independent verification of the new files.
struct LosePayload {
    disk: SimDisk,
    payload: u64,
    flushes: u32,
}

impl Disk for LosePayload {
    fn size(&self) -> u64 {
        self.disk.size()
    }

    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), crate::DiskError> {
        if self.flushes >= 2 && off == self.payload {
            return Err(crate::DiskError::Io);
        }
        self.disk.read(off, buf)
    }

    fn write(&mut self, off: u64, data: &[u8]) -> Result<(), crate::DiskError> {
        self.disk.write(off, data)
    }

    fn flush(&mut self) -> Result<(), crate::DiskError> {
        self.disk.flush()?;
        self.flushes += 1;
        Ok(())
    }
}

#[test]
fn failed_flush_or_silent_loss_cannot_be_reported_as_verified() {
    let m = media(this_manifest().encode().as_bytes());
    let mut d = installed().into_disk();
    for (phase, last) in [
        (0, ReinstallStep::Inputs),
        (1, ReinstallStep::Blocks),
        (2, ReinstallStep::System),
        (3, ReinstallStep::System),
    ] {
        let q = plan(&mut d, &m).unwrap();
        let mut fault = copy(&d);
        fault.fail_flush_after(phase);
        fault.start_attempts();
        assert_eq!(
            q.execute(&mut fault, &m, 2, read).err(),
            Some(Uncertain(last))
        );
        let writes = mutations(&mut fault);
        assert_eq!(
            writes.iter().filter(|a| **a == Attempt::Flush).count() as u64,
            phase + 1
        );
        assert_eq!(writes.last(), Some(&Attempt::Flush));
    }

    let mut control = copy(&d);
    let q = plan(&mut control, &m).unwrap();
    control.start_attempts();
    let receipt = q.execute(&mut control, &m, 2, read).unwrap();
    let writes = mutations(&mut control);
    let payload = writes
        .iter()
        .find_map(|op| match op {
            Attempt::Write(off, WINDOW) => Some(*off),
            _ => None,
        })
        .unwrap();
    // Only the cold file read fails. Both the block and the slot
    // readbacks succeeded, but no selector write can be justified.
    let mut unreadable = LosePayload {
        disk: copy(&d),
        payload,
        flushes: 0,
    };
    let q = plan(&mut d, &m).unwrap();
    assert_eq!(
        q.execute(&mut unreadable, &m, 2, read).err(),
        Some(Uncertain(ReinstallStep::Commit))
    );
    assert_eq!(unreadable.flushes, 2);
    let p = Pool::open(unreadable.disk, Mode::ReadOnly).unwrap();
    assert_eq!(p.install_record().unwrap().trial, TrialState::None);

    // A read-only reopen is independent of every previous readback.
    control.corrupt(payload, &[1]);
    assert_eq!(
        receipt.verify(&mut control, &m),
        Err(Uncertain(ReinstallStep::Trial))
    );
    for (at, last) in [
        (payload, ReinstallStep::Inputs),
        (
            crate::ring::slot_block(MIN_POOL_BYTES / BLOCK as u64, 0, crate::ring::recent_pos(2))
                * BLOCK as u64,
            ReinstallStep::Blocks,
        ),
        (77 * BLOCK as u64, ReinstallStep::System),
    ] {
        let q = plan(&mut d, &m).unwrap();
        let mut fault = copy(&d);
        fault.lose_next_write_at = Some(at);
        assert_eq!(
            q.execute(&mut fault, &m, 2, read).err(),
            Some(Uncertain(last))
        );
        let p = Pool::open(fault, Mode::ReadOnly).unwrap();
        assert_eq!(p.install_record().unwrap().trial, TrialState::None);
    }
}

#[test]
fn account_bytes_apps_service_files_home_and_snapshot_survive_a_trial_write() {
    let mut p = installed();
    let home = p.volume("home/alice").unwrap().unwrap();
    let note = p.lookup(home, ROOT_OBJ, b"note").unwrap().unwrap();
    let apps = p
        .create_volume("applications", [7; 16], VolumeKind::File, DIR, 2)
        .unwrap();
    let app = p
        .create(apps, ROOT_OBJ, b"edit", ObjKind::File, DIR, 2)
        .unwrap();
    p.write(apps, app, 0, b"app", 2).unwrap();
    let service = p
        .create_volume(
            "service/appd",
            [8; 16],
            VolumeKind::Service,
            Owner { mode: 0o700, ..DIR },
            2,
        )
        .unwrap();
    let uid = p
        .create(service, ROOT_OBJ, b"1000", ObjKind::Dir, DIR, 2)
        .unwrap();
    let name = alloc::format!("state-{}", "1".repeat(64));
    let state = p
        .create(
            service,
            uid,
            name.as_bytes(),
            ObjKind::Dir,
            Owner { mode: 0o700, ..DIR },
            2,
        )
        .unwrap();
    let doc = p
        .create(service, state, b"record", ObjKind::File, DIR, 2)
        .unwrap();
    p.write(service, doc, 0, b"state", 2).unwrap();
    p.commit(2).unwrap();
    let saved = p
        .create_snapshot_set(
            crate::SnapshotRequest {
                principal: 1000,
                set: [9; 16],
                members: &[home],
                kind: crate::SnapshotKind::Manual,
                label: b"personal",
                utc_ns: Some(3),
                bucket: 0,
            },
            3,
            || Ok([10; 16]),
        )
        .unwrap();
    let snapshot = saved.members[0];
    let expected = p.data_identity().unwrap();
    let volumes = p.volumes().unwrap();
    let mut d = p.into_disk();
    let m = media(this_manifest().encode().as_bytes());
    let q = plan(&mut d, &m).unwrap();
    q.execute(&mut d, &m, 4, read)
        .unwrap()
        .verify(&mut copy(&d), &m)
        .unwrap();
    let mut p = Pool::open(d, Mode::ReadWrite).unwrap();
    let once = p.consume_trial().unwrap().unwrap();
    assert_eq!(p.system_to_serve(Some(&once)).unwrap().uuid, NEW);
    assert_eq!(p.volumes().unwrap().len(), volumes.len() + 1);
    for v in volumes {
        assert!(p.volumes().unwrap().contains(&v));
    }
    let mut bytes = [0; 6];
    assert_eq!(p.read(home, note, 0, &mut bytes), Ok(6));
    assert_eq!(&bytes, b"before");
    p.write(home, note, 0, b"during", 5).unwrap();
    p.commit(5).unwrap();
    p.discard_trial().unwrap();
    let mut p = Pool::open(p.into_disk(), Mode::ReadOnly).unwrap();
    assert_eq!(p.system_to_serve(None).unwrap().uuid, DEFAULT);
    assert!(p.data_identity().unwrap() == expected);
    assert_eq!(p.read(home, note, 0, &mut bytes), Ok(6));
    assert_eq!(&bytes, b"during");
    let rd = p.open_snapshot(snapshot).unwrap();
    assert_eq!(p.snapshot_read(&rd, note, 0, &mut bytes), Ok(6));
    assert_eq!(&bytes, b"before");
    assert_eq!(p.read(apps, app, 0, &mut bytes), Ok(3));
    assert_eq!(&bytes[..3], b"app");
    assert_eq!(p.read(service, doc, 0, &mut bytes), Ok(5));
    assert_eq!(&bytes[..5], b"state");
}

#[test]
fn desktop_sized_transaction_streams_whole_windows_without_a_partial_commit() {
    // Match the shape of the two desktop builds. Keep the fixture small
    // enough to run without a guest or the real system binaries.
    let system = this_manifest().encode();
    let mut entries = alloc::vec![Entry::of("etc/system", 0o644, system.as_bytes())];
    let mut program = Entry::of("bin/main", 0o755, &alloc::vec![3;4<<20]);
    entries.push(program.clone());
    program = Entry::of("", 0o644, &alloc::vec![3;36<<10]);
    for i in 0..385 {
        program.path = alloc::format!("share/{}/{}", i % 20, i);
        entries.push(program.clone());
    }
    let identity = media(system.as_bytes()).identity().clone();
    let m = Manifest::new(identity, entries).unwrap();
    let mut d = installed_at(80 << 20).into_disk();
    let q = plan(&mut d, &m).unwrap();
    let reservation = q.required_bytes();
    assert!(reservation > m.total_size() && reservation <= STAGING_LIMIT);
    let r = q.execute(&mut d, &m, 2, read).unwrap();
    r.verify(&mut d, &m).unwrap();
    let p = Pool::open(d, Mode::ReadOnly).unwrap();
    assert_eq!(p.last_commit(), 2);
}
