use super::{AUDIENCES, Key, Manifest, Page};
use std::{collections::BTreeMap, fs, path::Path};

pub(super) fn slug(s: &str) -> bool {
    let parts: Vec<_> = s.split('-').collect();
    let dated = parts.len() >= 3
        && parts[..3]
            .iter()
            .zip([4, 2, 2])
            .all(|(p, n)| p.len() == n && p.bytes().all(|b| b.is_ascii_digit()));
    !dated
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

pub(super) fn manifest(path: &Path, id: &str) -> Result<Manifest, String> {
    let input = fs::read_to_string(path).map_err(|e| e.to_string())?;
    parse_manifest(&input, id)
}

fn parse_manifest(input: &str, id: &str) -> Result<Manifest, String> {
    let data = input.parse::<toml::Table>().map_err(|e| e.to_string())?;
    for key in data.keys() {
        if !matches!(key.as_str(), "subsystem" | "documentation" | "exclusions") {
            return Err(format!("unknown section {key}"));
        }
    }
    let table = |key: &str| {
        data.get(key)
            .and_then(toml::Value::as_table)
            .ok_or_else(|| format!("expected [{key}]"))
    };
    let info = table("subsystem")?;
    let field = |key: &str| {
        info.get(key)
            .and_then(toml::Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| format!("expected nonempty subsystem.{key}"))
    };
    if !slug(id) || field("id")? != id {
        return Err(format!("subsystem.id must match directory slug {id}"));
    }
    let docs = table("documentation")?;
    let mut exclusions = BTreeMap::new();
    if data.contains_key("exclusions") {
        for (audience, value) in table("exclusions")? {
            let reason = value
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| format!("missing reason for exclusions.{audience}"))?;
            exclusions.insert(audience.clone(), reason.to_owned());
        }
    }
    for audience in docs.keys().chain(exclusions.keys()) {
        if !AUDIENCES.contains(&audience.as_str()) {
            return Err(format!("unknown audience {audience}"));
        }
    }
    let mut topics = BTreeMap::new();
    for audience in AUDIENCES {
        let list = docs
            .get(audience)
            .and_then(toml::Value::as_array)
            .ok_or_else(|| format!("expected array documentation.{audience}"))?;
        if list.is_empty() != exclusions.contains_key(audience) {
            return Err(format!(
                "exclusions.{audience} required exactly when documentation.{audience} is empty"
            ));
        }
        let mut names = Vec::new();
        for entry in list {
            let topic = entry
                .as_str()
                .filter(|s| slug(s))
                .ok_or_else(|| format!("invalid slug in documentation.{audience}"))?
                .to_owned();
            if names.contains(&topic) {
                return Err(format!("duplicate topic {audience}/{topic}"));
            }
            names.push(topic);
        }
        topics.insert(audience.to_owned(), names);
    }
    Ok(Manifest {
        name: field("name")?.to_owned(),
        description: field("description")?.to_owned(),
        topics,
        exclusions,
    })
}

pub(super) fn page(root: &Path, path: &Path) -> Result<Page, String> {
    let input = fs::read_to_string(root.join(path)).map_err(|e| e.to_string())?;
    let page = parse_page(&input, path)?;
    for source in &page.sources {
        // Keep deleted dependencies available to affected and stale. Reject
        // symlink components even when the final file no longer exists.
        let name = source.strip_suffix('/').unwrap_or(source);
        if name.contains(['\\', ':'])
            || name.chars().any(char::is_control)
            || name.split('/').any(|p| matches!(p, "" | "." | ".."))
        {
            return Err(format!("invalid repository source {source:?}"));
        }
        let mut current = root.to_path_buf();
        for component in name.split('/') {
            current.push(component);
            match current.symlink_metadata() {
                Ok(m) if m.is_symlink() => return Err(format!("symlink in source {source}")),
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                Err(e) => return Err(format!("{source}: {e}")),
            }
        }
    }
    Ok(page)
}

pub(super) fn check_sources(root: &Path, page: &Page) -> Result<(), String> {
    for source in &page.sources {
        let file = root.join(source);
        let valid = if source.ends_with('/') {
            file.is_dir()
        } else {
            file.is_file()
        };
        if !valid {
            return Err(format!(
                "missing or incorrect source {source} (directories require a trailing /)"
            ));
        }
    }
    Ok(())
}

