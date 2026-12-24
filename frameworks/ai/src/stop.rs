//! Ending a question from another thread.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::{Error, Result};

/// Ends a question from anywhere in the program, also while a thread waits for its answer.
///
/// Make a new one for each question, give it to [`Models::ask`](crate::Models::ask), and keep a
/// clone where the person can stop it. Clones are the same `Stop`. Once stopped it stays so, and
/// a question that is asked with it then is not sent. So a stop that comes late never ends the
/// next question, which has a `Stop` of its own.
///
/// ```
/// use std::thread;
///
/// use sumi_ai::fake::Fake;
/// use sumi_ai::{Conversation, Error, Models, Piece, Stop, To};
///
/// let models = Fake::new().answers_then_waits(vec![Ok(Piece::Text("Well,".into()))]);
/// let mut conversation = Conversation::default();
/// conversation.user("Why is the sky blue?");
///
/// let stop = Stop::new();
/// let mut answer = models.ask(To::Default, &conversation, &stop)?;
/// assert_eq!(answer.next(), Some(Ok(Piece::Text("Well,".into()))));
/// // Nothing more comes, so this waits.
/// let reader = thread::spawn(move || answer.next());
/// stop.stop();
/// assert_eq!(reader.join().unwrap(), Some(Err(Error::Stopped)));
/// # Ok::<(), Error>(())
/// ```
#[derive(Clone, Default)]
pub struct Stop(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    stopped: bool,
    /// What the questions with this `Stop` have open now, each with how to close it.
    ///
    /// One rule for all: whoever takes an entry out closes it, and under the lock. So nothing is
    /// closed twice, and when [`Stop::stop`] returns nothing that was open is still being closed. No
    /// close waits for anything, or looks at a `Stop`.
    open: Vec<(u64, Close)>,
    /// The number of the next entry.
    next: u64,
}

/// Closes something, which ends every wait for it.
type Close = Box<dyn FnOnce() + Send>;

/// Something of a question that is open ([`Stop::hold`]). Dropping this closes it, unless the
/// [`Stop`] did.
pub(crate) struct Held {
    stop: Stop,
    entry: u64,
}

impl Drop for Held {
    fn drop(&mut self) {
        let mut state = self.stop.state();
        let at = state
            .open
            .iter()
            .position(|(entry, _)| *entry == self.entry);
        if let Some(at) = at {
            let (_, close) = state.open.swap_remove(at);
            close();
        }
    }
}

impl Stop {
    /// One that is not stopped.
    #[must_use]
    pub fn new() -> Stop {
        Stop::default()
    }

    /// Stops the question and closes its connection, whether a thread waits for the answer or not.
    /// One that waits gets [`Error::Stopped`] at once, and otherwise the next read does. This does
    /// not wait for that. Once it returns, the connection is closed and nothing more of the question
    /// is sent, also if another thread stopped or dropped it at the same moment.
    ///
    /// An answer that is over stays as it was, and stopping again does nothing. What was already
    /// sent cannot be taken back.
    pub fn stop(&self) {
        let mut state = self.state();
        state.stopped = true;
        for (_, close) in state.open.drain(..) {
            close();
        }
    }

    /// Whether [`stop`](Stop::stop) was called.
    #[must_use]
    pub fn stopped(&self) -> bool {
        self.state().stopped
    }

    /// An error once it is stopped.
    pub(crate) fn check(&self) -> Result<()> {
        if self.stopped() {
            return Err(Error::Stopped);
        }
        Ok(())
    }

    /// What to tell of a question that failed with `why`: a stop breaks off what is under way, and
    /// then that is the reason, however it looked.
    pub(crate) fn reason(&self, why: Error) -> Error {
        self.check().err().unwrap_or(why)
    }

