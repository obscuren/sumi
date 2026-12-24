//! `security` against a desktop that only takes notes.

mod common;

use common::Dir;
use std::io::{self, ErrorKind};
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::ExitCode;
use sumi_apps::{Origin, Place, RIGHTS, Refused, ResultCode as Code, Rights};
use tools::security::{Args, Desk, run};
use tools::specs::SECURITY;

const BIN: &str = env!("CARGO_BIN_EXE_security");
/// `$HOME` in the test's folder.
const HOME: &str = "home/ann";

#[derive(Default)]
struct Fake {
    rights: Vec<Rights>,
    /// Instead of the list, and instead of the reset.
    no_list: Option<io::Error>,
    no_reset: Option<io::Error>,
    /// Each reset that was asked for.
    asked: Vec<(Place, Option<String>)>,
}
impl Desk for Fake {
    fn rights(&mut self) -> io::Result<Vec<Rights>> {
        self.no_list.take().map_or(Ok(self.rights.clone()), Err)
    }
    fn reset(&mut self, app: &Place, right: Option<&str>) -> io::Result<()> {
        self.asked.push((app.clone(), right.map(Into::into)));
        self.no_reset.take().map_or(Ok(()), Err)
    }
}

fn place(origin: Origin, directory: &str) -> Place {
    Place {
        origin,
        directory: directory.into(),
    }
}
/// With what is allowed, denied and live.
fn app(origin: Origin, directory: &str, rights: [&[&str]; 3]) -> Rights {
    let [allowed, denied, live] = rights.map(|l| l.iter().map(|s| (*s).to_owned()).collect());
    Rights {
        place: place(origin, directory),
        allowed,
        denied,
        live,
    }
}
const BOTH: &[&str] = &["geometry", "desktop"];
const NONE: [&[&str]; 3] = [&[]; 3];
/// Edit from both folders. Meter and one Edit have never asked for anything.
fn desktop() -> Fake {
    use Origin::*;
    Fake {
        rights: vec![
            app(System, "Edit.app", NONE),
            app(System, "Meter.app", NONE),
            app(Home, "Edit.app", [&["desktop"], &["overlay"], &[]]),
            app(Home, "Glaze.app", [BOTH, &[], BOTH]),
        ],
        ..Fake::default()
    }
}
fn refused(code: Code) -> Option<io::Error> {
    Some(Refused(code).into())
}

#[derive(Debug)]
struct Ran {
    code: ExitCode,
    out: String,
    err: String,
}
fn args(dir: &Dir, words: &[&str]) -> Result<Args, String> {
    let words = words.iter().map(|w| (*w).to_owned());
    let parsed = SECURITY.parse(words).unwrap();
    Args::new(&parsed, dir.path().to_owned(), Some(dir.path().join(HOME)))
}
fn security_in(dir: &Dir, desk: &mut Fake, words: &[&str]) -> Ran {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run(&args(dir, words).unwrap(), Some(desk), &mut out, &mut err);
    let [out, err] = [out, err].map(|b| String::from_utf8(b).unwrap());
    // Whatever an app is called.
    for line in out.lines().chain(err.lines()) {
        assert_eq!(line, sumi_args::safe(line));
    }
    // Only a failure says something on standard error, and every failure does, in one line.
    let failed = code != ExitCode::SUCCESS;
    assert_eq!(err.lines().count(), usize::from(failed), "{err}");
    Ran { code, out, err }
}
/// It works, and prints this.
fn fine(desk: &mut Fake, words: &[&str]) -> String {
    let ran = security_in(&Dir::new(), desk, words);
    assert_eq!(ran.code, ExitCode::SUCCESS, "{ran:?}");
    ran.out
}
/// It fails with this on standard error, after so many requests for a reset.
fn fails(desk: &mut Fake, words: &[&str], resets: usize) -> String {
    let ran = security_in(&Dir::new(), desk, words);
    assert_eq!((ran.code, &*ran.out), (ExitCode::FAILURE, ""), "{ran:?}");
    assert_eq!(desk.asked.len(), resets, "{words:?}");
    ran.err
}
/// `security apps reset` with these.
fn reset<'a>(words: &[&'a str]) -> Vec<&'a str> {
    [&["apps", "reset"], words].concat()
}

