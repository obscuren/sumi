//! Preserving reinstall on a synthetic disk (S08). These helpers never
//! modify their inputs. Reopen source.img after each guest stops, using
//! disk.img for the independent original account and system records.
//! An injected failure produces a different image, failed.img.

#[path = "journey.rs"]
mod journey;

use super::*;

const HOME: &str = "home/shelltest";
const NOTE: &[u8] = b"before-reinstall";
const OLD: &[u8] = b"first edition";
const LIVE: &[u8] = b"later edition";
const SNAPSHOT: Guid = [0x99; 16];

fn volume(p: &mut Image, name: &str) -> VolId {
    p.volume(name).unwrap().unwrap()
}

fn contents(p: &mut Image, v: VolId, name: &[u8]) -> Vec<u8> {
    let obj = lookup(p, v, ROOT_OBJ, name);
    read_file(p, v, obj)
}

/// Match the ordinary bad-system boot fixture. The sealed volume still
/// resolves, but init cannot parse its configuration for the second stage.
fn damage(p: &mut Image, vol: VolId) {
    let etc = lookup(p, vol, ROOT_OBJ, b"etc");
    let file = lookup(p, vol, etc, b"services.conf");
    assert!(std::str::from_utf8(&read_file(p, vol, file)).is_ok());
    write_file(p, vol, file, &[0xff]);
    p.commit(NOW).unwrap();
}

pub(super) fn seed(mut p: Image, state: &str) {
    let home = volume(&mut p, HOME);
    let st = p.stat(home, ROOT_OBJ).unwrap();
    let note = p
        .create(
            home,
            ROOT_OBJ,
            NOTE,
            ObjKind::File,
            Owner {
                uid: st.uid,
                gid: st.gid,
                mode: 0o600,
            },
            NOW,
        )
        .unwrap();
    write_file(&mut p, home, note, OLD);
    let apps = volume(&mut p, "applications");
    let marker = p
        .create(apps, ROOT_OBJ, b"custom.txt", ObjKind::File, ROOT, NOW)
        .unwrap();
    write_file(&mut p, apps, marker, b"installed separately");
    let accounts = volume(&mut p, "service/accountd");
    if state != "journey"
        && p.lookup(accounts, ROOT_OBJ, b"last-login")
            .unwrap()
            .is_none()
    {
        let log = p
            .create(
                accounts,
                ROOT_OBJ,
                b"last-login",
                ObjKind::File,
                Owner {
                    mode: 0o600,
                    ..ROOT
                },
                NOW,
            )
            .unwrap();
        write_file(&mut p, accounts, log, b"SLH1\0");
    }
    p.commit(NOW).unwrap();
    p.create_snapshot_set(
        SnapshotRequest {
            principal: st.uid as u64,
            set: [0x98; 16],
            members: &[home],
            kind: SnapshotKind::Manual,
            label: b"before-reinstall",
            utc_ns: Some(NOW),
            bucket: 0,
        },
        NOW,
        || Ok(SNAPSHOT),
    )
    .unwrap();
    write_file(&mut p, home, note, LIVE);
    p.commit(NOW + 1).unwrap();
    if matches!(state, "broken" | "journey") {
        let v = volume(&mut p, "sys");
        damage(&mut p, v);
    }
    let record = p.install_record().unwrap();
    assert_eq!(record.trial, TrialState::None);
    save("boundary", &record.provisioned.unwrap().to_le_bytes());
    save("source.img", p.into_disk().into_inner().image());
    verify("original", None, state == "journey");
    if state == "journey" {
        save("fat.img", &fat::mkfs::image(fat::SMALL, 1));
    }
}

/// Verify original identities and contents without trusting the menu's
/// success message. Only the trial UUID can become the new default.
pub(super) fn check(state: &str, trial_write: Option<&str>) {
    verify(state, trial_write, false);
}

/// Check the stopped primary and FAT export after each guest transition.
/// See [`journey`] for the two synthetic users and the expected login.
pub(super) fn check_journey(state: &str) {
    let state = match state {
        "exported" => "original",
        "armed" | "consumed" | "keep" => state,
        _ => panic!("expected exported, armed, consumed or keep"),
    };
    let r = fat::check(&fat::MemDevice::new(read("fat.img").unwrap()));
    r.assert_clean();
    assert_eq!(r.file("/before-reinstall").unwrap(), LIVE);
    verify(state, None, true);
    println!(
        "Verified the private FAT copy, home bindings, installed Edit and system configuration."
    );
}

