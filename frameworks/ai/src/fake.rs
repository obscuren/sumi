//! Models that answer from a script, for the tests of programs that use this framework.

use std::collections::VecDeque;
use std::iter;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;

use crate::{
    Answer, Conversation, Error, Listing, Model, Models, Piece, Place, Result, Stop, To, check,
};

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
/// Two things that the service does come only from a script: it has no limit on how many answers
/// are held at once ([`Error::Busy`]), and it does not compare the model of
/// [`To::Announced`] with its own ([`Error::PlaceChanged`]).
#[derive(Debug)]
pub struct Fake {
    listing: Listing,
    list_fails: Option<Error>,
    tools: bool,
    /// Behind a lock because asking takes `&self`. An [`Answer`] owns its script, so nothing
    /// holds the lock while one is read.
    state: Mutex<State>,
    /// Shared with the answers, which do not borrow this.
    read: Arc<AtomicUsize>,
}

#[derive(Debug, Default)]
struct State {
    scripts: VecDeque<Script>,
    asked: Vec<Asked>,
}

#[derive(Debug)]
struct Script {
    pieces: Vec<Result<Piece>>,
    /// After the pieces it waits, and does not end.
    waits: bool,
}

/// A question, as it was asked.
#[derive(Debug)]
struct Asked {
    model: Option<String>,
    announced: Option<Place>,
    conversation: Conversation,
}

/// The same words as in `model`, but another server behind them, as after the administrator changed
/// its address: the two are not equal. A program has to show the person a model again that it gets
/// in place of an equal looking one, and this is for the test of that. [`Service`](crate::Service)
/// refuses it as [`To::Announced`] with [`Error::PlaceChanged`].
#[must_use]
pub fn another_server(model: &Model) -> Model {
    Model {
        // The service's marks are hashes, so the next number is no other one of its marks.
        mark: model.mark.wrapping_add(1),
        ..model.clone()
    }
}

impl Fake {
    /// One model, "fake", on this computer. It is the default.
    #[must_use]
    pub fn new() -> Fake {
        Fake {
            listing: Listing {
                models: vec![Model::new("fake", Place::ThisComputer("Sumi".into()), true)],
                ..Listing::default()
            },
            list_fails: None,
            tools: false,
            state: Mutex::default(),
            read: Arc::default(),
        }
    }

    /// Has these models instead.
    #[must_use]
    pub fn with_models(mut self, models: Vec<Model>) -> Fake {
        self.listing.models = models;
        self
    }

    /// All its models can call tools: [`Model::tools`]. Their calls come from the script, as
    /// [`Piece::Call`].
    #[must_use]
    pub fn with_tools(mut self) -> Fake {
        self.tools = true;
        self
    }

    /// Also lists an entry that cannot be asked. As the service's, `why` says which entry it is
    /// about.
    #[must_use]
    pub fn with_unusable(mut self, name: impl Into<String>, why: impl Into<String>) -> Fake {
        self.listing.unusable.push((name.into(), why.into()));
        self
    }

    /// Lists its models with this [`trouble`](Listing::trouble).
    #[must_use]
    pub fn with_trouble(mut self, why: impl Into<String>) -> Fake {
        self.listing.trouble = Some(why.into());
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
        self.script(pieces, false)
    }

    /// As [`answers`](Fake::answers), but after `pieces` the model says nothing more: the next read
    /// waits until the question is stopped. With a program that does not stop it, that is for ever.
    #[must_use]
    pub fn answers_then_waits(self, pieces: Vec<Result<Piece>>) -> Fake {
        self.script(pieces, true)
    }

    fn script(self, pieces: Vec<Result<Piece>>, waits: bool) -> Fake {
        self.state().scripts.push_back(Script { pieces, waits });
        self
    }

    /// The questions that were asked, oldest first. One that is refused before it is sent, such
    /// as one that is too long or already stopped, is not among them.
    #[must_use]
    pub fn asked(&self) -> Vec<Conversation> {
        let state = self.state();
        state.asked.iter().map(|q| q.conversation.clone()).collect()
    }

    /// The model that each question of [`asked`](Fake::asked) named, `None` for the default.
    #[must_use]
    pub fn asked_models(&self) -> Vec<Option<String>> {
        let state = self.state();
        state.asked.iter().map(|q| q.model.clone()).collect()
    }

