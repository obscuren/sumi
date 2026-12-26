//! The apps that the words in the field find, and the channel by which Kokoro opens them. It is what the
//! old launcher has too: the same list, the same order, the same messages.
//!
//! **Only a key or a click opens an app.** [`Apps::enter`] and [`Apps::press`] are the only ways to an
//! [`Open`](Message::Open), besides a click on a favourite in the bar, which the desktop passes on. An app
//! is named by the number that the list has for it, and never by a text.

use std::time::{Duration, Instant};

use sumi_exchange::program::{INVALIDATED, Menu, Message, Program};
use sumi_proto::app::control::{Answer, ResultCode};
use sumi_shell::Launcher;

use crate::text::{is_blank, name};

/// So many apps are shown at most.
const SHOWN: usize = 5;
/// The person waits no longer for the list, from the opening on. After that the words are a question.
const LIST: Duration = Duration::from_secs(10);
/// The longest that `appd` takes to answer an [`Open`](Message::Open), as in the launcher: the person has
/// two minutes for what the app may do.
const OPENS: Duration = Duration::from_secs(158);
/// When a full channel is tried again.
const SOON: Duration = Duration::from_millis(100);
/// It would only open itself.
const SELF: &str = "org.sumi.kokoro";

pub(crate) const NO_LIST: &str = "The list of apps cannot be read now.";
pub(crate) const BUSY: &str = "Another app is still starting.";
const NO_SEND: &str = "No app can be opened now.";
const NO_TERMINAL: &str = "The terminal could not be opened.";
const CHANGED: &str = "The list of apps has changed. Look at what is marked, and press Enter.";
const TWICE: &str = "More than one app has this name. Choose one with the arrow keys.";

/// What the row stands for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum What {
    Ask,
    App(u64),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Row {
    pub what: What,
    /// Of an app this comes from its bundle.
    pub name: String,
    pub beside: &'static str,
    pub marked: bool,
}

