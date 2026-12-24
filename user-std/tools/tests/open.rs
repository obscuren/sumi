//! `open` against a desktop that only takes notes, in a folder of the test's own.

mod common;

use common::Dir;
use std::collections::VecDeque;
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use sumi_apps::{Answer, App, Choice, File, Keep, Origin, Place};
use tools::open::{Args, Desk, Handed, Input, run};
use tools::specs::OPEN;

const BIN: &str = env!("CARGO_BIN_EXE_open");
const HOME: &str = "home/jo";

/// An app as a request names it.
type Named = (Option<Origin>, String);

/// What the desktop was asked.
#[derive(Debug, PartialEq)]
enum Asked {
    Start(Named),
    Open {
        name: String,
        app: Option<Named>,
        mime: Option<String>,
        keep: Keep,
        contents: String,
    },
}

/// Gives these answers in turn, and then opens everything.
#[derive(Default)]
struct Fake {
    answers: VecDeque<io::Result<Answer>>,
    asked: Vec<Asked>,
}
impl Fake {
    fn answer(&mut self) -> io::Result<Answer> {
        self.answers.pop_front().unwrap_or_else(|| Ok(opened()))
    }
}
fn owned(app: App) -> Named {
    (app.origin, app.directory.to_owned())
}
impl Desk for Fake {
    fn open(&mut self, mut file: Handed, q: File) -> io::Result<Answer> {
        assert!(file.write(b"x").is_err(), "opened for reading only");
        let mut contents = String::new();
        file.read_to_string(&mut contents).unwrap();
        self.asked.push(Asked::Open {
            name: q.name.into(),
            app: q.app.map(owned),
            mime: q.mime.map(Into::into),
            keep: q.keep,
            contents,
        });
        self.answer()
    }
    fn start(&mut self, app: App) -> io::Result<Answer> {
        self.asked.push(Asked::Start(owned(app)));
        self.answer()
    }
}

/// What came of a command line.
#[derive(Debug)]
struct Ran {
    asked: Vec<Asked>,
    err: String,
    code: ExitCode,
}
/// What the user types once there is a question.
struct Keys<'a>(&'a [u8]);
impl Input for Keys<'_> {
    fn discard(&mut self) {}
    fn line(&mut self) -> Vec<u8> {
        let end = self.0.iter().position(|b| *b == b'\n');
        let (line, rest) = self.0.split_at(end.map_or(self.0.len(), |n| n + 1));
        self.0 = rest;
        line.to_vec()
    }
}
/// What the user types at the question, or no terminal.
type At<'a> = Option<&'a [u8]>;
const NO_TERMINAL: At = None;
fn typed(typed: &str) -> At<'_> {
    Some(typed.as_bytes())
}

fn args(dir: &Dir, words: &[&str]) -> Result<Args, String> {
    let parsed = OPEN.parse(words.iter().map(|w| (*w).to_owned())).unwrap();
    Args::new(&parsed, dir.path().to_owned(), Some(dir.path().join(HOME)))
}
fn with(dir: &Dir, words: &[&str], at: At, answers: Vec<io::Result<Answer>>) -> Ran {
    let mut desk = Fake {
        answers: answers.into(),
        ..Fake::default()
    };
    let mut err = Vec::new();
    let mut keys = at.map(Keys);
    let input = keys.as_mut().map(|k| k as &mut dyn Input);
    let args = args(dir, words).unwrap();
    let code = run(&args, Some(&mut desk), input, &mut err);
    let err = String::from_utf8(err).unwrap();
    // Whatever an app or a file is called.
    for line in err.lines() {
        assert_eq!(line, sumi_args::safe(line));
    }
    // Only a failure says something, and every failure does.
    assert_eq!(code == ExitCode::SUCCESS, err.is_empty(), "{err}");
    Ran {
        asked: desk.asked,
        err,
        code,
    }
}
fn say(dir: &Dir, words: &[&str], answer: Answer) -> Ran {
    with(dir, words, NO_TERMINAL, vec![Ok(answer)])
}
fn fine(dir: &Dir, words: &[&str]) -> Vec<Asked> {
    let ran = with(dir, words, NO_TERMINAL, vec![]);
    assert_eq!(ran.code, ExitCode::SUCCESS, "{ran:?}");
    ran.asked
}
/// Refused without a word to the desktop.
fn refused(dir: &Dir, words: &[&str]) -> String {
    let ran = with(dir, words, NO_TERMINAL, vec![]);
    assert_eq!((ran.code, &ran.asked[..]), (ExitCode::FAILURE, &[][..]));
    ran.err
}

