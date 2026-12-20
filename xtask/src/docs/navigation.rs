use super::{AUDIENCES, Inventory, read};
use std::fs;
use std::path::Path;

const START: &str = "<!-- sumi:topics:start -->";
const END: &str = "<!-- sumi:topics:end -->";

fn links(inv: &Inventory, id: &str) -> String {
    let mut out = String::new();
    for audience in AUDIENCES {
        let mut pages: Vec<_> = inv
            .pages
            .values()
            .filter(|p| p.key.subsystem == id && p.key.audience == audience)
            .collect();
        pages.sort_by_key(|p| (p.order, &p.key.topic));
        for page in pages {
            // Metadata is plain text. Keep titles inside their Markdown link label.
            let mut title = String::new();
            for c in page
                .title
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
            {
                if r"\[]*_~`<>&".contains(c) {
                    title.push('\\');
                }
                title.push(c);
            }
            out.push_str(&format!(
                "- {audience} · [{title}](../../{audience}/{id}/{}.md) ({})\n",
                page.key.topic, page.status
            ));
        }
    }
    out
}

fn replace_block(original: &str, links: &str) -> Result<String, &'static str> {
    let newline = if original.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let block = format!("{START}\n\n{links}\n{END}").replace('\n', newline);
    if !original.contains("<!-- sumi:topics") {
        let separator = newline.repeat(if original.ends_with('\n') { 1 } else { 2 });
        return Ok(format!("{original}{separator}{block}{newline}"));
    }
    let mut markers = original
        .lines()
        .filter(|line| line.contains("<!-- sumi:topics"));
    if markers.next() != Some(START) || markers.next() != Some(END) || markers.next().is_some() {
        return Err("expected one standalone sumi:topics:start and end marker pair");
    }
    let (before, tail) = original.split_once(START).unwrap();
    let (_, after) = tail.split_once(END).unwrap();
    Ok(format!("{before}{block}{after}"))
}

pub(super) fn refresh(root: &Path, inv: &Inventory, write: bool) -> Result<(), String> {
    let mut updates = Vec::new();
    for id in inv.manifests.keys() {
        let relative = format!("docs/subsystems/{id}/README.md");
        let path = root.join(&relative);
        if path.ancestors().take(4).any(Path::is_symlink) || !path.is_file() {
            return Err(format!(
                "{relative}: expected regular file without symlinks"
            ));
        }
        let original = read(&path)?;
        let updated =
            replace_block(&original, &links(inv, id)).map_err(|e| format!("{relative}: {e}"))?;
        if original != updated {
            if !write {
                return Err(format!("{relative}: refresh generated subsystem links"));
            }
            updates.push((path, updated));
        }
    }
    // Validate every marker pair before making any changes. Rename into place
    // so a failed write cannot truncate an introduction or modify a hard link.
    for (path, updated) in updates {
        use std::io::Write;
        let temp = path.with_extension("md.tmp");
        let err = |e| format!("{}: {e}", path.display());
        let mut file = fs::File::create_new(&temp).map_err(err)?;
        if let Err(e) = file
            .write_all(updated.as_bytes())
            .and_then(|_| fs::rename(&temp, &path))
        {
            let _ = fs::remove_file(&temp);
            return Err(err(e));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docs::{Key, Manifest, Page};

    #[test]
    fn refresh_preserves_authored_bytes_and_skips_missing_topics() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join("docs/subsystems/store/README.md");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let intro = "# Storage\r\n\r\nRead this first.\r\n";
        let suffix = "\r\n## Evidence\r\n";
        let original = format!("{intro}{START}\r\nold\r\n{END}{suffix}");
        fs::write(&path, &original).unwrap();
        let mut inv = Inventory::default();
        inv.manifests.insert(
            "store".into(),
            Manifest {
                name: "Store".into(),
                description: "Storage".into(),
                topics: Default::default(),
                exclusions: Default::default(),
            },
        );
        for (topic, order) in [("missing", 0), ("first", 1), ("alpha", 2), ("beta", 2)] {
            let key = Key {
                subsystem: "store".into(),
                audience: "users".into(),
                topic: topic.into(),
            };
            inv.required.insert(key.clone());
            if topic != "missing" {
                inv.pages.insert(
                    key.clone(),
                    Page {
                        key,
                        order,
                        title: "Read [this]".into(),
                        status: "draft".into(),
                        sources: vec![],
                        verified_at: None,
                    },
                );
            }
        }
        assert!(refresh(root, &inv, false).is_err());
        assert_eq!(read(&path).unwrap(), original);
        refresh(root, &inv, true).unwrap();
        let updated = read(&path).unwrap();
        assert!(updated.starts_with(intro) && updated.ends_with(suffix));
        assert!(!updated.contains("missing"));
        assert!(updated.contains(r"[Read \[this\]](../../users/store/first.md)"));
        assert!(updated.find("first.md").unwrap() < updated.find("alpha.md").unwrap());
        assert!(updated.find("alpha.md").unwrap() < updated.find("beta.md").unwrap());
        refresh(root, &inv, false).unwrap();
        refresh(root, &inv, true).unwrap();
        assert_eq!(read(&path).unwrap(), updated);

        #[cfg(unix)]
        {
            let other = root.join("other.md");
            fs::rename(&path, &other).unwrap();
            std::os::unix::fs::symlink(&other, &path).unwrap();
            assert!(refresh(root, &inv, true).unwrap_err().contains("symlinks"));
            assert_eq!(read(&other).unwrap(), updated);
        }
    }

    #[test]
    fn markers_must_be_one_ordered_standalone_pair() {
        for text in [
            START.into(),
            END.into(),
            format!("{END}\n{START}"),
            format!("a{START}\n{END}"),
            format!("{START}\n{START}\n{END}"),
        ] {
            assert!(replace_block(&text, "").is_err(), "{text}");
        }
        let initial = replace_block("Intro", "").unwrap();
        assert!(initial.starts_with("Intro\n\n"));
        assert_eq!(replace_block(&initial, "").unwrap(), initial);
    }
}
