//! Asking a language model, for Sumi's own programs.
//!
//! A program keeps a [`Conversation`], gives it to something that implements [`Models`], and
//! reads the [`Answer`] piece by piece. A [`Stop`] ends that from another thread. [`Service`] asks
//! the models that the administrator set up, through the service `/svc/llm`. [`Fake`](fake::Fake)
//! answers from a script, so that a program can be tested on any system and without a model.
//! A [`Context`] has the windows that go along with a question, as text. [`Context::named`] also gives
//! the things in them short [`Names`], and a [`Reader`] finds those in the answer. [`with_input`] does
//! for a text from a pipe or a file what a [`Context`] does for windows. The lines around such a text
//! have the [`Code`] of the conversation. A model that can call [`Tools`] gets no windows with the
//! question: it asks for what it needs, and [`Looking`] has the question until it answers.
//!
//! ```
//! use sumi_ai::fake::Fake;
//! use sumi_ai::{Conversation, Models, Piece, Stop, To};
//!
//! fn answer(models: &impl Models, question: &str) -> sumi_ai::Result<String> {
//!     let mut conversation = Conversation::default();
//!     conversation.user(question);
//!     let mut answer = String::new();
//!     for piece in models.ask(To::Default, &conversation, &Stop::new())? {
//!         if let Piece::Text(text) = piece? {
//!             answer.push_str(&text);
//!         }
//!     }
//!     Ok(answer)
//! }
//!
//! let models = Fake::new().answers(vec![
//!     Ok(Piece::Text("Blue light scatters most.".into())),
//!     Ok(Piece::End { cut_short: false }),
//! ]);
//! assert_eq!(answer(&models, "Why is the sky blue?")?, "Blue light scatters most.");
//! # Ok::<(), sumi_ai::Error>(())
//! ```
//!
//! Linking this crate gives no access to a model. A program has it only if `/svc/llm` is in
//! its view.

mod code;
mod context;
mod conversation;
mod csv;
mod error;
pub mod fake;
mod found;
mod input;
mod itself;
mod kept;
mod looking;
mod names;
mod numbers;
mod reply;
mod seen;
mod service;
mod stop;
mod tools;

use std::fmt;
use std::iter::FusedIterator;

use sumi_proto::llm::{NAME_MAX, PLACE_MAX};

pub use code::{Code, Hiding, random};
pub use context::{Context, RULES, RULES_FOR_INPUT, RULES_WITH_NAMES, Rules, Seen};
pub use conversation::{Conversation, Entry};
pub use csv::{Offer, SAID_NO, csv, offer};
pub use error::{Error, Result};
pub use found::Tables;
pub use input::{visible, with_input};
pub use itself::{About, Date, NAME, itself, now};
pub use kept::{Kept, KeptRows};
pub use looking::{Ended, Listed, Looking, Next, Outcome, list};
pub use names::{Names, Target};
pub use numbers::{unfounded, unfounded_in_part};
pub use reply::{Reader, Reply, Span, What, read};
pub use seen::{look, why};
pub use service::Service;
pub use stop::Stop;
pub use sumi_proto::llm::{Call, Role, Tool};
pub use tools::{Filter, FindRequest, Name, Request, SaveRequest, Tools};

/// The computer a model runs on, with the name that the administrator gave it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Place {
    /// This one: what is asked does not leave it.
    ThisComputer(String),
    /// Another.
    Another(String),
}

impl Place {
    /// The administrator's name for the computer. Show the place itself, and not only this name: a
    /// name does not tell whether the question leaves this computer.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Place::ThisComputer(name) | Place::Another(name) => name,
        }
    }
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Place::ThisComputer(_) => f.write_str("this computer"),
            Place::Another(name) => write!(f, "another computer ({name})"),
        }
    }
}

/// A model that can be asked. Take it from a [`Listing`], and give the same one to
/// [`To::Announced`]: it also knows, without telling, which server the list meant. So two that read
/// the same can be different.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    /// What [`Models::ask`] calls it.
    pub name: String,
    /// Where it runs, and so where a question to it goes.
    pub place: Place,
    /// A question that names no model goes to this one. At most one of a list is the default.
    pub default: bool,
    /// The service's [`mark`](sumi_proto::llm::Model::mark), or 0 if it is not from there.
    mark: u64,
    tools: bool,
    called: Option<String>,
}

impl Model {
    /// One for a [`Fake`](fake::Fake). [`Service`] knows no server for it, and refuses it as
    /// [`To::Announced`] with [`Error::PlaceChanged`].
    #[must_use]
    pub fn new(name: impl Into<String>, place: Place, default: bool) -> Model {
        Model {
            name: name.into(),
            place,
            default,
            mark: 0,
            tools: false,
            called: None,
        }
    }

    /// Whether it can call tools, as the administrator says. Only then
    /// [`offer`](Conversation::offer) it some.
    #[must_use]
    pub fn tools(&self) -> bool {
        self.tools
    }

