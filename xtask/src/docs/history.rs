use super::{Key, Page};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

fn command(root: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(root);
    for var in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
    ] {
        cmd.env_remove(var);
    }
    cmd
}

pub(super) fn git(root: &Path, args: &[&str]) -> Result<String, String> {
    let out = command(root)
        .args(args)
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git {}: {}",
            args[0],
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    String::from_utf8(out.stdout).map_err(|_| format!("git {}: non-UTF-8 path", args[0]))
}

// Disabling rename detection makes Git emit both the old and new names.
// The working tree includes staged edits, but diff omits untracked additions.
fn changes(root: &Path, base: &str) -> Result<BTreeSet<String>, String> {
    let rev = git(
        root,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{base}^{{commit}}"),
        ],
    )
    .map_err(|e| format!("cannot resolve {base:?}: {e}"))?;
    let diff = git(
        root,
        &[
            "diff",
            "--no-ext-diff",
            "--no-renames",
            "--name-only",
            "-z",
            rev.trim(),
            "--",
        ],
    )?;
    let new = git(root, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    Ok(diff
        .split_terminator('\0')
        .chain(new.split_terminator('\0'))
        .map(str::to_owned)
        .collect())
}

fn matches(page: &Page, path: &str) -> bool {
    page.sources.iter().any(|source| {
        if source.ends_with('/') {
            path.starts_with(source)
        } else {
            path == source
        }
    })
}

pub(super) fn affected(
    root: &Path,
    base: &str,
    pages: &BTreeMap<Key, Page>,
) -> Result<String, String> {
    let mut report = String::new();
    for path in changes(root, base)? {
        let mut mapped = false;
        for (key, page) in pages {
            if matches(page, &path) {
                report.push_str(&format!("affected {path} -> {key}\n"));
                mapped = true;
            }
        }
        if !mapped {
            report.push_str(&format!("unmapped {path}\n"));
        }
    }
    Ok(report)
}

pub(super) fn stale(root: &Path, pages: &BTreeMap<Key, Page>) -> BTreeMap<Key, String> {
    let mut cache = BTreeMap::new();
    let mut pending = BTreeMap::new();
    for (key, page) in pages {
        if page.status == "needs-review" {
            pending.insert(key.clone(), "explicit needs-review".into());
            continue;
        }
        let Some(base) = page.verified_at.as_deref() else {
            continue;
        };
        match cache.entry(base).or_insert_with(|| changes(root, base)) {
            Err(e) => {
                pending.insert(key.clone(), format!("unverifiable history: {e}"));
            }
            Ok(paths) => {
                if let Some(path) = paths.iter().find(|p| matches(page, p)) {
                    pending.insert(key.clone(), format!("{path} changed since {base}"));
                }
            }
        }
    }
    pending
}

#[cfg(test)]
pub(super) fn repository(root: &Path, files: &[(&str, &str)]) {
    use std::{io::Write, process::Stdio};
    git(root, &["init", "-q"]).unwrap();
    let mut import = command(root)
        .args(["fast-import", "--quiet"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = import.stdin.take().unwrap();
    writeln!(input,"commit refs/heads/base\ncommitter Test <test@example.invalid> 1700000000 +0000\ndata 4\nbase").unwrap();
    for (name, data) in files {
        writeln!(input, "M 100644 inline {name}\ndata {}\n{data}", data.len()).unwrap();
    }
    writeln!(input, "\ndone").unwrap();
    drop(input);
    assert!(import.wait().unwrap().success());
    git(root, &["checkout", "-q", "base"]).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture() -> (tempfile::TempDir, BTreeMap<Key, Page>) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        repository(root, &[("exact", "a"), ("src/file", "b"), ("removed", "c")]);
        let key = Key {
            subsystem: "demo".into(),
            audience: "users".into(),
            topic: "start".into(),
        };
        let page = Page {
            title: "Test".into(),
            key: key.clone(),
            order: 1,
            status: "current".into(),
            verified_at: Some(git(root, &["rev-parse", "HEAD"]).unwrap().trim().into()),
            sources: vec!["exact".into(), "src/".into(), "removed".into()],
        };
        (dir, BTreeMap::from([(key, page)]))
    }

    #[test]
    fn affected_tracks_both_rename_paths_deletions_and_untracked_files() {
        let (dir, pages) = fixture();
        let root = dir.path();
        assert!(stale(root, &pages).is_empty());
        fs::write(root.join("exactly"), "x").unwrap();
        fs::write(root.join("src-other"), "x").unwrap();
        assert!(stale(root, &pages).is_empty());
        fs::rename(root.join("exact"), root.join("src/new name")).unwrap();
        fs::remove_file(root.join("removed")).unwrap();
        let key = pages.keys().next().unwrap();
        assert_eq!(
            affected(root, "HEAD", &pages).unwrap(),
            format!(
                "affected exact -> {key}\nunmapped exactly\naffected removed -> {key}\nunmapped src-other\naffected src/new name -> {key}\n"
            )
        );
        assert!(stale(root, &pages).contains_key(key));
    }

    #[test]
    fn unchanged_claim_still_requires_review_of_a_source_edit() {
        let (dir, pages) = fixture();
        let root = dir.path();
        let key = pages.keys().next().unwrap();
        // Even a whitespace-only edit should be surfaced, without editing metadata.
        fs::write(root.join("src/file"), "b\n").unwrap();
        let report = stale(root, &pages);
        assert!(report[key].starts_with("src/file changed since "));
        assert_eq!(pages[key].status, "current");
        fs::write(root.join("src/file"), "b").unwrap();
        assert!(stale(root, &pages).is_empty());
    }

    #[test]
    fn unverifiable_or_requested_review_is_pending() {
        let (dir, mut pages) = fixture();
        let root = dir.path();
        for rev in ["unknown-commit", "--help", "HEAD..HEAD"] {
            assert!(affected(root, rev, &pages).is_err());
        }
        pages.values_mut().next().unwrap().verified_at = Some("a".repeat(40));
        assert_eq!(stale(root, &pages).len(), 1);
        let page = pages.values_mut().next().unwrap();
        page.status = "needs-review".into();
        page.verified_at = None;
        assert_eq!(stale(root, &pages).len(), 1);
    }
}
