//! No registered workload is launched by these tests. The reducer is
//! exercised with real files, including interrupted and spliced histories.
use super::*;
use std::fs;
use std::os::unix::fs::symlink;
use tempfile::tempdir;

fn inputs() -> preflight::Inputs {
    preflight::Inputs {
        revision: "base".into(),
        tree: "candidate".into(),
        staged: true,
        facts: [
            ("fixture".into(), "synthetic".into()),
            ("environment".into(), "development".into()),
        ]
        .into(),
    }
}

fn parse(line: &str) -> Result<Vec<Case>, String> {
    selected(
        &line
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>(),
    )
}

fn setup() -> (tempfile::TempDir, Vec<Case>) {
    let temp = tempdir().unwrap();
    fs::create_dir(temp.path().join("target")).unwrap();
    (temp, parse("host/repair host/smoke").unwrap())
}

#[test]
fn explicit_nonoverlapping_names_and_separate_holds() {
    let choices = cases::inventory();
    let ids: std::collections::BTreeSet<_> = choices.iter().map(|c| &c.id).collect();
    assert_eq!(ids.len(), choices.len());
    assert_eq!(choices.iter().filter(|c| c.held().is_some()).count(), 3);
    for line in [
        "",
        "all",
        "host/repair host/repair",
        "--disk run/disk.img",
        "aarch64/../run",
        "host/faults",
        "host/endurance-24h --authorized-on-separate-machine endurance-72h",
        "host/smoke --authorized-on-separate-machine smoke",
        "host/repair host/faults --authorized-on-separate-machine faults",
    ] {
        assert!(parse(line).is_err(), "{line}");
    }
    for scope in ["faults", "endurance-24h", "endurance-72h"] {
        let case = parse(&format!(
            "host/{scope} --authorized-on-separate-machine {scope}"
        ))
        .unwrap();
        assert_eq!(case[0].held(), Some(scope));
    }
    let table = cases::matrix();
    assert_eq!(table.lines().count(), 35);
    assert_eq!(table.matches(" held ").count(), 6);
    assert_eq!(table.matches("x86_64 aarch64").count(), 33);
    assert_eq!(table.matches(" X]").count(), 16);
    assert!(table.contains("S10 pending"));
}

#[test]
fn labels_are_single_components_and_capacity_is_checked_in_bytes() {
    for bad in [
        "",
        "..",
        "/tmp",
        "a/b",
        "a.b",
        "-a",
        "á",
        "A",
        "a b",
        "abcdefghijklmnopqrstuvwxyz1234567",
    ] {
        assert!(!journal::label_ok(bad));
    }
    let guest = parse("aarch64/normal-nopool").unwrap();
    assert!(preflight::room((10 << 30) - 1, &guest).is_err());
    assert!(preflight::room(10 << 30, &guest).is_ok());
}

#[test]
fn interruption_and_failure_do_not_erase_a_prior_pass() {
    let (temp, cases) = setup();
    let root = temp.path();
    let batch = Batch::start(root, "first", inputs(), &cases).unwrap();
    assert!(Batch::open(root, "first").is_err());
    assert!(Batch::start(root, "first", inputs(), &cases).is_err());
    batch
        .begin(&batch.inspect().unwrap())
        .unwrap()
        .finish(Ok(()))
        .unwrap();
    let interrupted = batch.begin(&batch.inspect().unwrap()).unwrap();
    assert_eq!(interrupted.case.id, "host/smoke");
    drop(interrupted);
    drop(batch);
    let batch = Batch::open(root, "first").unwrap();
    let progress = batch.inspect().unwrap();
    assert_eq!((progress.passed, progress.attempts), (1, 2));
    batch
        .begin(&progress)
        .unwrap()
        .finish(Err("negative control"))
        .unwrap();
    let retry = batch.begin(&batch.inspect().unwrap()).unwrap();
    assert_eq!(retry.case.id, "host/smoke");
    retry.finish(Ok(())).unwrap();
    let final_state = batch.inspect().unwrap();
    assert_eq!((final_state.passed, final_state.attempts), (2, 4));
    assert!(final_state.summary.contains("interrupted"));
    assert!(final_state.summary.contains("failed"));
    assert!(batch.begin(&final_state).is_err());
}

#[test]
fn even_a_completed_batch_cannot_change_candidate_fixture_scope_or_environment() {
    let (temp, mut cases) = setup();
    let batch = Batch::start(temp.path(), "bound", inputs(), &cases[..1]).unwrap();
    batch
        .begin(&batch.inspect().unwrap())
        .unwrap()
        .finish(Ok(()))
        .unwrap();
    batch.matches(&inputs(), &cases[..1]).unwrap();
    assert!(batch.matches(&inputs(), &cases).is_err());
    for key in ["revision", "tree", "fixture", "environment"] {
        let mut changed = inputs();
        match key {
            "revision" => changed.revision.push('x'),
            "tree" => changed.tree.push('x'),
            _ => changed.facts.get_mut(key).unwrap().push('x'),
        }
        assert!(batch.matches(&changed, &cases[..1]).is_err());
    }
    cases.reverse();
    assert!(batch.matches(&inputs(), &cases[..1]).is_err());
}

