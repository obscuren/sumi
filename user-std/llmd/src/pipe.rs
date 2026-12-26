//! One answer on its way from the thread that reads it to the service's loop.

use std::collections::VecDeque;
use std::mem;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use sumi_proto::llm::{PIECE_MAX, Piece};

/// The most text and calls that wait for a client, in bytes. The thread that reads the answer waits then,
/// and so the server does.
pub const WAITING_MAX: usize = 64 * 1024;

/// What [`Pipe::put`] did with a piece.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum Put {
    /// Not taken: the answer was cancelled, or is over.
    Refused,
    /// Taken. The loop was told before that there is something to take, or there still is nothing.
    Waits,
    /// Taken. There was nothing to take before, and now there is: the loop must be told.
    Wake,
}

/// How a connection is broken from another thread.
type Break = Box<dyn FnOnce() + Send>;

/// The pieces of one answer that a client has not fetched yet, and the way to end the answer. Three
/// threads share it:
///
/// - **The worker**, a thread of this answer's, reads it from the server. It calls
///   [`connected`](Pipe::connected) once it has a connection, [`put`](Pipe::put) for every piece, and
///   [`cancelled`](Pipe::cancelled) between its steps before the first piece. When it ends it calls
///   [`take_break`](Pipe::take_break) and drops what it gets, because that may hold the connection
///   open.
/// - **The service's loop** calls [`take`](Pipe::take) when a client wants a piece, and
///   [`cancel`](Pipe::cancel) when nobody wants the answer any more.
/// - **The helper** breaks connections, which can take long, so the loop must not. After a `cancel`
///   it calls [`take_break`](Pipe::take_break) and runs what it gets.
///
/// `take`, `cancel`, `cancelled`, `last_put` and `take_break` never block: the lock is never held
/// while a thread waits or a connection is broken. `put` can wait for the client, and `connected` can
/// take as long as breaking the connection does, so both are only for the worker.
///
/// The pipe wakes no loop. The worker sends the loop a packet after each `put` that gave
/// [`Put::Wake`], and one when it ends. A loop that takes when the client asks, and on that packet if
/// the client still waits, misses nothing. **But the packet must not be lost**: no other comes until
/// the loop has taken all there is, so if the port is full the worker has to try again. The loop may
/// have taken the piece before the packet comes, so one with nothing to take is no error.
///
/// Not every piece has a packet, because a server can send hundreds of thousands and all workers
/// share the port's queue.
#[derive(Default)]
pub struct Pipe {
    state: Mutex<State>,
    /// Told when a text or a call was taken, and at a cancel.
    room: Condvar,
}

#[derive(Default)]
struct State {
    /// The model is working. Told before `text`.
    thinking: bool,
    /// The text that waits, joined.
    text: String,
    /// The calls that wait, a broken one too. Told after `text`: a reader gives them when there is no
    /// more. An answer has at most [`CALLS_MAX`](sumi_proto::llm::CALLS_MAX).
    calls: VecDeque<Piece>,
    /// The `End` or `Failed` that waits.
    last: Option<Piece>,
    /// There was an `End` or `Failed`. Nothing goes in after it.
    over: bool,
    cancelled: bool,
    last_put: Option<Instant>,
    breaks: Option<Break>,
}

impl State {
    /// Whether there is a piece to take.
    fn has_some(&self) -> bool {
        self.thinking || !self.text.is_empty() || !self.calls.is_empty() || self.last.is_some()
    }

    /// The bytes that wait, of text and of calls.
    fn waiting(&self) -> usize {
        self.text.len() + self.calls.iter().map(size).sum::<usize>()
    }
}

/// The bytes of a text or of a call.
fn size(piece: &Piece) -> usize {
    match piece {
        Piece::Text(text) => text.len(),
        Piece::Call(call) => call.name.len() + call.arguments.len(),
        _ => 0,
    }
}

