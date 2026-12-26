//! What Kokoro does. It is idle, looks at the windows, or waits for an answer.
//!
//! A look asks for the list of windows and for the models, and then reads one window after the
//! other. When all of that is there, or an error in its place, [`Kokoro::finish`] decides: what was
//! found is shown, or, after Enter, compared with what is shown.

use std::fmt;
use std::result::Result as StdResult;

use kami::find::{Found, Refused};
use kami::semantics::Snapshot;
use kami::{ReadError, WindowRow};
use sumi_ai::{
    Code, Context, Conversation, Ended, Error, Hiding, Listing, Model, Next, Piece, RULES, Stop,
    visible,
};

use crate::shown::{self, Choice, Goes, Identity, Part, Shown, Windows, identity};
use crate::slip::{Saving, Slip};
use crate::steps::{self, Did, Search, StepState, Then, Wants};
use crate::text::{self, because, sentence};

const PLACE_CHANGED: &str = "The model may have changed or moved.";
/// Whatever asks for another Enter, here or in the window, ends in these very words. By them the window
/// knows that Enter has to wait until this could be read.
pub(crate) const AGAIN: &str = "Press Enter again to ask.";
const NOTHING_SENT: &str = "Nothing was sent.";
const NO_ROOM: &str = "The model used up its room before it began to answer. Ask in other words, or \
                       ask for less.";
const TAKEN_OUT: &str = "Characters that cannot be seen were taken out of your words.";

/// The answer is on its way to the file that was offered, and a new question would end that.
const ANSWER_FIRST: &str = "Sumi asks you about the file first. Nothing was sent.";
const NO_CODE: &str = "The computer gave no random number. Without one your words cannot be told from \
                       the text of the windows.";

/// Belongs to one [`Act`]. Its answer has to come with it, once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket(pub(crate) u64);

/// Something that the program has to do for [`Kokoro`]. The [crate] says how each is answered.
pub enum Act {
    /// Ask which windows are open.
    ListWindows(Ticket),
    /// Read what is in this window. A look has only one of these under way, so an app that is silent
    /// does not use up the time of the next.
    Read(Ticket, WindowRow),
    /// Ask the model service which models there are.
    ListModels(Ticket),
    /// The same two for a step of a model with tools: give the answer to [`Kokoro::windows`] or to
    /// [`Kokoro::read`], as [`Wants`] says. It only comes after [`Kokoro::enter`].
    Run { ticket: Ticket, what: Wants },
    /// Send this question, or for a step of it all that is known by then. It is the only act with which
    /// anything leaves Kokoro, and it only comes after [`Kokoro::enter`].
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
            Act::Run { .. } => "Run",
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
    /// The model looks something up, and the last of the [`steps`](Turn::steps) runs. It can wait for the
    /// person to come back to the front.
    LookingUp,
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
            Doing::Nothing | Doing::Answering | Doing::LookingUp => String::new(),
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
    /// What the model looked up for this, in the order in which it did. They do not go along later.
    pub steps: Vec<steps::Step>,
    /// What came of them. `None` while the question runs, and for a model without tools.
    pub did: Option<Did>,
    /// The numbers of the answer that the model has from nowhere, if something was looked up. See
    /// [`worked_out`](crate::worked_out).
    pub numbers: Vec<String>,
}

/// A window with a box: one that is not in front, or for a model with tools any.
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
    /// It has the keys, so the desktop lets it look.
    in_front: bool,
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
    pub(crate) saving: Saving,
    /// The question that nobody has [`taken`](Kokoro::taken) yet. It is the last one of the last turn.
    sent: Option<Ticket>,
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
    how: How,
}

/// What an answer goes through.
enum How {
    /// The model has no tools. This takes the code out of the answer.
    Plain(Hiding),
    Tools(Box<Search>),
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
    /// While an answer runs this only goes on with a step that waited for it. A question that is still being compared is called off,
    /// and the person has to press Enter again.
    pub fn front(&mut self) -> Vec<Act> {
        self.away = false;
        self.in_front = true;
        if let Step::Asked(_) = self.step {
            return self.runs_again();
        }
        if !self.call_off() {
            self.say(self.unseen.clone().unwrap_or_default());
        }
        self.look(None, self.choice(), true)
    }

