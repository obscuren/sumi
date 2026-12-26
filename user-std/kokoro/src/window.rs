//! What is between [`Kokoro`] and its window. It gives Kokoro what the person does and what the acts
//! bring, passes the acts on, and keeps what the window shows.
//!
//! The window is made from a [`Face`], which is made here after each call. So drawing never waits for
//! Kokoro, which takes a while when it puts the windows into a text, and copies no long text.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use kami::find::{self, Refused};
use kami::semantics::Snapshot;
use kami::{At, Export, ReadError, Sheet, State, Unasked, WindowRow};
use sumi::lifecycle::Event;
use sumi_ai::{Context, Error, Listing, Model, Piece};

use crate::apps::{Apps, Did, NO_LIST, Row, What as Means};
use crate::slip::Card;
use crate::state::{AGAIN, Missing};
use crate::steps::{Step, did, worked_out};
use crate::text::is_blank;
use crate::view::ASK;
use crate::work::{Heard, Job, What, Work};
use crate::{Act, Doing, File, Goes, Kokoro, Other, Part, Ticket};

/// So much is shown of one text. More would take long to lay out, and Kami shows no more.
const SHOWN: usize = 256 * 1024;
const SECOND: Duration = Duration::from_secs(1);
/// So long a model may look things up for one question. The time in which a step waits for the person does
/// not count.
const LOOKS_UP: Duration = Duration::from_secs(5 * 60);

/// How high the panel is with room to read, as in the mockup. The person can pull it to another height.
const READING: u32 = 222;

/// [`AGAIN`] where the notice says that already, so that the window answers each Enter with something.
const HERE: &str = "The keys are for the question now. Press Enter again to ask.";
/// The same for an app.
const HERE_APP: &str = "The keys are for the field now. One more Enter opens the app.";
const NOT_YET: &str = "The windows can be read again when the answer is over.";

/// A text on the screen. It is not copied for each picture.
#[derive(Clone, PartialEq, Default)]
pub(crate) struct Text {
    pub text: Rc<str>,
    /// This is only its beginning.
    pub cut: bool,
}

impl Text {
    /// `old` again if it is the same, so that nobody lays it out anew.
    fn of(text: &str, old: Option<&Text>) -> Text {
        let shown = &text[..text.floor_char_boundary(SHOWN)];
        let same = old.filter(|old| *old.text == *shown);
        Text {
            text: same.map_or_else(|| shown.into(), |old| old.text.clone()),
            cut: shown.len() < text.len(),
        }
    }
}

#[derive(Clone, PartialEq)]
pub(crate) struct Said {
    pub question: Text,
    pub answer: Text,
    pub goes: bool,
    pub steps: Vec<Step>,
    /// What Sumi says was done for it.
    pub did: Option<String>,
    /// And of the numbers in it.
    pub numbers: Option<String>,
}

pub(crate) struct Label {
    /// Of what it stands for. No other one ever gets it.
    pub key: u64,
    pub part: Part,
    pub text: String,
}

impl PartialEq for Label {
    fn eq(&self, other: &Label) -> bool {
        (self.key, &self.text) == (other.key, &other.text)
    }
}

/// What the window shows of Kokoro, and what the person has to have seen of it before a question goes.
#[derive(PartialEq)]
pub(crate) struct Face {
    pub turns: Vec<Said>,
    /// The file that is offered, or what became of it.
    pub slip: Option<Card>,
    /// What the next question tells the model before the words of the person.
    pub tells: Option<&'static str>,
    pub notice: Rc<str>,
    pub labels: Vec<Label>,
    /// For a model with tools these are the windows that it can look into.
    pub going: Text,
    /// Its rules, if the model has tools.
    pub rules: Option<Rc<str>>,
    /// Where the part of each window ends in it.
    ends: Vec<usize>,
    pub open: bool,
    pub others: Vec<Other>,
    pub to: String,
    /// The next Enter agrees to what the notice says.
    pub consent: bool,
    /// Two models can read the same and be different ones.
    pub place: Option<Model>,
    /// There is something to stop.
    pub runs: bool,
}

/// A window that can be added, and the state of its box.
struct Tick {
    on: State<bool>,
    /// What Kokoro knows of it. If the box is otherwise, the person has just clicked it.
    known: bool,
}

/// What the words in the field find. Without apps this is always empty.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct Found {
    pub rows: Vec<Row>,
    /// Enter opens the marked app.
    pub opens: bool,
    /// Enter waits for the list, whatever it will be for.
    pub waits: bool,
    /// The panel keeps room for so many rows.
    pub high: usize,
}

type Look = Box<dyn Fn(&Window, Act)>;
type Saves = Box<dyn Fn(Export)>;

/// Kokoro's window. All clones are the same one.
///
/// Make its picture with [`view`](crate::view). The program gives it what happens:
/// [`event`](Window::event), [`turn`](Window::turn) in each turn of its loop, what comes of a look at
/// the windows, and what is [`heard`](Window::heard) of a [`Job`].
#[derive(Clone)]
pub struct Window(Rc<Inner>);

/// One more look by itself, if something was [`Missing`] in the last one.
#[derive(Clone, Copy)]
enum Second {
    /// Kokoro came to the front, and it can still be needed.
    Open,
    /// It comes now, or as soon as the look before it is over.
    At(Instant),
    /// It was there, or Kokoro is not in front.
    Over,
}