fn opened() -> Answer {
    Answer::Opened {
        app: "Edit".into(),
        unsaved: None,
    }
}
fn place(origin: Origin, directory: &str) -> Place {
    Place {
        origin,
        directory: directory.into(),
    }
}
fn choice(origin: Origin, name: &str, mime: &str) -> Choice {
    Choice {
        place: place(origin, &format!("{name}.app")),
        name: name.into(),
        mime: mime.into(),
    }
}
fn choose() -> Answer {
    Answer::Choose {
        apps: vec![
            choice(Origin::System, "Edit", "text/plain"),
            choice(Origin::Home, "Rusty", "text/x-rust"),
        ],
        more: false,
        unsaved: None,
    }
}
fn start(origin: Option<Origin>, directory: &str) -> Asked {
    Asked::Start((origin, directory.into()))
}
/// A file whose contents are its own name.
fn plain(name: &str) -> Asked {
    file(name, None, Keep::No)
}
fn file(name: &str, app: Option<Named>, keep: Keep) -> Asked {
    Asked::Open {
        name: name.into(),
        app,
        mime: None,
        keep,
        contents: name.into(),
    }
}
fn edit() -> Option<Named> {
    Some((None, "Edit.app".into()))
}
/// A folder with a few files that hold their own names.
fn folder(names: &[&str]) -> Dir {
    let dir = Dir::new();
    dir.folder(&format!("{HOME}/applications"));
    for name in names {
        dir.file(name, name);
    }
    dir
}

#[test]
fn a_word_that_names_no_file_is_an_app() {
    let dir = folder(&["notes.txt"]);
    for word in ["Edit", "Edit.app"] {
        assert_eq!(fine(&dir, &[word]), [start(None, "Edit.app")]);
        assert_eq!(fine(&dir, &["-a", word]), [start(None, "Edit.app")]);
    }
    assert_eq!(
        fine(&dir, &["Edit", "notes.txt"]),
        [start(None, "Edit.app"), plain("notes.txt")]
    );
}

#[test]
fn a_file_comes_before_an_app_of_the_same_name() {
    let dir = folder(&["Edit", "notes.txt"]);
    assert_eq!(fine(&dir, &["Edit"]), [plain("Edit")]);
    // `-a` always means the app.
    assert_eq!(fine(&dir, &["-a", "Edit"]), [start(None, "Edit.app")]);
    assert_eq!(
        fine(&dir, &["-a", "Edit", "notes.txt"]),
        [file("notes.txt", edit(), Keep::No)]
    );
    // Also a folder.
    let dir = Dir::new();
    dir.folder("Edit");
    let err = refused(&dir, &["Edit"]);
    assert!(err.contains("Nothing opens folders yet"), "{err}");
    assert!(err.contains("If you mean an app, name it with -a"), "{err}");
    // These cannot be an app.
    for word in ["./Edit", ".", ".."] {
        let err = refused(&dir, &[word]);
        let expected = format!("open: {word}: Nothing opens folders yet\n");
        assert_eq!(err, expected);
    }
}

#[test]
fn a_path_names_one_copy_of_an_app() {
    let dir = folder(&["notes.txt"]);
    let home = dir.path().join(HOME).join("applications/Edit.app");
    let home = home.to_str().unwrap();
    for (path, origin) in [
        ("/applications/Edit.app", Origin::System),
        ("/applications/Edit.app/", Origin::System),
        (home, Origin::Home),
        ("home/jo/applications/Edit.app", Origin::Home),
        ("home/../home/jo/applications/Edit.app", Origin::Home),
    ] {
        let place = Some(origin);
        assert_eq!(fine(&dir, &[path]), [start(place, "Edit.app")], "{path}");
        assert_eq!(fine(&dir, &["-a", path]), [start(place, "Edit.app")]);
        assert_eq!(
            fine(&dir, &["-a", path, "notes.txt"]),
            [file(
                "notes.txt",
                Some((place, "Edit.app".into())),
                Keep::No
            )]
        );
    }
    // `-a` always means an app, so its path works without `.app` too. Alone it is a file's.
    for (path, origin) in [
        ("/applications/Edit", Origin::System),
        ("home/jo/applications/Edit/", Origin::Home),
    ] {
        let place = Some(origin);
        assert_eq!(fine(&dir, &["-a", path]), [start(place, "Edit.app")]);
        let app = Some((place, "Edit.app".into()));
        assert_eq!(
            fine(&dir, &["-a", path, "notes.txt"]),
            [file("notes.txt", app, Keep::No)]
        );
        assert!(refused(&dir, &[path]).contains("not found"));
    }
    // From inside the folder too, where the bundle is a folder of that name.
    dir.folder("home/jo/applications/Edit.app");
    let parsed = OPEN.parse(["Edit.app".to_owned()].into_iter()).unwrap();
    let inside = dir.path().join("home/jo/applications");
    let args = Args::new(&parsed, inside, Some(dir.path().join(HOME))).unwrap();
    let mut desk = Fake::default();
    run(&args, Some(&mut desk), None, &mut io::sink());
    assert_eq!(desk.asked, [start(Some(Origin::Home), "Edit.app")]);
    // What is inside a bundle is only a file.
    dir.file("home/jo/applications/Edit.app/app.toml", "app.toml");
    assert_eq!(
        fine(&dir, &["home/jo/applications/Edit.app/app.toml"]),
        [plain("app.toml")]
    );
}

