//! Adoption debt is an allow-list of exact identities. Never compare counts.
use super::*;
use serde::Deserialize;

const FILE: &str = "docs/inventory/legacy.toml";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Baseline {
    revision: String,
    owners: BTreeMap<String, Owner>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Owner {
    name: String,
    sources: Vec<String>,
    documentation: BTreeMap<String, Vec<String>>,
}

fn parse(text: &str) -> Result<(String, BTreeSet<Key>), String> {
    let baseline: Baseline = toml::from_str(text).map_err(|e| format!("{FILE}: {e}"))?;
    if baseline.revision.len() != 40 || !baseline.revision.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("{FILE}: expected full adoption revision"));
    }
    let mut keys = BTreeSet::new();
    for (id, owner) in baseline.owners {
        if !slug(&id)
            || owner.name.trim().is_empty()
            || owner.sources.is_empty()
            || owner.sources.iter().any(|s| {
                s.trim().is_empty() || s.starts_with('/') || s.split('/').any(|p| p == "..")
            })
        {
            return Err(format!("{FILE}: invalid owner {id}"));
        }
        for (audience, topics) in owner.documentation {
            if !AUDIENCES.contains(&audience.as_str()) || topics.is_empty() {
                return Err(format!(
                    "{FILE}: invalid audience or empty list {id}/{audience}"
                ));
            }
            for topic in topics {
                let key = Key {
                    subsystem: id.clone(),
                    audience: audience.clone(),
                    topic,
                };
                if !slug(&key.topic) || !keys.insert(key.clone()) {
                    return Err(format!("{FILE}: invalid or duplicate {key}"));
                }
            }
        }
    }
    Ok((baseline.revision, keys))
}

pub(super) fn load(root: &Path) -> Result<(BTreeSet<Key>, BTreeSet<Key>), String> {
    let path = root.join(FILE);
    let (revision, keys) = parse(&read(&path)?)?;
    // In a checkout prevent the working copy from widening the reviewed baseline.
    // An exported source tree has no HEAD to compare against.
    if root.join(".git").try_exists().map_err(|e| e.to_string())? {
        // Only a successful tree lookup with no entry proves first adoption.
        if !history::git(root, &["ls-tree", "--name-only", "HEAD", "--", FILE])?.is_empty() {
            let old = history::git(root, &["show", &format!("HEAD:{FILE}")])?;
            let (before, allowed) = parse(&old)?;
            if before != revision || !keys.is_subset(&allowed) {
                return Err(format!(
                    "{FILE}: cannot change adoption revision or add legacy debt"
                ));
            }
            let retired = allowed.difference(&keys).cloned().collect();
            return Ok((keys, retired));
        }
    }
    Ok((keys, BTreeSet::new()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_head_is_not_first_adoption() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("docs/inventory")).unwrap();
        fs::write(
            root.join(FILE),
            format!("revision='{}'\n[owners]", "a".repeat(40)),
        )
        .unwrap();
        history::git(root, &["init", "-q"]).unwrap();
        assert!(load(root).is_err());
        history::repository(root, &[("other", "a")]);
        assert!(load(root).is_ok());
    }

    #[test]
    fn reviewed_gaps_can_only_retire_into_manifest_obligations() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let header = format!("revision='{}'\n[owners]\n", "a".repeat(40));
        let baseline = format!(
            "{header}[owners.store]\nname='Store'\nsources=['src/']\n[owners.store.documentation]\nusers=['copy']"
        );
        history::repository(root, &[(FILE, &baseline)]);
        assert_eq!(load(root).unwrap().0.len(), 1);
        fs::write(
            root.join(FILE),
            baseline.replace("'copy'", "'copy','extra'"),
        )
        .unwrap();
        assert!(load(root).unwrap_err().contains("add legacy debt"));
        fs::write(root.join(FILE), header).unwrap();
        for audience in AUDIENCES {
            fs::create_dir_all(root.join("docs").join(audience)).unwrap();
        }
        assert!(Inventory::load(root).err().unwrap().contains("retired gap"));
        let path = root.join("docs/subsystems/store");
        fs::create_dir_all(&path).unwrap();
        fs::write(
            path.join("subsystem.toml"),
            format!(
                "[subsystem]\nid='store'\nname='Store'\ndescription='Storage'\n[documentation]\n{}",
                AUDIENCES.map(|a| format!("{a}=['copy']\n")).concat()
            ),
        )
        .unwrap();
        let inv = Inventory::load(root).unwrap();
        assert!(inv.legacy.is_empty());
        assert!(
            inv.required
                .iter()
                .any(|k| k.to_string() == "store/users/copy")
        );
    }
}
