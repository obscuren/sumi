//! `open`: opens files in the desktop's apps, and starts apps. `appd` decides which app gets a
//! file. `open` reads its command line, hands over the opened files, says in words what came of
//! each, and asks the user when several apps can open one.
//!
//! Everything it says goes to standard error, through [`safe`]: an app, a file or a bundle can
//! have any name, and none may control the terminal.

use std::fs;
use std::io::{self, ErrorKind, Write};
use std::path::{self, Path, PathBuf};
use std::process::ExitCode;

use sumi_apps::{Answer, App, Choice, File, Keep, Origin, Place};
use sumi_args::{Parsed, safe};

use crate::reason;

/// A file that is open for reading only.
#[cfg(target_os = "sumi")]
pub type Handed = std::os::sumi::handle::OwnedHandle;
#[cfg(not(target_os = "sumi"))]
pub type Handed = fs::File;

/// The desktop, as [`sumi_apps`] gives it. An error means that it did not get the request.
pub trait Desk {
    fn open(&mut self, file: Handed, request: File<'_>) -> io::Result<Answer>;
    fn start(&mut self, app: App<'_>) -> io::Result<Answer>;
}
#[cfg(target_os = "sumi")]
impl Desk for sumi_apps::Client {
    fn open(&mut self, file: Handed, request: File<'_>) -> io::Result<Answer> {
        sumi_apps::Client::open(self, file, request)
    }
    fn start(&mut self, app: App<'_>) -> io::Result<Answer> {
        sumi_apps::Client::start(self, app)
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

/// The user, who can see standard error and type an answer.
pub trait Input {
    /// Drops what was typed so far: it was not meant for a question that was not there yet.
    fn discard(&mut self);
    /// The next line with its Enter. Without one the input has ended.
    fn line(&mut self) -> Vec<u8>;
}
/// The terminal, if standard input and standard error both are one.
#[must_use]
pub fn user() -> Option<Box<dyn Input>> {
    #[cfg(target_os = "sumi")]
    {
        use std::io::IsTerminal;
        let seen = io::stdin().is_terminal() && io::stderr().is_terminal();
        let terminal = std::os::sumi::terminal::current().filter(|_| seen)?;
        Some(Box::new(Keys(terminal)))
    }
    // Without a desktop there is nothing to ask.
    #[cfg(not(target_os = "sumi"))]
    None
}
/// Reads the terminal itself and not through `std`'s buffer: what `open` does not take, the
/// console gives back to the shell.
#[cfg(target_os = "sumi")]
struct Keys(&'static std::os::sumi::terminal::Terminal);
#[cfg(target_os = "sumi")]
impl Input for Keys {
    fn discard(&mut self) {
        use std::os::sumi::terminal::Ready;
        while let Ok(ready) = self.0.wait(Some(std::time::Duration::ZERO)) {
            let more = match ready {
                Ready::Input => self.0.read_input(&mut [0; 256]).is_ok_and(|n| n > 0),
                Ready::Event => self.0.next_event().is_some(),
                Ready::TimedOut => false,
            };
            if !more {
                return;
            }
        }
    }
    fn line(&mut self) -> Vec<u8> {
        let (mut line, mut key) = (Vec::new(), [0]);
        while !line.ends_with(b"\n") && matches!(self.0.read_input(&mut key), Ok(1)) {
            line.extend(key);
        }
        line
    }
}

/// The command line, and where its paths start.
pub struct Args {
    /// The files and apps.
    words: Vec<String>,
    /// `-a`'s app.
    app: Option<String>,
    keep: Keep,
    folder: PathBuf,
    home: Option<PathBuf>,
}
impl Args {
    /// Relative paths start at `folder`, and `home` holds the user's `applications`. The error
    /// says what is wrong with the command line.
    ///
    /// `--read-only` is not looked at: until an app can save to the file it was opened with,
    /// every file is opened for reading only.
    pub fn new(parsed: &Parsed, folder: PathBuf, home: Option<PathBuf>) -> Result<Args, String> {
        let app = parsed.value("a").map(str::to_owned);
        let words = parsed.operands.clone();
        let keep = match (parsed.has("always"), parsed.has("ask")) {
            (true, true) => return Err("--always and --ask exclude each other".into()),
            (true, false) if words.is_empty() => return Err("--always needs a file".into()),
            (true, false) if app.is_none() => {
                return Err("--always needs an app: -a APP".into());
            }
            (true, false) => Keep::Always,
            (false, true) if words.is_empty() => return Err("--ask needs a file".into()),
            // A second file of the same type would forget the answer to the first question.
            (false, true) if words.len() > 1 => return Err("--ask takes only one file".into()),
            (false, true) => Keep::Forget,
            (false, false) => Keep::No,
        };
        if words.is_empty() && app.is_none() {
            return Err("missing operand".into());
        }
        Ok(Args {
            words,
            app,
            keep,
            folder,
            // An empty one would make every `applications` the user's.
            home: home.filter(|h| h.has_root()),
        })
    }

    /// What `word` names. With `-a` or `--ask` that is always a file.
    fn target(&self, word: &str) -> Result<Target, String> {
        if word.is_empty() {
            return Err("The name is empty".into());
        }
        let path = self.folder.join(word);
        let seen = fs::metadata(&path);
        // Whether the word could have been an app.
        let mut app = self.app.is_none() && self.keep == Keep::No;
        let bundled = app && path.extension().is_some_and(|e| e == "app");
        app &= !word.contains('/');
        let directory = bundle(word);
        if app && matches!(&seen, Err(e) if e.kind() == ErrorKind::NotFound) {
            let directory =
                directory.ok_or("There is no such file here, and no app can have this name")?;
            return Ok(Target::App(Named {
                origin: None,
                directory,
            }));
        }
        if bundled && let Some(app) = self.installed(&path) {
            return Ok(Target::App(app));
        }
        let seen = seen.map_err(|e| reason(&e))?;
        if seen.is_dir() {
            return Err(match (bundled, app) {
                (true, _) => self.elsewhere(),
                (_, true) if directory.is_some() => {
                    "Nothing opens folders yet. If you mean an app, name it with -a".into()
                }
                _ => "Nothing opens folders yet".into(),
            });
        }
        let name = path.file_name().and_then(|n| n.to_str());
        match name.filter(|_| seen.is_file()) {
            Some(name) => Ok(Target::File(name.to_owned(), path)),
            None => Err("This is not a file that an app can open".into()),
        }
    }

    /// The app that `-a` names, by its name or by its path.
    fn named(&self, word: &str) -> Result<Named, String> {
        if word.contains('/') {
            let app = self.installed(&self.folder.join(word));
            return app.ok_or_else(|| self.elsewhere());
        }
        let directory = bundle(word).ok_or("No app can have this name")?;
        Ok(Named {
            origin: None,
            directory,
        })
    }

    /// The app at `path`, with or without `.app`, if that is directly in one of the two folders
    /// for apps. Whether it is there is for the desktop to say.
    fn installed(&self, path: &Path) -> Option<Named> {
        let name = path.file_name()?.to_str()?;
        let directory = bundle(name)?;
        let parent = full(path.parent()?);
        let system = Some(PathBuf::from("/applications"));
        let home = self.home.as_ref().map(|h| h.join("applications"));
        [(Origin::System, system), (Origin::Home, home)]
            .into_iter()
            .find(|(_, folder)| folder.as_ref().is_some_and(|f| full(f) == parent))
            .map(|(origin, _)| Named {
                origin: Some(origin),
                directory,
            })
    }
    /// What to say about an app that is not [`Args::installed`].
    fn elsewhere(&self) -> String {
        match self.home {
            Some(_) => {
                "This app is not in /applications or ~/applications. Copy it to one of them first"
            }
            None => "This app is not in /applications. HOME does not say where ~/applications is",
        }
        .into()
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
/// The bundle of the app `name`, which may end in `.app` already. None if no app can have that
/// name.
fn bundle(name: &str) -> Option<String> {
    let stem = name.strip_suffix(".app").unwrap_or(name);
    let bad = |c: char| c.is_control() || matches!(c, '/' | '\\');
    let valid = (1..=251).contains(&stem.len()) && !stem.starts_with('.') && !stem.contains(bad);
    valid.then(|| format!("{stem}.app"))
}
#[cfg(target_os = "sumi")]
fn for_reading(path: &Path) -> io::Result<Handed> {
    std::os::sumi::ns::open(path.to_str().ok_or(ErrorKind::InvalidInput)?, 0)
}
#[cfg(not(target_os = "sumi"))]
fn for_reading(path: &Path) -> io::Result<Handed> {
    fs::File::open(path)
}

enum Target {
    App(Named),
    /// Its name without the folder, and its path.
    File(String, PathBuf),
}
/// An app that the user named. Without `origin` it must be in only one of the two folders.
struct Named {
    origin: Option<Origin>,
    directory: String,
}
impl Named {
    fn app(&self) -> App<'_> {
        App {
            origin: self.origin,
            directory: &self.directory,
        }
    }
    /// `Edit.app in /applications`.
    fn place(&self) -> String {
        let folder = match self.origin {
            None => "/applications or ~/applications",
            Some(origin) => folder(origin),
        };
        format!("{} in {folder}", self.directory)
    }
}
fn folder(origin: Origin) -> &'static str {
    match origin {
        Origin::System => "/applications",
        Origin::Home => "~/applications",
    }
}
fn path_of(place: &Place) -> String {
    format!("{}/{}", folder(place.origin), place.directory)
}

/// Why a word was not opened, in words for the user.
struct Failure {
    text: String,
    /// The connection is over, so the rest cannot be opened either.
    last: bool,
}
impl<T: Into<String>> From<T> for Failure {
    fn from(text: T) -> Self {
        Failure {
            text: text.into(),
            last: false,
        }
    }
}

/// What a request was about, for the text of its answer.
#[derive(Clone, Copy)]
enum About<'a> {
    /// A file, and the app if the user named one.
    File(Option<&'a Named>, Keep),
    /// An app. `loose`: its name could have been a file's.
    App { app: &'a Named, loose: bool },
}

/// Does what `args` says and gives the exit status: 1 if anything was not done in full. Without
/// `input` it cannot ask.
pub fn run<'a>(
    args: &'a Args,
    desk: Option<&mut dyn Desk>,
    input: Option<&'a mut (dyn Input + 'a)>,
    err: &'a mut dyn Write,
) -> ExitCode {
    let mut run = Run {
        args,
        input,
        err,
        failed: false,
        outdated: false,
    };
    match desk {
        Some(desk) => {
            run.all(desk);
            if run.outdated {
                run.line(REPLACE);
            }
        }
        None => {
            run.failed = true;
            run.line(
                "open has no connection to the desktop. Run it directly in a Suzuri window, \
                 not from a script or a background list.",
            );
        }
    }
    ExitCode::from(u8::from(run.failed))
}
struct Run<'a> {
    args: &'a Args,
    input: Option<&'a mut (dyn Input + 'a)>,
    err: &'a mut dyn Write,
    failed: bool,
    /// An app was too old for a file.
    outdated: bool,
}
impl Run<'_> {
    /// All that `open` says goes through here and [`Run::ask`].
    fn line(&mut self, text: &str) {
        // Nobody is left to tell if this fails.
        let _ = writeln!(self.err, "{}", safe(text));
    }
    fn fail(&mut self, word: &str, why: &str) {
        self.failed = true;
        self.line(&format!("open: {word}: {why}"));
    }
    /// What came of the request about `word`.
    fn told(&mut self, answer: Answer, about: About) -> Result<(), Failure> {
        self.outdated |= matches!(answer, Answer::Outdated { .. });
        told(answer, about)
    }
    fn start(&mut self, desk: &mut dyn Desk, app: &Named, loose: bool) -> Result<(), Failure> {
        let answer = desk.start(app.app()).map_err(unsent)?;
        self.told(answer, About::App { app, loose })
    }

    fn all(&mut self, desk: &mut dyn Desk) {
        let args = self.args;
        // `appd` forgets the old choice before the question, so this comes first.
        if args.keep == Keep::Forget && self.input.is_none() {
            self.failed = true;
            self.line("open: --ask needs a terminal for the question. Nothing was opened");
            return;
        }
        let mut app = None;
        if let Some(word) = &args.app {
            let named = match args.named(word) {
                Ok(named) => named,
                Err(why) => return self.fail(word, &why),
            };
            if args.words.is_empty() {
                if let Err(why) = self.start(desk, &named, false) {
                    self.fail(word, &why.text);
                }
                return;
            }
            app = Some(named);
        }
        for (n, word) in args.words.iter().enumerate() {
            let Err(why) = self.one(desk, word, app.as_ref()) else {
                continue;
            };
            self.fail(word, &why.text);
            let rest = &args.words[n + 1..];
            if why.last {
                if !rest.is_empty() {
                    let rest = rest.join(", ");
                    self.line(&format!("open: Not opened because of this: {rest}"));
                }
                return;
            }
        }
    }

    fn one(&mut self, desk: &mut dyn Desk, word: &str, app: Option<&Named>) -> Result<(), Failure> {
        let (name, path) = match self.args.target(word)? {
            Target::App(app) => return self.start(desk, &app, app.origin.is_none()),
            Target::File(name, path) => (name, path),
        };
        let keep = self.args.keep;
        let request = File {
            name: &name,
            app: app.map(Named::app),
            mime: None,
            keep,
        };
        let (apps, more, unsaved) = match send(desk, &path, request)? {
            Answer::Choose {
                apps,
                more,
                unsaved,
            } => (apps, more, unsaved),
            answer => return self.told(answer, About::File(app, keep)),
        };
        if let Some(why) = &unsaved {
            self.fail(
                word,
                &format!("The old choice could not be forgotten: {why}"),
            );
        }
        self.list(word, &apps, more);
        if self.input.is_none() {
            let why = "open cannot ask without a terminal. Name an app with open -a APP";
            return Err(why.into());
        }
        let Some(choice) = self.ask(&apps) else {
            let forgotten = if keep == Keep::Forget && unsaved.is_none() {
                ". The old choice is forgotten"
            } else {
                ""
            };
            return Err(format!("No app was chosen, so it was not opened{forgotten}").into());
        };
        let app = Named {
            origin: Some(choice.place.origin),
            directory: choice.place.directory.clone(),
        };
        let request = File {
            name: &name,
            app: Some(app.app()),
            mime: Some(&choice.mime),
            keep: Keep::Always,
        };
        // The first request took the file along, so it is opened again.
        let answer = send(desk, &path, request)?;
        self.told(answer, About::File(Some(&app), Keep::Always))
    }

    fn list(&mut self, word: &str, apps: &[Choice], more: bool) {
        self.line(&format!("{word} can be opened by:"));
        for (n, app) in apps.iter().enumerate() {
            let (n, place) = (n + 1, path_of(&app.place));
            self.line(&format!("{n:>3}  {}, {place}, as {}", app.name, app.mime));
        }
        if more {
            let n = apps.len();
            self.line(&format!(
                "Only the nearest {n} are listed. Name another with open -a APP."
            ));
        }
    }
    /// The app whose number the user types. Anything else is no answer.
    fn ask<'c>(&mut self, apps: &'c [Choice]) -> Option<&'c Choice> {
        let n = apps.len();
        let input = self.input.as_mut()?;
        input.discard();
        let _ = write!(
            self.err,
            "Which one opens files of that type from now on? 1 to {n}: "
        );
        let _ = self.err.flush();
        let line = input.line();
        if !line.ends_with(b"\n") {
            // The cursor is still behind the question.
            self.line("");
            return None;
        }
        let n: usize = str::from_utf8(&line).ok()?.trim().parse().ok()?;
        apps.get(n.checked_sub(1)?)
    }
}