fn parse_page(input: &str, path: &Path) -> Result<Page, String> {
    let mut lines = input.lines();
    if lines.next() != Some("---") {
        return Err("missing YAML front matter".into());
    }
    let mut yaml = String::new();
    loop {
        let line = lines.next().ok_or("unterminated YAML front matter")?;
        if line == "---" {
            break;
        }
        yaml.push_str(line);
        yaml.push('\n');
    }
    let map: yaml_serde::Mapping =
        yaml_serde::from_str(&yaml).map_err(|e| format!("front matter: {e}"))?;
    for key in map.keys() {
        if !matches!(
            key.as_str(),
            Some(
                "title"
                    | "description"
                    | "audience"
                    | "subsystem"
                    | "topic"
                    | "status"
                    | "order"
                    | "sources"
                    | "since"
                    | "verified_at"
            )
        ) {
            return Err(format!("unknown front matter key {key:?}"));
        }
    }
    let field = |key: &str| {
        map.get(key)
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .ok_or_else(|| format!("expected nonempty string {key}"))
    };
    let title = field("title")?;
    field("description")?;
    let audience = field("audience")?;
    let subsystem = field("subsystem")?;
    let topic = field("topic")?;
    if !AUDIENCES.contains(&audience.as_str())
        || !slug(&subsystem)
        || !slug(&topic)
        || path != Path::new(&format!("docs/{audience}/{subsystem}/{topic}.md"))
    {
        return Err("audience, subsystem and topic must be valid slugs matching the path".into());
    }
    let status = field("status")?;
    if !matches!(
        status.as_str(),
        "draft" | "current" | "needs-review" | "historical" | "deprecated"
    ) {
        return Err(format!("unknown status {status}"));
    }
    let verified_at = if status == "current" || map.contains_key("verified_at") {
        let rev = field("verified_at")?;
        if rev.len() != 40 || !rev.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("verified_at must be a full Git commit ID".into());
        }
        Some(rev)
    } else {
        None
    };
    if map.contains_key("since") {
        field("since")?;
        // YAML values discard scalar style, so check the original spelling too.
        if !yaml.lines().any(|line| {
            line.strip_prefix("since:")
                .is_some_and(|v| v.trim_start().starts_with(['\'', '"']))
        }) {
            return Err("since must be a quoted version".into());
        }
    }
    let order = map
        .get("order")
        .and_then(|v| v.as_u64())
        .ok_or("expected nonnegative integer order")?;
    let sources = map
        .get("sources")
        .and_then(|v| v.as_sequence())
        .filter(|v| !v.is_empty())
        .ok_or("expected nonempty sources list")?
        .iter()
        .map(|v| {
            v.as_str()
                .map(str::to_owned)
                .ok_or("expected string source")
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Page {
        title,
        key: Key {
            subsystem,
            audience,
            topic,
        },
        order,
        status,
        sources,
        verified_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const PAGE: &str = "---\ntitle: Read\ndescription: Read a byte\naudience: users\nsubsystem: demo\ntopic: read\nstatus: draft\norder: 0\nsources: [src/]\n---\n# Read\n";

    #[test]
    fn topic_metadata() {
        let path = Path::new("docs/users/demo/read.md");
        let draft = parse_page(PAGE, path).unwrap();
        assert_eq!(draft.key.topic, "read");
        for (from, to) in [
            ("title: Read", "title: ["),
            ("title: Read", "title: '  '"),
            ("title: Read", "title: Read\ntitle: Read"),
            ("draft", "current"),
            ("draft", "draft\nverified_at: abc"),
            ("draft", "draft\nsince: 1.2.3"),
            ("title: Read", "since: 1.2.3\ntitle: |\n  since: '1.2.3'"),
            ("users", "reference"),
            ("order: 0", "order: -1"),
            ("[src/]", "[]"),
        ] {
            assert!(parse_page(&PAGE.replace(from, to), path).is_err(), "{to}");
        }
        let current = PAGE.replace(
            "draft",
            &format!("current\nsince: '1.0'\nverified_at: {}", "ab".repeat(20)),
        );
        parse_page(&current, path).unwrap();
    }

    #[test]
    fn sources_must_be_contained_and_exist_for_check() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = Path::new("docs/users/demo/read.md");
        fs::create_dir_all(root.join(path.parent().unwrap())).unwrap();
        fs::create_dir(root.join("src")).unwrap();
        let read = |source: &str| {
            fs::write(root.join(path), PAGE.replace("src/", source)).unwrap();
            page(root, path)
        };
        check_sources(root, &read("src/").unwrap()).unwrap();
        for source in ["deleted.rs", "src", "docs/users/demo/read.md/"] {
            assert!(check_sources(root, &read(source).unwrap()).is_err());
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink("..", root.join("escape")).unwrap();
        for source in [
            "/tmp",
            "../foo",
            "src/../file",
            "C:/tmp",
            "./src/",
            "src//foo",
        ] {
            assert!(read(source).is_err(), "{source}");
        }
        #[cfg(unix)]
        assert!(read("escape/missing").is_err());
    }

    #[test]
    fn manifest_requires_all_audiences_and_justified_exclusions() {
        let sample = include_str!("../../../docs/templates/subsystem/subsystem.toml");
        parse_manifest(sample, "kurafs").unwrap();
        assert!(parse_manifest(sample, "other").is_err());
        let empty = sample.replace("users = [\"file-recovery\"]", "users = []");
        parse_manifest(
            &format!("{empty}\n[exclusions]\nusers = 'internal'"),
            "kurafs",
        )
        .unwrap();
        for input in [
            empty.clone(),
            format!("{empty}\n[exclusions]\nusers = ' '"),
            sample.replace("users =", "missing ="),
            sample.replace("users =", "users = []\nusers ="),
            sample.replace("\"file-recovery\"", "\"read\",\"read\""),
            sample.replace("file-recovery", "2026-01-01-read"),
        ] {
            assert!(parse_manifest(&input, "kurafs").is_err(), "{input}");
        }
    }
}
