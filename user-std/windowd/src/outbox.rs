//! A stalled client cannot block the seat loop. A failed transfer still
//! owns the handle until a successful retry or teardown of this connection.
use std::collections::VecDeque;
use sumi_abi::Error;

const MAX: usize = 12;
const RETRY_NS: u64 = 20_000_000;
const LIMIT_NS: u64 = 2_000_000_000;
pub(super) struct Outbox<H> {
    pending: VecDeque<(Vec<u8>, Option<H>)>,
    blocked: Option<(u64, u64)>,
}
impl<H> Outbox<H> {
    pub fn new() -> Self {
        Self {
            pending: VecDeque::new(),
            blocked: None,
        }
    }
    pub fn usage(&self) -> (usize, usize) {
        (
            self.pending.len(),
            self.pending.iter().filter(|(_, h)| h.is_some()).count(),
        )
    }
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }
    pub fn can_input(&self) -> bool {
        self.pending.len() < 4
    }
    /// Whether input still goes to a client. `lost` says that some did not. Then
    /// none does until the client has a new focus, which tells it so: what comes
    /// after a gap must not look like the next thing the person did.
    pub fn takes_input(&self, lost: &mut bool) -> bool {
        *lost |= !self.can_input();
        !*lost
    }
    pub fn can_admit(&self) -> bool {
        self.pending.len() < MAX - 5
    }
    pub fn deadline(&self) -> Option<u64> {
        self.blocked.map(|(_, d)| d)
    }
    pub fn push(&mut self, bytes: Vec<u8>, handle: Option<H>) -> Result<(), Error> {
        if self.pending.len() >= MAX {
            return Err(Error::ShouldWait);
        }
        self.pending.push_back((bytes, handle));
        Ok(())
    }
    /// A successful send moves the handle into the receiving channel.
    pub fn flush(
        &mut self,
        now: u64,
        mut send: impl FnMut(&[u8], Option<&H>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        if self.deadline().is_some_and(|at| now < at) {
            return Ok(());
        }
        while let Some((bytes, h)) = self.pending.front() {
            match send(bytes, h.as_ref()) {
                Ok(()) => {
                    if let Some((_, Some(h))) = self.pending.pop_front() {
                        std::mem::forget(h);
                    }
                    self.blocked = None;
                }
                Err(e @ (Error::ShouldWait | Error::NoMemory)) => {
                    let since = self.blocked.map_or(now, |v| v.0);
                    if now.saturating_sub(since) >= LIMIT_NS {
                        // The log tells a client that does not read from a
                        // system without memory.
                        return Err(if e == Error::NoMemory {
                            e
                        } else {
                            Error::TimedOut
                        });
                    }
                    self.blocked = Some((since, now.saturating_add(RETRY_NS)));
                    return Ok(());
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}
/// So many messages about its place, its keys and what covers it go to a client
/// that says nothing meanwhile.
const MOST: u32 = 16;
const PAUSE_NS: u64 = 1_000_000_000;
/// A person can open and close the sheet faster than a program that has stopped
/// for a moment reads. 64 waiting messages would end it, so after `MOST` of them
/// only the newest state goes out, once in a second. Whatever the client says
/// ends that, and input never waits for it.
#[derive(Default)]
pub(super) struct Quiet {
    told: u32,
    next: u64,
    shut: bool,
    held: bool,
}
impl Quiet {
    /// A new turn of the loop. What goes out in one turn goes together.
    /// `limited`: there is a sheet. Without one nothing changes so often.
    pub fn turn(&mut self, now: u64, limited: bool) {
        self.shut = limited && self.told >= MOST && now < self.next;
        self.held = false;
        if limited && self.told >= MOST && !self.shut {
            self.next = now.saturating_add(PAUSE_NS);
        }
    }
    /// Whether such a message goes out now, and then it counts. If not, the
    /// client is owed what is true when it does.
    pub fn tell(&mut self) -> bool {
        self.held |= self.shut;
        self.told = self.told.saturating_add(1);
        !self.shut
    }
    pub fn heard(&mut self) {
        *self = Self::default();
    }
    /// When to look after this client again. `due` has what goes out by `tell`,
    /// and `other` waits for nothing. Also what `tell` held back is due.
    pub fn wake(&self, due: [Option<u64>; 2], other: Option<u64>) -> u64 {
        let from = if self.shut { self.next } else { 0 };
        let due = due.into_iter().flatten().map(|at| at.max(from));
        let held = self.held.then_some(self.next);
        due.chain(other).chain(held).min().unwrap_or(u64::MAX)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    struct Token<'a>(&'a Cell<u32>);
    impl Drop for Token<'_> {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }
    #[test]
    fn blocked_transfer_retries_in_order_without_closing_moved_handle() {
        let closed = Cell::new(0);
        let mut q = Outbox::new();
        q.push(vec![1], Some(Token(&closed))).unwrap();
        q.push(vec![2], None).unwrap();
        q.flush(1, |_, _| Err(Error::ShouldWait)).unwrap();
        q.flush(RETRY_NS, |_, _| panic!()).unwrap();
        let mut order = vec![];
        q.flush(RETRY_NS + 1, |b, h| {
            order.push((b[0], h.is_some()));
            Ok(())
        })
        .unwrap();
        assert_eq!(order, [(1, true), (2, false)]);
        assert!(q.is_empty() && q.deadline().is_none());
        drop(q);
        assert_eq!(closed.get(), 0);
    }
    #[test]
    fn saturated_queue_reopens_admission_before_input_and_drains_in_order() {
        let mut q = Outbox::new();
        for i in 0..MAX {
            q.push(vec![i as u8], Some(i)).unwrap();
        }
        // The client does not read. That is no lack of memory.
        assert_eq!(q.push(vec![99], None), Err(Error::ShouldWait));
        let mut sent = vec![];
        for (now, remaining) in [(0, MAX), (RETRY_NS, 6), (2 * RETRY_NS, 3)] {
            q.flush(now, |bytes, handle| {
                if sent.len() == MAX - remaining {
                    return Err(Error::ShouldWait);
                }
                sent.push((bytes[0], handle.copied()));
                Ok(())
            })
            .unwrap();
            assert_eq!(q.usage(), (remaining, remaining));
            assert_eq!(q.can_admit(), remaining < 7);
            assert_eq!(q.can_input(), remaining < 4);
        }
        q.push(vec![42], None).unwrap();
        assert!(!q.can_input());
        q.flush(3 * RETRY_NS, |bytes, handle| {
            sent.push((bytes[0], handle.copied()));
            Ok(())
        })
        .unwrap();
        let mut expected: Vec<_> = (0..MAX).map(|i| (i as u8, Some(i))).collect();
        expected.push((42, None));
        assert_eq!(sent, expected);
        assert_eq!(q.usage(), (0, 0));
        assert_eq!(q.deadline(), None);
        assert!(q.can_input() && q.can_admit());
    }
    /// What the client's loop does with a batch that `parts` has cut. Each part
    /// is a message and the proof of its press.
    #[test]
    fn a_client_that_does_not_read_gets_the_start_of_a_cut_batch_and_nothing_after_a_gap() {
        use sumi_proto::{screen::mods::SUPER, window::*};
        let key = |code, mods| LocalInput {
            time_ns: 1,
            kind: KEY,
            code,
            value: 1,
            mods,
            position: None,
        };
        let paste = || key(0x19, SUPER);
        let batch = [paste(), paste(), paste(), paste(), key(0x28, 0)];
        let input = |q: &mut Outbox<()>, lost: &mut bool, now, open: bool| -> Vec<usize> {
            let parts = crate::keyboard::parts(batch.to_vec());
            assert_eq!(parts.len(), 5);
            let flush = |q: &mut Outbox<()>| {
                q.flush(
                    now,
                    |_, _| if open { Ok(()) } else { Err(Error::ShouldWait) },
                )
                .unwrap()
            };
            let mut taken = vec![];
            for i in 0..parts.len() {
                if !q.can_input() {
                    flush(q);
                }
                if !q.takes_input(lost) {
                    continue;
                }
                taken.push(i);
                for _ in 0..2 {
                    q.push(vec![], None).unwrap();
                    flush(q);
                }
            }
            taken
        };
        // Many parts at once are no sign of a client that does not read.
        let (mut q, mut lost) = (Outbox::new(), false);
        assert_eq!(input(&mut q, &mut lost, 0, true), [0, 1, 2, 3, 4]);
        assert!(!lost && q.is_empty());
        // Its channel is full. The Return must not come without the pastes before it.
        assert_eq!(input(&mut q, &mut lost, 0, false), [0, 1]);
        assert!(lost);
        // Nor what is pressed next, although there is room again. `lost` stays
        // until the client is told with a new focus.
        assert_eq!(input(&mut q, &mut lost, RETRY_NS, true), []);
        assert!(q.is_empty() && q.can_input() && lost);
        lost = false;
        assert_eq!(input(&mut q, &mut lost, RETRY_NS, true), [0, 1, 2, 3, 4]);
    }
    /// Super+Space four times in a second. Each press tells the window in front
    /// up to three things: another size, whether it has the keys, what covers it.
    /// 64 waiting messages would end it.
    #[test]
    fn a_program_that_stops_for_a_moment_outlives_an_impatient_person() {
        let none = [None; 2];
        let walk = |limited, seconds: u64, reads: bool| {
            let mut quiet = Quiet::default();
            let (mut waiting, mut told) = (0, None);
            for turn in 0..seconds * 100 {
                let now = turn * 10_000_000;
                let state = turn / 25;
                quiet.turn(now, limited);
                if told != Some(state) {
                    let sent = (0..3).filter(|_| quiet.tell()).count();
                    // What goes out in one turn goes together.
                    assert!(matches!(sent, 0 | 3));
                    waiting += sent;
                    told = if sent == 3 { Some(state) } else { told };
                }
                if reads {
                    waiting = 0;
                    quiet.heard();
                    assert_eq!(told, Some(state));
                }
            }
            (waiting, quiet, told)
        };
        let full = sumi_abi::CHANNEL_QUEUE_MAX;
        assert!(walk(false, 10, false).0 > full);
        let (waiting, mut quiet, told) = walk(true, 10, false);
        assert!(waiting <= full * 3 / 4, "{waiting}");
        // The last change is not lost. It comes when the second is over, and
        // nothing else by `tell` before that.
        let at = quiet.wake(none, None);
        assert!(told != Some(39) && at != u64::MAX);
        assert_eq!(quiet.wake([Some(0), None], None), at);
        assert_eq!(quiet.wake([None, Some(at + 5)], None), at);
        assert_eq!(quiet.wake(none, Some(7)), 7);
        quiet.turn(at - 1, true);
        // Nothing is held back in this turn yet, but it is too early.
        assert_eq!(quiet.wake(none, None), u64::MAX);
        assert_eq!(quiet.wake([None, Some(3)], None), at);
        assert!(!quiet.tell());
        quiet.turn(at, true);
        assert!(quiet.tell());
        assert_eq!(quiet.wake(none, None), u64::MAX);
        assert_eq!(quiet.wake([Some(9), Some(7)], Some(8)), 7);
        // It is one turn, and the next has to wait again.
        quiet.turn(at + 1, true);
        assert!(!quiet.tell());
        // A word from it, and it hears everything at once.
        quiet.heard();
        quiet.turn(at + 2, true);
        assert!(quiet.tell());
        // One that reads never waits.
        assert_eq!(walk(true, 60, true).0, 0);
    }
    #[test]
    fn blocked_or_disconnected_peer_drops_all_unsent_handles() {
        for e in [Error::PeerClosed, Error::NoMemory, Error::ShouldWait] {
            let closed = Cell::new(0);
            let mut q = Outbox::new();
            for i in 0..MAX {
                assert_eq!(q.can_input(), i < 4);
                assert_eq!(q.can_admit(), i < 7);
                q.push(vec![], Some(Token(&closed))).unwrap();
            }
            assert_eq!(q.push(vec![], Some(Token(&closed))), Err(Error::ShouldWait));
            assert_eq!(closed.get(), 1);
            if e != Error::PeerClosed {
                q.flush(0, |_, _| Err(e)).unwrap();
                // Which of the two it was goes to the log.
                let end = if e == Error::NoMemory {
                    e
                } else {
                    Error::TimedOut
                };
                assert_eq!(q.flush(LIMIT_NS, |_, _| Err(e)), Err(end));
            } else {
                assert_eq!(q.flush(0, |_, _| Err(e)), Err(e));
            }
            drop(q);
            assert_eq!(closed.get(), MAX as u32 + 1);
        }
    }
}
