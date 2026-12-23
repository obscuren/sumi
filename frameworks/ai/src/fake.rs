//! Models that answer from a script, for the tests of programs that use this framework.

use std::collections::VecDeque;
use std::iter;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::{Answer, Conversation, Error, Model, Models, Piece, Place, Result, check};

/// [`Models`] from a script. It works on every system and needs no service.
///
/// Each question takes the next script of [`answers`](Fake::answers), whichever model it names.
/// If the first thing in the script is an error that the service gives instead of an answer,
/// such as [`Error::Busy`], then [`ask`](Models::ask) itself returns it. A script that stops
/// without [`Piece::End`] or an error is a service that went away: [`Error::Gone`].
///
/// A question without a script gets [`Error::UnknownModel`] or [`Error::NoModel`] where the
/// service would give it, and otherwise an answer that is only [`Error::Failed`].
///
/// Unlike the service, it lets a program hold two answers at once. Script an [`Error::Busy`] to
/// test what the program does then.
#[derive(Debug)]
pub struct Fake {
    models: Vec<Model>,
    list_fails: Option<Error>,
    /// Behind a lock because asking takes `&self`. An [`Answer`] owns its script, so nothing
    /// holds the lock while one is read.
    state: Mutex<State>,
    /// Shared with the answers, which outlive no borrow of this.
    read: Arc<AtomicUsize>,
}

#[derive(Debug, Default)]
struct State {
    scripts: VecDeque<Vec<Result<Piece>>>,
    /// The model that was named, and the conversation.
    asked: Vec<(Option<String>, Conversation)>,
}

impl Fake {
    /// One model, "fake", on this computer. It is the default.
    #[must_use]
    pub fn new() -> Fake {
        Fake {
            models: vec![Model {
                name: "fake".into(),
                place: Place::ThisComputer,
                default: true,
            }],
            list_fails: None,
            state: Mutex::default(),
            read: Arc::default(),
        }
    }

    /// Has these models instead.
    #[must_use]
    pub fn with_models(mut self, models: Vec<Model>) -> Fake {
        self.models = models;
        self
    }

    /// Gives this error whenever it is asked for its models. Questions go on as before.
    #[must_use]
    pub fn list_fails(mut self, error: Error) -> Fake {
        self.list_fails = Some(error);
        self
    }

    /// The answer to the next question that has none yet.
    #[must_use]
    pub fn answers(self, pieces: Vec<Result<Piece>>) -> Fake {
        self.state().scripts.push_back(pieces);
        self
    }

    /// The questions that were asked, oldest first. One that is refused before it is sent, such
    /// as one that is too long, is not among them.
    #[must_use]
    pub fn asked(&self) -> Vec<Conversation> {
        let state = self.state();
        state.asked.iter().map(|(_, c)| c.clone()).collect()
    }

    /// The model that each question of [`asked`](Fake::asked) named, `None` for the default.
    #[must_use]
    pub fn asked_models(&self) -> Vec<Option<String>> {
        let state = self.state();
        state.asked.iter().map(|(model, _)| model.clone()).collect()
    }

    /// How many pieces, errors included, have been read from all its answers so far. It tells
    /// a program that shows each piece as it comes from one that collects them first.
    #[must_use]
    pub fn pieces_read(&self) -> usize {
        // Relaxed: it is only a count.
        self.read.load(Ordering::Relaxed)
    }

    /// An answer that gives `pieces`, and counts the ones that are read.
    fn answer(&self, pieces: impl Iterator<Item = Result<Piece>> + Send + 'static) -> Answer {
        let read = Arc::clone(&self.read);
        Answer::new(pieces.inspect(move |_| {
            read.fetch_add(1, Ordering::Relaxed);
        }))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        // A panic elsewhere in a test must not hide behind one here.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What the service says to a question for a model that it does not have.
    fn find(&self, model: Option<&str>) -> Result<()> {
        let found = self.models.iter().any(|m| match model {
            Some(name) => m.name == name,
            None => m.default,
        });
        if found {
            return Ok(());
        }
        Err(model.map_or(Error::NoModel, |name| Error::UnknownModel(name.into())))
    }
}

impl Default for Fake {
    fn default() -> Fake {
        Fake::new()
    }
}

impl Models for Fake {
    fn list(&self) -> Result<Vec<Model>> {
        self.list_fails.clone().map_or(Ok(self.models.clone()), Err)
    }