    /// Another window has the keys now. A step that has to look waits for the next
    /// [`front`](Kokoro::front).
    pub fn behind(&mut self) {
        self.in_front = false;
        if let Some((search, turn)) = self.search() {
            search.shows_wait(false, &mut turn.steps);
        }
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
        if self.saving.asks() {
            self.say([ANSWER_FIRST.into()]);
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
                    match &mut asked.how {
                        How::Plain(hiding) => text::append(&mut turn.answer, &hiding.end()),
                        How::Tools(search) => {
                            search.end(&mut turn.answer);
                            search.stops(&mut turn.steps);
                        }
                    }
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
            _ if unseen => self.unseen.take().or_else(|| {
                // That there was no list for a moment is no part of why it failed.
                let no_list = shown::no_list(ReadError::NotNow);
                let said = self.said.iter().filter(|its| **its != no_list);
                Some(said.cloned().collect())
            }),
            _ => None,
        };
        self.away = true;
        self.dont();
        self.behind();
        self.call_off();
        self.say([]);
        self.news.windows.clear();
        self.news
            .place
            .take_if(|place| matches!(place, NewPlace::There));
        self.earlier = None;
        self.open = false;
        if let Some(shown) = &mut self.shown {
            shown.forget_refusals();
        }
        if let Step::Look(look) = &mut self.step {
            // What it finds is for the next opening, but for a refusal that it has heard already.
            look.opening = true;
            look.windows.closed_since = true;
        }
    }

