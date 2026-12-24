//! `tell`: lists the apps that run, shows what one can do, and sends it an action with typed
//! values. It never starts an app, and it never sends anything twice.
//!
//! It looks at the desktop's list before it sends anything. The desktop answers `Denied` for an
//! action that the app does not have and also for a locked screen, and only the list tells the
//! two apart.
//!
//! Results go to standard output, one line each, and everything else to standard error. Both
//! go through [`safe`], so a result is always one line, also if its text has several.

use std::io::{self, ErrorKind, Write};
use std::process::ExitCode;

use sumi_apps::{
    Method, Origin, Place, Refused, ResultCode, Running, Target, Type, UNCLEAR, Value,
};
use sumi_args::{Parsed, safe};

use crate::desktop::{Voice, bundle, path_of};

/// The desktop, as [`sumi_apps`] gives it.
pub trait Desk {
    fn running(&mut self) -> io::Result<Vec<Running>>;
    fn describe(&mut self, app: &Target) -> io::Result<Vec<Method>>;
    fn send(&mut self, app: &Target, action: &str, values: &[Value]) -> io::Result<Option<Value>>;
    fn activate(&mut self, app: &Target) -> io::Result<()>;
    fn quit(&mut self, app: &Target) -> io::Result<()>;
}
#[cfg(target_os = "sumi")]
impl Desk for sumi_apps::Client {
    fn running(&mut self) -> io::Result<Vec<Running>> {
        sumi_apps::Client::running(self)
    }
    fn describe(&mut self, app: &Target) -> io::Result<Vec<Method>> {
        sumi_apps::Client::describe(self, app)
    }
    fn send(&mut self, app: &Target, action: &str, values: &[Value]) -> io::Result<Option<Value>> {
        sumi_apps::Client::send(self, app, action, values)
    }
    fn activate(&mut self, app: &Target) -> io::Result<()> {
        sumi_apps::Client::activate(self, app)
    }
    fn quit(&mut self, app: &Target) -> io::Result<()> {
        sumi_apps::Client::quit(self, app)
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

/// The two requests that every app takes. An app cannot have an action of its own with one of
/// these names.
const EVERY_APP: [(&str, &str); 2] = [("activate", "Show its window"), ("quit", "Ask it to quit")];

const INSTANCE_FIRST: &str = "--instance comes before the name of the app";
fn is_instance(word: &str) -> bool {
    word == "--instance" || word.starts_with("--instance=")
}
/// What to add if there are too many `values`.
fn hint(values: &[String]) -> String {
    if values.iter().any(|v| is_instance(v)) {
        format!(". {INSTANCE_FIRST}")
    } else {
        String::new()
    }
}

/// The command line.
pub struct Args {
    /// Of a running app, never 0.
    number: Option<u64>,
    app: Option<String>,
    action: Option<String>,
    values: Vec<String>,
}
impl Args {
    /// `parsed` ends its options at the app's name, so that `-7` can be a value. The error says
    /// what is wrong with the command line.
    pub fn new(parsed: &Parsed) -> Result<Args, String> {
        let number = match parsed.value("instance").map(str::parse) {
            None => None,
            Some(Ok(n @ 1..)) => Some(n),
            Some(_) => return Err("--instance needs the number of a running app".into()),
        };
        let mut words = parsed.operands.iter().cloned();
        let (app, action) = (words.next(), words.next());
        let values: Vec<_> = words.collect();
        if let Some(action) = &action {
            // No action can have a name like this.
            if is_instance(action) {
                return Err(INSTANCE_FIRST.into());
            }
            if EVERY_APP.iter().any(|(name, _)| name == action) && !values.is_empty() {
                return Err(format!("{action} takes no values{}", hint(&values)));
            }
        }
        Ok(Args {
            number,
            app,
            action,
            values,
        })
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
    let mut say = Voice::new("tell", err);
    let Some(desk) = desk else {
        say.no_connection();
        return say.status();
    };
    // What the user called the app, for the messages about it.
    let word = match (&args.app, args.number) {
        (Some(name), _) => name.clone(),
        (None, Some(n)) => format!("number {n}"),
        (None, None) => String::new(),
    };
    match told(args, desk) {
        Ok(lines) => {
            for line in lines {
                // The caller gives a buffer and reports what goes wrong with the real output.
                let _ = writeln!(out, "{}", safe(&line));
            }
        }
        Err(Failure { why, rows }) => {
            say.fail(&word, &why);
            for row in rows {
                say.line(&row);
            }
        }
    }
    say.status()
}

struct Failure {
    why: String,
    /// The running apps that could be meant.
    rows: Vec<String>,
}
impl<T: Into<String>> From<T> for Failure {
    fn from(why: T) -> Self {
        Failure {
            why: why.into(),
            rows: Vec::new(),
        }
    }
}

/// The lines for standard output.
fn told(args: &Args, desk: &mut dyn Desk) -> Result<Vec<String>, Failure> {
    let app = match &args.app {
        Some(name) => Some(bundle(name).map_err(|why| format!("{why}. Nothing was sent"))?),
        None => None,
    };
    let all = desk.running().map_err(|e| undone(&e))?;
    if app.is_none() && args.number.is_none() {
        return Ok(rows(&all));
    }
    let wanted = Target {
        app,
        instance: args.number,
    };
    let running = pick(&all, &wanted, args.action.is_some())?;
    // From here on it is exactly this copy, whatever else starts or ends.
    let target = Target {
        app: Some(running.place.directory.clone()),
        instance: Some(running.instance),
    };
    match args.action.as_deref() {
        // Before the app's own list, which has no say in these two.
        Some("activate") => {
            desk.activate(&target).map_err(|e| undone(&e))?;
            Ok(Vec::new())
        }
        Some("quit") => {
            desk.quit(&target).map_err(|e| undone(&e))?;
            Ok(Vec::new())
        }
        Some(action) => {
            let methods = desk.describe(&target).map_err(|e| undone(&e))?;
            let values = typed(&methods, action, &args.values)?;
            let result = desk
                .send(&target, action, &values)
                .map_err(|e| undone(&e))?;
            Ok(result.and_then(shown).into_iter().collect())
        }
        None => {
            let methods = desk.describe(&target).map_err(|e| undone(&e))?;
            Ok(actions(&methods))
        }
    }
}

/// The name of an app without `.app`.
fn name(r: &Running) -> &str {
    let directory = &r.place.directory;
    directory.strip_suffix(".app").unwrap_or(directory)
}
/// Whether it is the system's own terminal. `appd` gives that an address in `/applications`, and
/// takes no other app from there, but its bundle is a part of the system and not in the folder.
fn terminal(place: &Place) -> bool {
    place.origin == Origin::System && place.directory == "Suzuri.app"
}
/// One line for each app, by name. Those whose name is not enough also have their number, and
/// the path to tell them apart.
fn rows(all: &[Running]) -> Vec<String> {
    let mut sorted: Vec<_> = all.iter().collect();
    sorted.sort_by_key(|r| (name(r), r.instance));
    let row = |r: &&Running| {
        let mut row = name(r).to_owned();
        let same = |o: &&Running| o.place.directory == r.place.directory;
        if all.iter().filter(same).count() > 1 {
            row += &format!(", number {}", r.instance);
            if !terminal(&r.place) {
                row += &format!(", {}", path_of(&r.place));
            }
        }
        if r.background {
            row += ", background";
        }
        if !r.ready {
            row += ", starting";
        }
        row
    };
    sorted.iter().map(row).collect()
}

/// The one running app that is meant. `action`: an action was given too.
fn pick<'a>(all: &'a [Running], wanted: &Target, action: bool) -> Result<&'a Running, Failure> {
    let found: Vec<_> = all.iter().filter(|r| wanted.fits(r)).collect();
    match (&found[..], wanted.instance) {
        ([one], _) if one.ready => Ok(one),
        ([_], _) => Err("This app is still starting. Nothing was sent. Try again".into()),
        ([], None) => Err("This app is not running. Nothing was sent".into()),
        ([], Some(n)) => Err(match all.iter().find(|r| r.instance == n) {
            Some(other) => {
                // The word may have been meant as the action.
                let hint = match action {
                    true => "",
                    false => ", and an action comes after the name of the app",
                };
                format!("Number {n} is {}{hint}. Nothing was sent", name(other))
            }
            None => format!("No app with the number {n} is running. Nothing was sent"),
        }
        .into()),
        _ => {
            let found: Vec<_> = found.into_iter().cloned().collect();
            Err(Failure {
                why: "More than one runs, so nothing was sent. Put --instance and a number \
                      before the name:"
                    .into(),
                rows: rows(&found),
            })
        }
    }
}

fn type_name(t: Type) -> &'static str {
    match t {
        Type::Unit => "nothing",
        Type::Boolean => "boolean",
        Type::Integer => "integer",
        Type::String => "string",
        Type::Document => "document",
    }
}
fn type_names(types: &[Type]) -> String {
    let names: Vec<_> = types.iter().map(|&t| type_name(t)).collect();
    names.join(" ")
}
/// One line for each action, and one for each request that every app takes.
fn actions(methods: &[Method]) -> Vec<String> {
    let own = methods.iter().map(|m| {
        let mut call = m.name.clone();
        if !m.arguments.is_empty() {
            call += &format!(" {}", type_names(&m.arguments));
        }
        if m.result != Type::Unit {
            call += &format!(" -> {}", type_name(m.result));
        }
        // As it will be shown, so that the columns fit.
        (safe(&call), m.about.as_str())
    });
    let every = EVERY_APP.iter().map(|&(name, about)| (name.into(), about));
    let table: Vec<(String, &str)> = own.chain(every).collect();
    let width = table.iter().map(|(call, _)| call.chars().count()).max();
    let width = width.unwrap_or_default();
    let line = |(call, about): &(String, &str)| format!("{call:width$}  {about}");
    table
        .iter()
        .map(|row| line(row).trim_end().to_owned())
        .collect()
}

