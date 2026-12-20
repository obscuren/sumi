//! Structural checks only. Never fetch external URLs or execute article content.
use pulldown_cmark::{BrokenLink, CodeBlockKind, Event, LinkType, Options, Parser, Tag, TagEnd};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

const OPTIONS: Options = Options::ENABLE_TABLES.union(Options::ENABLE_YAML_STYLE_METADATA_BLOCKS);

pub(super) fn inspect(root: &Path, rel: &Path) -> Result<BTreeSet<PathBuf>, String> {
    if rel
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
        || rel.ancestors().any(|p| root.join(p).is_symlink())
        || !root.join(rel).is_file()
    {
        return Err("expected a local Markdown file without symlinks".into());
    }
    let input = super::read(&root.join(rel))?;
    let mut links = BTreeSet::new();
    let mut image_alt = None;
    let mut block = None;
    let mut code = String::new();
    // Unresolved full and collapsed references are errors. Single bracketed
    // words are also ordinary prose, so leave shortcuts alone.
    let broken = |link: BrokenLink<'_>| {
        matches!(link.link_type, LinkType::Reference | LinkType::Collapsed)
            .then(|| ("".into(), "".into()))
    };
    let parser = Parser::new_with_broken_link_callback(&input, OPTIONS, Some(broken));
    for (event, span) in parser.into_offset_iter() {
        match event {
            Event::Start(Tag::Link { ref dest_url, .. } | Tag::Image { ref dest_url, .. }) => {
                let image = matches!(event, Event::Start(Tag::Image { .. }));
                if image {
                    image_alt = Some(String::new());
                }
                if dest_url.is_empty() {
                    return Err(format!("empty or unresolved link {}", &input[span]));
                }
                if !image
                    && ["https://", "http://", "mailto:"]
                        .iter()
                        .any(|prefix| dest_url.starts_with(prefix))
                {
                    continue;
                }
                let target =
                    resolve(root, rel, dest_url, image).map_err(|e| format!("{dest_url}: {e}"))?;
                links.insert(target);
            }
            Event::Text(text) | Event::Code(text) => {
                if let Some(alt) = &mut image_alt {
                    alt.push_str(&text);
                }
                if block.is_some() {
                    code.push_str(&text);
                }
            }
            Event::End(TagEnd::Image) => {
                if image_alt.take().unwrap_or_default().trim().is_empty() {
                    return Err("missing image alt text".into());
                }
            }
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(lang))) => {
                let raw = &input[span];
                let marker = raw.as_bytes()[0] as char;
                let width = raw.len() - raw.trim_start_matches(marker).len();
                let closing = raw.lines().last().unwrap_or_default().trim();
                if closing.len() < width || !closing.trim_matches(marker).is_empty() {
                    return Err(format!("unclosed {lang} code fence"));
                }
                block = Some(lang);
            }
            Event::End(TagEnd::CodeBlock) => {
                if let Some(lang) = block.take() {
                    example(&lang, &code)?;
                    code.clear();
                }
            }
            _ => {}
        }
    }
    Ok(links)
}

fn resolve(root: &Path, rel: &Path, url: &str, image: bool) -> Result<PathBuf, String> {
    let decode = |s: &str| {
        percent_encoding::percent_decode_str(s)
            .decode_utf8()
            .map(|s| s.into_owned())
            .map_err(|e| e.to_string())
    };
    let (path, fragment) = url.split_once('#').unwrap_or((url, ""));
    let path = decode(path.split('?').next().unwrap())?;
    if path.contains([':', '\\']) || path.chars().any(char::is_control) {
        return Err("expected a relative local path".into());
    }
    let mut target = if path.is_empty() {
        rel.to_owned()
    } else {
        rel.parent().unwrap().to_owned()
    };
    for part in Path::new(&path).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir if target.pop() => {}
            Component::Normal(name) if name != ".git" && name != "target" => {
                target.push(name);
                if root.join(&target).is_symlink() {
                    return Err("unexpected symlink".into());
                }
            }
            _ => return Err("outside repository sources".into()),
        }
    }
    let file = root.join(&target);
    if image {
        check_image(&file)?;
    } else if !file.is_file() && !file.is_dir() {
        return Err("missing target".into());
    }
    if !fragment.is_empty() {
        let anchor = decode(fragment)?;
        if file.extension().is_none_or(|e| e != "md")
            || !anchors(&super::read(&file)?).contains(&anchor)
        {
            return Err(format!("missing heading #{fragment}"));
        }
    }
    Ok(target)
}

fn anchors(input: &str) -> BTreeSet<String> {
    let mut anchors = BTreeSet::new();
    let mut heading = None;
    for event in Parser::new_ext(input, OPTIONS) {
        match event {
            Event::Start(Tag::Heading { .. }) => heading = Some(String::new()),
            Event::Text(text) | Event::Code(text) => {
                if let Some(h) = &mut heading {
                    h.push_str(&text);
                }
            }
            Event::End(TagEnd::Heading(_)) => {
                let slug: String = heading
                    .take()
                    .unwrap()
                    .to_lowercase()
                    .chars()
                    .filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ' '))
                    .collect();
                let slug = slug.replace(' ', "-");
                let mut candidate = slug.clone();
                let mut n = 1;
                while !anchors.insert(candidate.clone()) {
                    candidate = format!("{slug}-{n}");
                    n += 1;
                }
            }
            _ => {}
        }
    }
    anchors
}

