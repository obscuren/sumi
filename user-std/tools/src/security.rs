//! `security`: shows what the user has chosen to trust, and takes it back. It never grants
//! anything. Its only part so far is `security apps`, the rights of the desktop's apps.
//!
//! What it lists goes to standard output, one line each, and everything else to standard error.

use std::io::{self, ErrorKind, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use sumi_apps::{Origin, Place, RIGHTS, Refused, ResultCode, Rights, UNCLEAR};
use sumi_args::{Parsed, safe};

use crate::desktop::{Folders, Voice, both};

/// The desktop, as [`sumi_apps`] gives it.
pub trait Desk {
    fn rights(&mut self) -> io::Result<Vec<Rights>>;
    fn reset(&mut self, app: &Place, right: Option<&str>) -> io::Result<()>;
}
#[cfg(target_os = "sumi")]
impl Desk for sumi_apps::Client {
    fn rights(&mut self) -> io::Result<Vec<Rights>> {
        sumi_apps::Client::rights(self)
    }
    fn reset(&mut self, app: &Place, right: Option<&str>) -> io::Result<()> {
        sumi_apps::Client::reset(self, app, right)
    }
}

/// This program's connection to the desktop, if the shell of a Suzuri window gave it one.
#[must_use]
pub fn connect() -> Option<Box<dyn Desk>> {
    #[cfg(target_os = "sumi")]
    return sumi_apps::Client::take().map(|c| Box::new(c) as _);
    #[cfg(not(target_os = "sumi"))]
    None
}

/// What `security` can show.
const PARTS: &str = "apps  Show what each app may do, and take it back";

/// The command line.
pub struct Args(Asked);
enum Asked {
    Parts,
    Apps,
    Reset {
        app: String,
        right: Option<String>,
        folders: Folders,
    },
}
impl Args {
    /// Relative paths start at `folder`, and `home` holds the user's `applications`. The error
    /// says what is wrong with the command line.
    pub fn new(parsed: &Parsed, folder: PathBuf, home: Option<PathBuf>) -> Result<Args, String> {
        let words: Vec<_> = parsed.operands.iter().map(String::as_str).collect();
        Ok(Args(match words[..] {
            [] => Asked::Parts,
            ["apps"] => Asked::Apps,
            ["apps", "reset"] => return Err("reset needs an app".into()),
            ["apps", "reset", app] | ["apps", "reset", app, _] => Asked::Reset {
                app: app.into(),
                right: words.get(3).map(|&right| right.into()),
                folders: Folders::new(folder, home),
            },
            ["apps", "reset", ..] => {
                return Err(
                    "reset takes one app and at most one right. Put a name with spaces in quotes"
                        .into(),
                );
            }
            ["apps", word, ..] => {
                return Err(format!("apps can only be followed by reset, not by {word}"));
            }
            ["", ..] => return Err("there is no part with an empty name".into()),
            [word, ..] => return Err(format!("there is no part {word}")),
        }))
    }
    /// Whether [`run`] needs the desktop for this.
    #[must_use]
    pub fn needs_desktop(&self) -> bool {
        !matches!(self.0, Asked::Parts)
    }
}

/// Does what `args` says and gives the exit status: 1 if it was not done, or not surely. Then
/// nothing is written to `out`.
pub fn run(
    args: &Args,
    desk: Option<&mut dyn Desk>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> ExitCode {
    let mut say = Voice::new("security", err);
    let lines = match (&args.0, desk) {
        (Asked::Parts, _) => vec![PARTS.into()],
        (_, None) => {
            say.no_connection();
            vec![]
        }
        (Asked::Apps, Some(desk)) => match desk.rights() {
            Ok(all) => rows(&all),
            Err(e) => {
                say.fail("", unseen(&e));
                vec![]
            }
        },
        (
            Asked::Reset {
                app,
                right,
                folders,
            },
            Some(desk),
        ) => {
            if let Err(why) = reset(desk, app, right.as_deref(), folders) {
                say.fail(app, &why);
            }
            vec![]
        }
    };
    for line in lines {
        // The caller gives a buffer and reports what goes wrong with the real output.
        let _ = writeln!(out, "{}", safe(&line));
    }
    say.status()
}

/// One line for each app with a right or a denial. Its name can have spaces, and the three
/// fields after it never do.
fn rows(all: &[Rights]) -> Vec<String> {
    let names = |rights: &[String]| match rights {
        [] => "-".into(),
        _ => rights.join(","),
    };
    let asked = |r: &&Rights| {
        [&r.allowed, &r.denied, &r.live]
            .iter()
            .any(|l| !l.is_empty())
    };
    let row = |r: &Rights| {
        let folder = match r.place.origin {
            Origin::System => "system",
            Origin::Home => "home",
        };
        format!(
            "{folder} {} allowed={} denied={} live={}",
            r.place.directory,
            names(&r.allowed),
            names(&r.denied),
            names(&r.live)
        )
    };
    let rows: Vec<_> = all.iter().filter(asked).map(row).collect();
    if rows.is_empty() {
        return vec!["No app has asked for anything".into()];
    }
    rows
}

/// The error says why `right`, or every right of `app`, was not reset, or not surely.
fn reset(
    desk: &mut dyn Desk,
    app: &str,
    right: Option<&str>,
    folders: &Folders,
) -> Result<(), String> {
    let nothing = |why: &dyn std::fmt::Display| format!("{why}. Nothing was reset");
    if let Some(right) = right.filter(|r| !RIGHTS.contains(r)) {
        let right = match right {
            "" => "with an empty name",
            _ => right,
        };
        let [first, second, third] = RIGHTS;
        return Err(nothing(&format!(
            "There is no right {right}. Name {first}, {second} or {third}, or none of them to \
             reset all three"
        )));
    }
    let named = folders.named(app).map_err(|why| nothing(&why))?;
    // All of them count, also those without a right: a name must mean one app.
    let all = desk.rights().map_err(|e| nothing(&unseen(&e)))?;
    let found: Vec<_> = all
        .into_iter()
        .map(|r| r.place)
        .filter(|p| p.directory == named.directory && named.origin.is_none_or(|o| o == p.origin))
        .collect();
    match &found[..] {
        [] => Err(nothing(&format!("The desktop knows no {}", named.place()))),
        [place] => desk.reset(place, right).map_err(|e| undone(&e)),
        _ => Err(nothing(&format!("{}. Name one by its path", both(&found)))),
    }
}

/// Why there is no list.
fn unseen(e: &io::Error) -> &'static str {
    match (Refused::code(e), e.kind()) {
        (Some(ResultCode::Denied), _) => "The desktop refused this. The screen may be locked",
        (Some(ResultCode::Busy), _) => {
            "Too much is being asked at once. Wait a little and try again"
        }
        // Without its list the desktop refuses every right. A login reads the stored one again,
        // which helps if only storing a change went wrong.
        (Some(ResultCode::Failed), _) => {
            "The desktop cannot use its list of permissions, so no app has any of these rights. \
             Log in again. If that does not help, the stored list cannot be read, and the desktop \
             does not repair it"
        }
        (Some(_), _) => "The desktop did not give its list of permissions. Try again",
        (None, ErrorKind::NotConnected) => {
            "The connection to the desktop has ended. Run security again"
        }
        (None, _) => "The desktop did not get the request. Try again",
    }
}
/// What became of a reset that did not simply work.
fn undone(e: &io::Error) -> String {
    match (Refused::code(e), e.kind()) {
        (Some(ResultCode::Stale), _) => {
            "The app was replaced or removed meanwhile, so nothing was reset. Look with security \
             apps"
                .into()
        }
        // The desktop then ends every live right and gives no new one in this session.
        (Some(ResultCode::Failed), _) => {
            "The desktop could not store this, so the old answer may still be remembered. No app \
             has any of these rights until you log in again. Look with security apps then"
                .into()
        }
        (Some(ResultCode::Denied | ResultCode::Busy), _) => {
            format!("{}. Nothing was reset", unseen(e))
        }
        (Some(_), _) | (None, UNCLEAR) => {
            "It is not known whether this was reset. Look with security apps".into()
        }
        (None, _) => format!("{}. Nothing was reset", unseen(e)),
    }
}