/// What came of a key, a click or a message.
#[derive(Debug, PartialEq)]
pub(crate) enum Did {
    Nothing,
    /// The words are a question.
    Asks,
    /// What was said of this is not so any more.
    Over(&'static str),
    /// They have only now turned out to be one. The person has not seen what goes along.
    IsQuestion,
    /// The desktop was asked to open an app.
    Opens,
    Says(&'static str),
}

/// The app itself, whatever number it has in the next list.
#[derive(Clone, PartialEq)]
struct Which(String, String, String, bool);

impl Which {
    fn of(app: &Program) -> Which {
        let (title, bundle, directory) = (&app.title, &app.bundle, &app.directory);
        Which(title.clone(), bundle.clone(), directory.clone(), app.home)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Asked {
    List,
    App,
    Terminal,
}

#[derive(Clone, Copy, PartialEq)]
enum Told {
    No,
    Due,
    Yes,
}

type Send = Box<dyn Fn(&[u8]) -> bool>;

pub(crate) struct Apps {
    all: Launcher,
    send: Send,
    /// The desktop does not listen any more.
    gone: bool,
    serial: u64,
    /// What has no answer yet, and when it was asked. The time is known at the next turn.
    waits: Option<(Asked, Option<Instant>)>,
    list_due: bool,
    terminal_due: bool,
    words: String,
    /// The person marked the question.
    asks: bool,
    /// What the desktop has heard of that the person has opened Kokoro. Until then nothing of theirs is in it.
    opened: Told,
    /// Enter came before the list, for this app if one was marked.
    enter: Option<Option<Which>>,
    /// Since when the person waits for the list.
    reads: Option<Instant>,
    /// Another app is marked than the person has seen.
    changed: bool,
    /// What the bar has, and how often that was new.
    favourites: Vec<(u64, String)>,
    revision: u64,
}

impl Apps {
    pub fn new(send: Send) -> Apps {
        let mut all = Launcher::default();
        all.open();
        Apps {
            all,
            send,
            gone: false,
            serial: 0,
            waits: None,
            list_due: true,
            terminal_due: false,
            words: String::new(),
            asks: false,
            opened: Told::No,
            enter: None,
            reads: None,
            changed: false,
            favourites: Vec::new(),
            revision: 0,
        }
    }

    pub fn are_there(&self) -> bool {
        !self.gone
    }

    /// The person opens Kokoro: the list comes anew. What they type until then picks from that one. While an
    /// app starts the desktop gives none, so then the old one still shows.
    pub fn opens(&mut self) {
        if self.opened == Told::No {
            self.opened = Told::Due;
        }
        self.reads = None;
        self.looks_again();
        if !self.gone && !self.starts() {
            self.all.open();
            self.all.search(&self.words);
        }
    }

    /// Reads the list anew, and shows the old one until then.
    pub fn looks_again(&mut self) {
        self.list_due = !self.gone;
    }

    pub fn search(&mut self, words: &str) {
        if self.words != words {
            self.words = words.into();
            self.all.search(words.trim());
            self.mark_anew();
        }
    }

    fn mark_anew(&mut self) {
        (self.asks, self.changed) = (false, false);
        self.enter = None;
    }

    /// Another key ends an Enter that waits.
    pub fn cancel(&mut self) {
        self.enter = None;
    }

    pub fn waits_for_list(&self) -> bool {
        self.all.is_reading() && !self.starts()
    }

    /// The desktop has not said yet what came of an app. Until then it answers nothing else.
    fn starts(&self) -> bool {
        matches!(self.waits, Some((Asked::App | Asked::Terminal, _)))
    }

    fn finds(&self) -> bool {
        !is_blank(&self.words) && self.all.found().len() > 0
    }

    /// The app that Enter is for.
    fn marked(&self) -> Option<&Program> {
        let app = self.all.found().nth(self.all.at());
        app.filter(|_| self.finds() && !self.asks)
    }

    /// Whether Enter opens an app. No picture has to come before that.
    pub fn opens_app(&self) -> bool {
        self.marked().is_some()
    }

    /// The question and at most so many apps, for above the field. The best one is next to it, so it stays
    /// where it is while others come and go. The marked one is always among them.
    pub fn rows(&self, most: usize) -> Vec<Row> {
        let most = most.min(SHOWN);
        if !self.finds() || most == 0 {
            return Vec::new();
        }
        let ask = Row {
            what: What::Ask,
            name: format!("Ask Kokoro “{}”", name(self.words.trim())),
            beside: "",
            marked: self.asks,
        };
        let from = (self.all.at() + 1).saturating_sub(most);
        let apps = self.all.found().enumerate().skip(from).take(most);
        let apps = apps.map(|(at, app)| Row {
            what: What::App(app.id),
            name: title(app),
            // An app cannot say this of itself, and one of the person's own can have any title.
            beside: match (self.all.pinned(app.id), app.home) {
                (false, false) => "App",
                (true, false) => "App, favourite",
                (false, true) => "Your own app",
                (true, true) => "Your own app, favourite",
            },
            marked: !self.asks && at == self.all.at(),
        });
        let mut rows: Vec<Row> = apps.collect();
        rows.push(ask);
        rows.reverse();
        rows
    }

    /// The row above, or the one below. Returns whether there are any.
    pub fn step(&mut self, up: bool) -> bool {
        if !self.finds() {
            return false;
        }
        let last = self.all.found().len() - 1;
        let at = self.all.at();
        let (asks, at) = match (self.asks, up) {
            (true, true) => (false, 0),
            (true, false) => (false, last),
            (false, true) if at == last => (true, 0),
            (false, true) => (false, at + 1),
            (false, false) if at == 0 => (true, 0),
            (false, false) => (false, at - 1),
        };
        self.all.pick(at);
        self.mark_anew();
        self.asks = asks;
        true
    }

    /// Enter in the field, for the words that it has now.
    pub fn enter(&mut self, words: &str) -> Did {
        self.search(words);
        if is_blank(words) || self.asks {
            return Did::Asks;
        }
        if self.waits_for_list() {
            self.enter = Some(None);
            return Did::Nothing;
        }
        let Some(app) = self.marked() else {
            return Did::Asks;
        };
        if self.starts() {
            return Did::Says(BUSY);
        }
        if self.lists() {
            // The numbers are new in the next one.
            self.enter = Some(Some(Which::of(app)));
            return Did::Nothing;
        }
        self.open()
    }

    /// A click on a row.
    pub fn press(&mut self, what: What) -> Did {
        let What::App(id) = what else {
            let again = std::mem::replace(&mut self.asks, true);
            self.cancel();
            return if again { Did::Asks } else { Did::Nothing };
        };
        // The list can be another one by now.
        let Some(at) = self.all.found().position(|app| app.id == id) else {
            return Did::Says(CHANGED);
        };
        self.all.pick(at);
        self.mark_anew();
        let words = self.words.clone();
        self.enter(&words)
    }

    /// The only place that names an app for the person's words.
    fn open(&mut self) -> Did {
        if std::mem::take(&mut self.changed) {
            return Did::Says(CHANGED);
        }
        let Some(id) = self.all.eligible().map(|app| app.id) else {
            return Did::Says(TWICE);
        };
        match self.asks_for(Asked::App, |serial| Message::Open(serial, id)) {
            true => Did::Opens,
            false => Did::Says(NO_SEND),
        }
    }

    /// Super+Enter.
    pub fn terminal(&mut self) -> Did {
        self.cancel();
        // While an app starts the desktop takes nothing, and nobody wants a terminal long after that.
        if self.starts() {
            return Did::Says(BUSY);
        }
        self.terminal_due = !self.gone;
        Did::Nothing
    }

    /// The marked app becomes a favourite, or is none any more.
    pub fn favourite(&mut self) -> bool {
        let marks = self.opens_app() && !self.lists();
        if marks {
            self.all.toggle_favourite();
        }
        marks
    }

    fn lists(&self) -> bool {
        self.list_due || matches!(self.waits, Some((Asked::List, _)))
    }

    fn asks_for(&mut self, what: Asked, message: impl FnOnce(u64) -> Message) -> bool {
        let serial = self.serial + 1;
        let sent = message(serial)
            .encode()
            .is_ok_and(|bytes| (self.send)(&bytes));
        if sent {
            self.serial = serial;
            self.waits = Some((what, None));
        }
        sent
    }

    /// Sends what is due. Says when it wants to be called again at the latest, and what there is to say.
    pub fn turn(&mut self, now: Instant) -> (Option<Duration>, Did) {
        if self.gone {
            return (None, Did::Nothing);
        }
        if self.opened == Told::Due
            && let Ok(shown) = Menu::Shown(true).encode()
            && (self.send)(&shown)
        {
            self.opened = Told::Yes;
        }
        // The list of an earlier time can still be on its way, or none can be sent.
        let mut left = None;
        if self.waits_for_list() || self.enter.is_some() {
            let since = *self.reads.get_or_insert(now);
            let rest = LIST.saturating_sub(now.duration_since(since));
            if rest.is_zero() {
                return (Some(SOON), self.no_list());
            }
            left = Some(rest);
        } else {
            self.reads = None;
        }
        let (again, did) = self.next(now);
        let soon = (self.opened == Told::Due).then_some(SOON);
        (again.into_iter().chain(soon).chain(left).min(), did)
    }

    fn next(&mut self, now: Instant) -> (Option<Duration>, Did) {
        let mut did = Did::Nothing;
        if let Some((what, since)) = &mut self.waits {
            let most = if *what == Asked::List { LIST } else { OPENS };
            let left = most.saturating_sub(now.duration_since(*since.get_or_insert(now)));
            if !left.is_zero() {
                self.tell_favourites();
                return (Some(left), did);
            }
            did = match *what {
                // That one was asked for before the opening.
                Asked::List if self.list_due => did,
                Asked::List => self.no_list(),
                Asked::App | Asked::Terminal => Did::Over(BUSY),
            };
            self.waits = None;
        }
        self.tell_favourites();
        let sent = if self.terminal_due {
            self.terminal_due = false;
            let sent = self.asks_for(Asked::Terminal, |serial| Message::Terminal(serial, None));
            if !sent {
                did = Did::Says(NO_TERMINAL);
            }
            sent
        } else if self.list_due {
            let sent = self.asks_for(Asked::List, Message::Scan);
            self.list_due = !sent;
            sent
        } else {
            return (None, did);
        };
        let again = if sent { LIST } else { SOON };
        (Some(again), did)
    }

    /// The bar shows them, also while Kokoro is closed.
    fn tell_favourites(&mut self) {
        let scans = self.lists();
        if let Some(mut all) = self.all.pin_update(scans, &self.favourites) {
            for (_, title) in &mut all {
                *title = match is_blank(title) {
                    true => "App".into(),
                    false => name(title),
                };
            }
            let names = all.iter().map(|(_, title)| title.clone()).collect();
            let packet = Menu::Pins(self.revision + 1, names).encode();
            if packet.is_ok_and(|packet| (self.send)(&packet)) {
                self.revision += 1;
                self.favourites = all;
            }
        }
    }

    /// The desktop says something. `None`: it is gone.
    pub fn hears(&mut self, message: Option<&[u8]>) -> Did {
        let Some(message) = message else {
            self.gone = true;
            (self.waits, self.list_due) = (None, false);
            return self.listed(Vec::new(), Did::Nothing);
        };
        if message == INVALIDATED {
            self.list_due = true;
            return Did::Nothing;
        }
        if let Ok(Menu::Choose(revision, at, remove)) = Menu::decode(message) {
            return self.pressed_in_bar(revision, at, remove);
        }
        let waits = self.waits.map(|(what, _)| what);
        if let Ok(Message::List(serial, apps)) = Message::decode(message) {
            // One that nobody waits for any more is as good.
            if !matches!(waits, None | Some(Asked::List)) || serial != self.serial {
                return Did::Nothing;
            }
            self.waits = None;
            return self.listed(apps, Did::Over(NO_LIST));
        }
        let answer = Answer::decode(message).ok();
        let Some(answer) = answer.filter(|its| waits.is_some() && its.serial == self.serial) else {
            return Did::Nothing;
        };
        self.waits = None;
        match waits {
            Some(Asked::List) => self.no_list(),
            Some(what) => failed(what, answer.result).map_or(Did::Over(BUSY), Did::Says),
            None => Did::Nothing,
        }
    }

    /// None came in time. One that is due is still asked for.
    fn no_list(&mut self) -> Did {
        self.waits = self.waits.filter(|(what, _)| *what != Asked::List);
        self.reads = None;
        let due = std::mem::take(&mut self.list_due);
        let did = self.listed(Vec::new(), Did::Says(NO_LIST));
        self.list_due = due;
        did
    }

    /// `or`: what there is to say if no Enter waited.
    fn listed(&mut self, mut apps: Vec<Program>, or: Did) -> Did {
        apps.retain(|app| app.available && app.bundle != SELF);
        let before = self.marked().map(Which::of);
        let one = self.all.eligible().is_some();
        self.all.refresh(apps);
        if self.all.is_reading() {
            if self.list_due {
                // It was asked for before the person opened Kokoro.
                return Did::Nothing;
            }
            self.all.listed();
        } else if before.is_some() && (one || self.marked().map(Which::of) != before) {
            self.keep_mark(before.as_ref());
        }
        let Some(saw) = self.enter.take() else {
            return or;
        };
        match self.marked().map(Which::of) {
            None => Did::IsQuestion,
            Some(now) if saw.is_none_or(|saw| saw == now) => self.open(),
            Some(_) => Did::Says(CHANGED),
        }
    }

    /// The same app has another number and perhaps another place now. If it is gone, the best one is marked.
    fn keep_mark(&mut self, before: Option<&Which>) {
        let same = |app: &Program| Some(&Which::of(app)) == before;
        let at = self.all.found().position(same);
        self.changed |= at.is_none();
        self.all.pick(at.unwrap_or(0));
    }

    fn pressed_in_bar(&mut self, revision: u64, at: u16, remove: bool) -> Did {
        let app = self.favourites.get(usize::from(at)).map(|its| its.0);
        let app = app.filter(|id| self.all.pinned(*id));
        let Some(id) = app.filter(|_| revision == self.revision && !self.lists()) else {
            return Did::Nothing;
        };
        if remove {
            self.all.unpin(id);
        } else if self.waits.is_none() {
            self.asks_for(Asked::App, |serial| Message::Open(serial, id));
        }
        Did::Nothing
    }
}

/// The title of the app as a line. A person has to see something that they can choose.
fn title(app: &Program) -> String {
    match is_blank(&app.title) {
        true => name(&app.directory),
        false => name(&app.title),
    }
}

/// Our own words: a title in them could read as anything.
fn failed(what: Asked, why: ResultCode) -> Option<&'static str> {
    use ResultCode::{Cancelled, Denied, Expired, Handled, Lost, Uncertain, Unsupported};
    if what == Asked::Terminal {
        let fine = matches!(why, Handled | Cancelled);
        return (!fine).then_some(NO_TERMINAL);
    }
    Some(match why {
        // The person said no.
        Handled | Cancelled => return None,
        Denied => "The app may not be opened.",
        Expired => "The app took too long to start.",
        Uncertain => "The app has not said whether it started.",
        Lost => "The app ended while it started.",
        Unsupported => "The app does not run on this computer.",
        ResultCode::Busy => BUSY,
        _ => "The app could not be started.",
    })
}
