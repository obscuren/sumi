//! What a listing shows of a name's kind: its mark (`-F`), its colour (`--color`), and when
//! colour is on. For `ls`, and for any later tool that prints file names.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::Metadata;

/// What a name is, as a listing tells names apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Folder,
    /// A file someone may run (any `x` bit).
    Program,
    /// A service (on Sumi) or a socket.
    Service,
    /// A symbolic link (none on Sumi yet).
    Link,
    /// A named pipe (none on Sumi yet).
    Pipe,
    /// Any other file.
    Other,
}

/// The kind of the node `m` describes.
#[must_use]
pub fn kind(m: &Metadata) -> Kind {
    if m.is_symlink() {
        Kind::Link
    } else if m.is_dir() {
        Kind::Folder
    } else if !m.is_file() {
        special(m)
    } else if crate::platform::mode(m) & 0o111 != 0 {
        Kind::Program
    } else {
        Kind::Other
    }
}

/// The kind of a node that is no file, folder or link: on Sumi, a service.
#[cfg(target_os = "sumi")]
fn special(_: &Metadata) -> Kind {
    Kind::Service
}

/// The kind of a node that is no file, folder or link.
#[cfg(not(target_os = "sumi"))]
fn special(m: &Metadata) -> Kind {
    use std::os::unix::fs::FileTypeExt;
    let t = m.file_type();
    if t.is_socket() {
        Kind::Service
    } else if t.is_fifo() {
        Kind::Pipe
    } else {
        Kind::Other
    }
}

impl Kind {
    /// The mark `-F` puts after the name.
    #[must_use]
    pub fn mark(self) -> Option<char> {
        match self {
            Kind::Folder => Some('/'),
            Kind::Program => Some('*'),
            Kind::Service => Some('='),
            Kind::Link => Some('@'),
            Kind::Pipe => Some('|'),
            Kind::Other => None,
        }
    }

    /// The kind `LS_COLORS` calls `key`.
    fn of_key(key: &str) -> Option<Kind> {
        match key {
            "di" => Some(Kind::Folder),
            "ex" => Some(Kind::Program),
            "so" => Some(Kind::Service),
            "ln" => Some(Kind::Link),
            "pi" => Some(Kind::Pipe),
            "fi" => Some(Kind::Other),
            _ => None,
        }
    }
}

/// `--color`'s WHEN.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum When {
    Auto,
    Always,
    Never,
}

impl When {
    /// The WHEN written `word`.
    #[must_use]
    pub fn parse(word: &str) -> Option<When> {
        match word {
            "auto" => Some(When::Auto),
            "always" => Some(When::Always),
            "never" => Some(When::Never),
            _ => None,
        }
    }

    /// Whether to colour. `Auto`: on a `terminal`, unless `NO_COLOR` (`no_color`) is set to
    /// anything but nothing.
    #[must_use]
    pub fn on(self, terminal: bool, no_color: Option<&OsStr>) -> bool {
        match self {
            When::Auto => terminal && no_color.is_none_or(OsStr::is_empty),
            When::Always => true,
            When::Never => false,
        }
    }
}

/// The colour of each kind and extension, as SGR codes (`01;34`). The defaults are among the
/// terminal's 16 colours, so they are the theme's.
pub struct Colours {
    kinds: HashMap<Kind, String>,
    /// What a name must end with, and its code, in the order of `LS_COLORS`.
    endings: Vec<(String, String)>,
}

impl Colours {
    /// The defaults, changed by `ls_colors` (`LS_COLORS`: `di=35:*.md=33`). A value of anything
    /// but digits and `;` is ignored, so the variable cannot send the terminal other escape
    /// codes; an empty one means no colour. Keys this does not know are ignored.
    #[must_use]
    pub fn new(ls_colors: Option<&str>) -> Colours {
        let mut colours = Colours {
            kinds: [
                (Kind::Folder, "01;34"),
                (Kind::Program, "01;32"),
                (Kind::Service, "01;35"),
                (Kind::Link, "01;36"),
                (Kind::Pipe, "33"),
            ]
            .map(|(kind, code)| (kind, code.to_owned()))
            .into(),
            endings: Vec::new(),
        };
        for (key, code) in ls_colors
            .unwrap_or_default()
            .split(':')
            .filter_map(|entry| entry.split_once('='))
        {
            if !code.bytes().all(|b| b.is_ascii_digit() || b == b';') {
                continue;
            }
            if let Some(ending) = key.strip_prefix('*') {
                colours.endings.push((ending.to_owned(), code.to_owned()));
            } else if let Some(kind) = Kind::of_key(key) {
                colours.kinds.insert(kind, code.to_owned());
            }
        }
        colours
    }

    /// The code for `name`, a node of `kind`; `None` for no colour. Only a plain file's name
    /// is looked at, and the last ending that matches wins.
    #[must_use]
    pub fn code(&self, kind: Kind, name: &str) -> Option<&str> {
        let by_name = || {
            self.endings
                .iter()
                .rev()
                .find(|(ending, _)| name.ends_with(ending.as_str()))
                .map(|(_, code)| code)
        };
        (kind == Kind::Other)
            .then(by_name)
            .flatten()
            .or_else(|| self.kinds.get(&kind))
            .map(String::as_str)
            .filter(|code| !code.is_empty())
    }
}