/// `words` as the values that `action` takes.
fn typed(methods: &[Method], action: &str, words: &[String]) -> Result<Vec<Value>, String> {
    let Some(method) = methods.iter().find(|m| m.name == action) else {
        return Err(format!(
            "This app has no action {action}. Without an action, tell lists what it can do. \
             Nothing was sent"
        ));
    };
    let types = &method.arguments;
    if types.contains(&Type::Document) || method.result == Type::Document {
        return Err(format!(
            "{action} works with a document, which tell cannot pass on. Nothing was sent"
        ));
    }
    let (takes, got) = (types.len(), words.len());
    if takes != got {
        let hint = hint(words);
        return Err(match takes {
            0 => format!("{action} takes no values{hint}. Nothing was sent"),
            _ => {
                let s = if takes == 1 { "" } else { "s" };
                let types = type_names(types);
                format!(
                    "{action} takes {takes} value{s} ({types}), not {got}{hint}. Nothing was sent"
                )
            }
        });
    }
    let one = |(n, (word, &t)): (usize, (&String, &Type))| {
        value(word, t).map_err(|why| {
            let n = n + 1;
            format!("Value {n} of {action} must be {why}. Nothing was sent")
        })
    };
    words.iter().zip(types).enumerate().map(one).collect()
}

/// `word` as a value of type `t`. The error says what it must be. What reads as a number or a
/// boolean is never taken as text without `str=`.
fn value(word: &str, t: Type) -> Result<Value, String> {
    let digits = word.strip_prefix('-').unwrap_or(word);
    let number = !digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit());
    let boolean = matches!(word, "true" | "false");
    let not = if word.is_empty() {
        "not an empty word".into()
    } else {
        format!("not {word}")
    };
    match t {
        Type::Integer if number => word.parse().map(Value::Integer).map_err(|_| {
            let (min, max) = (i64::MIN, i64::MAX);
            format!("an integer, {not}. The largest is {max} and the smallest {min}")
        }),
        Type::Integer => Err(format!("an integer, {not}")),
        Type::Boolean if boolean => Ok(Value::Boolean(word == "true")),
        Type::Boolean => Err(format!("a boolean, true or false, {not}")),
        Type::String => match word.strip_prefix("str=") {
            Some(text) => Ok(Value::String(text.into())),
            None if number || boolean => Err(format!("a string. Write it as str={word}")),
            None => Ok(Value::String(word.into())),
        },
        // No action has an argument of the first, and `typed` refuses the second.
        Type::Unit | Type::Document => Err(format!("a {}, {not}", type_name(t))),
    }
}
/// A result, as a script reads it.
fn shown(result: Value) -> Option<String> {
    match result {
        Value::Boolean(v) => Some(v.to_string()),
        Value::Integer(v) => Some(v.to_string()),
        Value::String(v) => Some(v),
        // `typed` refuses an action that gives a document.
        Value::Unit | Value::Document => None,
    }
}