struct Inner {
    kokoro: RefCell<Kokoro>,
    look: Look,
    /// Has the system ask whether a file may be saved.
    saves: RefCell<Option<Saves>>,
    /// Goes up with each key in the field while a slip is there.
    keyed: State<u64>,
    /// The words in the last picture with a slip, and how often they were others.
    words: RefCell<(String, u64)>,
    /// The person pressed Space on **Save…**.
    hints: State<bool>,
    /// How high the panel has to be for the slip with this ticket.
    wants: Cell<Option<(Ticket, u32)>>,
    /// The slip for which it came down further, and from which height to which.
    raised: Cell<Option<(Ticket, u32, u32)>>,
    /// If the desktop lets Kokoro open apps.
    apps: RefCell<Option<Apps>>,
    found: RefCell<Found>,
    /// Goes up when they are others for the same words.
    finds: State<u64>,
    /// Goes up when all words are to be selected.
    selects: State<u64>,
    /// Why an app did not start. The panel has closed by then, so it is there at the next opening.
    failed: Cell<&'static str>,
    /// The panel closes as an app was opened from it.
    leaves: Cell<bool>,
    /// Where the window is, and how high it was when it had room to read.
    sheet: Sheet,
    reading: Cell<u32>,
    /// An answer ran while the person could not see it, and they have not seen since what came of it.
    unseen: State<bool>,
    /// The question whose answer is shown, by its number from 1.
    picked: State<Vec<u64>>,
    /// There is one look or one question at a time, so one is enough.
    next: RefCell<Option<Job>>,
    /// The thread has a question.
    asking: Cell<bool>,
    closed: Cell<bool>,
    ticks: RefCell<BTreeMap<u64, Tick>>,
    /// The words when the keys came to the field or to **Ask**, and the person had not put them there.
    /// The next Enter was perhaps meant for something else, so it asks nothing, and says so. If the
    /// words are others by now, the person has typed since, and means the field.
    came: RefCell<Option<String>>,
    /// What the window itself has to say, after the notice of Kokoro.
    remark: Cell<&'static str>,
    /// The key of each label there ever was.
    keys: RefCell<Vec<Part>>,
    /// For the list, and for a window. In a slow desktop the second look can get the list and then not
    /// the window, so each has its own.
    second: [Cell<Second>; 2],
    /// Since when the person waits for the model, or for the step that runs.
    since: Cell<Option<Instant>>,
    /// Since when a step waits though Kokoro is in front. The desktop is asked again a second after its "no".
    refused: Cell<Option<Instant>>,
    /// How long the model has looked things up for this question, and when that was counted last.
    used: Cell<Option<(Duration, Instant)>>,
    /// The steps whose text is open, by their keys.
    opened: State<BTreeSet<u64>>,
    /// Those of them that were opened since the last question. The next answer has to come into view again.
    holds: RefCell<BTreeSet<u64>>,
    /// Goes up when a question begins while a step is open. With another key the area with the conversation is a
    /// new one, which begins at its end.
    area: Cell<u64>,
    field: State<String>,
    face: State<Rc<Face>>,
    /// Goes up when the face changes, or the field without the person.
    version: State<u64>,
    /// How large the window and its letters were in the last picture, and how often that was new.
    layout: Cell<Option<[u32; 5]>>,
    layouts: Cell<u64>,
    /// Goes up when the notice changes, also if nobody saw the one between.
    notices: State<u64>,
    /// Goes up when a label is new or says something else, and when something goes along behind the same
    /// labels that did not before, as after a look. What is only taken away leaves nothing to read, but
    /// it can make room for more of another window.
    labels: State<u64>,
    doing: State<Doing>,
    /// Asking for the models has to wait for the end of the last answer.
    waits: State<bool>,
    seconds: State<u64>,
    /// Width and height.
    size: State<(u32, u32)>,
}

impl Window {
    /// `look` gets each [`Act::ListWindows`] and [`Act::Read`], and gives the answer to
    /// [`windows`](Window::windows) or [`read`](Window::read), at once or later.
    #[must_use]
    pub fn new(look: impl Fn(&Window, Act) + 'static) -> Window {
        Window::with_sheet(Sheet::default(), look)
    }

    /// The code of its questions comes from here.
    #[cfg(test)]
    pub(crate) fn draws(&self, code: crate::state::Source) {
        self.0.kokoro.borrow_mut().random = code;
    }

    /// The same, at the top of the desktop if the program has the place there.
    #[must_use]
    pub fn with_sheet(sheet: Sheet, look: impl Fn(&Window, Act) + 'static) -> Window {
        let kokoro = Kokoro::default();
        let face = Face::of(&kokoro, None, Vec::new(), "");
        let window = Window(Rc::new(Inner {
            kokoro: RefCell::new(kokoro),
            look: Box::new(look),
            saves: RefCell::default(),
            keyed: State::new(0),
            words: RefCell::default(),
            hints: State::new(false),
            wants: Cell::new(None),
            raised: Cell::new(None),
            apps: RefCell::default(),
            found: RefCell::default(),
            finds: State::new(0),
            selects: State::new(0),
            failed: Cell::default(),
            leaves: Cell::new(false),
            sheet,
            reading: Cell::new(READING),
            unseen: State::new(false),
            picked: State::default(),
            next: RefCell::default(),
            asking: Cell::new(false),
            closed: Cell::new(false),
            ticks: RefCell::default(),
            came: RefCell::default(),
            remark: Cell::default(),
            keys: RefCell::default(),
            second: [const { Cell::new(Second::Over) }; 2],
            since: Cell::new(None),
            refused: Cell::new(None),
            used: Cell::new(None),
            opened: State::default(),
            holds: RefCell::default(),
            area: Cell::new(0),
            field: State::new(String::new()),
            face: State::new(Rc::new(face)),
            version: State::new(0),
            layout: Cell::new(None),
            layouts: Cell::new(0),
            notices: State::new(0),
            labels: State::new(0),
            doing: State::new(Doing::Nothing),
            waits: State::new(false),
            seconds: State::new(0),
            size: State::new((640, 480)),
        }));
        let its = Rc::downgrade(&window.0);
        let was = Cell::new(window.0.sheet.at());
        window.0.sheet.on_moved(move |at| {
            let was = was.replace(at);
            if let Some(its) = its.upgrade() {
                Window(its).moved(was, at);
            }
        });
        window
    }

    /// The same, and it opens apps too. `send` takes each message for the desktop, and says whether that is
    /// on its way. Give [`apps_say`](Window::apps_say) what comes back.
    #[must_use]
    pub fn with_apps(self, send: impl Fn(&[u8]) -> bool + 'static) -> Window {
        self.0.apps.replace(Some(Apps::new(Box::new(send))));
        self
    }