    /// What the model itself is called, such as `Qwen3.8 27B`, if the administrator says it. The
    /// [`name`](Model::name) is only a word to ask it by.
    #[must_use]
    pub fn called(&self) -> Option<&str> {
        self.called.as_deref()
    }

    /// Stands for the server and the model there, for a program that has to know in a later run
    /// whether it is still the same: compare it with the one from before, next to the name and the
    /// place. It is another one after the service was started again too, and tells nothing else.
    #[must_use]
    pub fn mark(&self) -> u64 {
        self.mark
    }
}

/// What [`Models::list`] has: everything on the administrator's list, and what is wrong with it.
/// The reasons are for a person to read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Listing {
    /// The models that can be asked.
    pub models: Vec<Model>,
    /// The entries that cannot be asked: the name of each, and why. The reason stands on its own.
    /// It says which entry it is about.
    pub unusable: Vec<(String, String)>,
    /// What is wrong with the list as a whole, or with its default.
    pub trouble: Option<String>,
}

/// Whom a question goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum To<'a> {
    /// The default model, whichever that is when the question arrives.
    Default,
    /// The model with this name, wherever it runs by then.
    Named(&'a str),
    /// This model, at the place that the person was told. If it is at another one by then, or
    /// another server or model stands behind the same words, the question is refused with
    /// [`Error::PlaceChanged`] and goes nowhere. Use this one whenever a person saw where the
    /// question goes, and with the very [`Model`] that they saw.
    Announced(&'a Model),
}

impl<'a> To<'a> {
    /// The name that the question carries, if any.
    fn name(self) -> Option<&'a str> {
        match self {
            To::Default => None,
            To::Named(name) => Some(name),
            To::Announced(model) => Some(&model.name),
        }
    }
}

/// A piece of an answer.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Piece {
    /// The next part of the text.
    Text(String),
    /// The model is working and has no more text yet. It may come before the text and within it.
    Thinking,
    /// The model calls a tool. Calls come after the text, and only if the conversation has an
    /// [`offer`](Conversation::offer). Nobody has checked them: read one with [`Request::read`].
    Call(Call),
    /// The model tried to call a tool, and nobody can read the call.
    BrokenCall,
    /// The answer is over.
    End {
        /// It stopped at a limit, not where the model meant to.
        cut_short: bool,
    },
}

/// The pieces of one answer, as they come. Reading one waits until the model has it.
///
/// The last is [`Piece::End`] or an error, and after it comes `None`. Dropping the answer
/// before that cancels the question.
///
/// Another thread ends it with the [`Stop`] that the question was asked with, whether a read waits
/// or not. That cancels the question at once, and the answer is over with [`Error::Stopped`].
pub struct Answer {
    /// `None` when the answer is over: the connection closes then, not when the caller is done
    /// with this value.
    pieces: Option<Pieces>,
    stop: Stop,
}

/// Where the pieces come from. It ends early only if the model service went away.
type Pieces = Box<dyn Iterator<Item = Result<Piece>> + Send>;

impl Answer {
    /// Reading `pieces` may wait only as long as `stop` is not stopped.
    fn new(pieces: impl Iterator<Item = Result<Piece>> + Send + 'static, stop: &Stop) -> Answer {
        Answer {
            pieces: Some(Box::new(pieces)),
            stop: stop.clone(),
        }
    }
}

impl Iterator for Answer {
    type Item = Result<Piece>;

    fn next(&mut self) -> Option<Result<Piece>> {
        let pieces = self.pieces.as_mut()?;
        // A piece that came with the stop is given. After it nothing more is read.
        let piece = self.stop.check().and_then(|()| {
            let piece = pieces.next().unwrap_or(Err(Error::Gone));
            piece.map_err(|why| self.stop.reason(why))
        });
        if matches!(piece, Ok(Piece::End { .. }) | Err(_)) {
            self.pieces = None;
        }
        Some(piece)
    }
}

impl FusedIterator for Answer {}

impl fmt::Debug for Answer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Answer")
            .field("over", &self.pieces.is_none())
            .finish_non_exhaustive()
    }
}

/// Something that has models to ask: [`Service`], or [`Fake`](fake::Fake) in a test.
pub trait Models {
    /// The models there are, and why the others on the administrator's list cannot be asked.
    ///
    /// # Errors
    ///
    /// [`Error::NoService`], or what went wrong with the service.
    fn list(&self) -> Result<Listing>;