fn verify(state: &str, trial_write: Option<&str>, journey: bool) {
    let mut p = open("source.img", Mode::ReadOnly);
    let mut original = open("disk.img", Mode::ReadOnly);
    let before = original.install_record().unwrap();
    let home = volume(&mut p, HOME);
    let record = p.install_record().unwrap();
    assert_eq!(record.install, before.install);
    assert!(!record.fresh);
    assert_eq!(
        record.provisioned.unwrap().to_le_bytes().as_slice(),
        read("boundary").unwrap()
    );
    for volume in original.volumes().unwrap() {
        let now = p
            .volumes()
            .unwrap()
            .into_iter()
            .find(|v| v.name == volume.name)
            .unwrap();
        assert_eq!((now.kind, now.uuid), (volume.kind, volume.uuid));
        if volume.name == "service/accountd" {
            for field in sumi_accounts::files::RECORD_FILES {
                // Never print account file contents on a mismatch.
                assert!(
                    contents(&mut p, now.id, field.as_bytes())
                        == contents(&mut original, volume.id, field.as_bytes()),
                    "changed {field}"
                );
            }
            // The installed guest has a real administrator login before
            // the trial. Its history and home checks run together below.
            if journey {
                continue;
            }
            // A real console login intentionally changes this service file.
            // Accept exactly the session exercised by the live-write case.
            let history = contents(&mut p, now.id, b"last-login");
            if trial_write == Some("live") {
                let rows = sumi_accounts::files::parse_login_history(&history).unwrap();
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0].uid, p.stat(home, ROOT_OBJ).unwrap().uid);
                assert_eq!(rows[0].console, 1);
            } else {
                assert_eq!(history, b"SLH1\0");
            }
        }
    }
    let note = lookup(&mut p, home, ROOT_OBJ, NOTE);
    assert_eq!(read_file(&mut p, home, note), LIVE);
    let rows = p.snapshots(home).unwrap();
    let row = rows.iter().find(|row| row.id.guid == SNAPSHOT).unwrap();
    assert_eq!(row.label, b"before-reinstall");
    let reader = p.open_snapshot(row.id).unwrap();
    let mut buf = [0; 32];
    let n = p.snapshot_read(&reader, note, 0, &mut buf).unwrap();
    assert_eq!(&buf[..n], OLD);
    drop(reader);
    let apps = volume(&mut p, "applications");
    assert_eq!(
        contents(&mut p, apps, b"custom.txt"),
        b"installed separately"
    );

    let staged: Vec<_> = p
        .volumes()
        .unwrap()
        .into_iter()
        .filter(|v| staged_system_uuid(&v.name).is_some())
        .collect();
    if state == "original" {
        assert!(staged.is_empty());
        assert_eq!(record.trial, TrialState::None);
    } else {
        assert_eq!(staged.len(), 1);
        let stage = &staged[0];
        assert_eq!(stage.kind, VolumeKind::Sealed);
        assert_ne!(before.default_system, Some(stage.uuid));
        assert_eq!(staged_system_uuid(&stage.name), Some(stage.uuid));
        assert_eq!(
            record.trial,
            match state {
                "armed" => TrialState::Armed(stage.uuid),
                "consumed" => TrialState::Consumed(stage.uuid),
                "keep" | "discard" => TrialState::None,
                _ => panic!("expected original, armed, consumed, keep or discard"),
            }
        );
        if state == "keep" {
            assert_eq!(record.default_system, Some(stage.uuid));
        }
    }
    if state != "keep" {
        assert_eq!(record.default_system, before.default_system);
    }
    if journey {
        journey::check(&mut original, &mut p, state, staged.first().map(|v| v.id));
    }
    let commit = p.last_commit();

    // A normal writable open on a copy exercises the same commit path
    // as an application during the pending decision. Never write the
    // stopped fixture in place or implicitly promote the system.
    match trial_write {
        Some("write") => {
            assert_eq!(state, "consumed");
            drop(p);
            let mut p = open("source.img", Mode::ReadWrite);
            let marker = p
                .create(home, ROOT_OBJ, b"trial-write", ObjKind::File, ROOT, NOW)
                .unwrap();
            write_file(&mut p, home, marker, b"saved during trial");
            p.commit(NOW).unwrap();
            assert_eq!(p.install_record(), Some(record));
            save("written.img", p.into_disk().into_inner().image());
        }
        Some("written") => assert_eq!(
            contents(&mut p, home, b"trial-write"),
            b"saved during trial"
        ),
        Some("live") => assert_eq!(contents(&mut p, home, b"live"), b"kept\n"),
        None => (),
        _ => panic!("expected write, written or live"),
    }
    println!(
        "Verified {state} at commit {commit}. Account files, expected login history, application marker, document and snapshot match."
    );
}

pub(super) fn break_trial() {
    check("armed", None);
    let mut p = open("source.img", Mode::ReadWrite);
    let TrialState::Armed(trial) = p.install_record().unwrap().trial else {
        unreachable!()
    };
    let vol = volume(&mut p, &staged_system_name(&trial));
    damage(&mut p, vol);
    save("failed.img", p.into_disk().into_inner().image());
}
