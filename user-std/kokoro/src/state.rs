//! What Kokoro does. It is idle, looks at the windows, or waits for an answer.
//!
//! A look asks for the list of windows and for the models, and then reads one window after the
//! other. When all of that is there, or an error in its place, [`Kokoro::finish`] decides: what was
//! found is shown, or, after Enter, compared with what is shown.

use std::fmt;
use std::result::Result as StdResult;

use kami::semantics::Snapshot;
use kami::{ReadError, WindowRow};
use sumi_ai::{
    Code, Context, Conversation, Error, Hiding, Listing, Model, Piece, RULES, Stop, visible,
};

use crate::shown::{self, Choice, Goes, Identity, Part, Shown, Windows, identity};
use crate::text::{self, because, sentence};

const PLACE_CHANGED: &str = "The model may have changed or moved.";
/// Whatever asks for another Enter, here or in the window, ends in these very words. By them the window
/// knows that Enter has to wait until this could be read.
pub(crate) const AGAIN: &str = "Press Enter again to ask.";
const NOTHING_SENT: &str = "Nothing was sent.";
const NO_ROOM: &str = "The model used up its room before it began to answer. Ask in other words, or \
                       ask for less.";
const TAKEN_OUT: &str = "Characters that cannot be seen were taken out of your words.";

const NO_CODE: &str = "The computer gave no random number. Without one your words cannot be told from \
                       the text of the windows.";

/// Belongs to one [`Act`]. Its answer has to come with it, once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket(u64);

/// Something that the program has to do for [`Kokoro`]. The [crate] says how each is answered.
pub enum Act {
    /// Ask which windows are open.
    ListWindows(Ticket),
    /// Read what is in this window. A look has only one of these under way, so an app that is silent
    /// does not use up the time of the next.
    Read(Ticket, WindowRow),
    /// Ask the model service which models there are.
    ListModels(Ticket),
    /// Send this question. It is the only act with which anything leaves Kokoro, and it only comes
    /// after [`Kokoro::enter`].
    Ask {
        ticket: Ticket,
        /// Ask it with [`To::Announced`](sumi_ai::To::Announced) and this very model, not one from a
        /// newer list, so that the question goes to the one that the person saw, or nowhere.
        to: Model,
        conversation: Conversation,
        /// Give it to the model service too. Kokoro stops it when nobody wants the answer any more.
        stop: Stop,
    },
}

impl fmt::Debug for Act {
    /// Only which one it is: the rest has titles, and all that is asked.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Act::ListWindows(_) => "ListWindows",
            Act::Read(..) => "Read",
            Act::ListModels(_) => "ListModels",
            Act::Ask { .. } => "Ask",
        })
    }
}

/// What Kokoro is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Doing {
    Nothing,
    /// Looking at the windows, to show what would go along.
    Looking,
    /// Enter was pressed. Before anything is sent, Kokoro looks whether all is as it is shown.
    Comparing,
    /// The question was sent, and the model has said nothing yet. That can take a minute: 52 seconds
    /// were seen with 64 KiB of windows.
    Waiting,
    /// The model has said that it thinks, and nothing else yet. What it thinks is not told.
    Thinking,
    /// The answer is coming.
    Answering,
}

impl Doing {
    /// Tells the person that they have to wait, and for what. Kokoro has no clock, so whoever shows
    /// this counts the `seconds` since [`Waiting`](Doing::Waiting) began, also when the model thinks.
    /// It is empty if the person waits for nothing, or sees the answer come.
    #[must_use]
    pub fn words(self, seconds: u64) -> String {
        match self {
            Doing::Nothing | Doing::Answering => String::new(),
            Doing::Looking | Doing::Comparing => "Looking at the windows…".into(),
            Doing::Waiting => format!("Waiting for the model: {seconds} s"),
            Doing::Thinking => format!("The model is thinking: {seconds} s"),
        }
    }
}

/// A question and its answer.
pub struct Turn {
    pub question: String,
    /// Empty as long as the model has said nothing. It is plain text, also where it looks like a
    /// link or a command.
    pub answer: String,
    /// Whether the two go along with the next question. The windows that went with this one never
    /// do.
    pub goes: bool,
}

