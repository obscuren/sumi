use super::*;
fn example() -> (Registry, Ledger) {
    let r = Record {
        id: "org.sumi.snow".into(),
        installation: [3; 32],
        code: [4; 32],
        manifest: [5; 32],
    };
    let who = Subject {
        user: 9,
        installation: r.installation,
        code: r.code,
    };
    let registry = Registry::restore(
        9,
        [2; 32],
        1,
        vec![(Location::new(Origin::Home, "Snow.app").unwrap(), r)],
    )
    .unwrap();
    let mut ledger = Ledger::default();
    ledger
        .choices
        .insert((who, Scope::Overlay), Decision::Allow);
    ledger
        .choices
        .insert((who, Scope::Geometry(None)), Decision::Deny);
    (registry, ledger)
}
#[test]
fn approval_recovery_rejects_all_truncations_corruption_and_wrong_user() {
    let (r, l) = example();
    let mut b = encode(&r, &l).unwrap();
    let (saved, choices) = decode(&b, 9).unwrap();
    assert_eq!(l, choices);
    assert_eq!(r.issuer(), saved.issuer());
    assert!(r.entries().eq(saved.entries()));
    assert!(decode(&b, 10).is_err());
    for i in 0..b.len() {
        assert!(decode(&b[..i], 9).is_err());
        b[i] ^= 1;
        assert!(decode(&b, 9).is_err());
        b[i] ^= 1;
    }
}
#[test]
fn unbound_code_and_unsupported_scopes_cannot_be_saved() {
    let (r, mut l) = example();
    let mut who = l.records().next().unwrap().0;
    l.choices.insert((who, Scope::Home), Decision::Allow);
    assert!(encode(&r, &l).is_err());
    l.choices.clear();
    who.code = [8; 32];
    l.choices.insert((who, Scope::Overlay), Decision::Allow);
    assert!(encode(&r, &l).is_err());
}
#[test]
fn duplicate_installations_cannot_share_a_recovered_grant() {
    let (r, _) = example();
    let (at, rec) = r.entries().next().unwrap();
    let other = Location::new(Origin::Home, "Copy.app").unwrap();
    assert!(
        Registry::restore(
            9,
            [2; 32],
            2,
            vec![(at.clone(), rec.clone()), (other, rec.clone())]
        )
        .is_err()
    );
}
#[cfg(unix)]
#[test]
fn partial_write_exhaustion_preserves_both_stores_and_releases_staging_space() {
    use crate::checkpoint::Snapshot;
    let dir = std::env::temp_dir().join(format!(
        "appd-full-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    fs::create_dir(&dir).unwrap();
    let (registry, ledger) = example();
    save(&dir, &registry, &ledger).unwrap();
    Snapshot::new(9, true).save(&dir).unwrap();
    for (name, tmp) in [(NAME, "policy.new"), ("reopen", "reopen.new")] {
        let path = dir.join(name);
        let original = fs::read(&path).unwrap();
        for n in [0, 1, original.len() / 2, original.len()] {
            let e = publish_with(&dir, name, tmp, |f| {
                f.write_all(&original[..n])?;
                Err(ErrorKind::StorageFull.into())
            })
            .unwrap_err();
            assert_eq!(e.kind(), ErrorKind::StorageFull);
            assert!(!dir.join(tmp).exists());
            assert_eq!(fs::read(&path).unwrap(), original);
            assert_eq!(load(&dir, 9).unwrap().unwrap().1, ledger);
            assert!(Snapshot::load(&dir, 9).unwrap().unwrap().reopen);
        }
    }
    save(&dir, &registry, &Ledger::default()).unwrap();
    Snapshot::new(9, false).save(&dir).unwrap();
    assert!(load(&dir, 9).unwrap().unwrap().1.choices.is_empty());
    assert!(!Snapshot::load(&dir, 9).unwrap().unwrap().reopen);
    fs::remove_dir_all(dir).unwrap();
}
#[cfg(unix)]
#[test]
fn failed_rename_preserves_destination_and_removes_only_staging_file() {
    let dir = std::env::temp_dir().join(format!(
        "appd-rename-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    fs::create_dir(&dir).unwrap();
    fs::create_dir(dir.join(NAME)).unwrap();
    let (registry, ledger) = example();
    assert!(save(&dir, &registry, &ledger).is_err());
    assert!(dir.join(NAME).is_dir());
    assert!(!dir.join("policy.new").exists());
    fs::remove_dir_all(dir).unwrap();
}
#[cfg(unix)]
#[test]
fn atomic_private_replacement_never_recovers_staging_bytes() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!(
        "appd-store-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    fs::create_dir(&dir).unwrap();
    let (r, l) = example();
    assert!(load(&dir, 9).unwrap().is_none());
    save(&dir, &r, &l).unwrap();
    assert_eq!(
        fs::metadata(dir.join(NAME)).unwrap().permissions().mode() & 0o777,
        0o600
    );
    fs::write(dir.join("policy.new"), b"torn").unwrap();
    assert_eq!(load(&dir, 9).unwrap().unwrap().1, l);
    save(&dir, &r, &Ledger::default()).unwrap();
    assert!(load(&dir, 9).unwrap().unwrap().1.choices.is_empty());
    fs::write(dir.join(NAME), b"bad").unwrap();
    assert!(load(&dir, 9).is_err());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn full_store_reclaims_only_absent_records_before_issuing_a_new_generation() {
    use crate::{policy::Policy, programs::removals};
    use sumi_bundle::catalogue::{Catalogue, MAX_ENTRIES};
    let (registry, ledger) = example();
    let (old, saved) = registry.entries().next().unwrap();
    let who = ledger.records().next().unwrap().0;
    let boot = Location::new(Origin::System, "Suzuri.app").unwrap();
    let mut records = vec![(old.clone(), saved.clone())];
    let record = |index: usize| {
        let mut r = saved.clone();
        r.installation[..8].copy_from_slice(&(index as u64).to_le_bytes());
        r
    };
    for app in &crate::system::APPS {
        let at = Location::new(Origin::System, app.directory).unwrap();
        records.push((at, record(records.len())));
    }
    let mut list = Catalogue::default();
    let manifest = include_bytes!("../../../../sumi-bundle/fixtures/Notes.app/app.toml").as_slice();
    for origin in [Origin::System, Origin::Home] {
        let mut names = Vec::new();
        for index in 0..MAX_ENTRIES {
            let name = format!("App{index}.app");
            if origin == Origin::System || index > 0 {
                records.push((Location::new(origin, &name).unwrap(), record(records.len())));
            }
            names.push(name);
        }
        // Keep rejected manifests and valid manifests with unresolved code.
        list.refresh(
            origin,
            names.iter().enumerate().map(|(i, name)| {
                Ok((
                    name.as_str(),
                    if i == 1 {
                        b"invalid".as_slice()
                    } else {
                        manifest
                    },
                ))
            }),
        )
        .unwrap();
    }
    let next = records.len() as u64;
    let full = Registry::restore(who.user, [2; 32], next, records).unwrap();
    let bytes = encode(&full, &ledger).unwrap();
    let (mut current, ledger) = decode(&bytes, who.user).unwrap();
    assert_eq!(current.entries().count(), MAX_INSTALLATIONS);
    assert_eq!(removals(&list, &current), vec![old.clone()]);
    let mut policy = Policy::new(who.user, 1, Some(ledger));
    current.remove(old).unwrap();
    assert!(policy.reset(who, None, |l| encode(&current, l).is_ok()));
    let mut records: Vec<_> = current
        .entries()
        .map(|(at, r)| (at.clone(), r.clone()))
        .collect();
    let added = Location::new(Origin::Home, "App0.app").unwrap();
    records.push((added.clone(), record(MAX_INSTALLATIONS)));
    let updated = Registry::restore(who.user, [2; 32], next + 1, records).unwrap();
    let bytes = encode(&updated, policy.list().unwrap()).unwrap();
    let (restored, grants) = decode(&bytes, who.user).unwrap();
    assert!(grants.choices.is_empty());
    assert!(restored.get(old).is_none());
    assert_ne!(restored.get(&added).unwrap().installation, who.installation);
    assert_eq!(restored.get(&boot), full.get(&boot));
    assert!(removals(&list, &restored).is_empty());
}