/// The program itself, which has no desktop here.
#[test]
fn only_the_part_about_apps_needs_the_desktop() {
    common::help_and_usage(BIN, "security");
    let dir = Dir::new();
    assert!(!args(&dir, &[]).unwrap().needs_desktop());
    let ran = common::run(BIN, &dir, &[], "");
    assert_eq!((ran.code, &*ran.stderr), (0, ""));
    assert_eq!(
        ran.stdout,
        "apps  Show what each app may do, and take it back\n"
    );
    for words in [vec!["apps"], reset(&["Glaze"]), reset(&["/bad/x", "bad"])] {
        assert!(args(&dir, &words).unwrap().needs_desktop());
        let ran = common::run(BIN, &dir, &words, "");
        assert_eq!((ran.code, &*ran.stdout), (1, ""));
        assert_eq!(
            ran.stderr,
            "security has no connection to the desktop. Run it directly in a Suzuri window, not from a script or a background list.\n"
        );
    }
}

#[test]
fn an_app_with_a_right_or_a_denial_has_a_row() {
    assert_eq!(
        fine(&mut desktop(), &["apps"]),
        "home Edit.app allowed=desktop denied=overlay live=-\n\
         home Glaze.app allowed=geometry,desktop denied=- live=geometry,desktop\n"
    );
    // Each of the three is enough. Allowed once is only live.
    for (rights, row) in [
        ([BOTH, &[], &[]], "allowed=geometry,desktop denied=- live=-"),
        ([&[], BOTH, &[]], "allowed=- denied=geometry,desktop live=-"),
        ([&[], &[], BOTH], "allowed=- denied=- live=geometry,desktop"),
    ] {
        let mut desk = Fake {
            rights: vec![app(Origin::System, "Snow.app", rights)],
            ..Fake::default()
        };
        let expected = format!("system Snow.app {row}\n");
        assert_eq!(fine(&mut desk, &["apps"]), expected);
    }
}

#[test]
fn without_any_right_it_says_so() {
    let mut desk = desktop();
    for rights in [vec![], desk.rights[..2].to_vec()] {
        desk.rights = rights;
        assert_eq!(
            fine(&mut desk, &["apps"]),
            "No app has asked for anything\n"
        );
    }
}

/// The last three fields have no spaces, so a script can split a row from the right.
#[test]
fn a_name_with_spaces_cannot_pass_for_a_field() {
    for name in [
        "My App.app",
        "x allowed=overlay denied=- live=overlay .app",
        " x .app",
    ] {
        let mut desk = Fake {
            rights: vec![app(Origin::Home, name, [&[], BOTH, &[]])],
            ..Fake::default()
        };
        let out = fine(&mut desk, &["apps"]);
        let row = out.strip_suffix('\n').unwrap();
        let fields: Vec<_> = row.rsplitn(4, ' ').collect();
        assert_eq!(
            fields,
            [
                "live=-",
                "denied=geometry,desktop",
                "allowed=-",
                &format!("home {name}")
            ]
        );
        // And it can be reset by that name.
        fine(&mut desk, &reset(&[name, "geometry"]));
        assert_eq!(desk.asked[0].0, place(Origin::Home, name));
    }
}

#[test]
fn a_reset_takes_one_right_or_all_of_them() {
    let glaze = place(Origin::Home, "Glaze.app");
    for name in ["Glaze", "Glaze.app"] {
        for right in RIGHTS {
            let mut desk = desktop();
            assert_eq!(fine(&mut desk, &reset(&[name, right])), "");
            assert_eq!(desk.asked, [(glaze.clone(), Some(right.into()))]);
        }
        let mut desk = desktop();
        assert_eq!(fine(&mut desk, &reset(&[name])), "");
        assert_eq!(desk.asked, [(glaze.clone(), None)]);
    }
    // There may be nothing to take back.
    let mut desk = desktop();
    assert_eq!(fine(&mut desk, &reset(&["Meter", "overlay"])), "");
    let meter = place(Origin::System, "Meter.app");
    assert_eq!(desk.asked, [(meter, Some("overlay".into()))]);
}