/// A window that is not in front.
#[derive(Clone, PartialEq, Eq)]
pub struct Other {
    /// For [`Kokoro::whole`].
    pub window: u64,
    pub name: String,
    pub goes: Goes,
}

/// Kokoro without its window. The [crate] says how to use it.
#[derive(Default)]
pub struct Kokoro {
    /// `None` until the first look is over. Nothing can be sent before that.
    shown: Option<Shown>,
    step: Step,
    turns: Vec<Turn>,
    /// The words in the field.
    words: String,
    open: bool,
    news: News,
    /// The last model that was shown, also if there is none now or if the conversation is a new one.
    stood: Option<Model>,
    /// The notice says that the earlier part goes to this model too.
    earlier: Option<Model>,
    /// What happened last.
    said: Vec<String>,
    /// An answer ran when Kokoro was closed, or nobody could read what came of it. This is why it failed,
    /// if it did. It is said until the person does something with Kokoro.
    unseen: Option<Vec<String>>,
    /// It is closed.
    away: bool,
    /// Where the last question went, and with it all before it.
    last: Option<Model>,
    /// The last look got no list for now, and it was only to show what there is.
    no_list_now: bool,
    /// The last look could not read a window for now, and it came after nothing that the person has to
    /// know.
    not_read_now: bool,
    /// What stands in our lines around the windows. It stays for the whole conversation, unless a text
    /// or an answer has it. No person sees it.
    code: Option<Code>,
    pub(crate) random: Source,
    tickets: u64,
}

/// What the desktop did not give just now, so that another try can help.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Missing {
    List,
    /// What is in a window that goes along.
    Window,
}

impl fmt::Debug for Kokoro {
    /// No text of a window, a question or an answer.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Kokoro")
            .field("doing", &self.doing())
            .finish_non_exhaustive()
    }
}

/// Where a [`Code`] comes from. Only a test has another one than the system's.
#[derive(Clone, Copy)]
pub(crate) struct Source(pub fn() -> Option<[u8; 4]>);

impl Default for Source {
    fn default() -> Source {
        Source(sumi_ai::random)
    }
}

#[derive(Default)]
enum Step {
    #[default]
    Idle,
    Look(Box<Look>),
    Asked(Asked),
}

/// What is shown now and was not there before. When the person opened Kokoro to see what there is,
/// only a new place counts: they may type at once, and not read again where the question goes.
///
/// Only [`Kokoro::finish`] shows anything new, so it is found there, whatever became of the Enter
/// that began the look. The notice says it until the next Enter: the person has read it then.
#[derive(Default)]
struct News {
    place: Option<NewPlace>,
    windows: Vec<&'static str>,
}

/// What is to be said of the place that is shown.
#[derive(Clone, Copy)]
enum NewPlace {
    /// The model is another one than was shown last. What the person reads of it can be the same.
    Changed,
    /// There was none on the screen, and now there is one: the one that was shown last, or the first.
    There,
}

impl News {
    fn is_empty(&self) -> bool {
        self.place.is_none() && self.windows.is_empty()
    }
}

/// What Enter was pressed for.
struct Question {
    /// As they stood in the field.
    words: String,
    /// The notice said that the earlier part goes to this model too.
    agreed: Option<Model>,
}

/// It is over when nothing of it is under way and no window is left to be read.
struct Look {
    /// If Enter was pressed and nothing speaks against it so far.
    question: Option<Question>,
    /// The person opened Kokoro, or chose **Read again** or **New**: the windows as they are now are
    /// what they want to see, and no [`News`].
    opening: bool,
    list: Option<Ticket>,
    reading: Option<(Ticket, Identity)>,
    models: Option<Ticket>,
    windows: Windows,
    /// The windows could not be looked at for now. Those that are shown stay.
    kept: bool,
    model: StdResult<Model, String>,
}

/// An answer that is under way.
struct Asked {
    ticket: Ticket,
    stop: Stop,
    thinks: bool,
    /// Takes the code out of the answer.
    hiding: Hiding,
}

impl Drop for Asked {
    /// Whoever leaves the question ends it. If the answer is over already, this does nothing.
    fn drop(&mut self) {
        self.stop.stop();
    }
}