#[test]
fn reject_cross_batch_results_altered_logs_and_missing_attempts() {
    let (temp, cases) = setup();
    let base = temp.path().join("target/kura-qualification");
    let start = |label| {
        let b = Batch::start(temp.path(), label, inputs(), &cases).unwrap();
        b.begin(&b.inspect().unwrap())
            .unwrap()
            .finish(Ok(()))
            .unwrap();
        b
    };
    let a = start("a");
    let b = start("b");
    let from = base.join("a/attempt-1");
    let to = base.join("b/attempt-1");
    for name in ["trace.log", "result.yml"] {
        fs::copy(from.join(name), to.join(name)).unwrap();
    }
    assert!(b.inspect().is_err());
    fs::write(from.join("trace.log"), "altered").unwrap();
    assert!(a.inspect().is_err());
    fs::rename(from, base.join("a/attempt-2")).unwrap();
    assert!(a.inspect().is_err());
}

#[test]
fn refuse_symlinks_hard_links_and_missing_inputs() {
    let (temp, cases) = setup();
    let root = temp.path();
    let original = root.join("placeholder");
    assert!(preflight::regular(&original).is_err());
    fs::write(&original, "unchanged").unwrap();
    symlink(&original, root.join("link")).unwrap();
    assert!(preflight::regular(&root.join("link")).is_err());
    fs::hard_link(&original, root.join("alias")).unwrap();
    assert!(preflight::regular(&original).is_err());
    symlink(root, root.join("target/kura-qualification")).unwrap();
    assert!(Batch::start(root, "redirected", inputs(), &cases).is_err());
    assert!(!root.join("redirected").exists());
    assert_eq!(fs::read_to_string(original).unwrap(), "unchanged");
}

#[test]
fn zero_or_fuzzy_matches_and_payloads_get_no_credit() {
    let case = &parse("host/repair").unwrap()[0];
    let mut log = Vec::new();
    let summary = "test result: ok. 1 passed; 0 failed; 0 ignored; 42 filtered out;";
    assert!(observe(case, "test result: ok. 0 passed".as_bytes(), &mut log).is_err());
    assert!(observe(case, summary.as_bytes(), &mut log).is_err());
    assert!(observe(case, case.expected().as_bytes(), &mut log).is_err());
    let lines = format!("private\n{}\n{summary}", case.expected());
    observe(case, lines.as_bytes(), &mut log).unwrap();
    assert!(!String::from_utf8(log).unwrap().contains("private"));
}

#[test]
fn closing_markers_cannot_shorten_a_campaign() {
    for case in cases::inventory()
        .into_iter()
        .filter(|c| matches!(c.action, Action::Workload(..)))
    {
        let output = format!(
            "qualification activity elapsed_ms=86399999 completions=2\n{}",
            case.expected()
        );
        assert!(observe(&case, output.as_bytes(), Vec::new()).is_err());
    }
}

#[test]
fn shared_output_parent_fails_standalone_preflight() {
    use std::os::unix::fs::PermissionsExt;
    let (temp, _) = setup();
    let dir = temp.path().join("target/kura-qualification");
    fs::create_dir(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(journal::check_parent(temp.path()).is_err());
}

#[test]
fn a_changed_effective_console_rule_prevents_resume() {
    let (temp, _) = setup();
    let root = temp.path();
    let cases = parse("x86_64/normal-nopool").unwrap();
    assert!(crate::kura_boot::uses_host_zone("normal-nopool"));
    assert!(crate::kura_boot::uses_host_zone("graphical-install"));
    assert!(!crate::kura_boot::uses_host_zone("login-persist"));
    assert!(!crate::kura_boot::uses_host_zone("graphical-nopool"));
    fs::create_dir(root.join("conf")).unwrap();
    let zone = root.join(crate::timezone::OVERRIDE);
    let with_rule = |rule| {
        fs::write(&zone, rule).unwrap();
        let mut spec = inputs();
        spec.facts.insert(
            "console time zone".into(),
            preflight::zone_digest(root).unwrap(),
        );
        spec
    };
    let batch = Batch::start(root, "zone", with_rule("UTC0"), &cases).unwrap();
    batch
        .matches(&with_rule("# comment\nUTC0"), &cases)
        .unwrap();
    assert!(batch.matches(&with_rule("CET-1"), &cases).is_err());
}