    /// The same, and a file that a model offers can be saved. `save` gets it in the turn of a press, and has the
    /// system ask the person, as [`ExportRequest::ask`](kami::ExportRequest::ask) does.
    #[must_use]
    pub fn with_files(self, save: impl Fn(Export) + 'static) -> Window {
        self.0.saves.replace(Some(Box::new(save)));
        self
    }

    /// What the desktop says of the apps. `None` is that it says no more.
    pub fn apps_say(&self, message: Option<&[u8]>) {
        if message.is_some() && self.0.apps.borrow().is_some() {
            // With the first word the desktop listens. So Super+Space never leads to a Kokoro that can open
            // nothing.
            let its = Rc::downgrade(&self.0);
            self.0.sheet.takes_key(move || {
                if let Some(its) = its.upgrade() {
                    Window(its).terminal();
                }
            });
        }
        self.with_words(|apps, _| apps.hears(message));
    }

    /// The person or the desktop has moved the edge, or what Kokoro asked for is done.
    fn moved(&self, was: At, at: At) {
        match at {
            // The desktop says it again after each word on the height of the runner.
            At::Closed if was == At::Closed => {}
            At::Closed => {
                // Only the slip needed more room than the person had chosen.
                if let Some((_, before, high)) = self.0.raised.take()
                    && self.0.reading.get() == high
                {
                    self.0.reading.set(before);
                }
                self.put_words_away();
                let failed = self.0.failed.get();
                let unseen = self.0.unseen.get();
                self.act(|kokoro| {
                    kokoro.put_away(unseen);
                    Vec::new()
                });
                if self.0.leaves.take() && !failed.is_empty() {
                    self.fails(failed);
                }
            }
            At::Conversation(_) | At::Runner(_) if was == At::Closed => {
                if let Some(apps) = &mut *self.0.apps.borrow_mut() {
                    apps.opens();
                }
                self.finds_anew();
            }
            // A height counts when it stands still, in `turn`.
            At::Conversation(_) | At::Runner(_) | At::Window => {}
        }
    }
}

/// What the program tells.
impl Window {
    /// Kokoro came to the front, has another size, or is about to end.
    pub fn event(&self, event: &Event<()>) {
        match event {
            Event::DidBecomeActive => {
                self.looks_again(Second::Open);
                if self.0.sheet.at() == At::Window
                    && let Some(apps) = &mut *self.0.apps.borrow_mut()
                {
                    apps.looks_again();
                }
                self.call(Kokoro::front);
            }
            Event::DidResignActive => {
                self.looks_again(Second::Over);
                self.call(|kokoro| {
                    kokoro.behind();
                    Vec::new()
                });
            }
            Event::DidResize { width, height, .. } => self.0.size.set((*width, *height)),
            Event::WillClose | Event::DesktopLost | Event::WillTerminate => self.close(),
            _ => {}
        }
    }

    fn looks_again(&self, how: Second) {
        self.0.second.iter().for_each(|its| its.set(how));
    }

    /// Nobody sees anything any more: the question ends, and nothing begins.
    fn close(&self) {
        self.0.closed.set(true);
        self.0.next.take();
        self.0.kokoro.borrow_mut().stop();
    }

    /// Call this in each turn of the loop, before the picture. It takes the boxes that were clicked,
    /// and counts the seconds. It says when it wants to be called again at the latest.
    pub fn turn(&self, now: Instant) -> Option<Duration> {
        if self.0.closed.get() {
            return None;
        }
        let mut again = None;
        self.with_words(|apps, _| {
            let (wait, did) = apps.turn(now);
            again = wait;
            did
        });
        self.turn_question(now).into_iter().chain(again).min()
    }

    fn turn_question(&self, now: Instant) -> Option<Duration> {
        if self.clicked() {
            self.call(|_| Vec::new());
        }
        if !self.0.sheet.moving() {
            if let At::Conversation(height) = self.0.sheet.at() {
                self.0.reading.set(height);
                self.makes_room(height);
            }
            if self.0.unseen.get() && self.talks(self.0.face.get().open) {
                self.0.unseen.set(false);
            }
        }
        let left = self.time_left(now);
        let retry = self.try_again(now);
        if !waits(self.0.doing.get()) {
            return self.look_once_more(now).or(left);
        }
        let since = self.0.since.get().unwrap_or(now);
        self.0.since.set(Some(since));
        let waited = now.saturating_duration_since(since);
        self.0.seconds.set(waited.as_secs());
        let tick = SECOND - Duration::from_nanos(waited.subsec_nanos().into());
        Some(retry.map_or(tick, |retry| retry.min(tick)))
    }

    /// Has a step that waits in front ask the desktop again after a second. Says how much is left.
    fn try_again(&self, now: Instant) -> Option<Duration> {
        if !self.0.kokoro.borrow().waits_in_front() {
            self.0.refused.set(None);
            return None;
        }
        let since = self.0.refused.get().unwrap_or(now);
        self.0.refused.set(Some(since));
        let left = SECOND.saturating_sub(now.saturating_duration_since(since));
        if !left.is_zero() {
            return Some(left);
        }
        // If it says no again, the next try is a second later too.
        self.0.refused.set(None);
        self.call(Kokoro::front);
        None
    }

    /// Counts how long a question with tools runs, and tells Kokoro once when that is too long. Says how much
    /// is left.
    fn time_left(&self, now: Instant) -> Option<Duration> {
        let (looks_up, waits) = {
            let kokoro = self.0.kokoro.borrow();
            (kokoro.looks_up(), kokoro.waits_for_front())
        };
        if !looks_up {
            self.0.used.set(None);
            return None;
        }
        let (before, last) = self.0.used.get().unwrap_or((Duration::ZERO, now));
        let passed = if waits {
            Duration::ZERO
        } else {
            now.saturating_duration_since(last)
        };
        let used = before + passed;
        self.0.used.set(Some((used, now)));
        if before < LOOKS_UP && used >= LOOKS_UP {
            self.0.kokoro.borrow_mut().no_more_time();
        }
        (!waits && used < LOOKS_UP).then(|| LOOKS_UP - used)
    }