impl Pipe {
    /// Adds a piece. A text or a call waits here while it and what is before it are more than
    /// [`WAITING_MAX`]; one longer than that, which no reader gives, waits until it is alone. Any
    /// other piece goes in at once.
    ///
    /// Waiting `Thinking` pieces are one, and one behind waiting text is dropped: the text says as
    /// much. An empty text is no piece.
    pub fn put(&self, piece: Piece) -> Put {
        let mut state = self.state();
        let size = size(&piece);
        if size > 0 {
            let full = |state: &mut State| {
                let waiting = state.waiting();
                !state.cancelled && waiting > 0 && waiting + size > WAITING_MAX
            };
            state = self
                .room
                .wait_while(state, full)
                .unwrap_or_else(PoisonError::into_inner);
        }
        if state.cancelled || state.over {
            return Put::Refused;
        }
        let had_some = state.has_some();
        match piece {
            Piece::Text(text) => state.text.push_str(&text),
            Piece::Thinking => state.thinking |= state.text.is_empty(),
            Piece::Call(mut call) => {
                call.arguments.shrink_to_fit();
                state.calls.push_back(Piece::Call(call));
            }
            Piece::BrokenCall => state.calls.push_back(piece),
            Piece::End { .. } | Piece::Failed(_) => {
                state.last = Some(piece);
                state.over = true;
                // It can wait for its reader for minutes, and does not grow any more.
                state.text.shrink_to_fit();
            }
        }
        state.last_put = Some(Instant::now());
        if !had_some && state.has_some() {
            Put::Wake
        } else {
            Put::Waits
        }
    }

    /// When a piece was last taken in, also one that was joined, dropped or empty: the server's last
    /// sign of life, of which the loop is not told each time. None before the first.
    ///
    /// While a `put` waits for the client this stands still, and that is not the server's silence. So
    /// the loop counts silence from this or from when the client asked, whichever is later.
    #[must_use]
    pub fn last_put(&self) -> Option<Instant> {
        self.state().last_put
    }

    /// The next piece, if there is one. Texts that wait are joined, up to [`PIECE_MAX`] and cut
    /// between letters. After a cancel there is none.
    pub fn take(&self) -> Option<Piece> {
        let mut state = self.state();
        if mem::take(&mut state.thinking) {
            return Some(Piece::Thinking);
        }
        if state.text.is_empty() {
            let call = state.calls.pop_front();
            if call.is_some() {
                self.room.notify_all();
            }
            return call.or_else(|| state.last.take());
        }
        let end = state.text.floor_char_boundary(PIECE_MAX);
        let rest = state.text.split_off(end);
        let text = mem::replace(&mut state.text, rest);
        self.room.notify_all();
        Some(Piece::Text(text))
    }

    /// Ends the answer: what waits is dropped, and a waiting or later [`put`](Pipe::put) is refused.
    /// The connection is still to be broken, by the helper or, if there is none yet, by
    /// [`connected`](Pipe::connected).
    pub fn cancel(&self) {
        let mut state = self.state();
        state.cancelled = true;
        state.thinking = false;
        state.text = String::new();
        state.calls = VecDeque::new();
        state.last = None;
        self.room.notify_all();
    }

    /// Whether [`cancel`](Pipe::cancel) was called.
    #[must_use]
    pub fn cancelled(&self) -> bool {
        self.state().cancelled
    }

    /// Keeps how to break the connection, of which an answer has one at a time. If the answer was
    /// cancelled already, breaks it at once.
    pub fn connected(&self, breaks: Box<dyn FnOnce() + Send>) {
        let mut state = self.state();
        if state.cancelled {
            // It may take long: not with the lock.
            drop(state);
            breaks();
        } else {
            state.breaks = Some(breaks);
        }
    }

    /// How to break the connection, once. None if there is no connection yet: after a cancel,
    /// [`connected`](Pipe::connected) then breaks it.
    #[must_use]
    pub fn take_break(&self) -> Option<Box<dyn FnOnce() + Send>> {
        self.state().breaks.take()
    }