#[test]
fn an_app_anywhere_else_is_refused() {
    let dir = folder(&["notes.txt"]);
    dir.folder("Edit.app");
    dir.folder("home/jo/applications/more/Edit.app");
    for words in [
        &["./Edit.app"][..],
        &["Edit.app"],
        &["home/jo/applications/more/Edit.app"],
        &["-a", "./Edit.app"],
        &["-a", "./Edit.app", "notes.txt"],
        &["-a", "/tmp/Gone.app", "notes.txt"],
        &["-a", "./Edit", "notes.txt"],
    ] {
        let err = refused(&dir, words);
        assert!(
            err.contains("is not in /applications or ~/applications"),
            "{err}"
        );
    }
}

/// A home that is no full path would make every `applications` the user's.
#[test]
fn without_a_home_there_is_only_one_place() {
    for home in [None, Some(""), Some("."), Some("home")] {
        for word in ["applications/Edit.app", "home/applications/Edit.app"] {
            let parsed = OPEN.parse(["-a", word].map(str::to_owned).into_iter());
            // The folder that the program runs in.
            let args = Args::new(&parsed.unwrap(), PathBuf::new(), home.map(PathBuf::from));
            let (mut desk, mut err) = (Fake::default(), Vec::new());
            let code = run(&args.unwrap(), Some(&mut desk), None, &mut err);
            assert_eq!((code, desk.asked), (ExitCode::FAILURE, vec![]));
            // It may well be in the user's folder, which `open` does not know.
            let err = String::from_utf8(err).unwrap();
            assert!(err.contains("not in /applications") && err.contains("HOME"));
            assert!(!err.contains("not in /applications or ~/applications"));
        }
    }
}

#[test]
fn folders_and_what_is_no_file_are_refused() {
    let dir = folder(&["notes.txt"]);
    dir.folder("docs");
    for words in [
        &["docs/"][..],
        &["docs"],
        &["."],
        &["/"],
        &["-a", "Edit", "docs"],
    ] {
        let err = refused(&dir, words);
        assert!(err.contains("Nothing opens folders yet"), "{err}");
    }
    assert!(refused(&dir, &["/dev/null"]).contains("not a file that an app can open"));
    assert_eq!(refused(&dir, &[""]), "open: The name is empty\n");
    for words in [&["-a", ""][..], &["-a", "", "docs"]] {
        assert_eq!(refused(&dir, words), "open: The name of the app is empty\n");
    }
    for words in [
        &["./gone.txt"][..],
        &["-a", "Edit", "gone.txt"],
        &["-a", "Edit", "--always", "gone.txt"],
    ] {
        assert_eq!(
            refused(&dir, words),
            format!("open: {}: not found\n", words[words.len() - 1])
        );
    }
}

/// Such a path could start the wrong copy, unless it begins with the one that is meant.
#[test]
fn a_path_to_one_folder_for_all_apps_must_say_which() {
    let dir = Dir::new();
    let link = dir.folder(HOME).join("applications");
    symlink("/applications", &link).unwrap();
    symlink(&link, dir.path().join("other")).unwrap();
    for (path, origin) in [
        ("home/jo/applications/Edit.app", Origin::Home),
        ("/applications/Edit.app", Origin::System),
    ] {
        for words in [&["-a", path][..], &[path]] {
            assert_eq!(fine(&dir, words), [start(Some(origin), "Edit.app")]);
        }
    }
    // Not every machine that runs this has the folder.
    if Path::new("/applications").exists() {
        for words in [&["-a", "other/Edit.app"][..], &["other/Edit.app"]] {
            let err = refused(&dir, words);
            assert!(err.contains("are the same folder here"), "{err}");
        }
    }
}