    /// `windowd` can be slow, and then there is no list just now, or a window that is in view cannot be
    /// read. So Kokoro looks again by itself after a second, once for each of the two and each time in front.
    /// What it shows says until then that it cannot look, or cannot see that window.
    fn look_once_more(&self, now: Instant) -> Option<Duration> {
        let second = match self.0.kokoro.borrow().missing()? {
            Missing::List => &self.0.second[0],
            Missing::Window => &self.0.second[1],
        };
        let at = match second.get() {
            Second::Open => now + SECOND,
            Second::At(at) => at,
            Second::Over => return None,
        };
        second.set(Second::At(at));
        let left = at.saturating_duration_since(now);
        if !left.is_zero() {
            return Some(left);
        }
        // Else the models are still to come, and there is a turn after them.
        if self.0.doing.get() == Doing::Nothing {
            second.set(Second::Over);
            self.call(Kokoro::front);
        }
        None
    }

    /// The model, the labels and the notice as they are on the screen, in one line. If the last answer has
    /// steps, the lines below it stand at the end.
    #[cfg(any(test, feature = "guest-check"))]
    #[must_use]
    pub fn shown(&self) -> String {
        let face = self.0.face.get();
        let labels = face.labels.iter().map(|label| &*label.text);
        let last = face.turns.last();
        let below = last.map(|turn| [&turn.numbers, &turn.did]);
        let at = face.turns.len().saturating_sub(1) as u64;
        let slip = face.slip.as_ref().filter(|slip| slip.is_at(at, face.runs));
        let slip = slip.map(Card::line);
        [&*face.to]
            .into_iter()
            .chain(labels)
            .chain([&*face.notice])
            .chain(below.into_iter().flatten().flatten().map(String::as_str))
            .chain(slip.as_deref())
            .collect::<Vec<_>>()
            .join(" | ")
    }

    /// The answer to [`Act::ListWindows`].
    pub fn windows(&self, ticket: Ticket, rows: Result<Vec<WindowRow>, ReadError>) {
        // The time until the next look by itself begins with the end of the last one.
        for second in &self.0.second {
            if let Second::At(_) = second.get() {
                second.set(Second::Open);
            }
        }
        self.call(|kokoro| kokoro.windows(ticket, rows));
    }

    /// The answer to [`Act::Read`].
    pub fn read(&self, ticket: Ticket, inside: Result<Snapshot, ReadError>) {
        self.call(|kokoro| kokoro.read(ticket, inside));
    }

    /// The answer to a search of an [`Act::Run`].
    pub fn searched(
        &self,
        ticket: Ticket,
        answer: Result<Result<find::Found, Refused>, ReadError>,
    ) {
        self.call(|kokoro| kokoro.found(ticket, answer));
    }

    /// What is to be asked of the model service next. Give all that is [`heard`](Window::heard) of
    /// it back, and then say that it is [`done`](Window::done). Take the next one only after that.
    #[must_use]
    pub fn job(&self) -> Option<Job> {
        let job = self.0.next.take()?;
        self.0.asking.set(matches!(job.work, Work::Ask { .. }));
        Some(job)
    }

    pub fn heard(&self, ticket: Ticket, heard: Heard) {
        match heard.0 {
            What::Models(models) => self.call(|kokoro| kokoro.models(ticket, models)),
            What::Taken => self.call(|kokoro| {
                kokoro.taken(ticket);
                Vec::new()
            }),
            What::Piece(piece) => self.call(|kokoro| kokoro.piece(ticket, piece)),
        }
    }

    /// The job is over, or its thread could not start. What has no answer by now gets none any more.
    pub fn done(&self, ticket: Ticket) {
        self.0.asking.set(false);
        // Kokoro takes no second answer to the same, nor one of the other kind.
        self.call(|kokoro| {
            let models: sumi_ai::Result<Listing> = Err(Error::Gone);
            let piece: sumi_ai::Result<Piece> = Err(Error::Gone);
            let mut acts = kokoro.models(ticket, models);
            acts.extend(kokoro.piece(ticket, piece));
            acts
        });
    }
}

/// What the person does.
impl Window {
    /// Gives the words to the list of apps, does something with it, and does what comes of that.
    fn with_words(&self, what: impl FnOnce(&mut Apps, &str) -> Did) {
        let words = self.0.field.get();
        let did = match &mut *self.0.apps.borrow_mut() {
            Some(apps) => {
                apps.search(&words);
                let shows = |apps: &Apps| (apps.rows(usize::MAX), apps.waits_for_list());
                let before = shows(apps);
                let did = what(apps, &words);
                if shows(apps) == before && did == Did::Nothing {
                    return;
                }
                did
            }
            None => return,
        };
        self.finds_anew();
        match did {
            Did::Nothing | Did::Asks => {}
            Did::IsQuestion => {
                self.0.remark.set(AGAIN);
                self.call(|_| Vec::new());
            }
            // Nobody waits for the list then, and it comes anew when they open the panel.
            Did::Says(NO_LIST) if self.0.sheet.at() == At::Closed => {}
            Did::Says(why) => self.fails(why),
            Did::Over(what) => {
                if self.0.failed.get() == what {
                    self.fails("");
                }
            }
            Did::Opens => {
                // What the person types next is for the app, so the panel closes at once.
                self.0.leaves.set(self.is_panel());
                self.0.sheet.started();
                self.0.field.set(String::new());
                self.act(|_| Vec::new());
            }
        }
    }

    fn finds_anew(&self) {
        self.0.finds.update(|finds| *finds += 1);
    }

    /// Nobody hears of it while the panel is closed, unless it is about what they have just done.
    fn fails(&self, why: &'static str) {
        self.0.failed.set(why);
        self.call(|_| Vec::new());
    }