/// What the person does.
impl Kokoro {
    /// Kokoro came to the front: look at the windows, and show what would go along. Nothing is sent.
    /// While an answer runs this does nothing. A question that is still being compared is called off,
    /// and the person has to press Enter again.
    pub fn front(&mut self) -> Vec<Act> {
        self.away = false;
        if let Step::Asked(_) = self.step {
            return Vec::new();
        }
        if !self.call_off() {
            self.say(self.unseen.clone().unwrap_or_default());
        }
        self.look(None, self.choice(), true)
    }

    /// **Read again**: the same as [`front`](Kokoro::front). What the person took away stays away.
    pub fn again(&mut self) -> Vec<Act> {
        self.unseen = None;
        self.front()
    }

    /// What the field has now.
    pub fn typed(&mut self, words: &str) {
        if self.words != words {
            self.words = words.into();
        }
    }

    /// What another look can bring. It takes no words away that the person has to read: after a question
    /// it is for them to try again.
    pub(crate) fn missing(&self) -> Option<Missing> {
        // They can have taken the window away since.
        let goes = |shown: &Shown| shown.windows.has_unread_now();
        if self.no_list_now {
            Some(Missing::List)
        } else if self.not_read_now && self.shown.as_ref().is_some_and(goes) {
            Some(Missing::Window)
        } else {
            None
        }
    }

    /// Enter, or **Ask**. It looks at the same windows again and at the models, and asks if all is as
    /// it is shown. Then it is the shown text that goes, with the words that the field has now. If
    /// not, nothing is sent and the new state is shown.
    ///
    /// Characters that nobody can see do not go. The notice says so if there were any.
    ///
    /// It does nothing without words that can be seen, while a question is being compared, and while
    /// an answer runs.
    pub fn enter(&mut self) -> Vec<Act> {
        if text::is_blank(&self.words) || !matches!(self.doing(), Doing::Nothing | Doing::Looking) {
            return Vec::new();
        }
        // The person has read the notice, and this Enter is the answer to it.
        self.news = News::default();
        self.said.clear();
        self.unseen = None;
        let question = Question {
            words: self.words.clone(),
            agreed: self.earlier.take(),
        };
        self.look(Some(question), self.choice(), false)
    }

    /// **Stop**. What came of the answer stays. If nothing did, the words are in the field again. A
    /// question that is still being compared is not sent.
    pub fn stop(&mut self) {
        self.unseen = None;
        match &mut self.step {
            Step::Asked(asked) => {
                if let Some(turn) = self.turns.last_mut() {
                    text::append(&mut turn.answer, &asked.hiding.end());
                }
                self.over([]);
            }
            Step::Look(_) => {
                if self.call_off() {
                    self.say([NOTHING_SENT.into()]);
                }
            }
            Step::Idle => {}
        }
    }

    /// Kokoro went out of sight. An answer goes on, but what has not gone by now does not go any more. The
    /// words stay in the field, as a person can press Escape by mistake.
    ///
    /// What the notice says is over then. Only that the model is another one stays, as with
    /// [`new_conversation`](Kokoro::new_conversation), until an Enter agrees to it.
    ///
    /// `unseen`: what came of the last answer has not been where the person could read it. Then why it
    /// failed stays for the next opening.
    pub(crate) fn put_away(&mut self, unseen: bool) {
        self.unseen = match self.step {
            Step::Asked(_) => Some(Vec::new()),
            _ if unseen => self.unseen.take().or_else(|| Some(self.said.clone())),
            _ => None,
        };
        self.away = true;
        self.call_off();
        self.say([]);
        self.news.windows.clear();
        self.news
            .place
            .take_if(|place| matches!(place, NewPlace::There));
        self.earlier = None;
        self.open = false;
        if let Step::Look(look) = &mut self.step {
            // What it finds is for the next opening.
            look.opening = true;
        }
    }

    /// **New**: forgets the questions, the answers and what the person chose, ends an answer that
    /// runs, and looks at the windows. The words in the field stay, as they were not sent.
    pub fn new_conversation(&mut self) -> Vec<Act> {
        *self = Kokoro {
            words: std::mem::take(&mut self.words),
            open: self.open,
            // What still comes for the old one must not fit the new one.
            tickets: self.tickets,
            random: self.random,
            stood: self.stood.take(),
            news: News {
                place: self.news.place,
                ..News::default()
            },
            ..Kokoro::default()
        };
        self.look(None, Choice::default(), true)
    }