#[test]
fn names_arrive_as_they_are_and_are_shown_safely() {
    let names = ["-odd.txt", "a b.txt", "\x1b[2J.txt", "\u{200f}txt.exe"];
    let dir = folder(&names);
    for name in names {
        assert_eq!(fine(&dir, &["--", name]), [plain(name)]);
    }
    let kind = "\x1b]0;x\x07".to_owned();
    let err = say(&dir, &["\x1b[2J.txt"], Answer::Nothing { kind }).err;
    assert!(err.contains(r"\u{1b}[2J.txt"), "{err}");
    assert!(err.contains(r"\u{1b}]0;x\u{7}"), "{err}");
    let err = refused(&dir, &["./\x1b[2J"]);
    assert_eq!(err, "open: ./\\u{1b}[2J: not found\n");
    // An app that cannot be called this is not asked for.
    for name in ["\x1b[2J", ".profile", ".app", r"a\b", &"n".repeat(252)] {
        assert!(refused(&dir, &[name]).contains("no app can have this name"));
        let err = refused(&dir, &["-a", name, "a b.txt"]);
        assert!(err.contains("No app can have this name"), "{err}");
    }
}

#[test]
fn each_file_is_tried() {
    let dir = folder(&["notes.txt", "todo.md"]);
    let words = ["missing.txt", "notes.txt", "./gone", "todo.md"];
    let ran = with(&dir, &words, NO_TERMINAL, vec![Ok(Answer::Missing)]);
    assert_eq!(ran.code, ExitCode::FAILURE);
    assert_eq!(
        ran.asked,
        [
            start(None, "missing.txt.app"),
            plain("notes.txt"),
            plain("todo.md")
        ]
    );
    assert_eq!(
        ran.err,
        "open: missing.txt: There is no such file here, and no missing.txt.app in /applications or ~/applications\n\
         open: ./gone: not found\n"
    );
}

/// What cannot be opened does not keep the files after it from being opened.
#[test]
fn what_cannot_be_opened_does_not_stop_the_rest() {
    let dir = folder(&["a", "locked", "b", "c", "d"]);
    dir.folder("docs");
    let locked = dir.path().join("locked");
    std::fs::set_permissions(&locked, PermissionsExt::from_mode(0o000)).unwrap();
    let words = ["a", "locked", "b", "docs", "c", "/dev/null", "d"];
    let ran = with(&dir, &words, NO_TERMINAL, vec![]);
    assert_eq!(ran.code, ExitCode::FAILURE);
    assert_eq!(ran.asked, ["a", "b", "c", "d"].map(plain));
    assert_eq!(
        ran.err,
        "open: locked: permission denied\n\
         open: docs: Nothing opens folders yet. If you mean an app, name it with -a\n\
         open: /dev/null: This is not a file that an app can open\n"
    );
}

#[test]
fn a_lost_connection_is_told_once() {
    let dir = folder(&["a", "b", "c", "d"]);
    let gone = || Err(ErrorKind::NotConnected.into());
    let words = ["a", "b", "c", "d"];
    let ran = with(&dir, &words, NO_TERMINAL, vec![Ok(opened()), gone()]);
    assert_eq!(ran.code, ExitCode::FAILURE);
    assert_eq!(ran.asked, [plain("a"), plain("b")]);
    let lines: Vec<_> = ran.err.lines().collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].starts_with("open: b: The connection to the desktop has ended"));
    assert_eq!(lines[1], "open: Not opened because of this: c, d");
    // One app that ends without an answer says nothing about the others.
    let ran = with(&dir, &words, NO_TERMINAL, vec![Ok(Answer::Uncertain)]);
    assert_eq!(ran.code, ExitCode::FAILURE);
    assert_eq!(ran.asked, words.map(plain));
    assert_eq!(ran.err.lines().count(), 1, "{}", ran.err);
    // If the connection went with it, the next one says so.
    let answers = vec![Ok(Answer::Uncertain), gone()];
    let ran = with(&dir, &words, NO_TERMINAL, answers);
    assert_eq!(ran.asked, [plain("a"), plain("b")]);
    assert_eq!(ran.err.lines().count(), 3, "{}", ran.err);
    // Nothing is left to tell after the last one.
    let ran = with(&dir, &["a"], NO_TERMINAL, vec![gone()]);
    assert_eq!(ran.err.lines().count(), 1, "{}", ran.err);
    // Any other failure to send says nothing about the next file.
    for kind in [ErrorKind::Other, ErrorKind::InvalidInput] {
        let ran = with(&dir, &["a", "b"], NO_TERMINAL, vec![Err(kind.into())]);
        assert_eq!(ran.asked, [plain("a"), plain("b")]);
        assert_eq!((ran.code, ran.err.lines().count()), (ExitCode::FAILURE, 1));
    }
}