    /// The state. On Sumi a panic ends the whole program, so no thread finds the lock poisoned.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Does `queue`, which queues a packet for the loop, until it says that the packet is in: no other
/// comes for the same news, so a full port must not lose it (see [`Pipe`]). Only `given_up` ends
/// that. `wait` lets a time pass between two tries, longer each time.
pub fn queue_again(
    mut queue: impl FnMut() -> bool,
    given_up: impl Fn() -> bool,
    mut wait: impl FnMut(Duration),
) {
    let mut time = Duration::from_millis(10);
    while !queue() && !given_up() {
        wait(time);
        time = (time * 2).min(Duration::from_millis(500));
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
    use std::thread;

    use sumi_proto::llm::{ARGUMENTS_MAX, CALLS_MAX, TOOL_NAME_MAX};

    use super::*;

    /// How long a thread gets to show that it does not wait. One that does passes at any speed.
    const A_MOMENT: Duration = Duration::from_millis(50);
    /// Long enough for any machine: only a failure takes it.
    const LONG: Duration = Duration::from_secs(60);

    fn text(text: &str) -> Piece {
        Piece::Text(text.into())
    }

    /// A pipe with [`WAITING_MAX`] bytes in it.
    fn full() -> Arc<Pipe> {
        let pipe = Arc::new(Pipe::default());
        for _ in 0..WAITING_MAX / PIECE_MAX {
            assert_ne!(
                put_in_time(&pipe, text(&"a".repeat(PIECE_MAX))),
                Put::Refused
            );
        }
        pipe
    }

    /// Puts `piece` from another thread; what `put` gave comes when it returns.
    fn put_apart(pipe: &Arc<Pipe>, piece: Piece) -> Receiver<Put> {
        let (done, result) = channel();
        let pipe = pipe.clone();
        thread::spawn(move || done.send(pipe.put(piece)));
        result
    }

    /// A `put` that must not wait: if it does, the test fails and does not wait with it.
    fn put_in_time(pipe: &Arc<Pipe>, piece: Piece) -> Put {
        let result = put_apart(pipe, piece);
        result.recv_timeout(LONG).expect("there is room")
    }

    /// Ends the answer when a test ends or fails, so that a worker in the same scope ends too.
    struct Cancels<'a>(&'a Pipe);

    impl Drop for Cancels<'_> {
        fn drop(&mut self) {
            self.0.cancel();
        }
    }