    /// Takes away what this one of the [`labels`](Kokoro::labels) stands for. It stays away until
    /// another window is in front, or [`new_conversation`](Kokoro::new_conversation).
    pub fn remove(&mut self, label: usize) {
        if let Some(part) = self.shown.as_ref().and_then(|shown| shown.part(label)) {
            self.choose(|choice| choice.remove(part));
        }
    }

    /// Adds one of the windows in full, or makes it one of the names again, also if it was taken away.
    /// If the names were taken away, its name does not go either. For the window in front
    /// it brings back or takes away its label. A window has to be read to be added, so that does
    /// nothing while an answer runs.
    pub fn whole(&mut self, window: u64, yes: bool) -> Vec<Act> {
        let Some(shown) = &self.shown else {
            return Vec::new();
        };
        let Some(window) = shown.windows.find(window) else {
            return Vec::new();
        };
        if !yes {
            if shown.windows.is_front(window) {
                self.choose(|choice| choice.remove(Part::Window(window)));
            } else {
                self.choose(|choice| choice.only_name(window));
            }
            return Vec::new();
        }
        if let Step::Asked(_) = self.step {
            return Vec::new();
        }
        self.unseen = None;
        if !self.call_off() {
            self.say([]);
        }
        let mut choice = self.choice();
        choice.add(window);
        self.look(None, choice, false)
    }

    /// Opens or closes **Show**. What goes is the same.
    pub fn show(&mut self, open: bool) {
        self.open = open;
    }
}

/// The answers to the acts.
impl Kokoro {
    pub fn windows(
        &mut self,
        ticket: Ticket,
        rows: StdResult<Vec<WindowRow>, ReadError>,
    ) -> Vec<Act> {
        let Step::Look(look) = &mut self.step else {
            return Vec::new();
        };
        if look.list != Some(ticket) {
            return Vec::new();
        }
        look.list = None;
        match rows {
            Err(why @ (ReadError::NotNow | ReadError::Busy)) => {
                // Every other look began after something that the person has to know, or can tell news of
                // the windows. Another one in its place would lose that.
                self.no_list_now = why == ReadError::NotNow && look.opening;
                self.not_now(shown::no_list(why));
            }
            rows => look.windows.list(rows),
        }
        self.go_on()
    }

    pub fn read(&mut self, ticket: Ticket, inside: StdResult<Snapshot, ReadError>) -> Vec<Act> {
        let Step::Look(look) = &mut self.step else {
            return Vec::new();
        };
        let Some((_, window)) = look.reading.take_if(|(its, _)| *its == ticket) else {
            return Vec::new();
        };
        match inside {
            // That says nothing about the window, so what is shown stays, and nothing goes.
            // `NotNow` does: it cannot be seen, and that can last.
            Err(ReadError::Busy) if look.question.is_some() => {
                let said = look.windows.row(window);
                let said = said.map(|row| shown::not_read(row, ReadError::Busy));
                self.not_now(said.unwrap_or_default());
            }
            inside => {
                // `appd` says this too if `windowd` was slow, and then the window is in view.
                if matches!(inside, Err(ReadError::NotNow)) {
                    self.not_read_now = look.question.is_none() && self.said.is_empty();
                }
                look.windows.read(window, inside);
            }
        }
        self.go_on()
    }

    pub fn models(&mut self, ticket: Ticket, models: sumi_ai::Result<Listing>) -> Vec<Act> {
        let Step::Look(look) = &mut self.step else {
            return Vec::new();
        };
        if look.models != Some(ticket) {
            return Vec::new();
        }
        look.models = None;
        look.model = default_of(models);
        self.go_on()
    }

