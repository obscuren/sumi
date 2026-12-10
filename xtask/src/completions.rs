//! Fude's completion files for Sumi's tools (plan 7e Task 5): written from the tools' own
//! command-line specs, so a completion never offers a flag the tool refuses (Review Focus 5),
//! and put into the system image under `share/fude/completions/<tool>` (`/sys/share/fude/
//! completions/`, where Fude looks after the user's own folder; the ramdisk's until phase 7.7). No tool runs at build time:
//! the specs are `const`s in `user-std/tools/src/specs.rs`, included here (ruling L16).

/// The tools' specs (`specs::ALL`).
mod specs {
    include!("../../user-std/tools/src/specs.rs");
}

/// Where the completion files go in the system image.
pub const FOLDER: &str = "share/fude/completions";

/// The completion files: `(image path, contents)`, one a tool.
pub fn files() -> Vec<(String, Vec<u8>)> {
    specs::ALL
        .iter()
        .map(|spec| {
            (
                format!("{FOLDER}/{}", spec.name),
                spec.completion().into_bytes(),
            )
        })
        .collect()
}

/// The tools' names, as their specs give them (for the tests of the image's programs).
#[cfg(test)]
pub fn tools() -> Vec<&'static str> {
    specs::ALL.iter().map(|spec| spec.name).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file a tool, named for it, holding its flags with their descriptions.
    #[test]
    fn a_completion_file_for_each_tool() {
        let files = files();
        assert_eq!(files.len(), specs::ALL.len());
        let (path, text) = files
            .iter()
            .find(|(p, _)| p == "share/fude/completions/head")
            .expect("head's file");
        assert!(path.ends_with("/head"));
        let text = String::from_utf8(text.clone()).unwrap();
        assert!(
            text.lines().any(|l| l == "-n --lines  the first NUM lines"),
            "{text}"
        );
        assert!(text.ends_with("--help  show this help\n"), "{text}");
        assert!(tools().contains(&"grep"));
    }
}
