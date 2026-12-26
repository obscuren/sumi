//! What is between [`Kokoro`] and its window. It gives Kokoro what the person does and what the acts
//! bring, passes the acts on, and keeps what the window shows.
//!
//! The window is made from a [`Face`], which is made here after each call. So drawing never waits for
//! Kokoro, which takes a while when it puts the windows into a text, and copies no long text.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use kami::semantics::Snapshot;
use kami::{At, ReadError, Sheet, State, Unasked, WindowRow};
use sumi::lifecycle::Event;
use sumi_ai::{Context, Error, Listing, Model, Piece};

use crate::state::{AGAIN, Missing};
use crate::text::is_blank;
use crate::view::ASK;
use crate::work::{Heard, Job, What, Work};
use crate::{Act, Doing, Goes, Kokoro, Other, Part, Ticket};

/// So much is shown of one text. More would take long to lay out, and Kami shows no more.
const SHOWN: usize = 256 * 1024;
const SECOND: Duration = Duration::from_secs(1);

/// How high the panel is with room to read, as in the mockup. The person can pull it to another height.
const READING: u32 = 222;

/// [`AGAIN`] where the notice says that already, so that the window answers each Enter with something.
const HERE: &str = "The keys are for the question now. Press Enter again to ask.";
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
    pub notice: Rc<str>,
    pub labels: Vec<Label>,
    pub going: Text,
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

type Look = Box<dyn Fn(&Window, Act)>;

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
    /// Since when the person waits for the model.
    since: Cell<Option<Instant>>,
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
        window.0.sheet.on_moved(move |at| {
            if let Some(its) = its.upgrade() {
                Window(its).moved(at);
            }
        });
        window
    }

    /// The person or the desktop has moved the edge, or what Kokoro asked for is done.
    fn moved(&self, at: At) {
        match at {
            At::Closed => {
                let unseen = self.0.unseen.get();
                self.act(|kokoro| {
                    kokoro.put_away(unseen);
                    Vec::new()
                })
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
                self.call(Kokoro::front);
            }
            Event::DidResignActive => self.looks_again(Second::Over),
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
        if self.clicked() {
            self.call(|_| Vec::new());
        }
        if !self.0.sheet.moving() {
            if let At::Conversation(height) = self.0.sheet.at() {
                self.0.reading.set(height);
            }
            if self.0.unseen.get() && self.talks(self.0.face.get().open) {
                self.0.unseen.set(false);
            }
        }
        if !matches!(self.0.doing.get(), Doing::Waiting | Doing::Thinking) {
            return self.look_once_more(now);
        }
        let since = self.0.since.get().unwrap_or(now);
        self.0.since.set(Some(since));
        let waited = now.saturating_duration_since(since);
        self.0.seconds.set(waited.as_secs());
        Some(SECOND - Duration::from_nanos(waited.subsec_nanos().into()))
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

    /// The model, the labels and the notice as they are on the screen, in one line.
    #[cfg(any(test, feature = "guest-check"))]
    #[must_use]
    pub fn shown(&self) -> String {
        let face = self.0.face.get();
        let labels = face.labels.iter().map(|label| &*label.text);
        [&*face.to]
            .into_iter()
            .chain(labels)
            .chain([&*face.notice])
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
        self.0.came.take();
        self.call(what);
    }
}

/// For the picture.
impl Window {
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
    matches!(doing, Doing::Waiting | Doing::Thinking | Doing::Answering)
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
            .partition(|act| matches!(act, Act::ListWindows(_) | Act::Read(..)));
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
                },
            },
            Act::ListWindows(_) | Act::Read(..) => return,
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
        let face = Face::of(&kokoro, Some(&old), labels.collect(), self.0.remark.get());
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
        self.0.doing.set(doing);
        self.0
            .waits
            .set(self.0.asking.get() && self.0.next.borrow().is_some());
        if !matches!(doing, Doing::Waiting | Doing::Thinking) {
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
            }
        });
        let ends = kokoro.going_parts().scan(0, |end, part| {
            *end += part.len();
            Some(*end)
        });
        Face {
            ends: ends.collect(),
            // An empty one is not on the screen, and nobody can agree to it.
            consent: !notice.is_empty() && (kokoro.needs_consent() || notice.contains(AGAIN)),
            turns: turns.collect(),
            notice: notice.into(),
            labels,
            going: Text::of(kokoro.going(), old.map(|old| &old.going)),
            open: kokoro.is_open(),
            others: kokoro.others(),
            to: kokoro.to().into(),
            place: kokoro.place().cloned(),
            runs: !matches!(kokoro.doing(), Doing::Nothing | Doing::Looking),
        }
    }
}