    /// The next piece of the answer. It starts nothing, whatever the text says. Only if the model
    /// was not where it was said to be, Kokoro looks again, to show where it is.
    pub fn piece(&mut self, ticket: Ticket, piece: sumi_ai::Result<Piece>) -> Vec<Act> {
        let (Step::Asked(asked), Some(turn)) = (&mut self.step, self.turns.last_mut()) else {
            return Vec::new();
        };
        if asked.ticket != ticket {
            return Vec::new();
        }
        let text = match &piece {
            Ok(Piece::Text(text)) => asked.hiding.push(&visible(text)),
            Ok(Piece::End { .. }) | Err(_) => asked.hiding.end(),
            Ok(_) => String::new(),
        };
        text::append(&mut turn.answer, &text);
        if asked.hiding.found() {
            // It is no secret any more, so the next question gets another one.
            self.code = None;
        }
        match piece {
            // It can think until nothing is left for an answer.
            Ok(Piece::End { cut_short: true }) if turn.answer.is_empty() => {
                self.over([NO_ROOM.into()]);
            }
            Ok(Piece::End { .. }) if turn.answer.is_empty() => {
                self.over(["The model gave no answer.".into()]);
            }
            Ok(Piece::End { cut_short: true }) => {
                self.over(["The answer is cut short: it was too long.".into()]);
            }
            // The notice stays, as it can say that the oldest part did not go.
            Ok(Piece::End { cut_short: false }) => self.step = Step::Idle,
            Err(why) => {
                if let Error::PlaceChanged = why {
                    self.news.place = Some(NewPlace::Changed);
                    self.over([AGAIN.into()]);
                } else {
                    self.over([reason(&why)]);
                }
                // Closed it cannot look, and the next opening does.
                if !self.away
                    && let Error::PlaceChanged | Error::UnknownModel(_) | Error::NoModel = why
                {
                    return self.look(None, self.choice(), false);
                }
            }
            Ok(Piece::Thinking) => asked.thinks = true,
            // Its text is there already, or it is a kind of piece that a later version adds.
            Ok(_) => {}
        }
        Vec::new()
    }
}

/// What the person sees. All of it is of now, without another call, and none of it is made anew for
/// it but the notice.
impl Kokoro {
    /// The text that goes with the next question, before the words of the field: byte for byte what
    /// the model gets of the windows, but that `CODE` stands for the code in our own lines. It is empty
    /// if nothing of them goes.
    #[must_use]
    pub fn going(&self) -> &str {
        self.shown.as_ref().map_or("", |shown| shown.context.text())
    }

    /// The same text, in one part for each window.
    pub(crate) fn going_parts(&self) -> impl Iterator<Item = &str> {
        let shown = self.shown.iter();
        shown.flat_map(|shown| shown.context.parts())
    }

    /// Whether **Show** is open, with [`going`](Kokoro::going) in it.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// What goes, in a few words each. The place in this list is what [`remove`](Kokoro::remove)
    /// takes.
    #[must_use]
    pub fn labels(&self) -> &[String] {
        self.shown.as_ref().map_or(&[], |shown| &shown.labels)
    }

    /// What each of the [`labels`](Kokoro::labels) stands for, in the same order.
    #[must_use]
    pub fn parts(&self) -> &[Part] {
        self.shown.as_ref().map_or(&[], |shown| &shown.parts)
    }

    /// The windows that can be added in full.
    #[must_use]
    pub fn others(&self) -> Vec<Other> {
        let others = self.shown.iter().flat_map(|shown| shown.windows.others());
        let others = others.map(|(row, goes)| Other {
            window: row.window,
            name: shown::both_names(row),
            goes,
        });
        others.collect()
    }

    /// The model that will be asked, as the service names it. For a person there is
    /// [`to`](Kokoro::to).
    #[must_use]
    pub fn place(&self) -> Option<&Model> {
        self.shown.as_ref()?.model.as_ref().ok()
    }

    /// Where the question goes, to be shown after the word "to": the model, and on which computer.
    /// It is empty if there is no model.
    #[must_use]
    pub fn to(&self) -> &str {
        self.shown.as_ref().map_or("", |shown| &shown.to)
    }