fn send(desk: &mut dyn Desk, path: &Path, request: File) -> Result<Answer, Failure> {
    let file = for_reading(path).map_err(|e| reason(&e))?;
    desk.open(file, request).map_err(unsent)
}
/// The desktop did not get the request.
fn unsent(e: io::Error) -> Failure {
    let last = e.kind() == ErrorKind::NotConnected;
    let text = match e.kind() {
        ErrorKind::NotConnected => {
            "The connection to the desktop has ended, so it was not opened. Run open again"
        }
        ErrorKind::InvalidInput => "The desktop does not take this name",
        _ => "The desktop did not get the request. Try again",
    };
    Failure {
        text: text.into(),
        last,
    }
}

/// How to replace an app without losing files: a new installation cannot reach what was saved in
/// the old one, in any account, and an export can replace a file of the same name.
const REPLACE: &str = "open: Before you replace an old app, export every file and unsaved text \
    from inside it, in each account that uses it. Give each a name of its own, and check the \
    copies. What is not exported is lost, so keep the old app if an export fails. Then remove \
    it and install a bundle built with the current SDK. The desktop guide has the full steps";

/// What the user reads about an answer, unless all went well.
fn told(answer: Answer, about: About) -> Result<(), Failure> {
    let file = matches!(about, About::File(..));
    let named = match about {
        About::File(app, _) => app,
        About::App { app, .. } => Some(app),
    };
    let text = match answer {
        Answer::Opened { unsaved: None, .. } => return Ok(()),
        Answer::Opened {
            app,
            unsaved: Some(why),
        } => {
            let what = match about {
                About::File(_, Keep::Forget) => "the old choice could not be forgotten",
                _ => "the choice was not stored",
            };
            format!("It opened in {app}, but {what}: {why}")
        }
        Answer::Choose { .. } => {
            "The apps changed while it was being opened, so it was not opened. Try again".into()
        }
        Answer::Ambiguous(places) => {
            let places: Vec<_> = places.iter().map(path_of).collect();
            let how = if file {
                "Name one with -a and its path"
            } else {
                "Open one by its path"
            };
            format!(
                "This app is in both folders: {}. {how}",
                places.join(" and ")
            )
        }
        Answer::Nothing { kind } => format!(
            "No app here opens this type of file: {kind}. Copy one that does to ~/applications"
        ),
        Answer::Unknown => {
            "The type of this file is unknown. Name an app for it with open -a APP".into()
        }
        Answer::Unsupported { kind } => {
            let app = named.map_or("The app", |a| &a.directory);
            let another = "Name another app with open -a APP";
            if kind.is_empty() {
                format!("{app} does not open files. {another}")
            } else {
                format!("{app} does not open this type of file: {kind}. {another}")
            }
        }
        Answer::Broken { reason } => match about {
            About::File(None, _) => format!("Not opened: {reason}"),
            About::File(Some(app), _) => format!("Not opened in {}: {reason}", app.directory),
            About::App { .. } => format!("Not started: {reason}"),
        },
        Answer::Missing => match about {
            About::File(None, _) => "The app is gone. Try again".into(),
            About::App { app, loose: true } => {
                format!("There is no such file here, and no {}", app.place())
            }
            About::File(Some(app), _) | About::App { app, .. } => {
                format!("There is no {}", app.place())
            }
        },
        Answer::Refused => {
            let first = if file {
                "it is not an ordinary file, it changed meanwhile, "
            } else {
                ""
            };
            format!(
                "The desktop refused this. Among the possible reasons: {first}you did not allow \
                 the app what it needs, or the screen is locked"
            )
        }
        Answer::Expired => {
            let who = if file {
                "The file or the app"
            } else {
                "The app"
            };
            format!("{who} did not answer in time. Try again")
        }
        Answer::Uncertain => {
            let what = if file { "opened this" } else { "started" };
            format!("The app may have {what}. Look before you try again")
        }
        Answer::Busy => {
            "Too much is being opened at once. Wait until that is done and try again".into()
        }
        Answer::Outdated { app } => {
            format!("{app} was built for an older Sumi and cannot be given a file")
        }
        Answer::Ended { app } if file => format!(
            "{app} ended before it took the file. It may have crashed, or be too old for this Sumi. \
             Files saved only inside it are lost if you replace it, so export them first, as the \
             desktop guide says"
        ),
        Answer::Ended { app } => {
            format!("{app} ended while it was starting. It may have crashed. Try again")
        }
    };
    Err(text.into())
}