#[test]
fn what_to_do_with_the_choice_is_passed_on() {
    let dir = folder(&["x.rs"]);
    assert_eq!(
        fine(&dir, &["-a", "Edit", "--always", "x.rs"]),
        [file("x.rs", edit(), Keep::Always)]
    );
    // For now this changes nothing: every file is only for reading.
    assert_eq!(fine(&dir, &["--read-only", "x.rs"]), [plain("x.rs")]);
    let ran = with(&dir, &["--ask", "x.rs"], typed(""), vec![]);
    assert_eq!(ran.code, ExitCode::SUCCESS);
    assert_eq!(ran.asked, [file("x.rs", None, Keep::Forget)]);
    let ran = with(&dir, &["--ask", "-a", "Edit", "x.rs"], typed(""), vec![]);
    assert_eq!(ran.asked, [file("x.rs", edit(), Keep::Forget)]);
    // Everything after `--ask` is a file.
    let ran = with(&dir, &["--ask", "Edit"], typed(""), vec![]);
    assert_eq!(
        (&*ran.err, &ran.asked[..]),
        ("open: Edit: not found\n", &[][..])
    );
}

/// The desktop forgets the old choice before the question, so `open` must know first that it
/// can ask one.
#[test]
fn ask_without_a_terminal_sends_nothing() {
    let dir = folder(&["x.rs"]);
    for words in [&["--ask", "x.rs"][..], &["--ask", "-a", "Edit", "x.rs"]] {
        let err = refused(&dir, words);
        assert!(err.contains("--ask needs a terminal"), "{err}");
    }
}

#[test]
fn a_choice_is_asked_for_and_kept() {
    let dir = folder(&["x.rs"]);
    for (flag, keep) in [(None, Keep::No), (Some("--ask"), Keep::Forget)] {
        let words: Vec<_> = flag.into_iter().chain(["x.rs"]).collect();
        let mut desk = Fake::default();
        desk.answers.push_back(Ok(choose()));
        let (mut err, mut keys) = (Vec::new(), Keys(b" 2 \nmore"));
        let args = args(&dir, &words).unwrap();
        let code = run(&args, Some(&mut desk), Some(&mut keys), &mut err);
        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(
            desk.asked,
            [
                file("x.rs", None, keep),
                // The file is opened again, since the first request took it along.
                Asked::Open {
                    name: "x.rs".into(),
                    app: Some((Some(Origin::Home), "Rusty.app".into())),
                    mime: Some("text/x-rust".into()),
                    keep: Keep::Always,
                    contents: "x.rs".into(),
                }
            ]
        );
        assert_eq!(
            String::from_utf8(err).unwrap(),
            "x.rs can be opened by:\n\
             \x20 1  Edit, /applications/Edit.app, as text/plain\n\
             \x20 2  Rusty, ~/applications/Rusty.app, as text/x-rust\n\
             Which one opens files of that type from now on? 1 to 2: "
        );
        assert_eq!(keys.0, b"more", "the next question has its own line");
    }
}

#[test]
fn without_a_clear_answer_nothing_is_opened() {
    let dir = folder(&["x.rs"]);
    for text in ["", "\n", "0\n", "9\n", "3\n", "x\n", "-1\n", "1 2\n", "2"] {
        for (words, forgotten) in [(&["x.rs"][..], false), (&["--ask", "x.rs"], true)] {
            let ran = with(&dir, words, typed(text), vec![Ok(choose())]);
            assert_eq!(
                (ran.code, ran.asked.len()),
                (ExitCode::FAILURE, 1),
                "{text:?}"
            );
            // The terminal shows the Enter that the user typed. Without one `open` ends the line.
            let last = ran.err.split_once("1 to 2: ").unwrap().1;
            let last = if !text.ends_with('\n') {
                last.strip_prefix('\n').unwrap()
            } else {
                last
            };
            assert!(last.starts_with("open: x.rs: No app was chosen"), "{last}");
            assert_eq!(last.contains("The old choice is forgotten"), forgotten);
        }
    }
    // Not even text.
    let ran = with(&dir, &["x.rs"], Some(b"\xff\n"), vec![Ok(choose())]);
    assert_eq!((ran.code, ran.asked.len()), (ExitCode::FAILURE, 1));
    assert!(
        ran.err.contains("1 to 2: open: x.rs: No app"),
        "{}",
        ran.err
    );
}

