//! What can go wrong, in words that a program can show to a person.

use std::fmt;

/// The result of asking.
pub type Result<T> = std::result::Result<T, Error>;

/// Why a question was not taken, or an answer did not come to its end.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// This program's view has no model service, or it is not running.
    NoService,
    /// The question named no model, and none is the default.
    NoModel,
    /// There is no model with this name.
    UnknownModel(String),
    /// Too much is being asked, by this user or by all together. It passes by waiting.
    ///
    /// The program's own questions count: a user has two answers at a time, and one whose
    /// [`Answer`](crate::Answer) is still held is among them. Several that were stopped or dropped
    /// shortly before can count too, until the service is done with them.
    Busy,
    /// The model may not be the one that the person was told of
    /// ([`To::Announced`](crate::To::Announced)): it has another place, or another server or model
    /// stands behind the same words. It also comes after the model service was started again, as
    /// that can no longer tell. No model got anything of the question. Ask for the models again, and
    /// show the place before you ask once more, also if it reads the same.
    PlaceChanged,
    /// The program stopped the question, with [`Stop`](crate::Stop).
    Stopped,
    /// The conversation has no turns.
    Empty,
    /// The conversation is longer than [`Conversation::MAX_BYTES`] or has too many turns.
    ///
    /// [`Conversation::MAX_BYTES`]: crate::Conversation::MAX_BYTES
    TooLong,
    /// The model or the way to it failed, in words for the person.
    Failed(String),
    /// The service went away in the middle.
    Gone,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NoService => f.write_str("there is no model service here"),
            Error::NoModel => f.write_str("there is no default model"),
            Error::UnknownModel(name) => write!(f, "there is no model called \"{name}\""),
            Error::Busy => f.write_str("the model service is busy; try again in a moment"),
            Error::PlaceChanged => {
                f.write_str("the model may have changed or moved; nothing was sent")
            }
            Error::Stopped => f.write_str("the question was stopped"),
            Error::Empty => f.write_str("there is no question"),
            Error::TooLong => f.write_str("the conversation is too long"),
            Error::Failed(why) => f.write_str(why),
            Error::Gone => f.write_str("the model service stopped in the middle"),
        }
    }
}

impl std::error::Error for Error {}