    /// What the person has to know now, in sentences. It can be empty.
    #[must_use]
    pub fn notice(&self) -> String {
        let remarks = self.shown.iter().flat_map(|shown| &shown.remarks);
        let earlier = self.earlier.as_ref().map(|to| {
            format!(
                "The earlier part of this conversation will go to {} too.",
                shown::place(&to.place)
            )
        });
        // Where it goes comes first, for a person who reads no further.
        let place = self.news.place.and_then(|new| match new {
            NewPlace::Changed => Some(PLACE_CHANGED.into()),
            // It can be gone once more.
            NewPlace::There => self
                .place()
                .map(|to| format!("There is a model now, on {}.", shown::place(&to.place))),
        });
        let news = place.iter().map(String::as_str).chain(earlier.as_deref());
        let news = news.chain(self.news.windows.iter().copied());
        let mut all: Vec<&str> = Vec::new();
        for said in news.chain(self.said.iter().chain(remarks).map(String::as_str)) {
            if !all.contains(&said) {
                all.push(said);
            }
        }
        all.join(" ")
    }

    /// Whether the next [`enter`](Kokoro::enter) agrees to something that the notice says. The person
    /// has to have had the time to read it then.
    #[must_use]
    pub fn needs_consent(&self) -> bool {
        !self.news.is_empty()
            || self.earlier.is_some()
            || self.said.iter().any(|said| said == AGAIN)
    }

    /// What the field has to show. Only a question that is sent empties it.
    #[must_use]
    pub fn words(&self) -> &str {
        &self.words
    }

    /// The whole conversation, oldest first, also what no longer goes along. The last one is the
    /// question that runs, if one does.
    #[must_use]
    pub fn turns(&self) -> &[Turn] {
        &self.turns
    }

    /// The last answer, as far as it came.
    #[must_use]
    pub fn answer(&self) -> &str {
        self.turns.last().map_or("", |turn| &turn.answer)
    }

    #[must_use]
    pub fn doing(&self) -> Doing {
        match &self.step {
            Step::Idle => Doing::Nothing,
            Step::Look(look) if look.question.is_some() => Doing::Comparing,
            Step::Look(_) => Doing::Looking,
            Step::Asked(_) if !self.answer().is_empty() => Doing::Answering,
            Step::Asked(asked) if asked.thinks => Doing::Thinking,
            Step::Asked(_) => Doing::Waiting,
        }
    }
}

impl Kokoro {
    /// Begins a look in place of the one that may be under way. What still comes for that one has a
    /// ticket that nobody knows any more.
    fn look(&mut self, question: Option<Question>, choice: Choice, opening: bool) -> Vec<Act> {
        // Nobody has seen what the one before it was to find.
        let opening = opening && !matches!(&self.step, Step::Look(look) if !look.opening);
        let (list, models) = (self.ticket(), self.ticket());
        (self.no_list_now, self.not_read_now) = (false, false);
        self.step = Step::Look(Box::new(Look {
            question,
            opening,
            list: Some(list),
            reading: None,
            models: Some(models),
            windows: Windows::new(choice),
            kept: false,
            model: Err(String::new()),
        }));
        vec![Act::ListWindows(list), Act::ListModels(models)]
    }

    /// The next step of a look: another window, or its end.
    fn go_on(&mut self) -> Vec<Act> {
        let ticket = self.ticket();
        let Step::Look(look) = &mut self.step else {
            return Vec::new();
        };
        if look.list.is_some() || look.reading.is_some() {
            return Vec::new();
        }
        if !look.kept
            && let Some(row) = look.windows.next()
        {
            look.reading = Some((ticket, identity(row)));
            return vec![Act::Read(ticket, row.clone())];
        }
        if look.models.is_some() {
            return Vec::new();
        }
        let Step::Look(look) = std::mem::take(&mut self.step) else {
            return Vec::new();
        };
        self.finish(*look)
    }