/// Each question is answered only by what is typed once it is there.
#[test]
fn what_was_typed_before_the_question_is_no_answer() {
    /// Has always typed a 1 before the question, and answers 2.
    struct Hasty(bool);
    impl Input for Hasty {
        fn discard(&mut self) {
            self.0 = false;
        }
        fn line(&mut self) -> Vec<u8> {
            let early = std::mem::replace(&mut self.0, true);
            if early { b"1\n" } else { b"2\n" }.to_vec()
        }
    }
    let dir = folder(&["x.rs", "y.rs"]);
    let mut desk = Fake::default();
    desk.answers
        .extend([choose(), opened(), choose()].map(Ok::<_, io::Error>));
    let args = args(&dir, &["x.rs", "y.rs"]).unwrap();
    let mut hasty = Hasty(true);
    let code = run(&args, Some(&mut desk), Some(&mut hasty), &mut io::sink());
    assert_eq!(code, ExitCode::SUCCESS);
    let rusty = Some((Some(Origin::Home), "Rusty.app".to_owned()));
    let app = |asked| match asked {
        Asked::Open { app, .. } => app,
        Asked::Start(app) => Some(app),
    };
    let apps: Vec<_> = desk.asked.into_iter().map(app).collect();
    assert_eq!(apps, [None, rusty.clone(), None, rusty]);
}

#[test]
fn without_a_terminal_the_apps_are_only_listed() {
    let dir = folder(&["x.rs", "b"]);
    let ran = with(&dir, &["x.rs", "b"], NO_TERMINAL, vec![Ok(choose())]);
    assert_eq!(ran.code, ExitCode::FAILURE);
    assert_eq!(ran.asked, [plain("x.rs"), plain("b")]);
    assert!(ran.err.contains("  2  Rusty, ~/applications/Rusty.app"));
    assert!(ran.err.contains("cannot ask"), "{}", ran.err);
    assert!(ran.err.contains("open -a APP"), "{}", ran.err);
    assert!(!ran.err.contains("Which one"), "{}", ran.err);
}

#[test]
fn a_question_tells_what_is_missing_and_shows_names_safely() {
    let dir = folder(&["x.rs"]);
    let bad = |name: &str| Choice {
        name: name.into(),
        ..choice(Origin::Home, "\u{202e}Odd", "text/plain")
    };
    let answer = Answer::Choose {
        apps: vec![bad("\x1b[2J"), bad("two\nlines")],
        more: true,
        unsaved: Some("no\x1b room".into()),
    };
    let ran = with(&dir, &["--ask", "x.rs"], typed("1\n"), vec![Ok(answer)]);
    assert_eq!(ran.asked.len(), 2);
    // It opened, but the old choice may come back.
    assert_eq!(ran.code, ExitCode::FAILURE);
    let err = ran.err;
    assert!(
        err.starts_with(r"open: x.rs: The old choice could not be forgotten: no\u{1b} room"),
        "{err}"
    );
    assert!(err.contains(r"  1  \u{1b}[2J, ~/applications/\u{202e}Odd.app"));
    assert!(err.contains(r"  2  two\nlines, "), "{err}");
    assert!(err.contains("Only the nearest 2 are listed"), "{err}");
    // An answer that is none does not claim that the old choice is gone.
    let answer = Answer::Choose {
        apps: vec![bad("a"), bad("b")],
        more: false,
        unsaved: Some("full".into()),
    };
    let ran = with(&dir, &["--ask", "x.rs"], typed(""), vec![Ok(answer)]);
    assert!(!ran.err.contains("is forgotten"), "{}", ran.err);
    assert!(!ran.err.contains("nearest"), "{}", ran.err);
}

#[test]
fn the_file_in_a_question_is_shown_safely() {
    let name = "\x1b[2J\u{202e}.rs";
    let dir = folder(&[name]);
    let ran = with(&dir, &[name], NO_TERMINAL, vec![Ok(choose())]);
    let shown = r"\u{1b}[2J\u{202e}.rs can be opened by:";
    assert!(ran.err.starts_with(shown), "{}", ran.err);
}

#[test]
fn a_second_question_is_not_asked() {
    let dir = folder(&["x.rs"]);
    let ran = with(
        &dir,
        &["x.rs"],
        typed("1\n1\n"),
        vec![Ok(choose()), Ok(choose())],
    );
    assert_eq!((ran.code, ran.asked.len()), (ExitCode::FAILURE, 2));
    assert!(ran.err.contains("The apps changed"), "{}", ran.err);
}

#[test]
fn a_file_that_went_away_during_the_question_is_told() {
    struct Vanishing(PathBuf, usize);
    impl Desk for Vanishing {
        fn open(&mut self, _: Handed, _: File) -> io::Result<Answer> {
            self.1 += 1;
            std::fs::remove_file(&self.0).unwrap();
            Ok(choose())
        }
        fn start(&mut self, _: App) -> io::Result<Answer> {
            unreachable!()
        }
    }
    let dir = folder(&["x.rs"]);
    let mut desk = Vanishing(dir.path().join("x.rs"), 0);
    let mut err = Vec::new();
    let args = args(&dir, &["x.rs"]).unwrap();
    let mut keys = Keys(b"1\n");
    let code = run(&args, Some(&mut desk), Some(&mut keys), &mut err);
    assert_eq!((code, desk.1), (ExitCode::FAILURE, 1));
    assert!(err.ends_with(b"open: x.rs: not found\n"));
}

