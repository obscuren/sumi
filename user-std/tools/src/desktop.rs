//! What the programs that ask the desktop for something share: how they report a failure, and
//! the names and folders of apps.

use std::io::Write;
use std::process::ExitCode;

use sumi_apps::{Origin, Place};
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
    pub(crate) fn fail(&mut self, word: &str, why: &str) {
        self.failed = true;
        self.line(&format!("{}: {word}: {why}", self.tool));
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

/// The bundle of the app `name`, which may end in `.app` already. None if no app can have that
/// name.
pub(crate) fn bundle(name: &str) -> Option<String> {
    let stem = name.strip_suffix(".app").unwrap_or(name);
    let bad = |c: char| c.is_control() || matches!(c, '/' | '\\');
    let valid = (1..=251).contains(&stem.len()) && !stem.starts_with('.') && !stem.contains(bad);
    valid.then(|| format!("{stem}.app"))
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