    /// **New**: forgets the questions, the answers and what the person chose, ends an answer that
    /// runs, and looks at the windows. The words in the field stay, as they were not sent.
    pub fn new_conversation(&mut self) -> Vec<Act> {
        *self = Kokoro {
            words: std::mem::take(&mut self.words),
            open: self.open,
            in_front: self.in_front,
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
        let Some(shown) = &self.shown else { return };
        let front = shown.windows.in_front();
        match shown.part(label) {
            Some(Part::Window(window)) => self.choose(|choice| choice.take(window)),
            Some(Part::Names) if shown.tools.is_some() => self.choose(Choice::take_all),
            Some(Part::Names) => self.choose(|choice| choice.take_names(front)),
            None => {}
        }
    }

    /// Adds one of the windows in full, or makes it one of the names again, also if it was taken away.
    /// If the names were taken away, its name does not go either. For the window in front
    /// it brings back or takes away its label. A window has to be read to be added, so that does
    /// nothing while an answer runs.
    ///
    /// For a model with tools it says whether the model can look into the window, from the next question
    /// on.
    pub fn whole(&mut self, window: u64, yes: bool) -> Vec<Act> {
        let Some(shown) = &self.shown else {
            return Vec::new();
        };
        let Some(window) = shown.windows.find(window) else {
            return Vec::new();
        };
        if shown.tools.is_some() {
            // Nothing has to be read for that, so it can be for the next question while this one runs.
            self.choose(|choice| match yes {
                true => choice.let_see(window),
                false => choice.take(window),
            });
            return Vec::new();
        }
        if !yes {
            if shown.windows.is_front(window) {
                self.choose(|choice| choice.take(window));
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
        if let Step::Asked(asked) = &self.step {
            let its = asked.ticket == ticket;
            return match its {
                true => self.ran(|search, front, steps| search.windows(rows, front, steps)),
                false => Vec::new(),
            };
        }
        let Step::Look(look) = &mut self.step else {
            return Vec::new();
        };
        if look.list != Some(ticket) {
            return Vec::new();
        }
        look.list = None;
        match rows {
            Err(ReadError::NotNow) if !self.in_front => self.refused_behind(),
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
        if let Step::Asked(asked) = &self.step {
            return match asked.ticket == ticket {
                true => self.ran(|search, front, steps| search.read(inside, front, steps)),
                false => Vec::new(),
            };
        }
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
            Err(ReadError::NotNow) if !self.in_front => self.refused_behind(),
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

    /// What an app found, for a step of a model with tools.
    pub fn found(
        &mut self,
        ticket: Ticket,
        answer: StdResult<StdResult<Found, Refused>, ReadError>,
    ) -> Vec<Act> {
        match &self.step {
            Step::Asked(asked) if asked.ticket == ticket => {
                self.ran(|search, front, steps| search.found(answer, front, steps))
            }
            _ => Vec::new(),
        }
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

    /// The model service took the question of this [`Act::Ask`]. Its first piece says the same, but that can
    /// take a minute, and until then the steps say that nobody knows. It can come after
    /// [`stop`](Kokoro::stop).
    pub fn taken(&mut self, ticket: Ticket) {
        if self.sent.take_if(|its| *its == ticket).is_some()
            && let Some(turn) = self.turns.last_mut()
        {
            steps::taken(&mut turn.steps);
        }
    }

    /// The next piece of the answer. It starts nothing, whatever the text says. Only if the model
    /// was not where it was said to be, Kokoro looks again, to show where it is.
    pub fn piece(&mut self, ticket: Ticket, piece: sumi_ai::Result<Piece>) -> Vec<Act> {
        if piece.is_ok() {
            self.taken(ticket);
        }
        let (Step::Asked(asked), Some(turn)) = (&mut self.step, self.turns.last_mut()) else {
            return Vec::new();
        };
        if asked.ticket != ticket {
            return Vec::new();
        }
        let hiding = match &mut asked.how {
            How::Plain(hiding) => hiding,
            How::Tools(search) => {
                asked.thinks |= matches!(piece, Ok(Piece::Thinking));
                let next = search.heard(piece, &mut turn.answer);
                return self.follow(next);
            }
        };
        let text = match &piece {
            Ok(Piece::Text(text)) => hiding.push(&visible(text)),
            Ok(Piece::End { .. }) | Err(_) => hiding.end(),
            Ok(_) => String::new(),
        };
        text::append(&mut turn.answer, &text);
        if hiding.found() {
            // It is no secret any more, so the next question gets another one.
            self.code = None;
        }
        match piece {
            Ok(Piece::End { cut_short: false }) => return self.ended(Ended::Answered),
            Ok(Piece::End { cut_short: true }) => return self.ended(Ended::CutShort),
            Err(why) => return self.ended(Ended::Failed(why)),
            Ok(Piece::Thinking) => asked.thinks = true,
            // Its text is there already, or it is a kind of piece that a later version adds.
            Ok(_) => {}
        }
        Vec::new()
    }

    /// The question is over, however it was asked.
    fn ended(&mut self, how: Ended) -> Vec<Act> {
        let is_empty = self.answer().is_empty();
        match how {
            // It can think until nothing is left for an answer.
            Ended::CutShort if is_empty => self.over([NO_ROOM.into()]),
            Ended::Answered if is_empty => self.over(["The model gave no answer.".into()]),
            Ended::CutShort => {
                self.over(["The answer is cut short: it was too long.".into()]);
            }
            // The notice stays, as it can say that the oldest part did not go.
            Ended::Answered => self.is_over(true),
            Ended::Failed(why) => {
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
            // It was wrong too often. What it wrote last is no answer.
            _ => {
                if let Some(turn) = self.turns.last_mut() {
                    turn.answer.clear();
                }
                self.over([steps::not_managed()]);
            }
        }
        Vec::new()
    }
}

/// A question to a model with tools. It is one [`Step::Asked`] from its first request to its end.
impl Kokoro {
    fn search(&mut self) -> Option<(&mut Search, &mut Turn)> {
        match (&mut self.step, self.turns.last_mut()) {
            (Step::Asked(asked), Some(turn)) => match &mut asked.how {
                How::Tools(search) => Some((search, turn)),
                How::Plain(_) => None,
            },
            _ => None,
        }
    }

    /// Does what comes next in it. What ran before has another ticket, so its answer is too late from now on.
    fn follow(&mut self, mut next: Next) -> Vec<Act> {
        loop {
            let ticket = self.ticket();
            let at = self.turns.len().saturating_sub(1);
            let (Step::Asked(asked), Some(turn)) = (&mut self.step, self.turns.last_mut()) else {
                return Vec::new();
            };
            let How::Tools(search) = &mut asked.how else {
                return Vec::new();
            };
            match next {
                Next::Ask(conversation) => {
                    search.asks(&conversation, &mut turn.steps);
                    // What it wrote beside a call is no answer.
                    turn.answer.clear();
                    (asked.ticket, asked.thinks) = (ticket, false);
                    self.sent = Some(ticket);
                    return vec![Act::Ask {
                        ticket,
                        to: search.to.clone(),
                        conversation,
                        stop: asked.stop.clone(),
                    }];
                }
                Next::Run { number, what } => {
                    let wrote = std::mem::take(&mut turn.answer);
                    asked.ticket = ticket;
                    let then = search.begins(number, &what, &wrote, &mut turn.steps);
                    if let Some(offer) = search.offered.take() {
                        self.saving.slip = Some(Slip::new(ticket, at, offer));
                    }
                    match then {
                        Then::Goes(then) => next = then,
                        Then::Asks(what) => return vec![Act::Run { ticket, what }],
                        Then::Waits => return Vec::new(),
                    }
                }
                Next::Over(how) => return self.ended(how),
                // More of the answer comes.
                _ => return Vec::new(),
            }
        }
    }

    /// The desktop has answered the step that runs, and `takes` has the answer.
    fn ran(
        &mut self,
        takes: impl FnOnce(&mut Search, bool, &mut [steps::Step]) -> Then,
    ) -> Vec<Act> {
        let in_front = self.in_front;
        let Some((search, turn)) = self.search() else {
            return Vec::new();
        };
        if !search.runs() || search.waits() {
            return Vec::new();
        }
        match takes(search, in_front, &mut turn.steps) {
            Then::Goes(next) => self.follow(next),
            Then::Asks(what) => self.runs_on(what),
            Then::Waits => Vec::new(),
        }
    }

    /// The step asks the desktop for this, and no answer to what it asked before counts any more.
    fn runs_on(&mut self, what: Wants) -> Vec<Act> {
        let ticket = self.ticket();
        if let Step::Asked(asked) = &mut self.step {
            asked.ticket = ticket;
        }
        vec![Act::Run { ticket, what }]
    }

    /// Asks the desktop again for the step that waits, if one does.
    fn runs_again(&mut self) -> Vec<Act> {
        let waits = self.search().filter(|(search, _)| search.waits());
        let what = waits.and_then(|(search, turn)| search.tries_again(&mut turn.steps));
        what.map_or_else(Vec::new, |what| self.runs_on(what))
    }

    /// The model has used up its time. It may answer with what it has. Kokoro has no clock, so whoever has
    /// one says this once, and does not count while [`waits_for_front`](Kokoro::waits_for_front).
    pub fn no_more_time(&mut self) {
        if let Some((search, _)) = self.search() {
            search.no_more_time();
        }
    }

    /// Whether a question with tools runs.
    #[must_use]
    pub fn looks_up(&self) -> bool {
        matches!(
            &self.step,
            Step::Asked(Asked {
                how: How::Tools(_),
                ..
            })
        )
    }

    /// Whether a step waits until the person comes back.
    #[must_use]
    pub fn waits_for_front(&self) -> bool {
        self.waits() && !self.in_front
    }

    /// Whether a step waits though Kokoro is in front, as the desktop can be slow or has read too much. Another
    /// [`front`](Kokoro::front) in a moment asks it again.
    #[must_use]
    pub(crate) fn waits_in_front(&self) -> bool {
        self.waits() && self.in_front
    }

    fn waits(&self) -> bool {
        match &self.step {
            Step::Asked(asked) => match &asked.how {
                How::Tools(search) => search.waits(),
                How::Plain(_) => false,
            },
            _ => false,
        }
    }

    /// Whether the last [`Act::Ask`] goes on with a question. The service can still be busy with the
    /// request before it then.
    pub(crate) fn goes_on(&self) -> bool {
        match &self.step {
            Step::Asked(asked) => match &asked.how {
                How::Tools(search) => search.goes_on(),
                How::Plain(_) => false,
            },
            _ => false,
        }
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

    /// The windows that can be added in full. For a model with tools these are all, and each is
    /// [`Goes::Whole`] if the model can look into it.
    #[must_use]
    pub fn others(&self) -> Vec<Other> {
        let Some(shown) = &self.shown else {
            return Vec::new();
        };
        let others: Vec<_> = match shown.tools {
            Some(_) => shown.windows.choices().collect(),
            None => shown.windows.others().collect(),
        };
        let others = others.into_iter().map(|(row, goes)| Other {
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

    /// The names of the windows that a model with tools can look into, one on each line. `None` for another
    /// model.
    #[must_use]
    pub fn nameable(&self) -> Option<&str> {
        let tools = self.shown.as_ref()?.tools.as_ref()?;
        Some(&tools.names)
    }

    /// The rules for a model with tools, with `CODE` for the code. For another one they are
    /// [`RULES`](sumi_ai::RULES).
    pub(crate) fn rules(&self) -> Option<std::rc::Rc<str>> {
        let tools = self.shown.as_ref()?.tools.as_ref()?;
        Some(tools.rules.clone())
    }

    pub(crate) fn turn(&mut self, at: usize) -> Option<&mut Turn> {
        self.turns.get_mut(at)
    }

    fn runs_step(&self) -> bool {
        let step = self.turns.last().and_then(|turn| turn.steps.last());
        step.is_some_and(|step| step.state == StepState::Runs)
    }

    #[must_use]
    pub fn doing(&self) -> Doing {
        match &self.step {
            Step::Idle => Doing::Nothing,
            Step::Look(look) if look.question.is_some() => Doing::Comparing,
            Step::Look(_) => Doing::Looking,
            Step::Asked(_) if self.runs_step() => Doing::LookingUp,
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
        // For a model with tools no window is read before it asks. So as long as nobody knows the model,
        // the windows wait for it. The one that was there last is as good, but for a change in between.
        let known = look.model.as_ref().ok().or(self.stood.as_ref());
        if look.models.is_some() && known.is_none_or(Model::tools) {
            return Vec::new();
        }
        if !known.is_some_and(Model::tools)
            && !look.kept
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
        // If it can look things up is a matter of the model, and one that is gone for now can come back.
        let asks_with = model.as_ref().ok().or(self.stood.as_ref());
        let asks_with = asks_with.filter(|model| model.tools()).cloned();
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
        // With another kind of model other things go, and the news of the model say so.
        let same_kind = |shown: &&Shown| shown.tools.is_some() == asks_with.is_some();
        if let Some(shown) = compared.filter(same_kind) {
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
        // Then there is still nothing to show, and nothing that can have changed.
        let never_looked = look.kept && self.shown.is_none() && !self.in_front;
        let windows = if look.kept {
            let old = self.shown.take();
            old.map_or_else(Windows::default, |old| old.windows)
        } else {
            look.windows
        };
        if let Ok(model) = &model {
            self.stood = Some(model.clone());
        }
        if never_looked {
            return Vec::new();
        }
        self.shown = Some(Shown::new(windows, model, asks_with.as_ref()));
        Vec::new()
    }

    /// Sends the `typed` words with what is shown.
    fn ask(&mut self, typed: String) -> Vec<Act> {
        let (words, taken_out) = text::own(&typed);
        let Some((to, shown)) = self.shown.as_ref().and_then(|shown| {
            let to = shown.model.as_ref().ok()?.clone();
            Some((to, shown))
        }) else {
            return Vec::new();
        };
        let Some(code) = self.code_for(shown, &words) else {
            self.say([NO_CODE.into(), NOTHING_SENT.into()]);
            return Vec::new();
        };
        // With tools the context is empty.
        let mut question = shown.context.question(&code, &words);
        let tools = shown.tools.is_some();
        if let Some(no) = self.saving.told().filter(|_| tools) {
            question = format!("{no}\n{question}");
        }
        let rules = match tools {
            true => steps::rules(&to, &code),
            false => RULES.with(&code),
        };
        let Some((conversation, dropped)) = self.conversation(&code, &rules, tools, &question)
        else {
            self.say(["That is too long to ask.".into(), NOTHING_SENT.into()]);
            return Vec::new();
        };
        let (how, next) = if tools {
            let (to, code) = (to.clone(), code.clone());
            let files = self.saving.files.clone();
            let begun = Search::begin(conversation, to, code, &shown.windows, self.random, files);
            let Some((search, next)) = begun else {
                self.say([NO_CODE.into(), NOTHING_SENT.into()]);
                return Vec::new();
            };
            (How::Tools(Box::new(search)), next)
        } else {
            let hiding = Hiding::new(Some(code.clone()));
            (How::Plain(hiding), Next::Ask(conversation))
        };
        let windows = shown.windows.clone();
        self.begins_anew(|window| windows.is_out(window));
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
            steps: Vec::new(),
            did: None,
            numbers: Vec::new(),
        });
        self.last = Some(to.clone());
        let (ticket, stop) = (self.ticket(), Stop::new());
        self.step = Step::Asked(Asked {
            ticket,
            stop: stop.clone(),
            thinks: false,
            how,
        });
        self.code = Some(code);
        if tools {
            return self.follow(next);
        }
        let Next::Ask(conversation) = next else {
            return Vec::new();
        };
        vec![Act::Ask {
            ticket,
            to,
            conversation,
            stop,
        }]
    }

    /// The code of this conversation, or a new one if a text that goes along has it. `None` if there is
    /// none to be had.
    fn code_for(&self, shown: &Shown, words: &str) -> Option<Code> {
        let going = self.turns.iter().filter(|turn| turn.goes);
        let texts = going.flat_map(|turn| [turn.question.as_str(), &turn.answer]);
        let mut texts: Vec<_> = texts.chain([shown.context.text(), words]).collect();
        if shown.tools.is_some() {
            let titles = shown.windows.nameable();
            texts.extend(titles.flat_map(|row| [&*row.title, &*row.app]));
        }
        Code::draw(self.code.as_ref(), &texts, &mut || (self.random.0)())
    }

    /// The earlier questions and answers that go, and then `question`. If that is too long, the
    /// oldest ones do not go, and it says how many. `None` if the question alone is too long.
    fn conversation(
        &self,
        code: &Code,
        rules: &str,
        tools: bool,
        question: &str,
    ) -> Option<(Conversation, usize)> {
        let turns: Vec<_> = self.turns.iter().filter(|turn| turn.goes).collect();
        let mut dropped = 0;
        loop {
            let mut conversation = Conversation::default();
            conversation.system(rules);
            if tools {
                // Before it is shortened: the steps need room too.
                conversation.offer(steps::tools());
            }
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

    /// The question is over, and its answer `whole` or not. What was done for it is told by the steps that ran.
    fn is_over(&mut self, whole: bool) {
        if let Some((search, turn)) = self.search() {
            turn.did = Some(steps::sum(&turn.steps));
            turn.numbers = search.made_up(&turn.answer, whole, &turn.steps);
            if search.found_code() {
                self.code = None;
            }
        }
        self.tell_slip();
        self.step = Step::Idle;
    }

    /// The question is over, but not as it should be. `said` tells why.
    fn over(&mut self, said: impl IntoIterator<Item = String>) {
        self.is_over(false);
        self.say(said);
        if let Some(unseen) = &mut self.unseen {
            unseen.clone_from(&self.said);
        }
        if let Some(turn) = self.turns.pop_if(|turn| turn.answer.is_empty()) {
            let steps = !turn.steps.is_empty();
            // Without the turn the last one is another, of which this says nothing.
            self.sent.take_if(|_| !steps);
            let is_free = self.words.trim().is_empty();
            if is_free && turn.steps.is_empty() {
                self.words = turn.question;
            } else {
                if is_free {
                    self.words.clone_from(&turn.question);
                }
                // The person has typed on, or the steps tell what went to the model. So the question stays
                // where they see it.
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

    /// Only the program in front may look, and Kokoro had left it by then. That says nothing about the windows, so
    /// what is shown of them stays, and nobody hears of it. The next time in front it looks again.
    fn refused_behind(&mut self) {
        self.call_off();
        if let Step::Look(look) = &mut self.step {
            look.kept = true;
        }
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
