//! Offline validation of the authored graph and local Markdown reading indexes.
use super::*;

fn inspect(root: &Path, path: &Path) -> Result<BTreeSet<PathBuf>, String> {
    markdown::inspect(root, path).map_err(|e| format!("{}: {e}", path.display()))
}

fn require(from: &Path, links: &BTreeSet<PathBuf>, to: &Path) -> Result<(), String> {
    if !links.contains(to) {
        return Err(format!(
            "{}: missing reading path to {}",
            from.display(),
            to.display()
        ));
    }
    Ok(())
}

pub(super) fn validate(root: &Path, inv: &Inventory) -> Result<(), String> {
    navigation::refresh(root, inv, false)?;
    let index = Path::new("docs/README.md");
    let library = inspect(root, index)?;
    for id in inv.manifests.keys() {
        let landing = PathBuf::from(format!("docs/subsystems/{id}/README.md"));
        require(index, &library, &landing)?;
        let links = inspect(root, &landing)?;
        for key in inv.pages.keys().filter(|k| &k.subsystem == id) {
            require(&landing, &links, &key.path())?;
        }
    }
    for audience in AUDIENCES {
        let publication = PathBuf::from(format!("docs/{audience}/README.md"));
        require(index, &library, &publication)?;
        let mut routes = inspect(root, &publication)?;
        // An existing publication can introduce a series via a nested index.
        let directory = root.join("docs").join(audience);
        for dir in entries(&directory)? {
            let child = dir.join("README.md");
            if dir.is_dir() && child.is_file() {
                let rel = child.strip_prefix(root).unwrap();
                let links = inspect(root, rel)?;
                if routes.contains(rel) {
                    routes.extend(links);
                }
            }
        }
        for key in inv.pages.keys().filter(|k| k.audience == audience) {
            require(&publication, &routes, &key.path())?;
            inspect(root, &key.path())?;
        }
    }
    for file in ["docs/templates/README.md", "docs/inventory/README.md"] {
        if root.join(file).exists() {
            inspect(root, Path::new(file))?;
        }
    }
    Ok(())
}

// Keep the original article as the single source. The validation edition is
// local to this checkout and all its relative links work without a server.
pub(super) fn build(root: &Path, inv: &Inventory) -> Result<String, String> {
    let revision = history::git(root, &["rev-parse", "--verify", "HEAD"])?;
    let edition = format!("Development working tree based on {}", revision.trim());
    let parent = root.join("target/docs");
    if root.join("target").is_symlink() || parent.is_symlink() {
        return Err("target/docs: refusing symlinked output directory".into());
    }
    let err = |e| format!("{}: {e}", parent.display());
    fs::create_dir_all(&parent).map_err(err)?;
    let output = tempfile::Builder::new()
        .prefix("validation-")
        .tempdir_in(&parent)
        .map_err(err)?;
    let mut index =
        format!("# Sumi documentation\n\n{edition}\n\n[Library](../../../docs/README.md)\n\n");
    for audience in AUDIENCES {
        let mut publication = format!(
            "# {audience}\n\n{edition}\n\n[Reading order](../../../docs/{audience}/README.md)\n\n"
        );
        let mut pages: Vec<_> = inv
            .pages
            .values()
            .filter(|p| p.key.audience == audience)
            .collect();
        pages.sort_by_key(|p| (p.order, &p.key.topic, &p.key.subsystem));
        for page in pages {
            publication.push_str(&format!(
                "- [{}](../../../{}) ({})\n",
                page.key,
                page.key.path().display(),
                page.status
            ));
        }
        fs::write(output.path().join(format!("{audience}.md")), publication).map_err(err)?;
        index.push_str(&format!("- [{audience}]({audience}.md)\n"));
    }
    for id in inv.manifests.keys() {
        index.push_str(&format!(
            "\n[{id}](../../../docs/subsystems/{id}/README.md)\n"
        ));
    }
    fs::write(output.path().join("README.md"), index).map_err(err)?;
    for path in entries(output.path())? {
        inspect(root, path.strip_prefix(root).unwrap())?;
    }
    Ok(format!(
        "Local validation edition: {}\n",
        output.keep().join("README.md").display()
    ))
}
