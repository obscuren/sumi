//! Opening a file, or starting an app, for `open`. A worker looks at the file
//! first. Everything is then decided here, in one go, so the screen, the caller
//! and the apps cannot change in between. The guest's half is in
//! `driver/open.rs`.
use crate::{
    Outcome,
    choices::Choices,
    open::{Apps, Candidate, Found, Pick, find, forget, pick, readable, remember},
    system,
};
use std::path::Path;
use sumi_bundle::{
    Error,
    catalogue::{self, Catalogue, Entry, Location},
};
use sumi_exchange::open::{Answer, App, CHOICES, Choice, Keep, Origin, Place, Request};
use sumi_proto::app::{Intent, Reply, control::ResultCode as Code};
mod worker;
pub use worker::{
    File, Job, Limited, List, Look, Numbers, Scans, Seen, TIME, WORKERS, Workers, look, no_worker,
    search,
};
#[cfg(test)]
mod tests;

/// The permissions that an app may need and still open.
pub const PERMISSIONS: &[&str] = &["geometry", "overlay", "desktop"];

// What is wrong, in the words of the launcher.
const MANIFEST: &str = "Check app.toml";
const PERMISSION: &str = "Check required permissions";
pub const CODE: &str = "Check code, libraries and icon";

/// A request without its connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asked {
    pub serial: u64,
    app: Option<(Option<catalogue::Origin>, String)>,
    /// None to start the app without a file.
    file: Option<Wanted>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Wanted {
    name: String,
    mime: Option<String>,
    keep: Keep,
}
impl From<&Request<'_>> for Asked {
    fn from(q: &Request) -> Self {
        let app = |a: &App| (a.origin.map(inner), a.directory.to_owned());
        match q {
            Request::File {
                serial,
                name,
                app: named,
                mime,
                keep,
            } => Self {
                serial: *serial,
                app: named.as_ref().map(app),
                file: Some(Wanted {
                    name: (*name).into(),
                    mime: mime.map(Into::into),
                    keep: *keep,
                }),
            },
            Request::Start { serial, app: named } => Self {
                serial: *serial,
                app: Some(app(named)),
                file: None,
            },
        }
    }
}

/// A request that is still with its worker.
pub struct Opening<F> {
    pub asked: Asked,
    pub job: Job<Result<Look<F>, Answer>>,
}
/// What the main loop knows when a worker is done.
pub struct Desk<'a> {
    pub scans: &'a mut Scans,
    /// The apps that come with the system and are in neither folder. Only a desktop
    /// has any.
    pub sealed: &'a [&'a Entry],
    /// `appd`'s private folder and the user, for the choices.
    pub dir: &'a Path,
    pub uid: u32,
}
#[derive(Debug)]
pub enum Next<F> {
    Wait,
    Answer(Answer),
    Start(Box<Chosen>, Option<Named<F>>),
}
/// The file for the app, with its real name.
#[derive(Debug)]
pub struct Named<F> {
    pub file: Limited<F>,
    pub name: String,
}
/// The app that gets the request, and what changes once it has it.
#[derive(Debug)]
pub struct Chosen {
    pub at: Location,
    /// With the manifest that the choice was made by.
    entry: Entry,
    /// Whether a file goes with it.
    file: bool,
    /// The name of the type for people.
    kind: String,
    then: Option<Then>,
}
/// What happens to the choices once the app has the file, and not before.
#[derive(Debug)]
enum Then {
    /// Keep the app for this type.
    Keep(Found, String),
    /// Drop the answers about this file. That includes one that another request
    /// stored since this one was asked: the last request wins.
    Forget(Found),
}

/// Why the app could not be asked.
#[derive(Debug)]
pub enum Unstarted {
    /// Its code could not be made ready.
    Code(Error),
    Submit(Code),
}