    fn ask(&self, model: Option<&str>, conversation: &Conversation) -> Result<Answer> {
        check(model, conversation)?;
        let mut state = self.state();
        let named = model.map(str::to_owned);
        state.asked.push((named, conversation.clone()));
        let Some(script) = state.scripts.pop_front() else {
            self.find(model)?;
            let why = "the fake model has no answer to this question";
            return Ok(self.answer(iter::once(Err(Error::Failed(why.into())))));
        };
        match script.first() {
            // These two can also end an answer that has begun.
            Some(Err(Error::Failed(_) | Error::Gone)) | Some(Ok(_)) | None => {
                Ok(self.answer(script.into_iter()))
            }
            Some(Err(error)) => Err(error.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question(text: &str) -> Conversation {
        let mut c = Conversation::default();
        c.user(text);
        c
    }

    fn text(text: &str) -> Result<Piece> {
        Ok(Piece::Text(text.into()))
    }

    const END: Result<Piece> = Ok(Piece::End { cut_short: false });

    #[test]
    fn the_fake_records_what_was_asked() {
        let fake = Fake::new()
            .answers(vec![text("a"), END])
            .answers(vec![text("b"), END]);
        assert!(fake.asked().is_empty());
        let mut first = fake.ask(None, &question("one")).unwrap();
        assert_eq!(first.next(), Some(text("a")));
        // While the first answer is being read.
        assert_eq!(fake.asked(), [question("one")]);
        let second = fake.ask(Some("fake"), &question("two")).unwrap();
        assert_eq!(second.collect::<Vec<_>>(), [text("b"), END]);
        assert_eq!(first.collect::<Vec<_>>(), [END]);
        assert_eq!(fake.asked(), [question("one"), question("two")]);
        assert_eq!(fake.asked_models(), [None, Some("fake".to_owned())]);
    }

    #[test]
    fn it_counts_the_pieces_as_they_are_read() {
        let fake = Fake::new().answers(vec![text("a"), END, text("never")]);
        let q = question("one");
        let mut answer = fake.ask(None, &q).unwrap();
        assert_eq!(fake.pieces_read(), 0);
        assert_eq!(answer.next(), Some(text("a")));
        assert_eq!(fake.pieces_read(), 1);
        assert_eq!(answer.by_ref().count(), 1);
        assert_eq!(fake.pieces_read(), 2);
        // The answer that a question without a script gets counts too.
        fake.ask(None, &q).unwrap().for_each(drop);
        assert_eq!(fake.pieces_read(), 3);
    }

    #[test]
    fn the_list_can_fail_on_its_own() {
        let fake = Fake::new().list_fails(Error::NoService).answers(vec![END]);
        assert_eq!(fake.list(), Err(Error::NoService));
        assert_eq!(fake.list(), Err(Error::NoService));
        assert!(fake.ask(None, &question("one")).is_ok());
    }

    #[test]
    fn a_question_that_is_never_sent_is_not_recorded() {
        let fake = Fake::new().answers(vec![END]);
        let long = question(&"a".repeat(Conversation::MAX_BYTES + 1));
        assert_eq!(fake.ask(None, &long).unwrap_err(), Error::TooLong);
        let empty = Conversation::default();
        assert_eq!(fake.ask(None, &empty).unwrap_err(), Error::Empty);
        assert!(fake.asked().is_empty());
        // The script is still there for the next.
        assert!(fake.ask(None, &question("one")).is_ok());
    }

    #[test]
    fn errors_come_where_the_service_gives_them() {
        let failed = || Error::Failed("cannot reach My Mac".into());
        let fake = Fake::new()
            .answers(vec![Err(Error::Busy)])
            .answers(vec![Err(failed())])
            .answers(vec![text("a"), Err(Error::Gone)]);
        let q = question("one");
        assert_eq!(fake.ask(None, &q).unwrap_err(), Error::Busy);
        // A model that the list leaves out can still have a reason to give.
        let answer = fake.ask(Some("broken"), &q).unwrap();
        assert_eq!(answer.collect::<Vec<_>>(), [Err(failed())]);
        let answer = fake.ask(None, &q).unwrap();
        assert_eq!(answer.collect::<Vec<_>>(), [text("a"), Err(Error::Gone)]);
        assert_eq!(fake.asked().len(), 3);
    }

    #[test]
    fn without_a_script_it_refuses_as_the_service_does() {
        let q = question("one");
        let fake = Fake::new();
        let unknown = Error::UnknownModel("mac".into());
        assert_eq!(fake.ask(Some("mac"), &q).unwrap_err(), unknown);
        let answer: Vec<_> = fake.ask(None, &q).unwrap().collect();
        assert!(matches!(answer[..], [Err(Error::Failed(_))]), "{answer:?}");

        let fake = Fake::new().with_models(vec![]);
        assert_eq!(fake.list(), Ok(vec![]));
        assert_eq!(fake.ask(None, &q).unwrap_err(), Error::NoModel);
    }
}
