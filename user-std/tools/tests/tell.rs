//! `tell` against a desktop that only takes notes.

mod common;

use common::Dir;
use std::collections::VecDeque;
use std::io::{self, ErrorKind};
use std::process::ExitCode;
use sumi_apps::{Method, Origin, Place, Refused, ResultCode as Code, Running, Target, Type, Value};
use tools::specs::TELL;
use tools::tell::{Args, Desk, run};

const BIN: &str = env!("CARGO_BIN_EXE_tell");

/// What the desktop was asked beside the lists.
#[derive(Debug, PartialEq)]
enum Asked {
    Send(u64, String, Vec<Value>),
    Activate(u64),
    Quit(u64),
}
/// Gives these answers in turn. After that everything works and has no result.
#[derive(Default)]
struct Fake {
    running: Vec<Running>,
    methods: Vec<Method>,
    /// Instead of the running apps, and instead of what one can do.
    no_list: Option<io::Error>,
    no_methods: Option<io::Error>,
    answers: VecDeque<io::Result<Option<Value>>>,
    asked: Vec<Asked>,
}
impl Fake {
    /// `tell` names exactly one app, by its name and its number.
    fn one(&self, t: &Target) -> u64 {
        assert!(t.app.is_some());
        let mut found = self.running.iter().filter(|r| t.fits(r));
        let one = found.next().unwrap();
        assert_eq!((found.next(), t.instance), (None, Some(one.instance)));
        one.instance
    }
    fn answer(&mut self, asked: Asked) -> io::Result<Option<Value>> {
        self.asked.push(asked);
        self.answers.pop_front().unwrap_or(Ok(None))
    }
}
impl Desk for Fake {
    fn running(&mut self) -> io::Result<Vec<Running>> {
        self.no_list.take().map_or(Ok(self.running.clone()), Err)
    }
    fn describe(&mut self, app: &Target) -> io::Result<Vec<Method>> {
        self.one(app);
        self.no_methods.take().map_or(Ok(self.methods.clone()), Err)
    }
    fn send(&mut self, t: &Target, action: &str, values: &[Value]) -> io::Result<Option<Value>> {
        self.answer(Asked::Send(self.one(t), action.into(), values.into()))
    }
    fn activate(&mut self, app: &Target) -> io::Result<()> {
        self.answer(Asked::Activate(self.one(app))).map(|_| ())
    }
    fn quit(&mut self, app: &Target) -> io::Result<()> {
        self.answer(Asked::Quit(self.one(app))).map(|_| ())
    }
}

fn runs(instance: u64, origin: Origin, name: &str) -> Running {
    Running {
        instance,
        place: Place {
            origin,
            directory: format!("{name}.app"),
        },
        background: false,
        ready: true,
    }
}
fn method(name: &str, arguments: &[Type], result: Type, about: &str) -> Method {
    Method {
        name: name.into(),
        arguments: arguments.into(),
        result,
        about: about.into(),
    }
}
/// Meter, and Edit from both folders.
fn desktop() -> Fake {
    use Type::*;
    Fake {
        running: vec![
            runs(3, Origin::System, "Edit"),
            Running {
                background: true,
                ..runs(5, Origin::Home, "Meter")
            },
            runs(9, Origin::Home, "Edit"),
        ],
        methods: vec![
            method("add", &[Integer, Integer], Integer, "Add two numbers"),
            method("mix", &[Integer, Boolean, String, String], String, "Mix"),
            method("pause", &[], Unit, "Pause it"),
            method("print", &[Document], Unit, "Print a file"),
            method("save", &[], Document, "Give the file"),
        ],
        ..Fake::default()
    }
}
/// `desktop` with these as its next answers.
fn answers(list: Vec<io::Result<Option<Value>>>) -> Fake {
    Fake {
        answers: list.into(),
        ..desktop()
    }
}
fn refused<T>(code: Code) -> io::Result<T> {
    Err(Refused(code).into())
}

