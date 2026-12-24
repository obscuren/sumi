//! What the programs that ask the desktop for something share: how they report a failure, and
//! the names and folders of apps.

use std::fmt;
use std::fs;
use std::io::Write;
use std::path::{self, Path, PathBuf};
use std::process::ExitCode;

use sumi_apps::{App, Origin, Place};
use sumi_args::safe;

/// Standard error, for all that `tool` says there. Everything goes through [`safe`]: an app, a
/// file or a bundle can have any name, and none may control the terminal.
pub(crate) struct Voice<'a> {
    tool: &'static str,
    pub(crate) err: &'a mut dyn Write,
    /// The exit status is then 1.
    pub(crate) failed: bool,
}
impl<'a> Voice<'a> {
    pub(crate) fn new(tool: &'static str, err: &'a mut dyn Write) -> Self {
        Voice {
            tool,
            err,
            failed: false,
        }
    }
    pub(crate) fn line(&mut self, text: &str) {
        // Nobody is left to tell if this fails.
        let _ = writeln!(self.err, "{}", safe(text));
    }
    /// `word` is what the user called it, and may be empty.
    pub(crate) fn fail(&mut self, word: &str, why: &str) {
        self.failed = true;
        let word = match word {
            "" => String::new(),
            _ => format!("{word}: "),
        };
        self.line(&format!("{}: {word}{why}", self.tool));
    }
    /// The program was not started by the shell of a Suzuri window.
    pub(crate) fn no_connection(&mut self) {
        self.failed = true;
        self.line(&format!(
            "{} has no connection to the desktop. Run it directly in a Suzuri window, \
             not from a script or a background list.",
            self.tool
        ));
    }
    pub(crate) fn status(&self) -> ExitCode {
        ExitCode::from(u8::from(self.failed))
    }
}

/// The bundle of the app `name`, which may end in `.app` already.
pub(crate) fn bundle(name: &str) -> Result<String, Unnamed> {
    if name.is_empty() {
        return Err(Unnamed::Empty);
    }
    let stem = name.strip_suffix(".app").unwrap_or(name);
    let bad = |c: char| c.is_control() || matches!(c, '/' | '\\');
    let valid = (1..=251).contains(&stem.len()) && !stem.starts_with('.') && !stem.contains(bad);
    valid.then(|| format!("{stem}.app")).ok_or(Unnamed::Name)
}
pub(crate) fn folder(origin: Origin) -> &'static str {
    match origin {
        Origin::System => "/applications",
        Origin::Home => "~/applications",
    }
}
pub(crate) fn path_of(place: &Place) -> String {
    format!("{}/{}", folder(place.origin), place.directory)
}
/// What to say about an app that is in both folders.
pub(crate) fn both(places: &[Place]) -> String {
    let places: Vec<_> = places.iter().map(path_of).collect();
    format!("This app is in both folders: {}", places.join(" and "))
}

/// An app that the user named. Without `origin` it must be in only one of the two folders.
pub(crate) struct Named {
    pub(crate) origin: Option<Origin>,
    pub(crate) directory: String,
}
impl Named {
    pub(crate) fn app(&self) -> App<'_> {
        App {
            origin: self.origin,
            directory: &self.directory,
        }
    }
    /// `Edit.app in /applications`.
    pub(crate) fn place(&self) -> String {
        let folder = match self.origin {
            None => "/applications or ~/applications",
            Some(origin) => folder(origin),
        };
        format!("{} in {folder}", self.directory)
    }
}
/// Why a word names no app.
pub(crate) enum Unnamed {
    Empty,
    Name,
    /// The path is in a folder that holds the apps of both the system and the user.
    Shared,
    /// The path of something else. `home`: it is known where `~/applications` is.
    Elsewhere {
        home: bool,
    },
}
impl fmt::Display for Unnamed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Empty => "The name of the app is empty",
            Self::Name => "No app can have this name",
            Self::Shared => {
                "/applications and ~/applications are the same folder here. Begin the path with \
                 the one that you mean"
            }
            Self::Elsewhere { home: true } => "This app is not in /applications or ~/applications",
            Self::Elsewhere { home: false } => {
                "This app is not in /applications. HOME does not say where ~/applications is"
            }
        })
    }
}

/// Where the paths on the command line start, and where the user's apps are.
pub(crate) struct Folders {
    current: PathBuf,
    home: Option<PathBuf>,
}
impl Folders {
    /// Relative paths start at `current`, and `home` holds the user's `applications`.
    pub(crate) fn new(current: PathBuf, home: Option<PathBuf>) -> Self {
        Folders {
            current,
            // An empty one would make every `applications` the user's.
            home: home.filter(|h| h.has_root()),
        }
    }
    pub(crate) fn path(&self, word: &str) -> PathBuf {
        self.current.join(word)
    }
    /// The app that `word` names: by its path if it has a `/`, else by its name.
    pub(crate) fn named(&self, word: &str) -> Result<Named, Unnamed> {
        if word.contains('/') {
            return self.installed(&self.path(word));
        }
        Ok(Named {
            origin: None,
            directory: bundle(word)?,
        })
    }
    /// The app at `path`, with or without `.app`, if that is directly in one of the two folders
    /// for apps. Whether it is there is for the desktop to say.
    ///
    /// One folder may be a link to the other. The path as the user wrote it says which is meant,
    /// and what it leads to counts only after that. If HOME is `/` both have the same path, which
    /// is the system's.
    pub(crate) fn installed(&self, path: &Path) -> Result<Named, Unnamed> {
        let elsewhere = Unnamed::Elsewhere {
            home: self.home.is_some(),
        };
        let name = path.file_name().and_then(|n| n.to_str());
        let (Some(name), Some(parent)) = (name, path.parent()) else {
            return Err(elsewhere);
        };
        let Ok(directory) = bundle(name) else {
            return Err(elsewhere);
        };
        let system = PathBuf::from("/applications");
        let home = self.home.as_ref().map(|h| h.join("applications"));
        let both = [(Origin::System, Some(system)), (Origin::Home, home)];
        // Both folders can match, the system's first, or none.
        let find = |same: &dyn Fn(&Path) -> bool| {
            let matches = |f: &Option<PathBuf>| f.as_deref().is_some_and(same);
            let found = both.iter().filter(|(_, folder)| matches(folder));
            found.map(|(origin, _)| *origin).collect::<Vec<_>>()
        };
        let mut found = find(&|folder| folder == parent);
        found.truncate(1);
        if found.is_empty() {
            let parent = full(parent);
            found = find(&|folder| full(folder) == parent);
        }
        match found[..] {
            [] => Err(elsewhere),
            [origin] => Ok(Named {
                origin: Some(origin),
                directory,
            }),
            _ => Err(Unnamed::Shared),
        }
    }
}
/// `path` in the one way that every path to the same folder has.
fn full(path: &Path) -> PathBuf {
    let path = if path.as_os_str().is_empty() {
        Path::new(".")
    } else {
        path
    };
    fs::canonicalize(path)
        .or_else(|_| path::absolute(path))
        .unwrap_or_else(|_| path.to_owned())
}