    /// All that was asked for is there. This is the only place that shows anything new, and after
    /// Enter the only one that lets a question go.
    fn finish(&mut self, look: Look) -> Vec<Act> {
        let (model, question) = (look.model, look.question);
        let compared = self.shown.as_ref().filter(|_| !look.opening);
        // Two models can read the same and still be on different servers. So the whole of them is
        // compared here, and never only what the person reads.
        if let Ok(to) = &model {
            let was_none = compared.is_some_and(|shown| shown.model.is_err());
            match &self.stood {
                Some(old) if old != to => self.news.place = Some(NewPlace::Changed),
                // An old one that is on the screen again before Enter is no news.
                Some(_) if question.is_none() => {}
                _ if was_none => self.news.place = Some(NewPlace::There),
                _ => {}
            }
        }
        if let Some(shown) = compared {
            let changes = match question {
                // What the person chose since then must be on the screen too before it goes.
                Some(_) => shown.changes(&look.windows),
                None if look.kept => Vec::new(),
                None => shown.changes_beside_choice(&look.windows),
            };
            self.news.windows.extend(changes);
        }
        // Only the last model got all of the earlier part.
        let new_model = model
            .as_ref()
            .ok()
            .filter(|to| self.turns.iter().any(|turn| turn.goes) && self.last.as_ref() != Some(to));
        let new_model = new_model.cloned();
        let asked = question.is_some();
        if let Some(question) = question {
            let agreed = new_model.is_none() || question.agreed == new_model;
            if model.is_err() {
                self.say([NOTHING_SENT.into()]);
            } else if self.shown.is_none() && self.news.place.is_none() {
                self.say(["This is what goes along.".into(), AGAIN.into()]);
            } else if self.news.is_empty() && agreed {
                return self.ask(question.words);
            } else {
                self.say([AGAIN.into()]);
            }
        }
        self.earlier = new_model.filter(|_| asked || self.news.place.is_some());
        let windows = if look.kept {
            let old = self.shown.take();
            old.map_or_else(Windows::default, |old| old.windows)
        } else {
            look.windows
        };
        if let Ok(model) = &model {
            self.stood = Some(model.clone());
        }
        self.shown = Some(Shown::new(windows, model));
        Vec::new()
    }

    /// Sends the `typed` words with what is shown.
    fn ask(&mut self, typed: String) -> Vec<Act> {
        let (words, taken_out) = text::own(&typed);
        let Some((to, context)) = self.shown.as_ref().and_then(|shown| {
            let to = shown.model.as_ref().ok()?.clone();
            Some((to, &shown.context))
        }) else {
            return Vec::new();
        };
        let Some(code) = self.code_for(context, &words) else {
            self.say([NO_CODE.into(), NOTHING_SENT.into()]);
            return Vec::new();
        };
        let question = context.question(&code, &words);
        let Some((conversation, dropped)) = self.conversation(&code, &question) else {
            self.say(["That is too long to ask.".into(), NOTHING_SENT.into()]);
            return Vec::new();
        };
        let going = self.turns.iter_mut().filter(|turn| turn.goes);
        going.take(dropped).for_each(|turn| turn.goes = false);
        let shorter = "The oldest part of this conversation no longer goes along.";
        let taken_out = taken_out.then_some(TAKEN_OUT);
        let shorter = (dropped > 0).then_some(shorter);
        self.say(taken_out.into_iter().chain(shorter).map(String::from));
        // What was typed since Enter is for the next question.
        if self.words == typed {
            self.words.clear();
        }
        self.turns.push(Turn {
            question: words,
            answer: String::new(),
            goes: true,
        });
        self.last = Some(to.clone());
        let (ticket, stop) = (self.ticket(), Stop::new());
        self.step = Step::Asked(Asked {
            ticket,
            stop: stop.clone(),
            thinks: false,
            hiding: Hiding::new(Some(code.clone())),
        });
        self.code = Some(code);
        vec![Act::Ask {
            ticket,
            to,
            conversation,
            stop,
        }]
    }

    /// The code of this conversation, or a new one if a text that goes along has it. `None` if there is
    /// none to be had.
    fn code_for(&self, context: &Context, words: &str) -> Option<Code> {
        let going = self.turns.iter().filter(|turn| turn.goes);
        let texts = going.flat_map(|turn| [turn.question.as_str(), &turn.answer]);
        let texts: Vec<_> = texts.chain([context.text(), words]).collect();
        Code::draw(self.code.as_ref(), &texts, &mut || (self.random.0)())
    }

