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
    for cmd in [
        "coverage", "missing", "stale", "check", "affected", "generate", "build",
    ] {
        assert!(
            cli(root, &[cmd])
                .unwrap_err()
                .contains("docs/users/store/copy.md")
        );
    }
}

fn complete() -> TempDir {
    let dir = fixture();
    let root = dir.path();
    history::repository(root, &[("source", "a")]);
    let rev = history::git(root, &["rev-parse", "HEAD"]).unwrap();
    let rev = rev.trim();
    let mut library = String::from("# Library\n\n[Store](subsystems/store/README.md)\n\n");
    fs::write(
        root.join("docs/subsystems/store/README.md"),
        "# Store\n\nAn introduction.\n",
    )
    .unwrap();
    for a in AUDIENCES {
        library.push_str(&format!("[{a}]({a}/README.md)\n\n"));
        let publication = root.join("docs").join(a);
        fs::create_dir(publication.join("store")).unwrap();
        fs::write(
            publication.join("README.md"),
            "# Index\n\n[Copy](store/copy.md)\n",
        )
        .unwrap();
        fs::write(publication.join("store/copy.md"),format!(
            "---\ntitle: Copy\ndescription: Copy a document\naudience: {a}\nsubsystem: store\ntopic: copy\nstatus: current\norder: 1\nverified_at: '{rev}'\nsources: [source]\n---\n# Copy\n\nRead a file.\n"
        )).unwrap();
    }
    fs::write(root.join("docs/README.md"), library).unwrap();
    dir
}

#[test]
fn complete_library_and_source_change() {
    let dir = complete();
    let root = dir.path();
    cli(root, &["generate"]).unwrap();
    cli(root, &["check"]).unwrap();
    assert_eq!(
        cli(root, &["coverage"])
            .unwrap()
            .matches("1 verified")
            .count(),
        7
    );
    assert!(cli(root, &["missing"]).unwrap().is_empty());
    assert!(cli(root, &["stale"]).unwrap().is_empty());
    cli(root, &["build"]).unwrap();
    fs::write(root.join("source"), "a\n").unwrap();
    assert_eq!(
        cli(root, &["affected", "--base", "HEAD"])
            .unwrap()
            .matches("affected source")
            .count(),
        7
    );
    assert_eq!(cli(root, &["stale"]).unwrap().lines().count(), 7);
    assert!(cli(root, &["check"]).unwrap_err().contains("pending"));
    assert!(cli(root, &["build"]).is_err());
}

#[test]
fn both_routes_required() {
    let dir = complete();
    let root = dir.path();
    cli(root, &["generate"]).unwrap();
    for path in [
        "docs/README.md",
        "docs/users/README.md",
        "docs/subsystems/store/README.md",
    ] {
        let file = root.join(path);
        let text = read(&file).unwrap();
        fs::write(&file, "# No route\n").unwrap();
        assert!(cli(root, &["check"]).is_err(), "{path}");
        fs::write(&file, text).unwrap();
    }
}
