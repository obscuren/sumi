//! Documentation inventory. All commands use the same repository-relative identities.
mod build;
mod history;
mod legacy;
mod markdown;
mod navigation;
mod schema;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

const AUDIENCES: [&str; 7] = [
    "users",
    "developers",
    "administration",
    "internals",
    "contributing",
    "engineering",
    "reference",
];

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct Key {
    subsystem: String,
    audience: String,
    topic: String,
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}/{}", self.subsystem, self.audience, self.topic)
    }
}

impl Key {
    fn path(&self) -> PathBuf {
        PathBuf::from(format!(
            "docs/{}/{}/{}.md",
            self.audience, self.subsystem, self.topic
        ))
    }
}

#[derive(Debug)]
struct Page {
    title: String,
    key: Key,
    order: u64,
    status: String,
    sources: Vec<String>,
    verified_at: Option<String>,
}

#[derive(Debug)]
struct Manifest {
    name: String,
    description: String,
    topics: BTreeMap<String, Vec<String>>,
    exclusions: BTreeMap<String, String>,
}

#[derive(Default)]
struct Inventory {
    manifests: BTreeMap<String, Manifest>,
    pages: BTreeMap<Key, Page>,
    required: BTreeSet<Key>,
    legacy: BTreeSet<Key>,
}

#[cfg(test)]
mod tests;

use schema::slug;

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

fn entries(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let err = |e| format!("{}: {e}", dir.display());
    let mut paths = Vec::new();
    for entry in fs::read_dir(dir).map_err(err)? {
        let path = entry.map_err(err)?.path();
        if path.is_symlink() || path.to_str().is_none() {
            return Err(format!(
                "{}: expected a UTF-8 path without symlinks",
                path.display()
            ));
        }
        paths.push(path);
    }
    paths.sort();
    Ok(paths)
}

impl Inventory {
    fn load(root: &Path) -> Result<Self, String> {
        let (legacy, retired) = legacy::load(root)?;
        let mut inv = Self {
            required: legacy.clone(),
            legacy,
            ..Self::default()
        };
        let docs = root.join("docs");
        let subsystems = docs.join("subsystems");
        if subsystems.exists() {
            for dir in entries(&subsystems)? {
                if dir.ends_with("README.md") {
                    continue;
                }
                let id = dir.file_name().unwrap().to_str().unwrap();
                if !slug(id) || !dir.is_dir() {
                    return Err(format!("{}: invalid subsystem", dir.display()));
                }
                let path = dir.join("subsystem.toml");
                let manifest =
                    schema::manifest(&path, id).map_err(|e| format!("{}: {e}", path.display()))?;
                for (audience, topics) in &manifest.topics {
                    for topic in topics {
                        inv.required.insert(Key {
                            subsystem: id.into(),
                            audience: audience.clone(),
                            topic: topic.clone(),
                        });
                    }
                }
                inv.manifests.insert(id.into(), manifest);
            }
        }
        for key in retired {
            if !inv.required.contains(&key) {
                return Err(format!("{key}: retired gap must remain in subsystem.toml"));
            }
        }
        for audience in AUDIENCES {
            for dir in entries(&docs.join(audience))? {
                if dir.ends_with("README.md") || dir.ends_with("AGENTS.md") {
                    continue;
                }
                if !dir.is_dir() {
                    return Err(format!("{}: expected subsystem directory", dir.display()));
                }
                for path in entries(&dir)? {
                    if path.ends_with("README.md") || path.ends_with("assets") && path.is_dir() {
                        continue;
                    }
                    let rel = path.strip_prefix(root).unwrap();
                    let page =
                        schema::page(root, rel).map_err(|e| format!("{}: {e}", rel.display()))?;
                    if !inv.required.contains(&page.key) {
                        return Err(format!(
                            "{}: undeclared topic, add to subsystem.toml",
                            rel.display()
                        ));
                    }
                    inv.pages.insert(page.key.clone(), page);
                }
            }
        }
        Ok(inv)
    }