fn example(lang: &str, body: &str) -> Result<(), String> {
    if body.trim().is_empty() {
        return Err(format!("empty {lang} example"));
    }
    match lang.split([',', ' ']).next().unwrap() {
        "toml" => {
            body.parse::<toml::Table>()
                .map_err(|e| format!("TOML example: {e}"))?;
        }
        "rust" => {
            if syn::parse_file(body).is_err() {
                syn::parse_str::<syn::Block>(&format!("{{{body}\n}}"))
                    .map_err(|e| format!("Rust example: {e}"))?;
            }
        }
        "mermaid" => {
            let mut lines = body
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.starts_with("%%"));
            let kind = lines.next().and_then(|s| s.split_whitespace().next());
            if !matches!(
                kind,
                Some(
                    "flowchart"
                        | "graph"
                        | "sequenceDiagram"
                        | "stateDiagram"
                        | "stateDiagram-v2"
                        | "classDiagram"
                        | "erDiagram"
                        | "gantt"
                        | "journey"
                        | "pie"
                        | "mindmap"
                        | "timeline"
                        | "gitGraph"
                )
            ) || lines.next().is_none()
            {
                return Err("expected Mermaid diagram declaration and body".into());
            }
        }
        _ => {}
    }
    Ok(())
}

fn check_image(path: &Path) -> Result<(), String> {
    if !path.is_file() {
        return Err("missing image".into());
    }
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    let valid = match path.extension().and_then(|e| e.to_str()) {
        Some("png") => {
            bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.ends_with(b"IEND\xaeB`\x82")
        }
        Some("jpg" | "jpeg") => bytes.starts_with(&[255, 216, 255]) && bytes.ends_with(&[255, 217]),
        Some("webp") => bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"),
        Some("gif") => bytes.starts_with(b"GIF8") && bytes.ends_with(b";"),
        Some("svg") => svg(&bytes)?,
        _ => false,
    };
    if !valid {
        return Err("invalid or unsupported image".into());
    }
    Ok(())
}

fn svg(bytes: &[u8]) -> Result<bool, String> {
    use quick_xml::events::Event::*;
    let mut reader = quick_xml::Reader::from_reader(bytes);
    let mut depth = 0;
    let mut seen = false;
    loop {
        let event = reader.read_event().map_err(|e| format!("SVG: {e}"))?;
        match &event {
            Start(tag) | Empty(tag) => {
                if depth == 0 {
                    if seen || tag.local_name().as_ref() != b"svg" {
                        return Ok(false);
                    }
                    seen = true;
                }
                for attr in tag.attributes() {
                    attr.map_err(|e| format!("SVG: {e}"))?;
                }
                if matches!(event, Start(_)) {
                    depth += 1;
                }
            }
            End(_) => depth -= 1,
            Text(text) if depth == 0 && !text.iter().all(u8::is_ascii_whitespace) => {
                return Ok(false);
            }
            Eof => return Ok(seen && depth == 0),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn offline_links_and_images() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir_all(root.join("docs/assets")).unwrap();
        fs::write(root.join("docs/assets/map.svg"), "<svg><g/></svg>").unwrap();
        fs::write(root.join("next page.md"), "# A **new** `day`!\n").unwrap();
        let test = |s: &str| {
            fs::write(root.join("docs/test.md"), s).unwrap();
            inspect(root, Path::new("docs/test.md"))
        };
        let links = test(concat!(
            "[go][ref] ![map](assets/map.svg) [web](https://example.org)\n\n",
            "[ref]: ../next%20page.md#a-new-day"
        ))
        .unwrap();
        assert_eq!(
            links,
            BTreeSet::from([
                PathBuf::from("next page.md"),
                PathBuf::from("docs/assets/map.svg")
            ])
        );
        for bad in [
            "[go](#oops)",
            "[go][unknown]",
            "[go](missing)",
            "[go](%2Ftmp)",
            "[go](../../bad)",
            "![](assets/map.svg)",
            "![x](assets/missing.svg)",
            "![x](https://example.org/map.svg)",
        ] {
            assert!(test(bad).is_err(), "{bad}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("..", root.join("outside")).unwrap();
            assert!(test("[link](../outside)").is_err());
            std::os::unix::fs::symlink("test.md", root.join("docs/alias.md")).unwrap();
            assert!(inspect(root, Path::new("docs/alias.md")).is_err());
        }
        for bad in ["", "<svg><g></svg>", "<svg>", "<html/>"] {
            fs::write(root.join("docs/assets/map.svg"), bad).unwrap();
            assert!(test("![x](assets/map.svg)").is_err(), "{bad}");
        }
    }

    #[test]
    fn fenced_examples() {
        let temp = tempfile::tempdir().unwrap();
        let test = |s: &str| {
            fs::write(temp.path().join("test.md"), s).unwrap();
            inspect(temp.path(), Path::new("test.md"))
        };
        test("~~~mermaid\nflowchart LR\n A --> B\n~~~\n\n~~~toml\nid = 2\n~~~\n").unwrap();
        for bad in [
            "~~~toml\nx = [\n~~~",
            "~~~mermaid\nflowchart LR\n~~~",
            "~~~mermaid\nno diagram\n~~~",
            "~~~rust\nfn main(\n~~~",
            "~~~sh\n~~~",
            "~~~sh\necho unfinished\n",
        ] {
            assert!(test(bad).is_err(), "{bad}");
        }
    }
}