    /// Has `close` called once: by [`stop`](Stop::stop), or when the [`Held`] is dropped if that
    /// comes first. It is called at once if this is stopped already, so no stop can be missed.
    pub(crate) fn hold(&self, close: impl FnOnce() + Send + 'static) -> Held {
        let mut state = self.state();
        let entry = state.next;
        state.next += 1;
        if state.stopped {
            close();
        } else {
            state.open.push((entry, Box::new(close)));
        }
        Held {
            stop: self.clone(),
            entry,
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        // Nothing panics while it holds this.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl fmt::Debug for Stop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Stop")
            .field("stopped", &self.stopped())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Barrier;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::{RecvTimeoutError, channel};
    use std::thread;
    use std::time::Duration;

    use super::*;

    /// Something to hold, which counts how often it was closed.
    #[derive(Clone, Default)]
    struct Count(Arc<AtomicUsize>);

    impl Count {
        fn held(&self, stop: &Stop) -> Held {
            let its = self.clone();
            stop.hold(move || {
                its.0.fetch_add(1, Ordering::Relaxed);
            })
        }

        fn get(&self) -> usize {
            self.0.load(Ordering::Relaxed)
        }
    }

    #[test]
    fn a_stop_closes_what_every_question_holds_once() {
        let (first, second) = (Count::default(), Count::default());
        let stop = Stop::new();
        let held = (first.held(&stop), second.held(&stop));
        assert_eq!((first.get(), second.get()), (0, 0));
        assert!(!stop.stopped());
        stop.clone().stop();
        assert!(stop.stopped());
        assert_eq!((first.get(), second.get()), (1, 1));
        stop.stop();
        drop(held);
        assert_eq!((first.get(), second.get()), (1, 1));
    }

    #[test]
    fn a_question_that_ends_closes_its_own() {
        let (over, open) = (Count::default(), Count::default());
        let stop = Stop::new();
        let _before = open.held(&stop);
        let its = over.held(&stop);
        let _after = open.held(&stop);
        drop(its);
        assert_eq!((over.get(), open.get()), (1, 0));
        // Nothing of it is kept.
        assert_eq!(stop.state().open.len(), 2);
        stop.stop();
        assert_eq!((over.get(), open.get()), (1, 2));
    }

    /// A program may count on it whatever closes at that moment: another stop, a question that ends
    /// by itself, or one that opened too late.
    #[test]
    fn a_stop_returns_only_when_all_is_closed() {
        let closes: [fn(&Stop, Close); 3] = [
            |stop, close| {
                let _held = stop.hold(close);
                stop.stop();
            },
            |stop, close| drop(stop.hold(close)),
            |stop, close| {
                stop.stop();
                stop.hold(close);
            },
        ];
        for (case, closes) in closes.into_iter().enumerate() {
            let stop = Stop::new();
            let (closing, begun) = channel();
            let (go_on, waits) = channel();
            let close = Box::new(move || {
                closing.send(()).unwrap();
                waits.recv().unwrap();
            });
            let its = stop.clone();
            let first = thread::spawn(move || closes(&its, close));
            begun.recv().unwrap();
            let (returned, returns) = channel();
            let second = thread::spawn(move || {
                stop.stop();
                returned.send(()).unwrap();
            });
            // Only a stop that does not wait for the close returns here.
            let early = returns.recv_timeout(Duration::from_millis(200));
            go_on.send(()).unwrap();
            first.join().unwrap();
            second.join().unwrap();
            assert_eq!(early, Err(RecvTimeoutError::Timeout), "case {case}");
            assert_eq!(returns.recv(), Ok(()));
        }
    }

    /// Whichever comes first, nothing stays open.
    #[test]
    fn a_stop_at_the_moment_of_opening_closes_it() {
        for _ in 0..1000 {
            let count = Count::default();
            let stop = Stop::new();
            let both = Arc::new(Barrier::new(2));
            let (its, its_stop, its_both) = (count.clone(), stop.clone(), Arc::clone(&both));
            let opens = thread::spawn(move || {
                its_both.wait();
                its.held(&its_stop)
            });
            both.wait();
            stop.stop();
            let _held = opens.join().unwrap();
            assert_eq!(count.get(), 1);
        }
    }

    /// The stop came between the look at it and this.
    #[test]
    fn what_opens_after_the_stop_is_closed_at_once() {
        let stop = Stop::new();
        stop.stop();
        let late = Count::default();
        let held = late.held(&stop);
        assert_eq!(late.get(), 1);
        drop(held);
        assert_eq!(late.get(), 1);
    }

    #[test]
    fn a_stop_is_the_reason_of_what_it_broke_off() {
        let stop = Stop::new();
        assert_eq!(stop.reason(Error::Gone), Error::Gone);
        stop.stop();
        assert_eq!(stop.reason(Error::Gone), Error::Stopped);
    }
}
