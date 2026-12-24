//! Asking a language model, for Sumi's own programs.
//!
//! A program keeps a [`Conversation`], gives it to something that implements [`Models`], and
//! reads the [`Answer`] piece by piece. [`Service`] asks the models that the administrator set
//! up, through the service `/svc/llm`. [`Fake`](fake::Fake) answers from a script, so that a
//! program can be tested on any system and without a model.
//!
//! ```
//! use sumi_ai::fake::Fake;
//! use sumi_ai::{Conversation, Models, Piece};
//!
//! fn answer(models: &impl Models, question: &str) -> sumi_ai::Result<String> {
//!     let mut conversation = Conversation::default();
//!     conversation.user(question);
//!     let mut answer = String::new();
//!     for piece in models.ask(None, &conversation)? {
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

mod conversation;
mod error;
pub mod fake;
mod service;

use std::fmt;
use std::iter::FusedIterator;

use sumi_proto::llm::NAME_MAX;

pub use conversation::Conversation;
pub use error::{Error, Result};
pub use service::Service;
pub use sumi_proto::llm::Role;

/// The computer a model runs on.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Place {
    /// This one: what is asked does not leave it.
    ThisComputer,
    /// Another, by the name that the administrator gave it.
    Another(String),
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Place::ThisComputer => f.write_str("this computer"),
            Place::Another(name) => write!(f, "another computer ({name})"),
        }
    }
}

/// A model that can be asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    /// What [`Models::ask`] calls it.
    pub name: String,
    /// Where it runs, and so where a question to it goes.
    pub place: Place,
    /// A question that names no model goes to this one. At most one of a list is the default.
    pub default: bool,
}

/// A piece of an answer.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Piece {
    /// The next part of the text.
    Text(String),
    /// The model is working and has no more text yet. It may come before the text and within it.
    Thinking,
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
/// While a read waits, no other thread can end it: the cancel comes after the read, when the
/// thread that reads drops the answer. A program with a Stop button needs more than that, and a
/// way to interrupt a read will come before the first such program.
pub struct Answer {
    /// `None` when the answer is over: the connection closes then, not when the caller is done
    /// with this value.
    pieces: Option<Pieces>,
}

/// Where the pieces come from. It ends early only if the model service went away.
type Pieces = Box<dyn Iterator<Item = Result<Piece>> + Send>;

impl Answer {
    fn new(pieces: impl Iterator<Item = Result<Piece>> + Send + 'static) -> Answer {
        Answer {
            pieces: Some(Box::new(pieces)),
        }
    }
}

impl Iterator for Answer {
    type Item = Result<Piece>;

    fn next(&mut self) -> Option<Result<Piece>> {
        let piece = self.pieces.as_mut()?.next().unwrap_or(Err(Error::Gone));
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
    /// The models there are.
    ///
    /// # Errors
    ///
    /// [`Error::NoService`], or what went wrong with the service.
    fn list(&self) -> Result<Vec<Model>>;

    /// Asks `model`, or the default, to go on with `conversation`. It returns once the question
    /// is taken: a model that cannot be reached is an error of the [`Answer`].
    ///
    /// A user has one answer at a time. Read or drop the last one before you ask again, and
    /// expect [`Error::Busy`] for a moment after dropping one that was not at its end.
    ///
    /// # Errors
    ///
    /// Before anything is sent: [`Error::Empty`], [`Error::TooLong`], and
    /// [`Error::UnknownModel`] for a name that no model can have. Then [`Error::NoService`],
    /// [`Error::UnknownModel`], [`Error::NoModel`], [`Error::Busy`], or what went wrong with the
    /// service.
    fn ask(&self, model: Option<&str>, conversation: &Conversation) -> Result<Answer>;
}

/// The errors of [`Models::ask`] that need no service to find.
fn check(model: Option<&str>, conversation: &Conversation) -> Result<()> {
    if let Some(name) = model
        // The protocol takes an empty name for the default, which was not asked for.
        && (name.is_empty() || name.len() > NAME_MAX)
    {
        return Err(Error::UnknownModel(name.into()));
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
        let mut answer = Answer::new(vec![text("a"), END, text("b")].into_iter());
        assert_eq!(answer.next(), Some(text("a")));
        assert_eq!(answer.next(), Some(END));
        assert_eq!(answer.next(), None);
        assert_eq!(answer.next(), None);

        let mut answer = Answer::new(vec![Err(Error::Busy), text("b")].into_iter());
        assert_eq!(answer.next(), Some(Err(Error::Busy)));
        assert_eq!(answer.next(), None);
    }

    #[test]
    fn an_answer_without_an_end_is_gone() {
        let mut answer = Answer::new(vec![text("a")].into_iter());
        assert_eq!(answer.next(), Some(text("a")));
        assert_eq!(answer.next(), Some(Err(Error::Gone)));
        assert_eq!(answer.next(), None);
    }

    #[test]
    fn a_place_reads_as_a_person_says_it() {
        assert_eq!(Place::ThisComputer.to_string(), "this computer");
        assert_eq!(
            Place::Another("My Mac".into()).to_string(),
            "another computer (My Mac)"
        );
    }

    #[test]
    fn a_question_is_checked_before_it_is_sent() {
        let mut conversation = Conversation::default();
        assert_eq!(check(None, &conversation), Err(Error::Empty));
        conversation.user("hi");
        assert_eq!(check(None, &conversation), Ok(()));
        assert_eq!(check(Some("mac"), &conversation), Ok(()));
        // An empty name would mean the default in the protocol.
        for name in ["", &"n".repeat(NAME_MAX + 1)] {
            let unknown = Error::UnknownModel(name.into());
            assert_eq!(check(Some(name), &conversation), Err(unknown));
        }
        conversation.user("a".repeat(Conversation::MAX_BYTES));
        assert_eq!(check(None, &conversation), Err(Error::TooLong));
    }
}
