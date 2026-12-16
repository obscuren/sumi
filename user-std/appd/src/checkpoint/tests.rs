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
