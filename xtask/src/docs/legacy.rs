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
    if root.join(".git").exists() {
        let old = std::process::Command::new("git")
            .current_dir(root)
            .args(["show", &format!("HEAD:{FILE}")])
            .output()
            .map_err(|e| e.to_string())?;
        if old.status.success() {
            let (before, allowed) =
                parse(std::str::from_utf8(&old.stdout).map_err(|e| e.to_string())?)?;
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