    /// Enter in the field, or on **Open**, does what the marked row says. Returns whether that is
    /// something else than to ask.
    pub(crate) fn enter_app(&self) -> bool {
        // Kami makes the view anew before each key, so this is for the letters typed so far.
        let opens = {
            let found = self.0.found.borrow();
            found.opens || found.waits
        };
        if opens && self.came_unasked() {
            self.0.came.take();
            self.0.remark.set(HERE_APP);
            self.call(|_| Vec::new());
        } else if opens {
            self.act(|_| Vec::new());
            self.with_words(Apps::enter);
        }
        opens
    }

    /// A click on a row.
    pub(crate) fn press_row(&self, what: Means) {
        self.act(|_| Vec::new());
        let mut asks = false;
        self.with_words(|apps, _| {
            let did = apps.press(what);
            asks = did == Did::Asks;
            did
        });
        self.finds_anew();
        if asks {
            self.ask();
        }
    }

    /// Up and Down. Returns whether there are rows.
    pub(crate) fn step(&self, up: bool) -> bool {
        let mut steps = false;
        self.with_words(|apps, _| {
            steps = apps.step(up);
            Did::Nothing
        });
        steps
    }

    /// F2 on an app.
    pub(crate) fn favourite(&self) -> bool {
        let mut marks = false;
        self.with_words(|apps, _| {
            marks = apps.favourite();
            Did::Nothing
        });
        marks
    }

    /// Any key but Enter ends an Enter that waits for the list.
    pub(crate) fn other_key(&self) {
        if let Some(apps) = &mut *self.0.apps.borrow_mut() {
            apps.cancel();
        }
    }

    /// Super+Enter, wherever the person is.
    fn terminal(&self) {
        self.act(|_| Vec::new());
        self.with_words(|apps, _| apps.terminal());
        if self.is_panel() {
            self.0.leaves.set(true);
            self.0.sheet.go(At::Closed);
        }
    }

    /// The panel has closed. What was typed to find an app is over. A question stays, and is selected, so
    /// that the first letter after the next opening begins a new line of words.
    fn put_words_away(&self) {
        let words = self.0.field.get();
        let finds = match &mut *self.0.apps.borrow_mut() {
            Some(apps) => {
                apps.cancel();
                apps.search(&words);
                apps.opens_app() || apps.waits_for_list()
            }
            None => return,
        };
        if finds {
            self.0.field.set(String::new());
        } else {
            self.0.selects.update(|selects| *selects += 1);
        }
    }

    /// A click on **Ask**.
    pub(crate) fn ask(&self) {
        if !self.moves() {
            self.act(Kokoro::enter);
        }
    }

    /// Nobody can read while the edge moves, so nothing is asked.
    fn moves(&self) -> bool {
        self.0.sheet.moving() || self.0.sheet.at() == At::Closed
    }

    /// Enter in the field or on **Ask**.
    pub(crate) fn enter(&self) {
        if self.moves() {
            return;
        }
        if !self.came_unasked() {
            return self.ask();
        }
        if self.0.face.get().runs || is_blank(&self.0.field.get()) {
            // Enter can not ask now anyway.
            return;
        }
        self.0.came.take();
        let said = self.0.remark.get() != HERE && self.0.face.get().notice.contains(AGAIN);
        self.0.remark.set(if said { HERE } else { AGAIN });
        self.call(|_| Vec::new());
    }

    /// The keys came to the field or to **Ask**, and the person has not put them there. Kami tells it,
    /// so nobody has to list what can take them away.
    pub(crate) fn came(&self, how: Unasked) {
        // They asked with **Ask**, which is a text while a question runs, or what they clicked is gone by
        // that click. Then the next Enter is meant for the question.
        let asked = how.from == Some(ASK) && self.0.face.get().runs;
        if !asked && !how.clicked {
            self.0.came.replace(Some(self.0.field.get()));
        }
    }

    fn came_unasked(&self) -> bool {
        self.0.came.borrow().as_ref() == Some(&self.0.field.get())
    }

    /// A click into the field: the next Enter is meant for it.
    pub(crate) fn field_clicked(&self) {
        self.0.came.take();
    }

    pub(crate) fn stop(&self) {
        self.act(|kokoro| {
            kokoro.stop();
            Vec::new()
        });
    }

    /// Escape stops what runs. If nothing does, it closes the panel, and in a window it does nothing then.
    /// Returns whether it closes.
    fn closes(&self) -> bool {
        let closes = !self.0.face.get().runs && self.is_panel();
        if closes {
            self.0.sheet.go(At::Closed);
        }
        closes
    }

    /// Escape elsewhere than in the field.
    pub(crate) fn leave(&self) {
        if !self.closes() {
            self.stop();
        }
    }

    /// Escape in the field or on **Ask**. It works from everywhere, so it does not tell that the
    /// person means the field: if the next Enter was going to ask nothing, that stays so.
    pub(crate) fn escape(&self) {
        if self.closes() {
            return;
        }
        let came = self.came_unasked();
        self.stop();
        if came {
            self.0.came.replace(Some(self.0.field.get()));
        }
    }

    pub(crate) fn again(&self) {
        let doing = self.0.doing.get();
        if answers(doing) {
            self.0.remark.set(NOT_YET);
            return self.call(|_| Vec::new());
        }
        self.act(Kokoro::again);
    }

    pub(crate) fn new_conversation(&self) {
        self.0.opened.set(BTreeSet::new());
        self.0.holds.borrow_mut().clear();
        self.act(Kokoro::new_conversation);
        self.0.unseen.set(false);
    }

    /// **Move to a window**, and back to the top.
    pub(crate) fn move_out(&self, out: bool) {
        self.0.sheet.go(match out {
            true => At::Window,
            false => At::Conversation(self.0.reading.get()),
        });
    }

    /// Whether the answers are where the person can see them, if what goes along is `open` or not.
    fn talks(&self, open: bool) -> bool {
        !open && matches!(self.0.sheet.at(), At::Conversation(_) | At::Window)
    }