#[test]
fn an_unclear_target_or_right_resets_nothing() {
    for (words, why) in [
        (
            &["Glaze", "camera"][..],
            "Glaze: There is no right camera. Name overlay, geometry or desktop, or none of them to reset all three. Nothing was reset\n",
        ),
        (
            &["Glaze", ""],
            "Glaze: There is no right with an empty name. Name overlay, geometry or desktop, or none of them to reset all three. Nothing was reset\n",
        ),
        (
            &["Nope"],
            "Nope: The desktop knows no Nope.app in /applications or ~/applications. Nothing was reset\n",
        ),
        // One of the two never asked for anything, and it still counts.
        (
            &["Edit", "desktop"],
            "Edit: This app is in both folders: /applications/Edit.app and ~/applications/Edit.app. Name one by its path. Nothing was reset\n",
        ),
        (
            &["a\\b"],
            "a\\b: No app can have this name. Nothing was reset\n",
        ),
        (&[""], "The name of the app is empty. Nothing was reset\n"),
        (
            &["/tmp/Glaze.app"],
            "/tmp/Glaze.app: This app is not in /applications or ~/applications. Nothing was reset\n",
        ),
        (
            &["/applications/Glaze.app"],
            "/applications/Glaze.app: The desktop knows no Glaze.app in /applications. Nothing was reset\n",
        ),
    ] {
        let err = fails(&mut desktop(), &reset(words), 0);
        assert_eq!(err, format!("security: {why}"));
    }
}

#[test]
fn a_path_picks_one_of_two_apps() {
    let dir = Dir::new();
    let folder = dir.folder("home/ann/applications");
    let home = folder.join("Edit.app");
    let edit = |origin| (place(origin, "Edit.app"), Some("desktop".to_owned()));
    for (path, origin) in [
        ("/applications/Edit.app", Origin::System),
        ("/applications/Edit", Origin::System),
        // As the shell writes out `~/applications/Edit.app`, and from the folder itself.
        (home.to_str().unwrap(), Origin::Home),
        ("home/ann/applications/Edit.app", Origin::Home),
    ] {
        let mut desk = desktop();
        let ran = security_in(&dir, &mut desk, &reset(&[path, "desktop"]));
        assert_eq!((ran.code, &*ran.out), (ExitCode::SUCCESS, ""), "{ran:?}");
        assert_eq!(desk.asked, [edit(origin)]);
    }
}

/// `/applications` may be there on this machine or not.
#[test]
fn one_folder_for_all_apps_leaves_a_path_as_written() {
    let dir = Dir::new();
    let user = dir.folder("home/ann");
    let link = user.join("applications");
    let other = dir.path().join("other");
    symlink("/applications", &link).unwrap();
    symlink(&link, &other).unwrap();
    for (path, origin) in [
        ("/applications/Edit.app", Origin::System),
        ("/applications/./Edit", Origin::System),
        (link.join("Edit.app").to_str().unwrap(), Origin::Home),
        ("home/ann/applications/Edit", Origin::Home),
    ] {
        let mut desk = desktop();
        let ran = security_in(&dir, &mut desk, &reset(&[path, "desktop"]));
        assert_eq!(ran.code, ExitCode::SUCCESS, "{path}: {ran:?}");
        assert_eq!(desk.asked[0].0, place(origin, "Edit.app"), "{path}");
    }
    const SAME: &str = "/applications and ~/applications are the same folder here. Begin the \
                        path with the one that you mean. Nothing was reset\n";
    if Path::new("/applications").exists() {
        let mut desk = desktop();
        let ran = security_in(&dir, &mut desk, &reset(&["other/Edit.app"]));
        assert_eq!(ran.err, format!("security: other/Edit.app: {SAME}"));
        assert_eq!(desk.asked, []);
    }
    // With this HOME both have the same path, which is the system's.
    let words = ["apps", "reset", "/applications/Edit.app"];
    let parsed = SECURITY.parse(words.map(str::to_owned).into_iter());
    let parsed = parsed.unwrap();
    let args = Args::new(&parsed, dir.path().into(), Some("/".into())).unwrap();
    let (mut out, mut err, mut desk) = (Vec::new(), Vec::new(), desktop());
    let code = run(&args, Some(&mut desk), &mut out, &mut err);
    assert_eq!(code, ExitCode::SUCCESS, "{}", String::from_utf8_lossy(&err));
    assert_eq!(desk.asked[0].0, place(Origin::System, "Edit.app"));
}