#[derive(Debug)]
struct Ran {
    code: ExitCode,
    out: String,
    err: String,
}
fn args(words: &[&str]) -> Result<Args, String> {
    let words = words.iter().map(|w| (*w).to_owned());
    Args::new(&TELL.parse_until_operand(words).unwrap())
}
fn tell(desk: &mut Fake, words: &[&str]) -> Ran {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run(&args(words).unwrap(), Some(desk), &mut out, &mut err);
    let [out, err] = [out, err].map(|b| String::from_utf8(b).unwrap());
    // Whatever an app says or is called.
    for line in out.lines().chain(err.lines()) {
        assert_eq!(line, sumi_args::safe(line));
    }
    // Only a failure says something on standard error, and every failure does.
    assert_eq!(code == ExitCode::SUCCESS, err.is_empty(), "{err}");
    Ran { code, out, err }
}
/// It works, and prints this.
fn fine(desk: &mut Fake, words: &[&str]) -> String {
    let ran = tell(desk, words);
    assert_eq!(ran.code, ExitCode::SUCCESS, "{ran:?}");
    ran.out
}
/// It fails after these requests, with this on standard error.
fn fails(desk: &mut Fake, words: &[&str], asked: &[Asked]) -> String {
    let ran = tell(desk, words);
    assert_eq!((ran.code, &*ran.out), (ExitCode::FAILURE, ""), "{ran:?}");
    assert_eq!(desk.asked, asked, "{words:?}");
    ran.err
}

#[test]
fn the_running_apps_have_a_number_only_where_the_name_is_not_enough() {
    let mut desk = desktop();
    desk.running.push(Running {
        ready: false,
        ..runs(12, Origin::System, "Clock")
    });
    assert_eq!(
        fine(&mut desk, &[]),
        "Clock, starting\n\
         Edit, number 3, /applications/Edit.app\n\
         Edit, number 9, ~/applications/Edit.app\n\
         Meter, background\n"
    );
}

/// The desktop gives the system's terminal an address in `/applications`, but it is not there. A
/// user's own app of that name is where it says.
#[test]
fn the_terminal_of_the_system_has_no_path() {
    let mut desk = desktop();
    desk.running = vec![
        runs(1, Origin::System, "Suzuri"),
        runs(3, Origin::System, "Suzuri"),
        runs(4, Origin::Home, "Suzuri"),
    ];
    let rows = "Suzuri, number 1\n\
                Suzuri, number 3\n\
                Suzuri, number 4, ~/applications/Suzuri.app\n";
    assert_eq!(fine(&mut desk, &[]), rows);
    let err = fails(&mut desk, &["Suzuri", "activate"], &[]);
    assert!(err.ends_with(rows), "{err}");
}

#[test]
fn an_app_shows_its_actions_and_what_every_app_can_do() {
    let expected = "\
add integer integer -> integer               Add two numbers
mix integer boolean string string -> string  Mix
pause                                        Pause it
print document                               Print a file
save -> document                             Give the file
activate                                     Show its window
quit                                         Ask it to quit
";
    // The name works with and without `.app`, and the number works without a name.
    for words in [
        &["Meter"][..],
        &["Meter.app"],
        &["--instance", "5"],
        &["--instance", "5", "Meter"],
    ] {
        assert_eq!(fine(&mut desktop(), words), expected);
    }
    let mut desk = desktop();
    desk.methods.clear();
    let expected = "activate  Show its window\nquit      Ask it to quit\n";
    assert_eq!(fine(&mut desk, &["Meter"]), expected);
}

#[test]
fn a_result_goes_to_standard_output_as_one_line() {
    for (result, printed) in [
        (Some(Value::Integer(42)), "42\n"),
        (Some(Value::Integer(-1)), "-1\n"),
        (Some(Value::Boolean(false)), "false\n"),
        (Some(Value::String("a $b; λ".into())), "a $b; λ\n"),
        (Some(Value::String(String::new())), "\n"),
        (
            Some(Value::String("\x1b[2J\ntwo\u{202e}".into())),
            "\\u{1b}[2J\\ntwo\\u{202e}\n",
        ),
        (None, ""),
    ] {
        let mut desk = answers(vec![Ok(result)]);
        assert_eq!(fine(&mut desk, &["Meter", "add", "19", "23"]), printed);
        let values = vec![Value::Integer(19), Value::Integer(23)];
        assert_eq!(desk.asked, [Asked::Send(5, "add".into(), values)]);
    }
}

/// From Fude's `typed_arguments_are_data_and_text_cannot_control_the_terminal`.
#[test]
fn typed_arguments_are_data() {
    let mut desk = desktop();
    fine(
        &mut desk,
        &["Meter", "mix", "-7", "true", "str=42", "$(run)"],
    );
    let text = |s: &str| Value::String(s.into());
    let values = vec![
        Value::Integer(-7),
        Value::Boolean(true),
        text("42"),
        text("$(run)"),
    ];
    // What looks like an option after the app is a value too.
    fine(&mut desk, &["Meter", "mix", "0", "false", "--help", "--"]);
    let options = vec![
        Value::Integer(0),
        Value::Boolean(false),
        text("--help"),
        text("--"),
    ];
    assert_eq!(
        desk.asked,
        [values, options].map(|v| Asked::Send(5, "mix".into(), v))
    );
}