    /// More than one line has to be read, so the panel comes down further.
    fn reads(&self) {
        if let At::Runner(_) = self.0.sheet.at() {
            self.move_out(false);
        }
    }

    pub(crate) fn show(&self) {
        if !self.0.face.get().open {
            self.reads();
        }
        self.act(|kokoro| {
            kokoro.show(!kokoro.is_open());
            Vec::new()
        });
    }

    /// **Show** at a step.
    pub(crate) fn open_step(&self, key: u64) {
        self.act(|_| Vec::new());
        self.0.opened.update(|opened| {
            let mut holds = self.0.holds.borrow_mut();
            if opened.remove(&key) {
                holds.remove(&key);
            } else {
                opened.insert(key);
                holds.insert(key);
            }
        });
    }

    pub(crate) fn is_step_open(&self, key: u64) -> bool {
        self.0.opened.get().contains(&key)
    }

    /// Whether the text of this step was opened since the last question.
    pub(crate) fn holds(&self, key: u64) -> bool {
        self.0.holds.borrow().contains(&key)
    }

    pub(crate) fn area(&self) -> u64 {
        self.0.area.get()
    }

    /// How long the step that runs has taken.
    pub(crate) fn seconds(&self) -> u64 {
        self.0.seconds.get()
    }

    /// **Save…**, by Return or a click. What comes back can come at once, so nothing of Kokoro is held then.
    pub(crate) fn save(&self) {
        if self.moves() {
            return;
        }
        self.act(|_| Vec::new());
        let file = self.0.kokoro.borrow_mut().save();
        let Some(File {
            ticket,
            name,
            bytes,
        }) = file
        else {
            return;
        };
        // It says that Sumi asks.
        self.call(|_| Vec::new());
        let its = Rc::downgrade(&self.0);
        let completed = move |yes| {
            // It only tells. Another file offered from here would never end.
            if let Some(its) = its.upgrade() {
                Window(its).call(|kokoro| {
                    kokoro.saved(ticket, yes);
                    Vec::new()
                });
            }
        };
        match &*self.0.saves.borrow() {
            Some(save) => save(Export {
                name,
                bytes,
                completed: Box::new(completed),
            }),
            None => completed(false),
        }
    }

    /// Space on **Save…**. The desktop proves no Space to the system, so it says what counts.
    pub(crate) fn hint(&self) {
        self.act(|_| Vec::new());
        self.0.hints.set(true);
    }

    /// **Don't**.
    pub(crate) fn dont(&self) {
        self.act(|kokoro| {
            kokoro.dont();
            Vec::new()
        });
    }

    /// Any key in the field. What the person types there is not for a slip that has just come.
    pub(crate) fn key_in_field(&self) {
        if self.0.face.get().slip.is_some() {
            self.0.keyed.update(|keyed| *keyed += 1);
        }
    }

    /// Takes away what this label stands for, wherever it is by now.
    pub(crate) fn remove(&self, part: Part) {
        self.act(|kokoro| {
            if let Some(label) = kokoro.parts().iter().position(|its| *its == part) {
                kokoro.remove(label);
            }
            Vec::new()
        });
    }

    /// The person does something else, so what the window said last is over.
    fn act(&self, what: impl FnOnce(&mut Kokoro) -> Vec<Act>) {
        self.0.remark.set("");
        self.0.failed.set("");
        self.0.came.take();
        if self.0.hints.get() {
            self.0.hints.set(false);
        }
        self.call(what);
    }
}

/// For the picture.
impl Window {
    /// Another one whenever the person has to look at the slip for its time again.
    pub(crate) fn slip_version(&self, ticket: Ticket) -> u64 {
        let words = self.0.field.get();
        let mut last = self.0.words.borrow_mut();
        if last.0 != words {
            *last = (words, last.1 + 1);
        }
        let typed = last.1 + self.0.keyed.get();
        ticket.0 + typed + self.0.layouts.get() + self.0.sheet.rests()
    }

    /// The last thing that the person did with the slip was a Space.
    pub(crate) fn hints(&self) -> bool {
        self.0.hints.get()
    }

    /// The panel shows all of this slip if it is so high.
    pub(crate) fn wants(&self, slip: Option<(Ticket, u32)>) {
        self.0.wants.set(slip);
    }

    /// A slip that has just come gets its room, once. After that the person can pull the panel up again.
    fn makes_room(&self, now: u32) {
        let Some((ticket, high)) = self.0.wants.get() else {
            return;
        };
        let raised = self.0.raised.get();
        if raised.is_some_and(|(its, ..)| its == ticket) || now >= high {
            return;
        }
        let before = raised.map_or(now, |(_, before, _)| before);
        self.0.raised.set(Some((ticket, before, high)));
        self.0.sheet.go(At::Conversation(high));
    }

    /// What the words in the field find, with at most so many apps. Ask for it before the
    /// [`version`](Window::version).
    pub(crate) fn found(&self, most: usize) -> Found {
        let (words, _) = (self.0.field.get(), self.0.finds.get());
        let mut old = self.0.found.borrow_mut();
        let mut new = Found::default();
        if let Some(apps) = &mut *self.0.apps.borrow_mut() {
            apps.search(&words);
            new.rows = apps.rows(most);
            new.opens = apps.opens_app() && !new.rows.is_empty();
            new.waits = apps.waits_for_list() && !is_blank(&words);
        }
        // The panel hangs from the top, so the field moves whenever the runner gets another height. It
        // gets higher when there are more rows, and lower only when it closes. In the conversation
        // the field stands still by itself, and the answer gets its room back.
        let keeps = match self.0.sheet.at() {
            At::Runner(_) => true,
            At::Conversation(_) => !new.rows.is_empty(),
            At::Closed | At::Window => false,
        };
        new.high = new.rows.len().max(if keeps { old.high } else { 0 });
        old.clone_from(&new);
        new
    }

    pub(crate) fn has_apps(&self) -> bool {
        self.0.apps.borrow().as_ref().is_some_and(Apps::are_there)
    }