const UNKNOWN: &str =
    "It is not known what came of this. It may have happened. Look before you try again";
/// Why something was not done, or not surely.
fn undone(e: &io::Error) -> &'static str {
    let Some(code) = Refused::code(e) else {
        // But for the first, the desktop did not get the request.
        return match e.kind() {
            UNCLEAR => UNKNOWN,
            ErrorKind::NotConnected => {
                "The connection to the desktop has ended, so nothing was done. Run tell again"
            }
            ErrorKind::InvalidInput => {
                "This is too long for one request, so nothing was done. Send less at once"
            }
            _ => "The desktop did not get the request, so nothing was done. Try again",
        };
    };
    match code {
        ResultCode::Unsupported => "The app does not support this",
        ResultCode::Cancelled => {
            "The app cancelled this, or the screen was locked before it was done"
        }
        ResultCode::Failed => "The app could not do this",
        ResultCode::Expired => "The app did not take this in time, so nothing was done. Try again",
        ResultCode::Lost => "The app ended before it took this, so nothing was done",
        ResultCode::Denied => {
            "The desktop refused this, so nothing was done. The screen may be locked"
        }
        ResultCode::Busy => {
            "Too much is being asked at once, so nothing was done. Wait a little and try again"
        }
        ResultCode::Ambiguous => "The running apps changed, so nothing was done. Try again",
        ResultCode::Stale => "The app has ended, so nothing was done",
        // The app had the request, so its silence can be the reason.
        ResultCode::Uncertain => {
            "It is not known what came of this. It may have happened. Look before you try again. \
             The desktop ends an app that does not answer in time"
        }
        // These are no failures, so they do not belong here and say nothing for sure.
        ResultCode::Handled | ResultCode::Reset => UNKNOWN,
    }
}