    /// Asks a model to go on with `conversation`. It returns once the question is taken: a model
    /// that cannot be reached is an error of the [`Answer`].
    ///
    /// `stop` ends it, from now on until the answer is over. A program that never stops a question
    /// gives `&Stop::new()`.
    ///
    /// A user has two answers at a time, over all programs. An answer that is dropped or stopped
    /// makes room for the next question. After several, one soon after the other, expect
    /// [`Error::Busy`] until the service is done with them.
    ///
    /// # Errors
    ///
    /// Before anything is sent: [`Error::Empty`], [`Error::TooLong`], [`Error::UnknownModel`] for a
    /// name that no model can have, [`Error::PlaceChanged`] for a place that none can have, and
    /// [`Error::Stopped`] if `stop` was stopped already. Then [`Error::NoService`],
    /// [`Error::UnknownModel`], [`Error::NoModel`], [`Error::PlaceChanged`], [`Error::Busy`],
    /// [`Error::Stopped`], or what went wrong with the service.
    fn ask(&self, to: To<'_>, conversation: &Conversation, stop: &Stop) -> Result<Answer>;
}

/// The errors of [`Models::ask`] that need no service to find.
fn check(to: To<'_>, conversation: &Conversation) -> Result<()> {
    if let Some(name) = to.name()
        // The protocol takes an empty name for the default, which was not asked for.
        && (name.is_empty() || name.len() > NAME_MAX)
    {
        return Err(Error::UnknownModel(name.into()));
    }
    if let To::Announced(model) = to
        // No model on the list has such a place.
        && (model.place.name().is_empty() || model.place.name().len() > PLACE_MAX)
    {
        return Err(Error::PlaceChanged);
    }
    if conversation.turns().next().is_none() {
        return Err(Error::Empty);
    }
    if !conversation.fits() {
        return Err(Error::TooLong);
    }
    Ok(())
}

/// Compiles and runs the examples of the README with the tests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;

#[cfg(test)]
mod tests {
    use super::*;

    fn text(text: &str) -> Result<Piece> {
        Ok(Piece::Text(text.into()))
    }

    const END: Result<Piece> = Ok(Piece::End { cut_short: false });

    #[test]
    fn an_answer_ends_once() {
        // Whatever would come after the end, or after an error, is not given.
        let mut answer = Answer::new(vec![text("a"), END, text("b")].into_iter(), &Stop::new());
        assert_eq!(answer.next(), Some(text("a")));
        assert_eq!(answer.next(), Some(END));
        assert_eq!(answer.next(), None);
        assert_eq!(answer.next(), None);

        let mut answer = Answer::new(vec![Err(Error::Busy), text("b")].into_iter(), &Stop::new());
        assert_eq!(answer.next(), Some(Err(Error::Busy)));
        assert_eq!(answer.next(), None);
    }

    #[test]
    fn an_answer_without_an_end_is_gone() {
        let mut answer = Answer::new(vec![text("a")].into_iter(), &Stop::new());
        assert_eq!(answer.next(), Some(text("a")));
        assert_eq!(answer.next(), Some(Err(Error::Gone)));
        assert_eq!(answer.next(), None);
    }

    #[test]
    fn a_place_reads_as_a_person_says_it() {
        let (here, other) = (
            Place::ThisComputer("Sumi".into()),
            Place::Another("My Mac".into()),
        );
        assert_eq!(here.to_string(), "this computer");
        assert_eq!(other.to_string(), "another computer (My Mac)");
        assert_eq!((here.name(), other.name()), ("Sumi", "My Mac"));
    }

    #[test]
    fn a_question_is_checked_before_it_is_sent() {
        let mut conversation = Conversation::default();
        assert_eq!(check(To::Default, &conversation), Err(Error::Empty));
        conversation.user("hi");
        assert_eq!(check(To::Default, &conversation), Ok(()));
        assert_eq!(check(To::Named("mac"), &conversation), Ok(()));
        let model = |name: &str, place: &str| Model::new(name, Place::Another(place.into()), false);
        let mac = model("mac", &"p".repeat(PLACE_MAX));
        assert_eq!(check(To::Announced(&mac), &conversation), Ok(()));
        // An empty name would mean the default in the protocol.
        for name in ["", &"n".repeat(NAME_MAX + 1)] {
            let unknown = Err(Error::UnknownModel(name.into()));
            assert_eq!(check(To::Named(name), &conversation), unknown);
            let model = model(name, "My Mac");
            assert_eq!(check(To::Announced(&model), &conversation), unknown);
        }
        // No model is at such a place, so what the person was told is not so.
        for place in ["", &"p".repeat(PLACE_MAX + 1)] {
            let changed = Err(Error::PlaceChanged);
            let model = model("mac", place);
            assert_eq!(check(To::Announced(&model), &conversation), changed);
        }
        conversation.user("a".repeat(Conversation::MAX_BYTES));
        assert_eq!(check(To::Default, &conversation), Err(Error::TooLong));
    }

    /// A window stops from the thread that draws what another one reads.
    #[test]
    fn a_stop_and_an_answer_go_to_other_threads() {
        fn sendable<T: Send>() {}
        fn shared<T: Send + Sync>() {}
        sendable::<Answer>();
        shared::<Stop>();
    }
}