    pub(crate) fn selects(&self) -> u64 {
        self.0.selects.get()
    }

    pub(crate) fn face(&self) -> Rc<Face> {
        self.0.face.get()
    }

    pub(crate) fn field(&self) -> &State<String> {
        &self.0.field
    }

    /// Another one whenever the person has to see a new picture before Enter or **Ask** counts.
    pub(crate) fn version(&self) -> u64 {
        self.0.version.get() + self.0.layouts.get() + self.0.sheet.rests()
    }

    /// The next picture is for this width and height, and these letters.
    pub(crate) fn laid_out(&self, now: [u32; 5]) {
        let old = self.0.layout.replace(Some(now));
        if old.is_some_and(|old| old != now) {
            self.0.layouts.set(self.0.layouts.get() + 1);
        }
    }

    pub(crate) fn notices(&self) -> u64 {
        self.0.notices.get() + self.0.sheet.rests()
    }

    pub(crate) fn labels(&self) -> u64 {
        self.0.labels.get() + self.0.sheet.rests()
    }

    pub(crate) fn sheet(&self) -> &Sheet {
        &self.0.sheet
    }

    /// Whether it is at the top of the desktop, or waits there out of sight.
    pub(crate) fn is_panel(&self) -> bool {
        self.0.sheet.at() != At::Window
    }

    /// How high to open for an answer that the person has not seen.
    pub(crate) fn unseen(&self) -> Option<u32> {
        self.0.unseen.get().then(|| self.0.reading.get())
    }

    pub(crate) fn picked(&self) -> &State<Vec<u64>> {
        &self.0.picked
    }

    /// What the person waits for. It is empty if they do not.
    pub(crate) fn waiting(&self) -> String {
        if self.0.waits.get() {
            return "The last answer is still ending. After that the model is asked for.".into();
        }
        words(self.0.doing.get(), self.0.seconds.get())
    }

    /// The longest that [`waiting`](Window::waiting) gets in each step from Enter to the end.
    pub(crate) fn steps() -> [String; 4] {
        let steps = [Doing::Comparing, Doing::Waiting, Doing::Thinking];
        let [a, b, c] = steps.map(|doing| words(doing, 999));
        [a, b, c, words(Doing::Answering, 0)]
    }

    /// What there is to say about a long wait, if it has room behind [`Window::waiting`]. With much to
    /// read the first word takes about a minute.
    pub(crate) fn long_wait(&self) -> &'static str {
        match (self.0.doing.get(), self.0.seconds.get()) {
            _ if self.0.waits.get() => "",
            (Doing::Waiting | Doing::Thinking, 10..=60) => ". This can take a minute.",
            (Doing::Waiting | Doing::Thinking, 61..) => ". This takes longer than usual.",
            _ => "",
        }
    }

    /// Pieces of the answer come.
    pub(crate) fn answers(&self) -> bool {
        self.0.doing.get() == Doing::Answering
    }

    pub(crate) fn size(&self) -> (u32, u32) {
        self.0.size.get()
    }

    /// The state of the box of this window. It is the same one as long as the window is there, so a
    /// click counts also if there was a look while the button was down.
    pub(crate) fn tick(&self, window: u64) -> Option<State<bool>> {
        let ticks = self.0.ticks.borrow();
        ticks.get(&window).map(|tick| tick.on.clone())
    }
}

/// The model has the question.
fn answers(doing: Doing) -> bool {
    waits(doing) || doing == Doing::Answering
}

/// The person waits, and sees the seconds.
fn waits(doing: Doing) -> bool {
    matches!(doing, Doing::Waiting | Doing::Thinking | Doing::LookingUp)
}

fn words(doing: Doing, seconds: u64) -> String {
    match doing {
        Doing::Answering => "Kokoro is answering.".into(),
        doing => doing.words(seconds),
    }
}

impl Window {
    /// Does one thing with Kokoro, shows what became of it, and passes on the acts. It is the only
    /// way to it, so Kokoro always knows the words of the field and the boxes that were clicked.
    fn call(&self, what: impl FnOnce(&mut Kokoro) -> Vec<Act>) {
        if self.0.closed.get() {
            return;
        }
        let mut acts = Vec::new();
        {
            let mut kokoro = self.0.kokoro.borrow_mut();
            kokoro.typed(&self.0.field.get());
            for (window, tick) in self.0.ticks.borrow_mut().iter_mut() {
                let on = tick.on.get();
                if on != tick.known {
                    tick.known = on;
                    acts.extend(kokoro.whole(*window, on));
                }
            }
            acts.extend(what(&mut kokoro));
        }
        // Before the acts: some have their answer at once, and that is another call.
        self.refresh();
        let (looks, asks): (Vec<_>, Vec<_>) = acts
            .into_iter()
            .partition(|act| !matches!(act, Act::ListModels(_) | Act::Ask { .. }));
        if !asks.is_empty() {
            for act in asks {
                self.queue(act);
            }
            self.refresh();
        }
        for act in looks {
            (self.0.look)(self, act);
        }
    }

    fn queue(&self, act: Act) {
        let job = match act {
            Act::ListModels(ticket) => Job {
                ticket,
                work: Work::ListModels,
            },
            Act::Ask {
                ticket,
                to,
                conversation,
                stop,
            } => Job {
                ticket,
                work: Work::Ask {
                    to,
                    conversation,
                    stop,
                    goes_on: self.0.kokoro.borrow().goes_on(),
                },
            },
            Act::ListWindows(_) | Act::Read(..) | Act::Run { .. } => return,
        };
        // One that is there still is for a look or a question that was called off.
        self.0.next.replace(Some(job));
    }

    fn clicked(&self) -> bool {
        let ticks = self.0.ticks.borrow();
        ticks.values().any(|tick| tick.on.get() != tick.known)
    }