    fn state(&self, key: &Key, stale: &BTreeMap<Key, String>) -> &'static str {
        match self.pages.get(key) {
            None => "missing",
            Some(p) if p.status == "current" && !stale.contains_key(key) => "verified",
            _ => "pending",
        }
    }

    fn check(&self, root: &Path, stale: &BTreeMap<Key, String>) -> Result<(), String> {
        let mut errors = Vec::new();
        for (key, page) in &self.pages {
            if let Err(e) = schema::check_sources(root, page) {
                errors.push(format!("{}: {e}", key.path().display()));
            }
        }
        for key in &self.required {
            let state = self.state(key, stale);
            let legacy = self.legacy.contains(key);
            if !legacy && state != "verified" {
                errors.push(format!(
                    "{}: new required topic {state}",
                    key.path().display()
                ));
            }
            if legacy && state == "verified" {
                errors.push(format!("{key}: retire verified gap from docs/inventory/legacy.toml and retain its manifest obligation"));
            }
            if legacy
                && self
                    .manifests
                    .get(&key.subsystem)
                    .is_some_and(|m| !m.topics[&key.audience].contains(&key.topic))
            {
                errors.push(format!("{key}: manifest drops legacy obligation"));
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("\n"))
        }
    }
}

impl Inventory {
    fn coverage(
        &self,
        filter: Option<&str>,
        stale: &BTreeMap<Key, String>,
    ) -> Result<String, String> {
        if let Some(id) = filter {
            if !self.manifests.contains_key(id) && !self.required.iter().any(|k| k.subsystem == id)
            {
                return Err(format!("unknown subsystem {id}"));
            }
        }
        let include = |id: &str| filter.is_none_or(|f| f == id);
        let mut out = String::new();
        for (id, m) in &self.manifests {
            if include(id) {
                out.push_str(&format!("{id} — {} ({})\n", m.name, m.description));
            }
        }
        for audience in AUDIENCES {
            let mut verified = 0;
            let mut pending = 0;
            let mut missing = 0;
            let mut excluded = 0;
            for k in self
                .required
                .iter()
                .filter(|k| k.audience == audience && include(&k.subsystem))
            {
                let state = self.state(k, stale);
                match state {
                    "verified" => verified += 1,
                    "missing" => missing += 1,
                    _ => pending += 1,
                }
                let debt = if self.legacy.contains(k) {
                    " legacy"
                } else {
                    ""
                };
                let detail = self
                    .pages
                    .get(k)
                    .map(|p| format!(" ({}, order {})", p.status, p.order))
                    .unwrap_or_default();
                out.push_str(&format!("{state}{debt} {k}{detail}\n"));
            }
            for (id, m) in &self.manifests {
                if include(id)
                    && let Some(reason) = m.exclusions.get(audience)
                {
                    out.push_str(&format!("inapplicable {id}/{audience}: {reason}\n"));
                    excluded += 1;
                }
            }
            let total = verified + pending + missing;
            out.push_str(&format!(
                "{audience}: {total} required, {verified} verified, {pending} pending, \
                 {missing} missing, {excluded} inapplicable\n"
            ));
        }
        Ok(out)
    }
}

const USAGE: &str = "usage: cargo xtask docs <check|coverage [subsystem]|missing|stale|affected --base REV|generate|build>";

pub(super) fn run(root: &Path, args: &[String]) -> Result<String, String> {
    let inv = Inventory::load(root)?;
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["affected", "--base", base] => history::affected(root, base, &inv.pages),
        ["missing"] => Ok(inv
            .required
            .iter()
            .filter(|k| !inv.pages.contains_key(k))
            .map(|k| {
                let kind = if inv.legacy.contains(k) {
                    "legacy"
                } else {
                    "new"
                };
                format!("{kind} {k}\n")
            })
            .collect()),
        ["stale"] => Ok(history::stale(root, &inv.pages)
            .into_iter()
            .map(|(k, why)| format!("{k}: {why}\n"))
            .collect()),
        ["coverage"] | ["coverage", _] => {
            inv.coverage(args.get(1).copied(), &history::stale(root, &inv.pages))
        }
        ["generate"] => {
            navigation::refresh(root, &inv, true)?;
            Ok("Subsystem navigation refreshed.\n".into())
        }
        ["check"] | ["build"] => {
            inv.check(root, &history::stale(root, &inv.pages))?;
            build::validate(root, &inv)?;
            if args[0] == "build" {
                return build::build(root, &inv);
            }
            Ok(format!(
                "documentation checked, {} legacy gaps (see coverage)\n",
                inv.legacy.len()
            ))
        }
        _ => Err(USAGE.into()),
    }
}