/// Also from Fude's `invalid_commands_send_nothing`.
#[test]
fn values_of_another_type_or_number_send_nothing() {
    for (words, why) in [
        (
            &["add", "19", "x"][..],
            "Value 2 of add must be an integer, not x",
        ),
        (
            &["add", "19", "str=23"],
            "Value 2 of add must be an integer, not str=23",
        ),
        (&["add", "", "1"], "Value 1 of add must be an integer, not "),
        (
            &["add", "9223372036854775808", "1"],
            "Value 1 of add must be an integer, not 9223372036854775808. The largest is 9223372036854775807 and the smallest -9223372036854775808",
        ),
        (
            &["mix", "1", "yes", "a", "b"],
            "Value 2 of mix must be a boolean, true or false, not yes",
        ),
        (
            &["mix", "1", "true", "a", "42"],
            "Value 4 of mix must be a string. Write it as str=42",
        ),
        (
            &["mix", "1", "true", "99999999999999999999", "b"],
            "Value 3 of mix must be a string. Write it as str=99999999999999999999",
        ),
        (
            &["add", "19"],
            "add takes 2 values (integer integer), not 1",
        ),
        (&["add"], "add takes 2 values (integer integer), not 0"),
        (&["pause", "now"], "pause takes no values. Nothing"),
        (
            &["pause", "--instance", "5"],
            "pause takes no values. --instance comes before the name of the app",
        ),
        (
            &["add", "1", "2", "--instance=5"],
            "add takes 2 values (integer integer), not 3. --instance comes before the name of the app",
        ),
        (&["print", "a.txt"], "print works with a document"),
        (&["save"], "save works with a document"),
        (&["Bad"], "This app has no action Bad"),
    ] {
        let words = [&["Meter"], words].concat();
        let err = fails(&mut desktop(), &words, &[]);
        let expected = format!("tell: Meter: {why}");
        assert!(err.starts_with(&expected), "{err}");
        assert!(err.trim_end().ends_with("othing was sent"), "{err}");
    }
}

#[test]
fn an_app_that_runs_twice_has_to_be_named_by_its_number() {
    for words in [&["Edit"][..], &["Edit", "quit"], &["Edit", "pause"]] {
        assert_eq!(
            fails(&mut desktop(), words, &[]),
            "tell: Edit: More than one runs, so nothing was sent. Put --instance and a number before the name:\n\
             Edit, number 3, /applications/Edit.app\n\
             Edit, number 9, ~/applications/Edit.app\n"
        );
    }
}

/// From Fude's `explicit_activation_and_quit_use_the_requested_instance`.
#[test]
fn a_number_means_exactly_that_copy() {
    type Ask = fn(u64) -> Asked;
    let ask: [(&str, Ask); 3] = [
        ("quit", Asked::Quit),
        ("activate", Asked::Activate),
        ("pause", |n| Asked::Send(n, "pause".into(), vec![])),
    ];
    for (action, asked) in ask {
        for number in [3, 9] {
            let mut desk = desktop();
            let n = number.to_string();
            let printed = fine(&mut desk, &["--instance", &n, "Edit", action]);
            assert_eq!((&*printed, &desk.asked[..]), ("", &[asked(number)][..]));
        }
        // One that runs once needs none.
        let mut desk = desktop();
        fine(&mut desk, &["Meter", action]);
        assert_eq!(desk.asked, [asked(5)]);
    }
    for (words, why) in [
        (
            &["--instance", "4", "Edit", "quit"][..],
            "tell: Edit: No app with the number 4 is running. Nothing was sent\n",
        ),
        (
            &["--instance", "5", "Edit", "quit"],
            "tell: Edit: Number 5 is Meter. Nothing was sent\n",
        ),
        // The word could be a name or an action.
        (
            &["--instance", "5", "Edit"],
            "tell: Edit: Number 5 is Meter, and an action comes after the name of the app. Nothing was sent\n",
        ),
        (
            &["--instance", "3", "quit"],
            "tell: quit: Number 3 is Edit, and an action comes after the name of the app. Nothing was sent\n",
        ),
        (
            &["--instance", "4"],
            "tell: number 4: No app with the number 4 is running. Nothing was sent\n",
        ),
    ] {
        assert_eq!(fails(&mut desktop(), words, &[]), why);
    }
}