    /// The earlier questions and answers that go, and then `question`. If that is too long, the
    /// oldest ones do not go, and it says how many. `None` if the question alone is too long.
    fn conversation(&self, code: &Code, question: &str) -> Option<(Conversation, usize)> {
        let turns: Vec<_> = self.turns.iter().filter(|turn| turn.goes).collect();
        let mut dropped = 0;
        loop {
            let mut conversation = Conversation::default();
            conversation.system(RULES.with(code));
            for turn in turns.iter().skip(dropped) {
                // Its windows do not go again, but to the rules it is the person's only with the line.
                conversation.user(Context::default().question(code, &turn.question));
                conversation.assistant(&turn.answer);
            }
            conversation.user(question);
            match conversation.shorten() {
                Ok(0) => return Some((conversation, dropped)),
                // An answer without its question would mean nothing.
                Ok(gone) => dropped += gone.div_ceil(2),
                Err(_) => return None,
            }
        }
    }

    /// The question is over, but not as it should be. `said` tells why.
    fn over(&mut self, said: impl IntoIterator<Item = String>) {
        self.step = Step::Idle;
        self.say(said);
        if let Some(unseen) = &mut self.unseen {
            unseen.clone_from(&self.said);
        }
        if let Some(turn) = self.turns.pop_if(|turn| turn.answer.is_empty()) {
            if self.words.trim().is_empty() {
                self.words = turn.question;
            } else {
                // The person has typed on. The question stays where they see it.
                self.turns.push(Turn {
                    goes: false,
                    ..turn
                });
            }
        }
    }

    /// Has the look go on, but not send anything. Returns whether it would have.
    fn call_off(&mut self) -> bool {
        let Step::Look(look) = &mut self.step else {
            return false;
        };
        let asked = look.question.take().is_some();
        if asked {
            self.say([AGAIN.into()]);
        }
        asked
    }

    /// The windows cannot be looked at for now, so what is shown of them stays, and nothing is sent.
    fn not_now(&mut self, why: String) {
        let Step::Look(look) = &mut self.step else {
            return;
        };
        look.kept = true;
        let asked = look.question.take().map(|_| NOTHING_SENT.into());
        // Why this look began can be said already, such as that the place has changed.
        let said = std::mem::take(&mut self.said).into_iter().chain([why]);
        self.say(said.chain(asked).collect::<Vec<_>>());
    }

    /// What the person chose, for the next look.
    fn choice(&self) -> Choice {
        match (&self.step, &self.shown) {
            (Step::Look(look), _) => look.windows.choice.clone(),
            (_, Some(shown)) => shown.windows.choice.clone(),
            (_, None) => Choice::default(),
        }
    }

    /// Changes what goes, for what is shown and for a look that is under way.
    fn choose(&mut self, change: impl Fn(&mut Choice)) {
        self.call_off();
        if let Some(shown) = &mut self.shown {
            shown.choose(&change);
        }
        if let Step::Look(look) = &mut self.step {
            change(&mut look.windows.choice);
        }
    }

    /// Replaces what the notice says of what happened. The [`News`] stay.
    fn say(&mut self, said: impl IntoIterator<Item = String>) {
        self.said = said.into_iter().collect();
    }

    fn ticket(&mut self) -> Ticket {
        self.tickets += 1;
        Ticket(self.tickets)
    }
}

/// The model that is asked, or why there is none.
fn default_of(models: sumi_ai::Result<Listing>) -> StdResult<Model, String> {
    let listing = models.map_err(|why| reason(&why))?;
    if let Some(model) = listing.models.into_iter().find(|model| model.default) {
        return Ok(model);
    }
    // The first says that the default cannot be used, and those of the entries say why.
    let reasons = listing.trouble.iter();
    let mut reasons = reasons
        .chain(listing.unusable.iter().map(|(_, why)| why))
        .map(String::as_str)
        .peekable();
    if reasons.peek().is_none() {
        return Err(reason(&Error::NoModel));
    }
    Err(because("There is no model to ask", reasons))
}

/// Why something went wrong, for a person.
fn reason(why: &Error) -> String {
    match why {
        Error::UnknownModel(model) => sentence(&Error::UnknownModel(text::name(model)).to_string()),
        Error::Failed(why) => because("The model service says", [why.as_str()]),
        // As `ask` says it. What to do is not for the person, unless they look after this computer.
        Error::NoModel => sentence(&format!(
            "{}. An administrator can set one in /etc/models.toml",
            Error::NoModel
        )),
        why => sentence(&why.to_string()),
    }
}
