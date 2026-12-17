use super::*;
fn rec() -> Record {
    Record {
        id: "org.sumi.notebook".into(),
        installation: [1; 32],
        code: [2; 32],
        manifest: [3; 32],
    }
}
fn frame() -> Placement {
    Placement {
        x: -40,
        y: 20,
        width: 420,
        height: 240,
        desktop: 2,
        output: 1,
        mode: NORMAL,
        prior: NORMAL,
        minimized: false,
    }
}
fn snap() -> Snapshot {
    let mut s = Snapshot::new(8, true);
    s.record(&rec(), 4, frame(), Some([7; 32])).unwrap();
    s
}
#[test]
fn a_terminal_cannot_implicitly_claim_a_document() {
    let mut s = snap();
    assert!(
        s.claim_terminal(std::path::Path::new("/missing"), &rec(), 4)
            .unwrap()
            .is_none()
    );
}
#[test]
fn no_replay_for_changed_code_manifest_identity_or_missing_authority() {
    for field in 0..3 {
        let mut current = rec();
        match field {
            0 => current.installation[0] ^= 1,
            1 => current.code[0] ^= 1,
            _ => current.manifest[0] ^= 1,
        }
        assert!(snap().candidate(&current, 4, true, &[]).is_none());
    }
    let mut s = snap();
    assert!(s.candidate(&rec(), 4, false, &[]).is_none());
    assert!(s.candidate(&rec(), 4, true, &[[7; 32]]).is_none());
    assert!(s.candidate(&rec(), 5, true, &[]).is_none());
    assert_eq!(
        s.candidate(&rec(), 4, true, &[]).unwrap().placement,
        frame()
    );
    s.reopen = false;
    assert!(s.candidate(&rec(), 4, true, &[]).is_none());
}
#[test]
fn bounded_recovery_checks_identity_duplicates_and_exact_framing() {
    let mut s = snap();
    assert!(s.record(&rec(), 4, frame(), None).is_err());
    assert!(s.record(&rec(), 5, frame(), Some([7; 32])).is_err());
    assert!(s.record(&rec(), 0, frame(), None).is_err());
    assert!(
        s.record(
            &rec(),
            5,
            Placement {
                x: i32::MAX,
                ..frame()
            },
            None
        )
        .is_err()
    );
    let bytes = s.encode().unwrap();
    assert_eq!(Snapshot::decode(&bytes, 8).unwrap(), s);
    assert!(Snapshot::decode(&bytes, 9).is_err());
    for end in 0..bytes.len() {
        assert!(Snapshot::decode(&bytes[..end], 8).is_err())
    }
    for i in 0..bytes.len() {
        let mut broken = bytes.clone();
        broken[i] ^= 1;
        assert!(Snapshot::decode(&broken, 8).is_err())
    }
    let mut bad = bytes.clone();
    bad.push(0);
    assert!(Snapshot::decode(&bad, 8).is_err());
    let mut bad = bytes[..bytes.len() - 32].to_vec();
    bad[12] = 2;
    seal(&mut bad);
    assert!(Snapshot::decode(&bad, 8).is_err());
    let mut bad = bytes[..bytes.len() - 32].to_vec();
    bad.extend_from_within(24..);
    bad[13] = 2;
    seal(&mut bad);
    assert!(Snapshot::decode(&bad, 8).is_err());
    for role in 5..=4 + MAX as u64 {
        assert_eq!(
            s.record(&rec(), role, frame(), None).is_ok(),
            role < 4 + MAX as u64
        )
    }
}
#[test]
fn persist_before_relaunch_and_suppress_a_crash_loop() {
    let dir = std::env::temp_dir().join(format!("sumi-checkpoint-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let s = snap();
    s.save(&dir).unwrap();
    assert!(Snapshot::load(&dir, 9).is_err());
    let mut s = Snapshot::load(&dir, 8).unwrap().unwrap();
    let first = s.claim(&dir, &rec(), 4, true, &[]).unwrap().unwrap();
    s.stable(&dir, first).unwrap();
    assert!(s.stable(&dir, first).is_err());
    for _ in 0..LIMIT {
        let mut s = Snapshot::load(&dir, 8).unwrap().unwrap();
        let token = s.claim(&dir, &rec(), 4, true, &[]).unwrap().unwrap();
        assert_eq!(token.document, Some([7; 32]));
    }
    let mut s = Snapshot::load(&dir, 8).unwrap().unwrap();
    assert!(s.claim(&dir, &rec(), 4, true, &[]).unwrap().is_none());
    assert!(s.record(&rec(), 4, frame(), None).is_err());
    std::fs::remove_file(dir.join(NAME)).unwrap();
    std::fs::remove_dir(dir).unwrap()
}
#[test]
fn failure_to_checkpoint_cannot_authorise_a_restore() {
    let mut s = snap();
    let before = s.clone();
    let dir = std::env::temp_dir().join(format!("no-such-sumi-dir-{}", std::process::id()));
    assert!(s.claim(&dir, &rec(), 4, true, &[]).is_err());
    assert_eq!(s, before);
}

#[test]
fn geometry_opt_in_cannot_restore_an_application_bookmark() {
    let s = snap();
    assert!(!s.geometry_roles(&rec()).contains(&4));
    assert!(s.restore_roles(&rec(), true).contains(&4));
    let mut other = rec();
    other.code = [19; 32];
    assert!(s.restore_roles(&other, true).is_empty());
}

#[test]
fn stale_claim_and_late_success_cannot_roll_back_durable_failures_or_new_logout() {
    let dir = std::env::temp_dir().join(format!("sumi-checkpoint-race-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut snapshot = snap();
    snapshot.save(&dir).unwrap();
    let mut stale = Snapshot::load(&dir, 8).unwrap().unwrap();
    let first = snapshot.claim(&dir, &rec(), 4, true, &[]).unwrap().unwrap();
    let mut reboot = Snapshot::load(&dir, 8).unwrap().unwrap();
    reboot.claim(&dir, &rec(), 4, true, &[]).unwrap().unwrap();
    assert!(reboot.restore_roles(&rec(), true).is_empty());
    let late = snapshot.stable(&dir, first);
    let retry = stale.claim(&dir, &rec(), 4, true, &[]);
    let after = Snapshot::load(&dir, 8).unwrap().unwrap();
    // A logout publication disables reopening while the old attempt
    // is still in memory. An invalidated token cannot undo that choice.
    let disabled = Snapshot::new(8, false);
    disabled.save(&dir).unwrap();
    let late_after_logout = snapshot.stable(&dir, first);
    let current = Snapshot::load(&dir, 8).unwrap().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(late.is_err() && retry.is_err());
    assert_eq!(after, reboot);
    assert!(late_after_logout.is_err());
    assert_eq!(current, disabled);
}

#[test]
fn interrupted_logout_and_failed_completion_keep_the_last_published_attempt() {
    use std::fs;
    let dir = std::env::temp_dir().join(format!("sumi-checkpoint-logout-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let mut snapshot = snap();
    snapshot.save(&dir).unwrap();
    let token = snapshot.claim(&dir, &rec(), 4, true, &[]).unwrap().unwrap();
    let durable = snapshot.clone();
    let staging = dir.join("reopen.new");
    let disabled = Snapshot::new(8, false);
    let next = disabled.encode().unwrap();
    for n in [0, next.len() / 2, next.len()] {
        fs::write(&staging, &next[..n]).unwrap();
        assert_eq!(Snapshot::load(&dir, 8).unwrap(), Some(durable.clone()));
    }
    fs::remove_file(&staging).unwrap();
    fs::create_dir(&staging).unwrap(); // Deterministically refuse staging writes.
    assert!(disabled.save(&dir).is_err());
    assert!(snapshot.stable(&dir, token).is_err());
    assert_eq!(snapshot, durable);
    assert_eq!(Snapshot::load(&dir, 8).unwrap(), Some(durable.clone()));
    // Revocation and explicit opens suppress a claim before any write.
    assert_eq!(snapshot.claim(&dir, &rec(), 4, false, &[]).unwrap(), None);
    assert_eq!(
        snapshot.claim(&dir, &rec(), 4, true, &[[7; 32]]).unwrap(),
        None
    );
    fs::remove_dir(&staging).unwrap();
    fs::write(dir.join(NAME), b"incomplete").unwrap();
    assert!(snapshot.claim(&dir, &rec(), 4, true, &[]).is_err());
    assert!(snapshot.stable(&dir, token).is_err());
    assert_eq!(fs::read(dir.join(NAME)).unwrap(), b"incomplete");
    assert_eq!(snapshot, durable);
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn unreadable_checkpoint_never_falls_back_to_an_identical_staged_copy() {
    use std::fs;
    let dir = std::env::temp_dir().join(format!("sumi-checkpoint-read-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let mut snapshot = snap();
    snapshot.save(&dir).unwrap();
    let token = snapshot.claim(&dir, &rec(), 4, true, &[]).unwrap().unwrap();
    let before = snapshot.clone();
    let live = dir.join(NAME);
    let staging = dir.join("reopen.new");
    fs::rename(&live, &staging).unwrap();
    assert_eq!(Snapshot::load(&dir, 8).unwrap(), None);
    // Opening a directory succeeds on Unix, but reading it fails.
    fs::create_dir(&live).unwrap();
    assert_eq!(
        Snapshot::load(&dir, 8).unwrap_err().kind(),
        ErrorKind::IsADirectory
    );
    assert!(snapshot.claim(&dir, &rec(), 4, true, &[]).is_err());
    assert!(snapshot.stable(&dir, token).is_err());
    assert_eq!(snapshot, before);
    assert_eq!(fs::read(staging).unwrap(), before.encode().unwrap());
    assert!(live.is_dir());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn logout_rename_is_the_boundary_for_late_restore_completions() {
    use std::{fs, io::Write};
    let dir = std::env::temp_dir().join(format!("sumi-checkpoint-publish-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let mut snapshot = snap();
    snapshot.save(&dir).unwrap();
    let token = snapshot.claim(&dir, &rec(), 4, true, &[]).unwrap().unwrap();
    let before = snapshot.clone();
    let disabled = Snapshot::new(8, false);
    let bytes = disabled.encode().unwrap();
    let staging = dir.join("reopen.new");
    let err = crate::policy::store::publish_with(&dir, NAME, "reopen.new", |file| {
        file.write_all(&bytes[..bytes.len() / 2])?;
        Err(ErrorKind::StorageFull.into())
    })
    .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::StorageFull);
    assert!(!staging.exists());
    assert_eq!(Snapshot::load(&dir, 8).unwrap(), Some(before.clone()));

    // Stop immediately before and after the namespace switch, without
    // assuming the writer saw a successful final directory sync.
    let mut file = File::create(&staging).unwrap();
    file.write_all(&bytes).unwrap();
    file.sync_all().unwrap();
    assert_eq!(Snapshot::load(&dir, 8).unwrap(), Some(before.clone()));
    fs::rename(&staging, dir.join(NAME)).unwrap();
    assert!(snapshot.stable(&dir, token).is_err());
    assert!(snapshot.claim(&dir, &rec(), 4, true, &[]).is_err());
    assert_eq!(snapshot, before);
    assert_eq!(Snapshot::load(&dir, 8).unwrap(), Some(disabled));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn saved_document_does_not_restore_revoked_access_on_next_login() {
    use crate::policy::{Check, Choice, Ledger, Policy, Response, Rights, Scope, Subject, store};
    use sumi_bundle::{
        catalogue::{Location, Origin},
        installation::Registry,
    };
    use sumi_proto::app::Instance;

    let dir = std::env::temp_dir().join(format!("sumi-revoke-reopen-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let app = rec();
    let at = Location::new(Origin::Home, "Notebook.app").unwrap();
    let registry = Registry::restore(8, [6; 32], 1, vec![(at.clone(), app.clone())]).unwrap();
    let save = |ledger: &Ledger| store::save(&dir, &registry, ledger).is_ok();
    let rights = Rights::from([Scope::Overlay]);
    let mut check = Check {
        who: Subject {
            user: 8,
            installation: app.installation,
            code: app.code,
        },
        manifest: app.manifest,
        instance: Instance {
            session: 1,
            serial: 1,
        },
        requested: rights.clone(),
        declared: rights.clone(),
        ceiling: rights.clone(),
        interactive: true,
    };
    let mut policy = Policy::new(8, 1, Some(Ledger::default()));
    let Response::Review(id) = policy.check(check.clone(), 1) else {
        panic!("expected review")
    };
    assert_eq!(
        policy.answer(id, &check, Choice::Remember, 2, save),
        Response::Allowed(rights)
    );
    snap().save(&dir).unwrap();
    assert!(policy.reset(check.who, Some(Scope::Overlay), save));

    let (registry, ledger) = store::load(&dir, 8).unwrap().unwrap();
    let app = registry.get(&at).unwrap();
    let mut restored = Snapshot::load(&dir, 8).unwrap().unwrap();
    assert_eq!(restored.restore_roles(app, true), [4]);
    // restore_installed claims the bookmark before noninteractive admission.
    let entry = restored.claim(&dir, app, 4, true, &[]).unwrap().unwrap();
    assert_eq!(entry.document, Some([7; 32]));
    check.instance.session = 2;
    check.interactive = false;
    assert_eq!(
        Policy::new(8, 2, Some(ledger)).check(check, 3),
        Response::Denied
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn terminal_reopen_rejects_resealed_command_payloads() {
    use sumi_exchange::restore::State;
    let dir = std::env::temp_dir().join(format!("sumi-terminal-reopen-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut snapshot = Snapshot::new(8, true);
    snapshot.record(&rec(), 1, frame(), None).unwrap();
    snapshot.save(&dir).unwrap();
    let mut login = Snapshot::load(&dir, 8).unwrap().unwrap();
    let saved = login.claim_terminal(&dir, &rec(), 1).unwrap().unwrap();
    assert_eq!(saved.document, None);
    let state = State {
        role: saved.role,
        placement: saved.placement,
    };
    let mut wire = state.encode().unwrap().to_vec();
    assert_eq!(
        State::decode(&wire),
        Some(State {
            role: 1,
            placement: frame()
        })
    );
    let command = b"echo replay\n";
    wire.extend(command);
    assert!(State::decode(&wire).is_none());
    let mut bytes = std::fs::read(dir.join(NAME)).unwrap();
    bytes.truncate(bytes.len() - 32);
    bytes.extend(command);
    seal(&mut bytes);
    std::fs::write(dir.join(NAME), bytes).unwrap();
    assert_eq!(
        Snapshot::load(&dir, 8).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    std::fs::remove_dir_all(dir).unwrap();
}