    /// The place that each question of [`asked`](Fake::asked) announced, `None` if it was not
    /// [`To::Announced`].
    #[must_use]
    pub fn asked_places(&self) -> Vec<Option<Place>> {
        let state = self.state();
        state.asked.iter().map(|q| q.announced.clone()).collect()
    }

    /// How many pieces of its scripts have been read from all its answers so far. It tells a
    /// program that shows each piece as it comes from one that collects them first.
    #[must_use]
    pub fn pieces_read(&self) -> usize {
        // Relaxed: it is only a count.
        self.read.load(Ordering::Relaxed)
    }

    /// An answer that gives `pieces`, and counts the ones that are read.
    fn answer(
        &self,
        pieces: impl Iterator<Item = Result<Piece>> + Send + 'static,
        stop: &Stop,
    ) -> Answer {
        let read = Arc::clone(&self.read);
        let pieces = pieces.inspect(move |_| {
            read.fetch_add(1, Ordering::Relaxed);
        });
        Answer::new(pieces, stop)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        // A panic elsewhere in a test must not hide behind one here.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What the service says to a question for a model that it does not have.
    fn find(&self, model: Option<&str>) -> Result<()> {
        let found = self.listing.models.iter().any(|m| match model {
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
    fn list(&self) -> Result<Listing> {
        if let Some(error) = &self.list_fails {
            return Err(error.clone());
        }
        let mut listing = self.listing.clone();
        for model in &mut listing.models {
            model.tools |= self.tools;
        }
        Ok(listing)
    }

    fn ask(&self, to: To<'_>, conversation: &Conversation, stop: &Stop) -> Result<Answer> {
        check(to, conversation)?;
        stop.check()?;
        let mut state = self.state();
        state.asked.push(Asked {
            model: to.name().map(str::to_owned),
            announced: match to {
                To::Announced(model) => Some(model.place.clone()),
                _ => None,
            },
            conversation: conversation.clone(),
        });
        let Some(script) = state.scripts.pop_front() else {
            self.find(to.name())?;
            let why = "the fake model has no answer to this question";
            return Ok(self.answer(iter::once(Err(Error::Failed(why.into()))), stop));
        };
        match script.pieces.first() {
            // These two can also end an answer that has begun.
            Some(Err(Error::Failed(_) | Error::Gone)) | Some(Ok(_)) | None => {
                let its = stop.clone();
                let silence = iter::from_fn(move || {
                    if script.waits {
                        wait_for(&its);
                    }
                    None
                });
                Ok(self.answer(script.pieces.into_iter().chain(silence), stop))
            }
            Some(Err(error)) => Err(error.clone()),
        }
    }
}

/// Waits until `stop` is stopped.
fn wait_for(stop: &Stop) {
    let waits = thread::current();
    let _held = stop.hold(move || waits.unpark());
    while !stop.stopped() {
        thread::park();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Barrier;
    use std::sync::mpsc::channel;
    use std::time::Duration;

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
        let mut first = fake
            .ask(To::Default, &question("one"), &Stop::new())
            .unwrap();
        assert_eq!(first.next(), Some(text("a")));
        // While the first answer is being read.
        assert_eq!(fake.asked(), [question("one")]);
        let second = fake
            .ask(To::Named("fake"), &question("two"), &Stop::new())
            .unwrap();
        assert_eq!(second.collect::<Vec<_>>(), [text("b"), END]);
        assert_eq!(first.collect::<Vec<_>>(), [END]);
        assert_eq!(fake.asked(), [question("one"), question("two")]);
        assert_eq!(fake.asked_models(), [None, Some("fake".to_owned())]);
    }

    #[test]
    fn its_models_can_have_tools() {
        let model = |name: &str| Model::new(name, Place::ThisComputer("Sumi".into()), false);
        let tools = |fake: &Fake| {
            let models = fake.list().unwrap().models;
            models.iter().map(Model::tools).collect::<Vec<_>>()
        };
        assert_eq!(tools(&Fake::new()), [false]);
        assert_eq!(tools(&Fake::new().with_tools()), [true]);
        let both = vec![model("a"), model("b")];
        assert_eq!(
            tools(&Fake::new().with_tools().with_models(both)),
            [true, true]
        );
    }

    #[test]
    fn it_counts_the_pieces_as_they_are_read() {
        let fake = Fake::new().answers(vec![text("a"), END, text("never")]);
        let q = question("one");
        let mut answer = fake.ask(To::Default, &q, &Stop::new()).unwrap();
        assert_eq!(fake.pieces_read(), 0);
        assert_eq!(answer.next(), Some(text("a")));
        assert_eq!(fake.pieces_read(), 1);
        assert_eq!(answer.by_ref().count(), 1);
        assert_eq!(fake.pieces_read(), 2);
        // The answer that a question without a script gets counts too.
        fake.ask(To::Default, &q, &Stop::new())
            .unwrap()
            .for_each(drop);
        assert_eq!(fake.pieces_read(), 3);
    }

    #[test]
    fn the_list_can_fail_on_its_own() {
        let fake = Fake::new().list_fails(Error::NoService).answers(vec![END]);
        assert_eq!(fake.list(), Err(Error::NoService));
        assert_eq!(fake.list(), Err(Error::NoService));
        assert!(
            fake.ask(To::Default, &question("one"), &Stop::new())
                .is_ok()
        );
    }

    #[test]
    fn a_question_that_is_never_sent_is_not_recorded() {
        let fake = Fake::new().answers(vec![END]);
        let long = question(&"a".repeat(Conversation::MAX_BYTES + 1));
        assert_eq!(
            fake.ask(To::Default, &long, &Stop::new()).unwrap_err(),
            Error::TooLong
        );
        let empty = Conversation::default();
        assert_eq!(
            fake.ask(To::Default, &empty, &Stop::new()).unwrap_err(),
            Error::Empty
        );
        assert!(fake.asked().is_empty());
        // The script is still there for the next.
        assert!(
            fake.ask(To::Default, &question("one"), &Stop::new())
                .is_ok()
        );
    }

    #[test]
    fn errors_come_where_the_service_gives_them() {
        let failed = || Error::Failed("cannot reach My Mac".into());
        let fake = Fake::new()
            .answers(vec![Err(Error::Busy)])
            .answers(vec![Err(failed())])
            .answers(vec![text("a"), Err(Error::Gone)]);
        let q = question("one");
        assert_eq!(
            fake.ask(To::Default, &q, &Stop::new()).unwrap_err(),
            Error::Busy
        );
        // A model that the list leaves out can still have a reason to give.
        let answer = fake.ask(To::Named("broken"), &q, &Stop::new()).unwrap();
        assert_eq!(answer.collect::<Vec<_>>(), [Err(failed())]);
        let answer = fake.ask(To::Default, &q, &Stop::new()).unwrap();
        assert_eq!(answer.collect::<Vec<_>>(), [text("a"), Err(Error::Gone)]);
        assert_eq!(fake.asked().len(), 3);
    }

    #[test]
    fn without_a_script_it_refuses_as_the_service_does() {
        let q = question("one");
        let fake = Fake::new();
        let unknown = Error::UnknownModel("mac".into());
        assert_eq!(
            fake.ask(To::Named("mac"), &q, &Stop::new()).unwrap_err(),
            unknown
        );
        let answer: Vec<_> = fake.ask(To::Default, &q, &Stop::new()).unwrap().collect();
        assert!(matches!(answer[..], [Err(Error::Failed(_))]), "{answer:?}");

        let fake = Fake::new().with_models(vec![]);
        assert_eq!(fake.list(), Ok(Listing::default()));
        assert_eq!(
            fake.ask(To::Default, &q, &Stop::new()).unwrap_err(),
            Error::NoModel
        );
    }

    #[test]
    fn it_lists_what_cannot_be_asked() {
        let why = "bad: address is missing";
        let fake = Fake::new()
            .with_models(vec![])
            .with_unusable("bad", why)
            .with_trouble("the default model, bad, cannot be used");
        let list = fake.list().unwrap();
        assert_eq!(list.models, []);
        assert_eq!(list.unusable, [("bad".to_owned(), why.to_owned())]);
        let trouble = Some("the default model, bad, cannot be used");
        assert_eq!(list.trouble.as_deref(), trouble);
    }

    #[test]
    fn it_records_the_place_that_was_announced() {
        let fake = Fake::new()
            .answers(vec![END])
            .answers(vec![Err(Error::PlaceChanged)]);
        let model = &fake.list().unwrap().models[0];
        let q = question("one");
        assert!(fake.ask(To::Named("fake"), &q, &Stop::new()).is_ok());
        let changed = fake.ask(To::Announced(model), &q, &Stop::new());
        assert_eq!(changed.unwrap_err(), Error::PlaceChanged);
        assert_eq!(fake.asked_places(), [None, Some(model.place.clone())]);
        assert_eq!(
            fake.asked_models(),
            [Some("fake".into()), Some("fake".into())]
        );
    }

    /// The result of `f` on another thread, once `stop` was stopped here. It fails if that takes
    /// long.
    fn stopped<T: Send + 'static>(stop: &Stop, f: impl FnOnce() -> T + Send + 'static) -> T {
        let (done, result) = channel();
        thread::spawn(move || done.send(f()).unwrap());
        // Most often the thread waits by then. If not, it has to work all the same.
        thread::sleep(Duration::from_millis(20));
        stop.stop();
        result
            .recv_timeout(Duration::from_secs(10))
            .expect("it still waits")
    }

    #[test]
    fn stop_ends_a_waiting_read_from_another_thread() {
        let fake = Fake::new().answers_then_waits(vec![text("a")]);
        let stop = Stop::new();
        let mut answer = fake.ask(To::Default, &question("one"), &stop).unwrap();
        assert_eq!(answer.next(), Some(text("a")));
        let read = stopped(&stop, move || (answer.next(), answer.next()));
        assert_eq!(read, (Some(Err(Error::Stopped)), None));
        // The wait was no piece.
        assert_eq!(fake.pieces_read(), 1);
    }

    #[test]
    fn stop_before_the_question_sends_nothing() {
        let fake = Fake::new().answers(vec![END]);
        let stop = Stop::new();
        stop.stop();
        let refused = fake.ask(To::Default, &question("one"), &stop);
        assert_eq!(refused.unwrap_err(), Error::Stopped);
        assert!(fake.asked().is_empty());
        // The next question has a `Stop` of its own, and the script is still there.
        assert!(
            fake.ask(To::Default, &question("two"), &Stop::new())
                .is_ok()
        );
    }

    #[test]
    fn a_stop_between_two_reads_ends_the_answer() {
        let fake = Fake::new().answers(vec![text("a"), text("b"), END]);
        let stop = Stop::new();
        let mut answer = fake.ask(To::Default, &question("one"), &stop).unwrap();
        assert_eq!(answer.next(), Some(text("a")));
        stop.stop();
        assert_eq!(answer.next(), Some(Err(Error::Stopped)));
        assert_eq!(answer.next(), None);
        assert_eq!(fake.pieces_read(), 1);
    }

    #[test]
    fn a_stop_after_the_end_does_nothing() {
        let fake = Fake::new().answers(vec![END]).answers(vec![text("a"), END]);
        let old = Stop::new();
        let mut answer = fake.ask(To::Default, &question("one"), &old).unwrap();
        assert_eq!(answer.next(), Some(END));
        old.stop();
        assert_eq!(answer.next(), None);
        // Nor does it reach the next question, and twice is as good as once.
        let next = fake.ask(To::Default, &question("two"), &Stop::new());
        old.stop();
        assert_eq!(next.unwrap().collect::<Vec<_>>(), [text("a"), END]);
    }

    /// Whichever comes first, the reader gets one of the two, and then nothing more.
    #[test]
    fn a_stop_at_the_moment_of_the_end() {
        for _ in 0..200 {
            let fake = Fake::new().answers(vec![END]);
            let stop = Stop::new();
            let mut answer = fake.ask(To::Default, &question("one"), &stop).unwrap();
            let both = Arc::new(Barrier::new(2));
            let its = Arc::clone(&both);
            let reader = thread::spawn(move || {
                its.wait();
                (answer.next(), answer.next())
            });
            both.wait();
            stop.stop();
            let (last, after) = reader.join().unwrap();
            assert!(
                [Some(END), Some(Err(Error::Stopped))].contains(&last),
                "{last:?}"
            );
            assert_eq!(after, None);
        }
    }

    #[test]
    fn another_server_has_the_same_words() {
        let model = Model::new("mac", Place::Another("My Mac".into()), true);
        let other = another_server(&model);
        assert_ne!(other, model);
        assert_eq!(
            (&other.name, &other.place, other.default),
            (&model.name, &model.place, model.default)
        );
        assert_ne!(another_server(&other), other);
    }

    #[test]
    fn a_stop_after_the_answer_was_dropped_does_nothing() {
        let fake = Fake::new().answers_then_waits(vec![]);
        let stop = Stop::new();
        drop(fake.ask(To::Default, &question("one"), &stop).unwrap());
        stop.stop();
        assert!(stop.stopped());
        assert_eq!(fake.pieces_read(), 0);
    }
}
