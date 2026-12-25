//! The line that shows on a terminal that `ask` waits for the first word of an answer.
//!
//! Another thread reads the answer meanwhile. Only this one writes, so the line cannot come back
//! once it was taken away.

use std::io::Write;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use sumi_ai::{Answer, Piece};

use super::visible;
use crate::platform;

/// The second from which on the line is there. A shorter wait needs no word.
const FROM: u64 = 3;

/// To the beginning of the line, and nothing in it from there.
const CLEAR: &str = "\r\x1b[K";

/// The time, waiting for something for a time, and the terminal that shows the wait.
pub trait Clock {
    /// The time since a moment that stays the same.
    fn now(&self) -> Duration;

    /// The terminal's columns now, if it tells them.
    fn width(&self) -> Option<usize>;

    /// Takes what comes from the other end of `from`, and waits for it no longer than `limit`.
    ///
    /// # Errors
    ///
    /// As [`Receiver::recv_timeout`].
    fn wait<T>(&self, from: &Receiver<T>, limit: Duration) -> Result<T, RecvTimeoutError>;
}

/// The computer's clock, and the terminal of this program.
pub struct Monotonic(Instant);

impl Default for Monotonic {
    fn default() -> Monotonic {
        Monotonic(Instant::now())
    }
}

impl Clock for Monotonic {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }

    fn width(&self) -> Option<usize> {
        platform::columns()
    }

    fn wait<T>(&self, from: &Receiver<T>, limit: Duration) -> Result<T, RecvTimeoutError> {
        from.recv_timeout(limit)
    }
}

/// What a read of an answer gives, with the answer.
type Read = (Answer, Option<sumi_ai::Result<Piece>>);

/// The wait for the first word.
pub(super) struct Waiting<'a, C> {
    clock: &'a C,
    begun: Duration,
    /// The seconds that the line tells, if it is there.
    shown: Option<u64>,
    /// The answer goes to the thread for one read and comes back with it. So nothing is read ahead,
    /// and whoever has the answer lets go of it by dropping it.
    give: Sender<Answer>,
    back: Receiver<Read>,
}

impl<'a, C: Clock> Waiting<'a, C> {
    /// The wait begins now. `None` if no thread can be started: then nothing shows it.
    pub(super) fn begin(clock: &'a C) -> Option<Waiting<'a, C>> {
        let (give, answers) = channel::<Answer>();
        let (done, back) = channel();
        // Not joined: it ends when `give` is gone.
        thread::Builder::new()
            .spawn(move || {
                for mut answer in answers {
                    let piece = answer.next();
                    if done.send((answer, piece)).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Waiting {
            clock,
            begun: clock.now(),
            shown: None,
            give,
            back,
        })
    }

    /// Reads `answer` up to the first piece that has something to show, or that ends it: that piece,
    /// and the rest. The line is on `said` meanwhile, and gone when this returns. `None` if the
    /// thread is gone, and the answer with it.
    pub(super) fn first(mut self, mut answer: Answer, said: &mut impl Write) -> Option<Read> {
        let read = loop {
            let Some((rest, piece)) = self.next(answer, said) else {
                break None;
            };
            match &piece {
                Some(Ok(Piece::Text(text))) if visible(text).is_empty() => {}
                Some(Ok(Piece::Text(_) | Piece::End { .. }) | Err(_)) | None => {
                    break Some((rest, piece));
                }
                // `Thinking`, and kinds that a later version adds.
                Some(Ok(_)) => {}
            }
            answer = rest;
        };
        if self.shown.is_some() {
            put(said, CLEAR);
        }
        read
    }

    /// The next piece, with the line renewed each second until it comes.
    fn next(&mut self, answer: Answer, said: &mut impl Write) -> Option<Read> {
        self.give.send(answer).ok()?;
        loop {
            let waited = self.clock.now().saturating_sub(self.begun);
            let seconds = waited.as_secs();
            if seconds >= FROM && self.shown != Some(seconds) {
                let line = format!("ask: waiting, {seconds} s");
                // One that goes on in the next row could not be taken away whole.
                if self.clock.width().is_none_or(|width| line.len() < width) {
                    // The cursor goes back: after Ctrl+C the shell's prompt then stands over the
                    // line, not behind it.
                    put(said, &format!("{CLEAR}{line}\r"));
                    self.shown = Some(seconds);
                }
            }
            let next = Duration::from_secs(seconds + 1);
            match self.clock.wait(&self.back, next.saturating_sub(waited)) {
                Ok(read) => return Some(read),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return None,
            }
        }
    }
}

/// Writes `text` at once. If it cannot be written, the answer is worth more than this line.
fn put(said: &mut impl Write, text: &str) {
    let _ = super::put(said, text);
}