/// It is never sent twice.
#[test]
fn every_answer_to_a_reset_says_what_became_of_it() {
    const LOOK: &str = "Look with security apps";
    const UNKNOWN: &[&str] = &["not known whether this was reset", LOOK];
    let not_done = "othing was reset";
    let ended = &["The connection to the desktop has ended", "Run", not_done];
    for (e, parts) in [
        (
            refused(Code::Stale),
            &["was replaced or removed", not_done, LOOK][..],
        ),
        (
            refused(Code::Failed),
            &[
                "could not store this",
                "may still be remembered",
                "No app has any",
                "log in again",
            ],
        ),
        (refused(Code::Denied), &["refused", "locked", not_done]),
        (refused(Code::Busy), &["Too much", "try again", not_done]),
        (refused(Code::Uncertain), UNKNOWN),
        (refused(Code::Handled), UNKNOWN),
        (Some(sumi_apps::UNCLEAR.into()), UNKNOWN),
        (Some(ErrorKind::NotConnected.into()), ended),
        (
            Some(ErrorKind::OutOfMemory.into()),
            &["did not get the request", "Try again", not_done],
        ),
    ] {
        let shown = format!("{e:?}");
        let mut desk = desktop();
        desk.no_reset = e;
        let err = fails(&mut desk, &reset(&["Glaze", "geometry"]), 1);
        assert!(err.starts_with("security: Glaze: "), "{err}");
        for part in parts {
            assert!(err.contains(part), "{shown}: {err}");
        }
        assert_eq!(err.contains(not_done), parts.contains(&not_done), "{err}");
    }
}

#[test]
fn a_refused_look_is_no_empty_list_and_resets_nothing() {
    for (words, resets) in [(vec!["apps"], false), (reset(&["Glaze"]), true)] {
        for (e, part) in [
            (refused(Code::Denied), "locked"),
            (refused(Code::Busy), "Too much"),
            // A login reads the stored list again, and repairs nothing.
            (
                refused(Code::Failed),
                "Log in again. If that does not help, the stored list cannot be read",
            ),
            (refused(Code::Unsupported), "Try again"),
            (Some(ErrorKind::NotConnected.into()), "connection"),
            (Some(ErrorKind::OutOfMemory.into()), "did not get"),
        ] {
            let mut desk = desktop();
            desk.no_list = e;
            let err = fails(&mut desk, &words, 0);
            assert!(err.contains(part), "{err}");
            assert_eq!(err.contains("Nothing was reset"), resets, "{err}");
            assert_eq!(err.starts_with("security: Glaze: "), resets, "{err}");
        }
    }
}

#[test]
fn all_from_an_app_or_the_command_line_is_shown_safely() {
    let bad = "O\x1b[2Jdd\u{202e}";
    let shown = "O\\u{1b}[2Jdd\\u{202e}";
    let name = format!("{bad}.app");
    let mut desk = Fake {
        rights: vec![app(Origin::Home, &name, [BOTH, &[], &[]])],
        ..Fake::default()
    };
    let row = format!("home {shown}.app allowed=geometry,desktop denied=- live=-\n");
    assert_eq!(fine(&mut desk, &["apps"]), row);
    for words in [&[bad][..], &["Glaze", bad], &["/tmp/x", bad]] {
        let err = fails(&mut desk, &reset(words), 0);
        assert!(err.contains(shown), "{err}");
    }
}

/// `security` only takes back.
#[test]
fn nothing_grants_a_right() {
    for (words, why) in [
        (
            &["apps", "allow", "Glaze", "geometry"][..],
            "apps can only be followed by reset, not by allow",
        ),
        (
            &["apps", "Glaze"],
            "apps can only be followed by reset, not by Glaze",
        ),
        (&["apps", "reset"], "reset needs an app"),
        (
            &["apps", "reset", "My", "App", "geometry"],
            "reset takes one app and at most one right. Put a name with spaces in quotes",
        ),
        (&["certs"], "there is no part certs"),
        (&[""], "there is no part with an empty name"),
    ] {
        let dir = Dir::new();
        assert_eq!(args(&dir, words).err().as_deref(), Some(why), "{words:?}");
        let ran = common::run(BIN, &dir, words, "");
        assert_eq!((ran.code, &*ran.stdout), (2, ""), "{ran:?}");
        let expected = format!("security: {why}\nUsage: security ");
        assert!(ran.stderr.starts_with(&expected), "{}", ran.stderr);
    }
}