/// Every answer, for a file, for a file with `-a`, and for an app: what a person reads.
#[test]
fn every_answer_says_what_to_do() {
    let bad = || "Od\x1bd".to_owned();
    let both = || {
        Answer::Ambiguous(vec![
            place(Origin::System, "Edit.app"),
            place(Origin::Home, "Edit.app"),
        ])
    };
    let unsaved = || Answer::Opened {
        app: bad(),
        unsaved: Some("the disk\x1b is full".into()),
    };
    let none = String::new;
    const PATHS: &str = "/applications/Edit.app and ~/applications/Edit.app";
    const FOLDERS: &str = "no Edit.app in /applications or ~/applications";
    let rows: Vec<(Answer, [&[&str]; 3])> = vec![
        (
            unsaved(),
            [&[
                r"opened in Od\u{1b}d, but",
                r"was not stored: the disk\u{1b} is full",
            ]; 3],
        ),
        (
            both(),
            [
                &["in both", PATHS, "-a and its path"],
                &["in both", PATHS, "-a and its path"],
                &["in both", PATHS, "Open one by its path"],
            ],
        ),
        (
            Answer::Nothing { kind: bad() },
            [&[
                r"No app here opens this type of file: Od\u{1b}d",
                "~/applications",
            ]; 3],
        ),
        (Answer::Unknown, [&["type", "unknown", "open -a APP"]; 3]),
        (
            Answer::Unsupported { kind: bad() },
            [
                &[
                    r"The app does not open this type of file: Od\u{1b}d",
                    "open -a APP",
                ],
                &[
                    r"Edit.app does not open this type of file: Od\u{1b}d",
                    "open -a APP",
                ],
                &[
                    r"Edit.app does not open this type of file: Od\u{1b}d",
                    "open -a APP",
                ],
            ],
        ),
        (
            Answer::Unsupported { kind: none() },
            [&["does not open files", "Name another app"]; 3],
        ),
        (
            Answer::Broken { reason: bad() },
            [
                &[r"Not opened: Od\u{1b}d"],
                &[r"Not opened in Edit.app: Od\u{1b}d"],
                &[r"Not started: Od\u{1b}d"],
            ],
        ),
        (
            Answer::Missing,
            [
                &["The app is gone", "Try again"],
                &[FOLDERS],
                &["no such file here", FOLDERS],
            ],
        ),
        (
            Answer::Refused,
            [
                &[
                    "refused",
                    "Among the possible",
                    "ordinary file",
                    "allow",
                    "/tmp is full",
                    "locked",
                ],
                &[
                    "refused",
                    "Among the possible",
                    "ordinary file",
                    "allow",
                    "/tmp is full",
                    "locked",
                ],
                &[
                    "refused",
                    "Among the possible",
                    "allow",
                    "/tmp is full",
                    "locked",
                ],
            ],
        ),
        (
            Answer::Expired,
            [
                &["The file or the app did not answer in time", "Try again"],
                &["The file or the app did not answer in time", "Try again"],
                &["The app did not answer in time", "Try again"],
            ],
        ),
        (
            Answer::Uncertain,
            [
                &["may have opened", "Look"],
                &["may have opened", "Look"],
                &["may have started", "Look"],
            ],
        ),
        (
            Answer::Busy,
            [&["Too much is being opened at once", "try again"]; 3],
        ),
        (
            Answer::Outdated { app: bad() },
            [&[r"Od\u{1b}d was built for an older Sumi and cannot be given a file"]; 3],
        ),
        (
            Answer::Ended { app: bad() },
            [
                &[
                    r"Od\u{1b}d ended before it took the file",
                    "may have crashed, or be too old",
                    "Files saved only inside it are lost if you replace it, so export them first",
                ],
                &[
                    r"Od\u{1b}d ended before it took the file",
                    "may have crashed, or be too old",
                    "Files saved only inside it are lost if you replace it, so export them first",
                ],
                &[r"Od\u{1b}d ended while it was starting", "crashed"],
            ],
        ),
    ];
    let dir = folder(&["x.rs", "b"]);
    for (answer, texts) in rows {
        let lines = [
            (&["x.rs"][..], "x.rs"),
            (&["-a", "Edit", "x.rs"], "x.rs"),
            (&["Edit"], "Edit"),
        ];
        for ((words, label), expected) in lines.into_iter().zip(texts) {
            let ran = say(&dir, words, answer.clone());
            assert_eq!(ran.code, ExitCode::FAILURE, "{answer:?}");
            let steps = usize::from(matches!(answer, Answer::Outdated { .. }));
            assert_eq!(ran.err.lines().count(), 1 + steps, "{}", ran.err);
            let text = ran.err.strip_prefix(&format!("open: {label}: ")).unwrap();
            for part in expected {
                assert!(text.contains(part), "{answer:?}: {text}");
            }
            // The source tree's files are not on a Sumi system.
            assert!(!text.contains("docs/"), "{text}");
        }
        // The next file is tried.
        let ran = say(&dir, &["x.rs", "b"], answer.clone());
        assert_eq!(ran.asked.len(), 2, "{answer:?}");
    }
    // One place is enough to say where it is missing.
    let err = say(&dir, &["/applications/Edit.app"], Answer::Missing).err;
    assert!(
        err.ends_with("There is no Edit.app in /applications\n"),
        "{err}"
    );
    let err = say(&dir, &["-a", "Edit"], Answer::Missing).err;
    assert!(err.contains(&format!("There is {FOLDERS}")), "{err}");
    // With `--ask` it is the old choice that stayed.
    let ran = with(&dir, &["--ask", "x.rs"], typed(""), vec![Ok(unsaved())]);
    assert_eq!(ran.code, ExitCode::FAILURE);
    assert!(
        ran.err
            .contains("but the old choice could not be forgotten")
    );
}