#[test]
fn an_app_that_does_not_run_is_not_started() {
    for action in ["pause", "quit", "activate"] {
        assert_eq!(
            fails(&mut desktop(), &["Nope", action], &[]),
            "tell: Nope: This app is not running. Nothing was sent\n"
        );
    }
    let mut desk = desktop();
    desk.running[1].ready = false;
    for words in [&["Meter"][..], &["Meter", "quit"]] {
        assert_eq!(
            fails(&mut desk, words, &[]),
            "tell: Meter: This app is still starting. Nothing was sent. Try again\n"
        );
    }
}

/// No app can take these two over. An app's manifest may not have them, and `tell` would not
/// look for them there.
#[test]
fn every_app_can_be_shown_and_quit() {
    let mut desk = desktop();
    desk.methods = vec![
        method("activate", &[], Type::Unit, "Not this"),
        method("quit", &[], Type::Unit, "Not this"),
    ];
    // This would be the answer to a look at the actions.
    desk.no_methods = Some(ErrorKind::Other.into());
    fine(&mut desk, &["Meter", "activate"]);
    fine(&mut desk, &["Meter", "quit"]);
    assert_eq!(desk.asked, [Asked::Activate(5), Asked::Quit(5)]);
}

/// Every answer to a request that was sent, for an action, for `activate` and for `quit`.
/// None is sent twice, which is also Fude's `uncertain_results_are_never_retried`.
#[test]
fn every_answer_says_what_became_of_it() {
    use Code::*;
    let nothing = "othing was done";
    for (code, parts) in [
        (Unsupported, &["The app does not support this"][..]),
        (Cancelled, &["The app cancelled this", "locked"]),
        (Failed, &["The app could not do this"]),
        (Expired, &["in time", nothing, "Try again"]),
        (Lost, &["The app ended before it took this", nothing]),
        (
            Uncertain,
            &[
                "may have happened",
                "Look before",
                "does not answer in time",
            ],
        ),
        (Denied, &["The desktop refused this", "locked", nothing]),
        (Busy, &["Too much", nothing, "try again"]),
        (Ambiguous, &["changed", nothing, "Try again"]),
        (Stale, &["The app has ended", nothing]),
        // `Client` never gives these two. They would be no clear answer.
        (Handled, &["may have happened"]),
        (Reset, &["may have happened"]),
    ] {
        for (action, asked) in [
            ("pause", Asked::Send(5, "pause".into(), vec![])),
            ("activate", Asked::Activate(5)),
            ("quit", Asked::Quit(5)),
        ] {
            let mut desk = answers(vec![refused(code)]);
            let err = fails(&mut desk, &["Meter", action], &[asked]);
            assert_eq!(err.lines().count(), 1, "{err}");
            assert!(err.starts_with("tell: Meter: "), "{err}");
            for part in parts {
                assert!(err.contains(part), "{code:?}: {err}");
            }
            // The desktop ends only an app that has the request.
            assert_eq!(err.contains("in time"), matches!(code, Uncertain | Expired));
        }
    }
    // No answer came from the desktop itself, so it says nothing about the app.
    let mut desk = answers(vec![Err(sumi_apps::UNCLEAR.into())]);
    let err = fails(&mut desk, &["Meter", "quit"], &[Asked::Quit(5)]);
    assert!(err.contains("may have happened") && err.contains("Look before"));
    assert!(!err.contains("in time") && !err.contains(nothing), "{err}");
    // The desktop did not get these.
    for (kind, parts) in [
        (
            ErrorKind::NotConnected,
            &["connection to the desktop has ended", nothing][..],
        ),
        (ErrorKind::InvalidInput, &["too long", nothing]),
        (
            ErrorKind::OutOfMemory,
            &["did not get the request", nothing],
        ),
    ] {
        let mut desk = answers(vec![Err(kind.into())]);
        let err = fails(&mut desk, &["Meter", "quit"], &[Asked::Quit(5)]);
        for part in parts {
            assert!(err.contains(part), "{kind:?}: {err}");
        }
    }
}