    /// A way to break a connection that only counts.
    fn counted(count: &Arc<AtomicUsize>) -> Break {
        let count = count.clone();
        Box::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
        })
    }

    #[test]
    fn pieces_come_out_in_order() {
        let pipe = Pipe::default();
        assert_eq!(pipe.take(), None);
        assert_eq!(pipe.put(Piece::Thinking), Put::Wake);
        assert_eq!(pipe.put(text("a")), Put::Waits);
        assert_eq!(pipe.put(Piece::End { cut_short: false }), Put::Waits);
        assert_eq!(pipe.take(), Some(Piece::Thinking));
        assert_eq!(pipe.take(), Some(text("a")));
        assert_eq!(pipe.take(), Some(Piece::End { cut_short: false }));
        assert_eq!(pipe.take(), None);
    }

    /// Nobody may ask for it for long, and there can be many of them.
    #[test]
    fn a_whole_answer_takes_no_more_room_than_its_text() {
        let pipe = Pipe::default();
        for _ in 0..40 {
            assert_ne!(pipe.put(text(&"a".repeat(1000))), Put::Refused);
        }
        assert!(pipe.state().text.capacity() > 50_000);
        assert_eq!(pipe.put(Piece::End { cut_short: false }), Put::Waits);
        assert!(pipe.state().text.capacity() < 41_000);
        assert_eq!(pipe.take(), Some(text(&"a".repeat(PIECE_MAX))));
    }

    #[test]
    fn a_packet_is_queued_again_until_it_is_in() {
        let (mut tried, mut waited) = (0, Vec::new());
        let queue = || {
            tried += 1;
            tried == 9
        };
        queue_again(queue, || false, |time| waited.push(time.as_millis()));
        assert_eq!(tried, 9);
        assert_eq!(waited, [10, 20, 40, 80, 160, 320, 500, 500]);
    }

    #[test]
    fn a_packet_that_nobody_needs_is_given_up() {
        let (mut tried, waited) = (0, Cell::new(0));
        let queue = || {
            tried += 1;
            false
        };
        // Cancelled while it waits for the third time.
        queue_again(
            queue,
            || waited.get() == 3,
            |_| waited.set(waited.get() + 1),
        );
        assert_eq!(tried, 4);
    }

    #[test]
    fn nothing_comes_after_the_last_piece() {
        for last in [Piece::End { cut_short: true }, Piece::Failed("why".into())] {
            let pipe = Pipe::default();
            assert_eq!(pipe.put(last.clone()), Put::Wake);
            assert_eq!(pipe.put(text("a")), Put::Refused);
            assert_eq!(pipe.put(Piece::Failed("another".into())), Put::Refused);
            assert_eq!(pipe.take(), Some(last));
            assert_eq!(pipe.put(Piece::Thinking), Put::Refused);
            assert_eq!(pipe.put(Piece::End { cut_short: false }), Put::Refused);
            assert_eq!(pipe.take(), None);
            assert!(!pipe.cancelled());
        }
    }

    #[test]
    fn a_full_pipe_holds_the_worker() {
        let pipe = full();
        // What is no text has room.
        assert_eq!(pipe.put(Piece::Thinking), Put::Waits);
        let result = put_apart(&pipe, text("b"));
        assert_eq!(
            result.recv_timeout(A_MOMENT),
            Err(RecvTimeoutError::Timeout)
        );
        assert_eq!(pipe.take(), Some(text(&"a".repeat(PIECE_MAX))));
        assert_eq!(result.recv_timeout(LONG), Ok(Put::Waits));
        for _ in 1..WAITING_MAX / PIECE_MAX {
            assert_eq!(pipe.take(), Some(text(&"a".repeat(PIECE_MAX))));
        }
        assert_eq!(pipe.take(), Some(text("b")));
        assert_eq!(pipe.take(), None);
    }

    /// No reader gives one, but it must not wait for ever.
    #[test]
    fn a_text_longer_than_the_pipe_goes_in_alone() {
        let pipe = Arc::new(Pipe::default());
        assert_eq!(
            put_in_time(&pipe, text(&"a".repeat(WAITING_MAX + 1))),
            Put::Wake
        );
        // It fills the pipe, so it goes in only when all of the text before it is gone.
        let result = put_apart(&pipe, text(&"b".repeat(WAITING_MAX)));
        let mut came = 0;
        while came < WAITING_MAX + 1 {
            let Some(Piece::Text(text)) = pipe.take() else {
                panic!("the text is there");
            };
            assert!(text.bytes().all(|b| b == b'a'));
            came += text.len();
        }
        assert_eq!(result.recv_timeout(LONG), Ok(Put::Wake));
        assert_eq!(pipe.take(), Some(text(&"b".repeat(PIECE_MAX))));
    }

    #[test]
    fn cancel_frees_a_waiting_worker() {
        let pipe = full();
        let result = put_apart(&pipe, text("b"));
        assert_eq!(
            result.recv_timeout(A_MOMENT),
            Err(RecvTimeoutError::Timeout)
        );
        assert!(!pipe.cancelled());
        pipe.cancel();
        assert_eq!(result.recv_timeout(LONG), Ok(Put::Refused));
        assert!(pipe.cancelled());
        // What waited is gone, and no more is taken.
        assert_eq!(pipe.take(), None);
        for piece in [text("c"), Piece::Thinking, Piece::Failed("why".into())] {
            assert_eq!(pipe.put(piece), Put::Refused);
        }
        assert_eq!(pipe.take(), None);
    }

    #[test]
    fn a_cancel_before_the_connection_ends_it() {
        let broken = Arc::new(AtomicUsize::new(0));
        let pipe = Arc::new(Pipe::default());
        pipe.cancel();
        assert!(pipe.take_break().is_none());
        // It may ask the pipe: the lock is not held.
        let (count, asks) = (counted(&broken), pipe.clone());
        let (done, result) = channel();
        let worker = pipe.clone();
        thread::spawn(move || {
            worker.connected(Box::new(move || {
                assert!(asks.cancelled());
                count();
            }));
            done.send(())
        });
        assert_eq!(result.recv_timeout(LONG), Ok(()));
        assert_eq!(broken.load(Ordering::SeqCst), 1);
        assert!(pipe.take_break().is_none());
    }

    #[test]
    fn a_connection_is_broken_once() {
        let broken = Arc::new(AtomicUsize::new(0));
        let pipe = Pipe::default();
        pipe.connected(counted(&broken));
        pipe.cancel();
        // The loop only cancels; breaking is the helper's.
        assert_eq!(broken.load(Ordering::SeqCst), 0);
        pipe.take_break().expect("a connection")();
        assert!(pipe.take_break().is_none());
        assert_eq!(broken.load(Ordering::SeqCst), 1);
    }

    /// However a cancel and a connection meet, the connection is broken, and once.
    #[test]
    fn a_cancel_and_a_connection_cannot_miss_each_other() {
        for _ in 0..500 {
            let broken = Arc::new(AtomicUsize::new(0));
            let pipe = Pipe::default();
            thread::scope(|s| {
                s.spawn(|| pipe.connected(counted(&broken)));
                s.spawn(|| {
                    pipe.cancel();
                    if let Some(breaks) = pipe.take_break() {
                        breaks();
                    }
                });
            });
            assert_eq!(broken.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn thinking_is_kept_once() {
        let pipe = Pipe::default();
        assert_eq!(pipe.put(Piece::Thinking), Put::Wake);
        for _ in 0..100_000 {
            assert_eq!(pipe.put(Piece::Thinking), Put::Waits);
        }
        assert_eq!(pipe.take(), Some(Piece::Thinking));
        assert_eq!(pipe.take(), None);
        // Behind text that waits it says nothing.
        assert_eq!(pipe.put(text("a")), Put::Wake);
        assert_eq!(pipe.put(Piece::Thinking), Put::Waits);
        assert_eq!(pipe.put(text("b")), Put::Waits);
        assert_eq!(pipe.take(), Some(text("ab")));
        assert_eq!(pipe.take(), None);
        assert_eq!(pipe.put(Piece::Thinking), Put::Wake);
        assert_eq!(pipe.take(), Some(Piece::Thinking));
    }

    #[test]
    fn waiting_texts_are_joined_and_cut_between_letters() {
        let pipe = Pipe::default();
        assert_eq!(pipe.put(text("Zo ")), Put::Wake);
        for part in ["", "é", "én"] {
            assert_eq!(pipe.put(text(part)), Put::Waits);
        }
        assert_eq!(pipe.take(), Some(text("Zo één")));
        // An empty text is no piece: there is nothing to wake for.
        assert_eq!(pipe.put(text("")), Put::Waits);
        assert_eq!(pipe.take(), None);

        // The second byte of an `é` would be the first past the limit.
        let odd = format!("a{}", "é".repeat(PIECE_MAX / 2));
        assert_eq!(odd.len(), PIECE_MAX + 1);
        assert_eq!(pipe.put(text(&odd)), Put::Wake);
        assert_eq!(pipe.take(), Some(text(&odd[..PIECE_MAX - 1])));
        // Some of it waits still.
        assert_eq!(pipe.put(text("é")), Put::Waits);
        assert_eq!(pipe.take(), Some(text("éé")));
        assert_eq!(pipe.take(), None);
    }

    #[test]
    fn the_time_of_the_last_piece_is_kept() {
        let pipe = Pipe::default();
        assert_eq!(pipe.last_put(), None);
        // The third is dropped, and the last leaves nothing to take, but the server spoke.
        for piece in [
            Piece::Thinking,
            text("a"),
            Piece::Thinking,
            Piece::Thinking,
            text(""),
        ] {
            let before = Instant::now();
            assert_ne!(pipe.put(piece), Put::Refused);
            assert!(pipe.last_put().is_some_and(|at| at >= before));
        }
        // Taking is not the server's doing, and what is refused does not count.
        let last = pipe.last_put();
        while pipe.take().is_some() {}
        assert_eq!(pipe.last_put(), last);
        pipe.cancel();
        assert_eq!(pipe.put(text("b")), Put::Refused);
        assert_eq!(pipe.last_put(), last);
    }

    /// The program's loop in small: it takes when the client asks, and if there is nothing then, on
    /// the next `Wake`. It never sees a piece that is not told, so a missed one stops the test.
    #[test]
    fn a_loop_that_takes_when_woken_or_asked_misses_nothing() {
        for round in 0..300 {
            let pipe = Pipe::default();
            let (wake, woken) = channel();
            let sent: Vec<Piece> = (0..200)
                .map(|i| match (i * 7 + round) % 5 {
                    0 | 1 => Piece::Thinking,
                    2 => text(""),
                    _ => text(&"é".repeat(1 + (i * 31 + round) % 9000)),
                })
                .collect();
            let all: String = sent
                .iter()
                .map(|piece| match piece {
                    Piece::Text(text) => text.as_str(),
                    _ => "",
                })
                .collect();
            let last =
                [Piece::End { cut_short: false }, Piece::Failed("why".into())][round % 2].clone();
            let (mut came, mut takes) = (String::new(), 0);
            let wakes = thread::scope(|s| {
                let worker = s.spawn(|| {
                    let mut wakes = 0;
                    for piece in sent.iter().chain([&last]) {
                        match pipe.put(piece.clone()) {
                            Put::Refused => panic!("nobody cancelled"),
                            Put::Waits => {}
                            Put::Wake => {
                                wakes += 1;
                                wake.send(()).unwrap();
                            }
                        }
                    }
                    wakes
                });
                let _cancels = Cancels(&pipe);
                loop {
                    // The client asks. A wake can be older than the last take.
                    let piece = pipe.take().unwrap_or_else(|| {
                        loop {
                            woken.recv_timeout(LONG).expect("a piece was missed");
                            if let Some(piece) = pipe.take() {
                                break piece;
                            }
                        }
                    });
                    takes += 1;
                    match piece {
                        Piece::Text(text) => came.push_str(&text),
                        Piece::Thinking => {}
                        end => {
                            assert_eq!(end, last);
                            break;
                        }
                    }
                }
                worker.join().unwrap()
            });
            assert!(came == all, "round {round}: a text was missed");
            // No packet without a piece to fetch for it.
            assert!((1..=takes).contains(&wakes), "{wakes} wakes, {takes} takes");
        }
    }

    /// Whole answers through the pipe, both sides as fast as they can.
    #[test]
    fn every_byte_comes_through() {
        let pipe = Pipe::default();
        let sent: Vec<String> = (0..2000).map(|i| format!("{i} é").repeat(i % 97)).collect();
        let came = thread::scope(|s| {
            s.spawn(|| {
                for part in &sent {
                    assert_ne!(pipe.put(text(part)), Put::Refused);
                }
                assert_ne!(pipe.put(Piece::End { cut_short: false }), Put::Refused);
            });
            let _cancels = Cancels(&pipe);
            let started = Instant::now();
            let mut came = String::new();
            loop {
                assert!(started.elapsed() < LONG, "a piece was missed");
                match pipe.take() {
                    Some(Piece::Text(text)) => {
                        assert!(!text.is_empty() && text.len() <= PIECE_MAX);
                        came.push_str(&text);
                    }
                    Some(last) => break (came, last),
                    None => thread::yield_now(),
                }
            }
        });
        assert_eq!(came, (sent.concat(), Piece::End { cut_short: false }));
    }

    /// The calls of an answer come one by one, after its text and before its end.
    #[test]
    fn calls_come_after_the_text() {
        let call = |number| {
            Piece::Call(sumi_proto::llm::Call {
                number,
                name: "look".into(),
                arguments: "{}".into(),
            })
        };
        let end = Piece::End { cut_short: false };
        let pipe = Pipe::default();
        assert_eq!(pipe.put(text("a")), Put::Wake);
        assert_eq!(pipe.put(call(1)), Put::Waits);
        assert_eq!(pipe.put(call(2)), Put::Waits);
        assert_eq!(pipe.put(Piece::BrokenCall), Put::Waits);
        assert_eq!(pipe.put(end.clone()), Put::Waits);
        for piece in [text("a"), call(1), call(2), Piece::BrokenCall, end] {
            assert_eq!(pipe.take(), Some(piece));
        }
        assert_eq!(pipe.take(), None);

        // One alone is something to take, and a cancel drops it.
        let pipe = Pipe::default();
        assert_eq!(pipe.put(call(1)), Put::Wake);
        pipe.cancel();
        assert_eq!(pipe.take(), None);
        assert_eq!(pipe.put(call(2)), Put::Refused);
    }

    /// Calls take room like text: many ended answers that nobody reads must not hold more with them.
    #[test]
    fn calls_wait_for_room() {
        let call = Piece::Call(sumi_proto::llm::Call {
            number: 1,
            name: "look".into(),
            arguments: "a".repeat(4000),
        });
        let pipe = Arc::new(Pipe::default());
        assert_eq!(pipe.put(text(&"a".repeat(WAITING_MAX - 5000))), Put::Wake);
        assert_eq!(pipe.put(call.clone()), Put::Waits);
        let (done, put) = channel();
        let (other, second) = (pipe.clone(), call.clone());
        thread::spawn(move || done.send(other.put(second)));
        assert_eq!(put.recv_timeout(A_MOMENT), Err(RecvTimeoutError::Timeout));
        assert!(matches!(pipe.take(), Some(Piece::Text(_))));
        assert_eq!(put.recv_timeout(LONG), Ok(Put::Waits));
        let calls = std::iter::from_fn(|| pipe.take()).filter(|piece| *piece == call);
        assert_eq!(calls.count(), 2);
    }

    /// The calls of one answer can be more than there is room for, without any text. Then the worker
    /// has to go on when a call is taken: no text comes that would wake it.
    #[test]
    fn a_taken_call_makes_room() {
        let call = |number| {
            Piece::Call(sumi_proto::llm::Call {
                number,
                name: "n".repeat(TOOL_NAME_MAX),
                arguments: "a".repeat(ARGUMENTS_MAX),
            })
        };
        let last = CALLS_MAX as u16;
        let pipe = Arc::new(Pipe::default());
        assert_eq!(pipe.put(call(1)), Put::Wake);
        for number in 2..last {
            assert_eq!(pipe.put(call(number)), Put::Waits);
        }
        let (done, put) = channel();
        let other = pipe.clone();
        thread::spawn(move || done.send(other.put(call(last))));
        assert_eq!(put.recv_timeout(A_MOMENT), Err(RecvTimeoutError::Timeout));
        assert_eq!(pipe.take(), Some(call(1)));
        assert_eq!(put.recv_timeout(LONG), Ok(Put::Waits));
        for number in 2..=last {
            assert_eq!(pipe.take(), Some(call(number)));
        }
        assert_eq!(pipe.take(), None);
    }
}
