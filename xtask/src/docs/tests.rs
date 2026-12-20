use super::*;
use tempfile::TempDir;

fn fixture() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("docs/inventory")).unwrap();
    fs::write(
        root.join("docs/inventory/legacy.toml"),
        format!("revision='{}'\n[owners]", "a".repeat(40)),
    )
    .unwrap();
    for audience in AUDIENCES {
        fs::create_dir_all(root.join("docs").join(audience)).unwrap();
    }
    fs::create_dir_all(root.join("docs/subsystems/store")).unwrap();
    fs::write(
        root.join("docs/subsystems/store/subsystem.toml"),
        format!(
            "[subsystem]\nid='store'\nname='Store'\ndescription='Storage'\n[documentation]\n{}",
            AUDIENCES.map(|a| format!("{a}=['copy']\n")).concat()
        ),
    )
    .unwrap();
    dir
}

#[test]
fn legacy_debt_is_per_identity() {
    let dir = fixture();
    let root = dir.path();
    let mut inv = Inventory::load(root).unwrap();
    inv.legacy = inv.required.clone();
    assert!(inv.check(root, &BTreeMap::new()).is_ok());
    let mut key = inv.required.pop_first().unwrap();
    key.topic = "new".into();
    inv.required.insert(key);
    assert!(
        inv.check(root, &BTreeMap::new())
            .unwrap_err()
            .contains("new")
    );
}

fn cli(root: &Path, args: &[&str]) -> Result<String, String> {
    run(
        root,
        &args.iter().map(|a| a.to_string()).collect::<Vec<_>>(),
    )
}

#[test]
fn reports_list_new_debt_while_check_rejects_it() {
    let dir = fixture();
    let root = dir.path();
    let missing = cli(root, &["missing"]).unwrap();
    assert_eq!(missing.lines().count(), 7);
    assert!(missing.contains("new store/users/copy"));
    assert!(
        cli(root, &["check"])
            .unwrap_err()
            .contains("docs/users/store/copy.md")
    );
    assert!(cli(root, &["coverage", "typo"]).is_err());
    let report = cli(root, &["coverage", "store"]).unwrap();
    assert_eq!(report, cli(root, &["coverage"]).unwrap());
    assert_eq!(report.matches("1 required").count(), 7);
    let path = root.join("docs/subsystems/store/subsystem.toml");
    fs::write(
        &path,
        read(&path).unwrap().replace("users=['copy']", "users=[]")
            + "\n[exclusions]\nusers='internal only'",
    )
    .unwrap();
    assert!(
        cli(root, &["coverage"])
            .unwrap()
            .contains("inapplicable store/users: internal only")
    );
}

#[test]
fn invalid_front_matter_is_path_specific_for_all_reports() {
    let dir = fixture();
    let root = dir.path();
    fs::create_dir_all(root.join("docs/users/store")).unwrap();
    fs::write(
        root.join("docs/users/store/copy.md"),
        "---\ninvalid: [\n---",
    )
    .unwrap();
    for cmd in ["coverage", "missing", "stale", "check", "affected"] {
        assert!(
            cli(root, &[cmd])
                .unwrap_err()
                .contains("docs/users/store/copy.md")
        );
    }
}