/// A locked screen reads another way than an action that the app does not have.
#[test]
fn a_refused_look_sends_nothing() {
    for words in [&[][..], &["Meter"], &["Meter", "pause"], &["Meter", "quit"]] {
        for (e, part) in [
            (Refused(Code::Denied).into(), "locked"),
            (Refused(Code::Busy).into(), "Too much"),
            (ErrorKind::NotConnected.into(), "connection"),
        ] {
            let mut desk = desktop();
            desk.no_list = Some(e);
            let err = fails(&mut desk, words, &[]);
            assert!(
                err.contains(part) && err.contains("othing was done"),
                "{err}"
            );
            let name = if words.is_empty() { "" } else { "Meter: " };
            assert!(err.starts_with(&format!("tell: {name}")), "{err}");
        }
    }
    // It ended or the screen was locked after the first look.
    for (code, part) in [(Code::Stale, "has ended"), (Code::Denied, "locked")] {
        for words in [&["Meter"][..], &["Meter", "pause"], &["Meter", "Bad"]] {
            let mut desk = desktop();
            desk.no_methods = Some(Refused(code).into());
            assert!(fails(&mut desk, words, &[]).contains(part));
        }
    }
}

#[test]
fn all_from_an_app_or_the_command_line_is_shown_safely() {
    let bad = "O\x1b[2Jdd\u{202e}";
    let shown = "O\\u{1b}[2Jdd\\u{202e}";
    let mut desk = desktop();
    desk.running = vec![runs(1, Origin::Home, bad), runs(2, Origin::Home, "Meter")];
    desk.methods = vec![method(bad, &[], Type::Unit, bad)];
    assert_eq!(fine(&mut desk, &[]), format!("Meter\n{shown}\n"));
    let about = fine(&mut desk, &["Meter"]);
    assert_eq!(about.matches(shown).count(), 2, "{about}");
    desk.running.push(runs(3, Origin::Home, bad));
    let numbered = format!("{shown}, number 3, ~/applications/{shown}.app\n");
    assert!(fine(&mut desk, &[]).ends_with(&numbered));
    let err = fails(&mut desk, &["--instance", "1", "Meter", "quit"], &[]);
    assert!(err.contains(&format!("Number 1 is {shown}")), "{err}");
    desk.methods = desktop().methods;
    for words in [&["Meter", bad][..], &["Meter", "add", "1", bad]] {
        assert!(fails(&mut desk, words, &[]).contains(shown));
    }
    // An app that cannot be called this is not looked for.
    desk.no_list = Some(ErrorKind::Other.into());
    for name in [bad, ".app", "a/b", "/applications/Edit.app"] {
        let err = fails(&mut desk, &[name, "quit"], &[]);
        assert!(err.contains("No app can have this name"), "{err}");
    }
    assert_eq!(
        fails(&mut desk, &["", "quit"], &[]),
        "tell: The name of the app is empty. Nothing was sent\n"
    );
}

#[test]
fn a_command_line_that_means_nothing_is_a_usage_error() {
    const NUMBER: &str = "--instance needs the number of a running app";
    for (words, why) in [
        (&["--instance", "0", "Notes", "quit"][..], NUMBER),
        (&["--instance=-1", "Notes", "quit"], NUMBER),
        (
            &["--instance", "18446744073709551616", "Notes", "quit"],
            NUMBER,
        ),
        (&["--instance", "Notes", "quit"], NUMBER),
        (&["Notes", "quit", "now"], "quit takes no values"),
        (
            &["Notes", "activate", "--instance", "8"],
            "activate takes no values. --instance comes before the name of the app",
        ),
        // No action can have a name that starts like this.
        (
            &["Edit", "--instance", "3"],
            "--instance comes before the name of the app",
        ),
        (
            &["Edit", "--instance=3", "quit"],
            "--instance comes before the name of the app",
        ),
    ] {
        assert_eq!(args(words).err().as_deref(), Some(why), "{words:?}");
        let ran = common::run(BIN, &Dir::new(), words, "");
        assert_eq!((ran.code, &*ran.stdout), (2, ""), "{ran:?}");
        let expected = format!("tell: {why}\nUsage: tell ");
        assert!(ran.stderr.starts_with(&expected), "{}", ran.stderr);
    }
}

/// The program itself, which has no desktop here.
#[test]
fn without_a_connection_it_says_where_to_run_it() {
    common::help_and_usage(BIN, "tell");
    for words in [&[][..], &["Edit"], &["Edit", "quit"], &["/bad", "quit"]] {
        let ran = common::run(BIN, &Dir::new(), words, "");
        assert_eq!((ran.code, &*ran.stdout), (1, ""));
        assert_eq!(
            ran.stderr,
            "tell has no connection to the desktop. Run it directly in a Suzuri window, not from a script or a background list.\n"
        );
    }
}