impl<F> Opening<F> {
    /// `allowed`: the screen is not locked, the session is not ending and the
    /// caller is still there.
    pub fn next(&self, now: u64, allowed: bool, desk: Desk) -> Next<F> {
        if !allowed {
            return Next::Answer(Answer::Refused);
        }
        let look = match self.job.poll(now) {
            None => return Next::Wait,
            Some(Err(a) | Ok(Err(a))) => return Next::Answer(a),
            Some(Ok(Ok(look))) => look,
        };
        match self.decide(look, desk) {
            Ok((chosen, file)) => Next::Start(Box::new(chosen), file),
            Err(a) => Next::Answer(a),
        }
    }
    fn decide(&self, look: Look<F>, desk: Desk) -> Result<(Chosen, Option<Named<F>>), Answer> {
        let apps = &*desk.scans.finish(look.apps)?;
        let named = |app: &(_, String)| locate(apps, desk.sealed, app.0, &app.1);
        let (Some(asked), Some(seen)) = (&self.asked.file, look.file) else {
            let app = self.asked.app.as_ref().ok_or(Answer::Refused)?;
            return Ok((Chosen::new(named(app)?, String::new()), None));
        };
        let types = look
            .types
            .ok_or_else(|| broken("The system's file types cannot be read"))?;
        let found = find(&types, apps, &asked.name, &seen.head, seen.whole);
        // The type that the user took from an offer, or all that it can be.
        let mut meant = found.clone();
        if let Some(mime) = &asked.mime {
            meant.meanings.retain(|m| m.mime == *mime);
            if meant.meanings.is_empty() {
                return Err(Answer::Refused);
            }
        }
        let label = |mime: &str| match mime {
            "" => String::new(),
            mime => types.label(readable(apps), mime),
        };
        let kind = || label(meant.meanings.first().map_or("", |m| &m.mime));
        let wanted = self.asked.app.as_ref().map(named).transpose()?;
        let mut choices = Choices::load(desk.dir, desk.uid)
            .map_err(|e| broken(&format!("The chosen apps cannot be read: {e}")))?;
        let ask = asked.keep == Keep::Forget;
        if ask {
            forget(&mut choices, &found);
        }
        let wanted = wanted.map(|e| &e.location);
        // They open no files, whatever a bundle with such a name says that it accepts.
        let files = if desk.sealed.is_empty() {
            apps.into()
        } else {
            Apps::without(apps, system::named)
        };
        let app = match pick(files, &choices, &meant, wanted, ask) {
            Pick::App(app) => app,
            Pick::Ask(list) => {
                // The question replaces the old choice, so that goes now.
                let forgotten = ask.then(|| change(desk.dir, desk.uid, |c| forget(c, &found)));
                return Err(Answer::Choose {
                    unsaved: forgotten.and_then(Result::err),
                    more: list.len() > CHOICES,
                    apps: list
                        .into_iter()
                        .take(CHOICES)
                        .filter_map(|c| offer(apps, c))
                        .collect(),
                });
            }
            Pick::Nothing => return Err(Answer::Nothing { kind: kind() }),
            Pick::Unknown => return Err(Answer::Unknown),
            Pick::Unsupported => return Err(Answer::Unsupported { kind: kind() }),
        };
        let entry = usable(apps.get(&app.at).map_err(|_| Answer::Missing)?)?;
        let mut chosen = Chosen::new(entry, label(&app.mime));
        chosen.file = true;
        chosen.then = match asked.keep {
            Keep::No => None,
            Keep::Always => Some(Then::Keep(found, app.mime)),
            Keep::Forget => Some(Then::Forget(found)),
        };
        let file = Named {
            file: seen.file,
            name: asked.name.clone(),
        };
        Ok((chosen, Some(file)))
    }
}
impl Chosen {
    fn new(app: &Entry, kind: String) -> Self {
        Self {
            at: app.location.clone(),
            entry: app.clone(),
            file: false,
            kind,
            then: None,
        }
    }
    /// Whether a file goes with it.
    pub fn intent(&self) -> Intent {
        if self.file {
            Intent::Documents
        } else {
            Intent::Launch
        }
    }
    /// The app in the newest list, if it is still the one that was chosen.
    pub fn entry<'a>(&self, newest: &'a Catalogue) -> Result<&'a Entry, Unstarted> {
        newest
            .get(&self.at)
            .ok()
            .filter(|e| e.source == self.entry.source)
            .ok_or(Unstarted::Code(Error::Changed))
    }
    /// The answer once the app has taken the request or has not. `allowed` as for
    /// [`Opening::next`]: if not, nothing is remembered.
    pub fn answer(self, outcome: Outcome, allowed: bool, dir: &Path, uid: u32) -> Answer {
        let app = self.entry.manifest.application.name.clone();
        match outcome {
            Outcome::Replied(Reply::Handled) => {
                let saved = match &self.then {
                    None => Ok(()),
                    Some(_) if !allowed => {
                        Err("The screen was locked or the session was ending".into())
                    }
                    Some(Then::Keep(_, mime)) if mime.is_empty() => {
                        Err("The type of the file is unknown".into())
                    }
                    Some(Then::Keep(found, mime)) => {
                        change(dir, uid, |c| remember(c, found, &self.entry, mime))
                    }
                    Some(Then::Forget(found)) => change(dir, uid, |c| forget(c, found)),
                };
                Answer::Opened {
                    app,
                    unsaved: saved.err(),
                }
            }
            Outcome::Outdated => Answer::Outdated { app },
            Outcome::Replied(Reply::Unsupported) if self.file => {
                Answer::Unsupported { kind: self.kind }
            }
            Outcome::Replied(Reply::Unsupported | Reply::Failed) => broken(&if self.file {
                format!("{app} could not open the file")
            } else {
                // It may run already, and then it was only asked to show itself.
                format!("{app} could not be started or shown")
            }),
            Outcome::Replied(Reply::Cancelled) | Outcome::Cancelled | Outcome::Denied => {
                Answer::Refused
            }
            Outcome::Expired => Answer::Expired,
            Outcome::Uncertain => Answer::Uncertain,
            Outcome::Lost => Answer::Ended { app },
        }
    }
    /// The answer if the app could not even be asked.
    pub fn refused(&self, why: &Unstarted) -> Answer {
        let app = &self.entry.manifest.application.name;
        match why {
            Unstarted::Code(Error::Changed) => broken(&format!(
                "{app} changed while it was being opened, try again"
            )),
            // Also if the terminal cannot be read.
            Unstarted::Submit(Code::Stale) => {
                broken(&format!("{app} changed or could not be checked, try again"))
            }
            Unstarted::Code(Error::Missing) => broken(&format!(
                "{app} is missing its executable, its icon or a library"
            )),
            Unstarted::Code(Error::Unavailable) => broken(&format!(
                "A part of {app}, or a library that it needs, could not be read"
            )),
            Unstarted::Code(_) => wrong(&self.entry, CODE),
            Unstarted::Submit(Code::Busy) => Answer::Busy,
            Unstarted::Submit(Code::Expired) => Answer::Expired,
            // The private storage, a folder of apps, or too many apps for the
            // registry. `submit` does not say which.
            Unstarted::Submit(Code::Failed) => {
                broken(&format!("The desktop could not get {app} ready"))
            }
            Unstarted::Submit(_) => Answer::Refused,
        }
    }
}
/// Change the stored choices, or say why not. Another request may have changed
/// them since the last look, so they are read again.
fn change(dir: &Path, uid: u32, how: impl FnOnce(&mut Choices)) -> Result<(), String> {
    let old = Choices::load(dir, uid).map_err(|e| e.to_string())?;
    let mut choices = old.clone();
    how(&mut choices);
    if choices == old {
        return Choices::keep(dir).map_err(|e| e.to_string());
    }
    if choices.too_many() {
        return Err(format!("There is only room for {} choices", Choices::LIMIT));
    }
    choices.save(dir, uid).map_err(|e| e.to_string())
}
/// The app that the user named. A broken copy counts, or a request for it could
/// go to the other folder without a word.
fn locate<'a>(
    apps: &'a Catalogue,
    sealed: &[&'a Entry],
    origin: Option<catalogue::Origin>,
    directory: &str,
) -> Result<&'a Entry, Answer> {
    let mut there = Vec::new();
    for root in [catalogue::Origin::System, catalogue::Origin::Home] {
        let Ok(at) = Location::new(root, directory) else {
            return Err(Answer::Missing);
        };
        if origin.is_some_and(|o| o != root) {
            continue;
        }
        if let Some(app) = sealed.iter().find(|app| app.location == at) {
            there.push((at, Ok(*app)));
        } else if !sealed.is_empty() && system::reserved(&at) {
            // No other one takes its name without a word.
            there.push((at, Err(Answer::Missing)));
        } else if let Ok(app) = apps.get(&at) {
            there.push((at, usable(app)));
        } else if apps
            .rejected(root)
            .iter()
            .any(|(name, _)| name == directory)
        {
            there.push((at, Err(broken(MANIFEST))));
        }
    }
    if there.len() > 1 {
        return Err(Answer::Ambiguous(
            there.iter().map(|(at, _)| place(at)).collect(),
        ));
    }
    there.pop().map_or(Err(Answer::Missing), |(_, app)| app)
}
fn usable(app: &Entry) -> Result<&Entry, Answer> {
    match app.manifest.supported(PERMISSIONS) {
        Ok(_) => Ok(app),
        Err(_) => Err(wrong(app, PERMISSION)),
    }
}
fn offer(apps: &Catalogue, c: Candidate) -> Option<Choice> {
    Some(Choice {
        place: place(&c.at),
        name: apps.get(&c.at).ok()?.manifest.application.name.clone(),
        mime: c.mime,
    })
}
/// With the app's name, since the user may not have named it.
fn wrong(app: &Entry, reason: &str) -> Answer {
    broken(&format!("{}: {reason}", app.manifest.application.name))
}
fn broken(reason: &str) -> Answer {
    Answer::Broken {
        reason: reason.into(),
    }
}
fn place(at: &Location) -> Place {
    Place {
        origin: match at.origin {
            catalogue::Origin::System => Origin::System,
            catalogue::Origin::Home => Origin::Home,
        },
        directory: at.directory.clone(),
    }
}
fn inner(origin: Origin) -> catalogue::Origin {
    match origin {
        Origin::System => catalogue::Origin::System,
        Origin::Home => catalogue::Origin::Home,
    }
}