    /// Shows what is so now.
    fn refresh(&self) {
        let old = self.0.face.get();
        let kokoro = self.0.kokoro.borrow();
        let doing = kokoro.doing();
        if self.0.remark.get() == NOT_YET && !answers(doing) {
            self.0.remark.set("");
        }
        let labels = kokoro.labels().iter().zip(kokoro.parts());
        let labels = labels.map(|(text, part)| Label {
            key: self.key(*part),
            part: *part,
            text: text.clone(),
        });
        let remark = [self.0.failed.get(), self.0.remark.get()].join(" ");
        let face = Face::of(&kokoro, Some(&old), labels.collect(), remark.trim());
        self.retick(&face, doing);
        if face.notice != old.notice {
            self.0.notices.update(|notices| *notices += 1);
        }
        // "2 selected" can be two others now.
        if face.goes_beyond(&old) || face.labels.iter().any(|label| !old.labels.contains(label)) {
            self.0.labels.update(|labels| *labels += 1);
        }
        if face.turns.len() != old.turns.len() {
            // A new question shows its own answer.
            self.0.picked.set(match face.turns.len() {
                0 => Vec::new(),
                many => vec![many as u64],
            });
        }
        if answers(doing) && !self.0.unseen.get() && !self.talks(face.open) {
            self.0.unseen.set(true);
        }
        if face.turns.len() > old.turns.len() && !self.0.opened.get().is_empty() {
            self.0.area.set(self.0.area.get() + 1);
            self.0.holds.borrow_mut().clear();
        }
        if face.runs && !old.runs {
            self.reads();
        }
        let new = face != *old;
        if new {
            self.0.face.update(|its| *its = Rc::new(face));
        }
        // Kokoro empties the field or gives the words back. The person did not type that.
        let other_words = self.0.field.get() != kokoro.words();
        if other_words {
            let came = self.came_unasked();
            self.0.field.set(kokoro.words().into());
            if came {
                self.0.came.replace(Some(kokoro.words().into()));
            }
        }
        if new || other_words {
            self.0.version.update(|version| *version += 1);
        }
        let was = self.0.doing.get();
        self.0.doing.set(doing);
        // The next request of the same question waits for that too, but the person is told of that question.
        let lists = |job: &Job| matches!(job.work, Work::ListModels);
        let lists = self.0.next.borrow().as_ref().is_some_and(lists);
        self.0.waits.set(self.0.asking.get() && lists);
        let steps = |face: &Face| face.turns.last().map_or(0, |turn| turn.steps.len());
        let other_wait = (was == Doing::LookingUp) != (doing == Doing::LookingUp)
            || steps(&self.0.face.get()) != steps(&old);
        if !waits(doing) || other_wait {
            self.0.since.set(None);
            self.0.seconds.set(0);
        }
    }

    /// The boxes are as Kokoro says. While it looks, it does not say yet what will be.
    fn retick(&self, face: &Face, doing: Doing) {
        let mut ticks = self.0.ticks.borrow_mut();
        ticks.retain(|window, _| face.others.iter().any(|other| other.window == *window));
        for other in &face.others {
            let whole = other.goes == Goes::Whole;
            let tick = ticks.entry(other.window).or_insert_with(|| Tick {
                on: State::new(whole),
                known: whole,
            });
            if !matches!(doing, Doing::Looking | Doing::Comparing) {
                tick.known = whole;
                tick.on.set(whole);
            }
        }
    }

    fn key(&self, part: Part) -> u64 {
        let mut keys = self.0.keys.borrow_mut();
        let at = keys.iter().position(|its| *its == part);
        at.unwrap_or_else(|| {
            keys.push(part);
            keys.len() - 1
        }) as u64
    }
}

// All that goes is shown.
const _: () = assert!(Context::MAX_BYTES <= SHOWN);

impl Face {
    /// What goes of each window.
    fn parts(&self) -> impl Iterator<Item = &str> {
        let starts = std::iter::once(0).chain(self.ends.iter().copied());
        let both = starts.zip(&self.ends);
        both.map(|(start, end)| &self.going.text[start..*end])
    }

    /// Whether a part goes that did not go before. If the same goes twice now, a label is new. A line of
    /// a window cannot pass for the end of a part, as nobody looks for that.
    fn goes_beyond(&self, old: &Face) -> bool {
        self.parts().any(|part| !old.parts().any(|its| its == part))
    }

    fn of(kokoro: &Kokoro, old: Option<&Face>, labels: Vec<Label>, remark: &str) -> Face {
        let mut notice = kokoro.notice();
        if remark.ends_with(AGAIN) {
            // Once is enough.
            notice = notice.replace(&format!("{AGAIN} "), "");
            notice.truncate(notice.trim_end_matches(AGAIN).trim_end().len());
        }
        if !remark.is_empty() {
            if !notice.is_empty() {
                notice.push(' ');
            }
            notice.push_str(remark);
        }
        let turns = kokoro.turns().iter().enumerate().map(|(at, turn)| {
            let old = old.and_then(|old| old.turns.get(at));
            Said {
                question: Text::of(&turn.question, old.map(|old| &old.question)),
                answer: Text::of(&turn.answer, old.map(|old| &old.answer)),
                goes: turn.goes,
                steps: turn.steps.clone(),
                did: did(turn),
                numbers: worked_out(turn),
            }
        });
        let names = kokoro.nameable();
        let parts = kokoro.going_parts().chain(names);
        let ends = parts.scan(0, |end, part| {
            *end += part.len();
            Some(*end)
        });
        Face {
            ends: ends.collect(),
            // An empty one is not on the screen, and nobody can agree to it.
            consent: !notice.is_empty() && (kokoro.needs_consent() || notice.contains(AGAIN)),
            turns: turns.collect(),
            slip: kokoro.slip(),
            tells: kokoro.saving.told(),
            notice: notice.into(),
            labels,
            rules: kokoro.rules(),
            going: Text::of(names.unwrap_or(kokoro.going()), old.map(|old| &old.going)),
            open: kokoro.is_open(),
            others: kokoro.others(),
            to: kokoro.to().into(),
            place: kokoro.place().cloned(),
            runs: !matches!(kokoro.doing(), Doing::Nothing | Doing::Looking),
        }
    }
}