/// How to replace an old app is told once, after everything else.
#[test]
fn the_steps_for_an_old_app_are_told_once() {
    let dir = folder(&["a", "b", "c"]);
    let old = || Ok(Answer::Outdated { app: "Old".into() });
    let ran = with(
        &dir,
        &["-a", "Old", "a", "b", "c"],
        NO_TERMINAL,
        vec![old(), old(), Ok(Answer::Busy)],
    );
    let lines: Vec<_> = ran.err.lines().collect();
    assert_eq!(lines.len(), 4, "{lines:?}");
    for part in [
        "open: ",
        "export every file and unsaved text",
        "in each account",
        "a name of its own",
        "check the copies",
        "keep the old app if an export fails",
        "current SDK",
        "The desktop guide",
    ] {
        assert!(lines[3].contains(part), "{part}: {}", lines[3]);
    }
    assert!(lines[..3].iter().all(|l| !l.contains("export")));
}

#[test]
fn a_choice_without_a_file_or_an_app_is_a_usage_error() {
    let dir = folder(&["x.rs", "y.rs"]);
    for (words, why) in [
        // The second question would forget the answer to the first.
        (&["--ask", "x.rs", "y.rs"][..], "--ask takes only one file"),
        (
            &["--ask", "-a", "Edit", "x.rs", "gone"],
            "--ask takes only one file",
        ),
        (&[], "missing operand"),
        (&["--read-only"], "missing operand"),
        (&["--ask"], "--ask needs a file"),
        (&["--ask", "-a", "Edit"], "--ask needs a file"),
        (&["--always", "-a", "Edit"], "--always needs a file"),
        (&["--always", "x.rs"], "--always needs an app: -a APP"),
        (
            &["--always", "--ask", "-a", "Edit", "x.rs"],
            "--always and --ask exclude each other",
        ),
    ] {
        assert_eq!(args(&dir, words).err().as_deref(), Some(why), "{words:?}");
        let ran = common::run(BIN, &dir, words, "");
        assert_eq!((ran.code, &*ran.stdout), (2, ""), "{ran:?}");
        assert!(
            ran.stderr
                .starts_with(&format!("open: {why}\nUsage: open "))
        );
    }
}

/// `open *` in a folder with a file whose name looks like an option.
#[test]
fn a_wrong_option_is_shown_safely() {
    let dir = Dir::new();
    let ran = common::run(BIN, &dir, &["--\x1b[2J"], "");
    assert_eq!((ran.code, &*ran.stdout), (2, ""));
    assert!(
        ran.stderr
            .starts_with("open: unknown option --\\u{1b}[2J\n")
    );
}

/// The program itself, which has no desktop here.
#[test]
fn without_a_connection_it_says_where_to_run_it() {
    common::help_and_usage(BIN, "open");
    let dir = folder(&["x.rs"]);
    for words in [&["x.rs", "Edit"][..], &["--ask", "x.rs"], &["gone/x"]] {
        let ran = common::run(BIN, &dir, words, "");
        assert_eq!((ran.code, &*ran.stdout), (1, ""));
        assert_eq!(
            ran.stderr,
            "open has no connection to the desktop. Run it directly in a Suzuri window, not from a script or a background list.\n"
        );
    }
}
