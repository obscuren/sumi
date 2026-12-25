//! One in-flight operation per event loop. Only the work, its pieces and its
//! owned result cross threads. The callbacks stay with the original UI.
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering::AcqRel},
    mpsc::{SyncSender, TrySendError, sync_channel},
};
use std::time::Duration;

/// So many pieces can lie ready. A worker that is quicker than the window waits.
const QUEUE: usize = 32;
/// How long it waits before it tries again.
const FULL: Duration = Duration::from_millis(5);
/// So many pieces are taken before the window is painted and what came for it is looked at.
#[cfg(any(test, target_os = "sumi"))]
const TURN: usize = 8;

type Payload = Box<dyn std::any::Any + Send>;
type Complete = Box<dyn FnOnce(Option<Payload>)>;
#[cfg(any(test, target_os = "sumi"))]
type Work = Box<dyn FnOnce() -> Payload + Send>;
/// Gives one piece to the app. False if none is there.
type Take = Box<dyn FnMut() -> bool>;
type Tell = Arc<dyn Fn(Note) + Send + Sync>;
pub(super) type Prepare = Box<dyn Fn() -> Option<Background>>;

/// What a worker tells the UI thread.
#[cfg_attr(not(any(test, target_os = "sumi")), allow(dead_code))]
enum Note {
    /// Pieces lie ready.
    Pieces,
    End(Payload),
}

/// Wakes the UI thread for pieces. It rings once until it is reset, so there is always room for the
/// note.
#[derive(Clone, Default)]
struct Bell {
    rung: Arc<AtomicBool>,
    tell: Option<Tell>,
}

impl Bell {
    /// Call this after the piece is in the queue, so that whoever hears it finds the piece.
    fn ring(&self) {
        if !self.rung.swap(true, AcqRel)
            && let Some(tell) = &self.tell
        {
            tell(Note::Pieces)
        }
    }
    /// Call this when the note was read, and look at the queue once more after it. What comes later
    /// rings again.
    #[cfg(any(test, target_os = "sumi"))]
    fn reset(&self) {
        self.rung.swap(false, AcqRel);
    }
}

/// Where the work of [`Background::pieces`] hands over its pieces.
pub struct Pieces<T> {
    queue: SyncSender<T>,
    bell: Bell,
}

impl<T: Send + 'static> Pieces<T> {
    /// Hand over the next piece. If 32 are still waiting for the window, this waits until there is
    /// room. False means that nobody listens any more, as the window is closed: stop then. Work
    /// that waits for something else, or sends nothing for long, does not hear of that.
    pub fn send(&self, mut piece: T) -> bool {
        loop {
            piece = match self.queue.try_send(piece) {
                Ok(()) => {
                    self.bell.ring();
                    return true;
                }
                Err(TrySendError::Full(piece)) => piece,
                Err(TrySendError::Disconnected(_)) => return false,
            };
            std::thread::sleep(FULL);
        }
    }
}

/// A single operation prepared by [super::App::on_background].
/// Completion runs on the UI thread, with None if the thread could not
/// start. The callback is dropped when the loop exits. Already started
/// work may still finish, so check the document generation in the callback
/// and arrange cancellation in the worker when needed.
#[cfg_attr(not(any(test, target_os = "sumi")), allow(dead_code))]
pub struct Background {
    work: Box<dyn FnOnce(Bell) -> Payload + Send>,
    take: Option<Take>,
    complete: Complete,
}

impl Background {
    /// `complete` gets what `work` returns.
    pub fn new<T: Send + 'static>(
        work: impl FnOnce() -> T + Send + 'static,
        complete: impl FnOnce(Option<T>) + 'static,
    ) -> Self {
        Self {
            work: Box::new(move |_| Box::new(work())),
            take: None,
            complete: Box::new(move |result| {
                complete(result.and_then(|value| value.downcast::<T>().ok().map(|v| *v)))
            }),
        }
    }

    /// Work that hands over its result in pieces, to show the first ones while it goes on.
    ///
    /// `each` gets every piece in the order in which it was sent, and `done` comes once after the
    /// last one. Both run on the UI thread, so keep them short. `done(false)` means that the thread
    /// could not start; then there are no pieces. If the window closes first, neither is called
    /// again. The next operation is prepared after `done`.
    ///
    /// ```
    /// # use kami::{Background, State};
    /// # fn next_words() -> Option<String> { None }
    /// # fn job(answer: State<String>, busy: State<bool>) -> Background {
    /// Background::pieces(
    ///     |pieces| {
    ///         while let Some(words) = next_words() {
    ///             if !pieces.send(words) {
    ///                 break;
    ///             }
    ///         }
    ///     },
    ///     move |words| answer.update(|a| a.push_str(&words)),
    ///     move |_started| busy.set(false),
    /// )
    /// # }
    /// ```
    pub fn pieces<T: Send + 'static>(
        work: impl FnOnce(&Pieces<T>) + Send + 'static,
        mut each: impl FnMut(T) + 'static,
        done: impl FnOnce(bool) + 'static,
    ) -> Self {
        let (queue, ready) = sync_channel(QUEUE);
        Self {
            work: Box::new(move |bell| {
                work(&Pieces { queue, bell });
                Box::new(())
            }),
            take: Some(Box::new(move || ready.try_recv().map(&mut each).is_ok())),
            complete: Box::new(move |end| done(end.is_some())),
        }
    }
}

#[cfg(any(test, target_os = "sumi"))]
#[derive(Default)]
struct Slot {
    pending: Option<Complete>,
    ready: Option<Payload>,
    take: Option<Take>,
    /// Pieces taken in this turn.
    taken: usize,
    /// More pieces or the end can be there, so the loop must not wait.
    again: bool,
    bell: Bell,
    /// The note of the bell was read.
    rang: bool,
}

#[cfg(any(test, target_os = "sumi"))]
impl Slot {
    // A completion or a piece can decide a deferred close. Drain lifecycle
    // events again before the next piece, preparing more work or blocking on
    // the kernel port.
    fn pump(&mut self, prepare: &Prepare, spawn: impl FnOnce(Work) -> bool) -> bool {
        if let Some(take) = &mut self.take {
            if self.taken < TURN && take() {
                self.taken += 1;
                return true;
            }
            // After pieces the port gets a look, and only a turn without any resets the bell. The
            // inbox gives a note before what is in the port, so with a new note in each turn a
            // steady worker would keep all of that waiting.
            if self.taken > 0 {
                self.taken = 0;
                self.again = true;
                return false;
            }
            if std::mem::take(&mut self.rang) {
                self.bell.reset();
                if take() {
                    self.taken = 1;
                    return true;
                }
            }
        }
        if let Some(result) = self.ready.take()
            && let Some(complete) = self.pending.take()
        {
            // The worker has ended, and all its pieces are taken.
            self.take = None;
            complete(Some(result));
            return true;
        }
        if self.pending.is_none()
            && let Some(job) = prepare()
        {
            let (work, bell) = (job.work, self.bell.clone());
            if spawn(Box::new(move || work(bell))) {
                self.pending = Some(job.complete);
                self.take = job.take;
            } else {
                (job.complete)(None);
                return true;
            }
        }
        false
    }

    /// How long the loop may wait if it would wait until `until`.
    fn until(&mut self, until: u64) -> u64 {
        if std::mem::take(&mut self.again) {
            0
        } else {
            until
        }
    }
}

/// The slot, and the thread that works for it.
#[cfg(any(test, target_os = "sumi"))]
struct Worker {
    slot: Slot,
    tell: Tell,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(any(test, target_os = "sumi"))]
impl Worker {
    /// `tell` brings a note to the UI thread and wakes it. It must have room for two: one of each
    /// kind.
    fn new(tell: Tell) -> Self {
        let bell = Bell {
            tell: Some(tell.clone()),
            ..Bell::default()
        };
        Self {
            slot: Slot {
                bell,
                ..Slot::default()
            },
            tell,
            thread: None,
        }
    }

    fn pump(&mut self, prepare: &Prepare) -> bool {
        self.slot.pump(prepare, |work| {
            let tell = self.tell.clone();
            self.thread = std::thread::Builder::new()
                .spawn(move || tell(Note::End(work())))
                .ok();
            self.thread.is_some()
        })
    }

    fn hear(&mut self, note: Note) {
        match note {
            Note::Pieces => self.slot.rang = true,
            Note::End(result) => {
                // An app may have one thread besides this one, so the next can start only when this
                // one is gone. Its work is over, so that is soon.
                if let Some(thread) = self.thread.take() {
                    let _ = thread.join();
                }
                self.slot.ready = Some(result)
            }
        }
    }
}

#[cfg(target_os = "sumi")]
use sumi::lifecycle::inbox::{Inbox, Wake};

#[cfg(target_os = "sumi")]
pub(super) struct Events {
    inbox: Inbox<Note>,
    worker: Worker,
}

#[cfg(target_os = "sumi")]
impl Events {
    pub(super) fn new() -> Result<Self, sumi_rt::Error> {
        let (inbox, sender) = Inbox::new()?;
        Ok(Self {
            inbox,
            // There is always room for the note. If the kernel has no memory
            // for the wake-up, it lies there until something else wakes the
            // loop. If the receiver is gone, dropping the note cannot invoke
            // the UI callback.
            worker: Worker::new(Arc::new(move |note| {
                let _ = sender.send(note);
            })),
        })
    }

    pub(super) fn port(&self) -> sumi_rt::Handle {
        self.inbox.port()
    }

    pub(super) fn pump(&mut self, prepare: &Prepare) -> bool {
        self.worker.pump(prepare)
    }

    /// The key of what is ready. `None` sends the loop round again: a result came in, or it is
    /// `until`. Something is to be done then even if nothing arrived: a window asks again for what
    /// was refused, input has waited long enough for the clipboard, or a kept description is dropped.
    pub(super) fn wait(&mut self, until: u64) -> Result<Option<u64>, sumi_rt::Error> {
        match self.inbox.wait(self.worker.slot.until(until)) {
            Ok(Wake::Ready(key)) => Ok(Some(key)),
            Ok(Wake::Message(note)) => {
                self.worker.hear(note);
                Ok(None)
            }
            Err(sumi_rt::Error::TimedOut) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::{Cell, RefCell},
        io::Write,
        panic::{AssertUnwindSafe, catch_unwind},
        rc::Rc,
        sync::atomic::{AtomicUsize, Ordering::SeqCst},
        sync::mpsc::{Receiver, RecvTimeoutError, channel},
        time::Instant,
    };

    /// Longer than anything here takes, also on a busy machine.
    const LONG: Duration = Duration::from_secs(20);

    /// The event loop, without a window. The notes come in as through the inbox of the guest.
    struct Loop {
        worker: Worker,
        notes: Receiver<Note>,
        /// Goes last, and says so to the other end.
        _gone: std::sync::mpsc::Sender<()>,
        closing: Option<Receiver<()>>,
    }
    impl Drop for Loop {
        /// A close that waits for its worker would hang the test, so something else watches it.
        fn drop(&mut self) {
            let closing = self.closing.take().unwrap();
            std::thread::spawn(move || {
                if closing.recv_timeout(LONG) == Err(RecvTimeoutError::Timeout) {
                    // Not `eprintln`, which a test keeps to itself.
                    let _ = std::io::stderr().write_all(b"the close hangs\n");
                    std::process::abort()
                }
            });
        }
    }
    impl Loop {
        fn new() -> Self {
            let (tell, notes) = channel();
            let (gone, closing) = channel();
            Self {
                worker: Worker::new(Arc::new(move |note| {
                    let _ = tell.send(note);
                })),
                notes,
                _gone: gone,
                closing: Some(closing),
            }
        }
        /// Goes round until it is over. As in the guest, it sleeps if nothing says otherwise.
        fn run(&mut self, prepare: &Prepare, over: impl Fn() -> bool) {
            self.go_round(prepare, over, false)
        }
        /// `port` is that something always lies in the port.
        fn go_round(&mut self, prepare: &Prepare, over: impl Fn() -> bool, port: bool) {
            let start = Instant::now();
            while !over() {
                assert!(start.elapsed() < LONG);
                if !self.worker.pump(prepare) {
                    self.wait(port);
                }
            }
        }
        /// As the inbox of the guest: a note goes before what lies in the port. True if the loop
        /// got to the port.
        fn wait(&mut self, port: bool) -> bool {
            let until = self.worker.slot.until(u64::MAX);
            let note = match self.notes.try_recv() {
                Ok(note) => note,
                Err(_) if port => return true,
                Err(_) if until == 0 => return false,
                Err(_) => self.notes.recv_timeout(LONG).expect("nobody woke it"),
            };
            self.worker.hear(note);
            false
        }
        /// Waits for the worker without taking anything from it.
        fn until(&self, there: impl Fn() -> bool) {
            let start = Instant::now();
            while !there() {
                assert!(start.elapsed() < LONG);
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    /// Gives out these jobs, one after the other.
    fn jobs(jobs: impl IntoIterator<Item = Background>) -> Prepare {
        let jobs = RefCell::new(jobs.into_iter().collect::<std::collections::VecDeque<_>>());
        Box::new(move || jobs.borrow_mut().pop_front())
    }
    fn idle() -> Prepare {
        Box::new(|| None)
    }
    fn busy() -> Prepare {
        Box::new(|| panic!("asked for work while some is going on"))
    }
    fn never<T>(_: T) {
        panic!("nobody listens any more")
    }

    /// Sends 0, 1, 2 and so on until nobody listens. The counter is what was handed over, and the
    /// receiver hears when the work is over.
    fn endless() -> (
        impl FnOnce(&Pieces<usize>) + Send,
        Arc<AtomicUsize>,
        Receiver<()>,
    ) {
        let (over, ended) = channel();
        let sent = Arc::new(AtomicUsize::new(0));
        let count = sent.clone();
        let work = move |pieces: &Pieces<usize>| {
            while pieces.send(count.load(SeqCst)) {
                count.fetch_add(1, SeqCst);
            }
            let _ = over.send(());
        };
        (work, sent, ended)
    }

    #[test]
    fn pieces_arrive_in_order_and_then_the_end() {
        let ui = std::thread::current().id();
        let log = Rc::new(RefCell::new(Vec::new()));
        let ends = Rc::new(RefCell::new(Vec::new()));
        let (seen, end, so_far) = (log.clone(), ends.clone(), log.clone());
        let prepare = jobs([Background::pieces(
            move |pieces| {
                assert_ne!(std::thread::current().id(), ui);
                for i in 0..100 {
                    assert!(pieces.send(i))
                }
            },
            move |i| {
                assert_eq!(std::thread::current().id(), ui);
                seen.borrow_mut().push(i)
            },
            move |started| {
                assert_eq!(std::thread::current().id(), ui);
                end.borrow_mut().push((started, so_far.borrow().len()))
            },
        )]);
        let mut l = Loop::new();
        l.run(&prepare, || !ends.borrow().is_empty());
        assert_eq!(*log.borrow(), (0..100).collect::<Vec<_>>());
        assert!(!l.worker.pump(&prepare));
        assert_eq!(*ends.borrow(), [(true, 100)]);
        // What the callbacks held is free again.
        assert_eq!(Rc::strong_count(&log), 1);
    }

    #[test]
    fn a_piece_wakes_the_loop_before_the_work_is_over() {
        let (go, wait) = channel::<()>();
        let seen = Rc::new(Cell::new(0));
        let (count, done) = (seen.clone(), seen.clone());
        let prepare = jobs([Background::pieces(
            move |pieces| {
                for i in 1..=2 * TURN {
                    pieces.send(i);
                    wait.recv_timeout(LONG).unwrap();
                }
            },
            move |i| count.set(i),
            move |_| done.set(99),
        )]);
        let mut l = Loop::new();
        for i in 1..=2 * TURN {
            l.run(&prepare, || seen.get() == i);
            // It looks once more. With nothing left it then sleeps, however many came before.
            assert!(!l.worker.pump(&busy()));
            assert_eq!(l.worker.slot.until(7), 0);
            assert!(!l.worker.pump(&busy()));
            assert_eq!(l.worker.slot.until(7), 7);
            go.send(()).unwrap();
        }
        l.run(&prepare, || seen.get() == 99);
    }

    #[test]
    fn a_full_inbox_holds_the_worker() {
        let (work, sent, _ended) = endless();
        let seen = Rc::new(Cell::new(0));
        let next = seen.clone();
        let prepare = jobs([Background::pieces(
            work,
            move |i| {
                assert_eq!(i, next.get());
                next.set(i + 1)
            },
            never,
        )]);
        let mut l = Loop::new();
        assert!(!l.worker.pump(&prepare));
        l.until(|| sent.load(SeqCst) == QUEUE);
        std::thread::sleep(4 * FULL);
        assert_eq!(sent.load(SeqCst), QUEUE);
        // A window with much input can take pieces for long before the note is read. There is no
        // second one, so the inbox of the guest never gets full.
        let start = Instant::now();
        while seen.get() < 2 * QUEUE {
            assert!(start.elapsed() < LONG);
            l.worker.pump(&busy());
        }
        assert_eq!(l.notes.try_iter().count(), 1);
        l.worker.hear(Note::Pieces);
        // The piece that had to wait is not lost, and those after it come too.
        l.run(&busy(), || seen.get() >= 3 * QUEUE);
    }

    #[test]
    fn a_piece_that_comes_just_before_the_bell_is_reset_is_found() {
        // The queue is empty at the first look. Then a piece comes, but the bell does not ring, as
        // it was not reset yet.
        let mut looks = 0;
        let mut slot = Slot {
            pending: Some(Box::new(never)),
            take: Some(Box::new(move || {
                looks += 1;
                looks == 2
            })),
            rang: true,
            ..Slot::default()
        };
        assert!(slot.pump(&busy(), |_| unreachable!()));
        assert!(!slot.pump(&busy(), |_| unreachable!()));
    }

    #[test]
    fn a_quick_worker_leaves_turns_to_the_window() {
        let (work, sent, _ended) = endless();
        let seen = Rc::new(Cell::new(0));
        let count = seen.clone();
        let prepare = jobs([Background::pieces(
            work,
            move |_| count.set(count.get() + 1),
            never,
        )]);
        let mut l = Loop::new();
        l.worker.pump(&prepare);
        let note = l.notes.recv_timeout(LONG).unwrap();
        l.worker.hear(note);
        for turn in 1..=10 {
            l.until(|| sent.load(SeqCst) - seen.get() >= TURN);
            while l.worker.pump(&busy()) {}
            assert_eq!(seen.get(), turn * TURN);
            // There is more, so it only looks at what came for the window, and does so once.
            assert_eq!(l.worker.slot.until(7), 0);
            assert_eq!(l.worker.slot.until(7), 7);
            // The inbox gives a note before what came for the window, so there must be none.
            assert!(l.notes.try_recv().is_err());
        }
    }

    #[test]
    fn a_steady_worker_leaves_the_port_to_others() {
        // So many pieces come while the window is painted, in one of so many turns.
        for (pieces, every) in [
            (1, 1),
            (2, 1),
            (3, 1),
            (7, 1),
            (8, 1),
            (9, 1),
            (1, 2),
            (3, 2),
            (1, 3),
        ] {
            let (go, wait) = channel::<()>();
            let sent = Arc::new(AtomicUsize::new(0));
            let count = sent.clone();
            let seen = Rc::new(Cell::new(0));
            let (next, last, ended) = (seen.clone(), seen.clone(), Rc::new(Cell::new(None)));
            let end = ended.clone();
            let prepare = jobs([Background::pieces(
                move |pieces| {
                    for i in 0.. {
                        if wait.recv_timeout(LONG).is_err() {
                            return;
                        }
                        pieces.send(i);
                        count.fetch_add(1, SeqCst);
                    }
                },
                move |i| {
                    assert_eq!(i, next.get());
                    next.set(i + 1)
                },
                move |_| end.set(Some(last.get())),
            )]);
            let mut l = Loop::new();
            l.worker.pump(&prepare);
            let (mut told, mut missed) = (0, 0);
            for turn in 0..24 {
                while l.worker.pump(&busy()) {}
                if turn % every == 0 {
                    (0..pieces).for_each(|_| go.send(()).unwrap());
                    told += pieces;
                    l.until(|| sent.load(SeqCst) == told);
                }
                missed = if l.wait(true) { 0 } else { missed + 1 };
                assert!(missed <= 2, "{pieces} pieces in 1 of {every} turns");
            }
            drop(go);
            l.go_round(&idle(), || ended.get().is_some(), true);
            assert_eq!(ended.get(), Some(told));
        }
    }

    #[test]
    fn the_end_comes_while_the_port_is_busy() {
        // None, some, exactly a turn of them, and more than the queue holds.
        for count in [0, 3, TURN, 2 * QUEUE + 1] {
            let seen = Rc::new(Cell::new(0));
            let (each, last) = (seen.clone(), seen.clone());
            let ended = Rc::new(Cell::new(None));
            let end = ended.clone();
            let prepare = jobs([Background::pieces(
                move |pieces| (0..count).for_each(|i| assert!(pieces.send(i))),
                move |_| each.set(each.get() + 1),
                move |started| end.set(Some((started, last.get()))),
            )]);
            Loop::new().go_round(&prepare, || ended.get().is_some(), true);
            assert_eq!(ended.get(), Some((true, count)));
        }
    }

    #[test]
    fn the_bell_rings_after_the_piece_is_there() {
        let (queue, ready) = sync_channel(1);
        let ready = std::sync::Mutex::new(ready);
        let (rang, heard) = channel();
        let tell: Tell = Arc::new(move |_| {
            rang.send(ready.lock().unwrap().try_recv()).unwrap();
        });
        let bell = Bell {
            tell: Some(tell),
            ..Bell::default()
        };
        assert!(Pieces { queue, bell }.send(5));
        assert_eq!(heard.try_iter().collect::<Vec<_>>(), [Ok(5)]);
    }

    #[test]
    fn a_worker_that_waits_for_room_sleeps() {
        let (work, sent, _ended) = endless();
        let mut l = Loop::new();
        l.worker
            .pump(&jobs([Background::pieces(work, drop, never)]));
        l.until(|| sent.load(SeqCst) == QUEUE);
        let mut waited = Duration::ZERO;
        for more in 1..=20 {
            // Now it has found the queue full.
            std::thread::sleep(Duration::from_millis(1));
            assert!(l.worker.slot.take.as_mut().unwrap()());
            let start = Instant::now();
            while sent.load(SeqCst) < QUEUE + more {
                assert!(start.elapsed() < LONG);
                std::hint::spin_loop();
            }
            waited += start.elapsed();
        }
        // It sees the room when it wakes, so at any time within its sleep. One that does not sleep
        // sees it at once.
        assert!(waited > 2 * FULL, "{waited:?}");
    }

    #[test]
    fn a_closed_window_ends_the_worker() {
        let (work, sent, ended) = endless();
        let mut l = Loop::new();
        l.worker
            .pump(&jobs([Background::pieces(work, never, never)]));
        l.until(|| sent.load(SeqCst) == QUEUE);
        drop(l);
        ended.recv_timeout(LONG).unwrap();
        assert_eq!(sent.load(SeqCst), QUEUE);
    }

    #[test]
    fn a_silent_worker_holds_up_neither_the_loop_nor_the_close() {
        let (go, wait) = channel::<()>();
        let (tell, heard) = channel();
        let mut l = Loop::new();
        let seen = Rc::new(Cell::new(false));
        let first = seen.clone();
        let prepare = jobs([Background::pieces(
            move |pieces| {
                pieces.send(());
                wait.recv_timeout(LONG).unwrap();
                tell.send(pieces.send(())).unwrap();
            },
            move |()| assert!(!first.replace(true)),
            never,
        )]);
        l.run(&prepare, || seen.get());
        assert!(!l.worker.pump(&busy()));
        assert_eq!(l.worker.slot.until(7), 0);
        assert!(!l.worker.pump(&busy()));
        // The loop sleeps meanwhile.
        assert_eq!(l.worker.slot.until(7), 7);
        // The worker is still busy, so this would not end if it waited for it.
        drop(l);
        go.send(()).unwrap();
        assert_eq!(heard.recv_timeout(LONG), Ok(false));
    }

    #[test]
    fn the_next_job_waits_for_the_last_thread() {
        // The last thing that a thread does: it drops what belongs to it.
        struct Late(Arc<AtomicUsize>);
        impl Drop for Late {
            fn drop(&mut self) {
                std::thread::sleep(Duration::from_millis(50));
                self.0.fetch_sub(1, SeqCst);
            }
        }
        thread_local!(static LATE: RefCell<Option<Late>> = const { RefCell::new(None) });
        let alive = Arc::new(AtomicUsize::new(0));
        let ended = Rc::new(Cell::new(0));
        let start = {
            let alive = alive.clone();
            move || {
                assert_eq!(alive.fetch_add(1, SeqCst), 0, "a second worker");
                LATE.set(Some(Late(alive.clone())));
            }
        };
        let end = {
            let (alive, ended) = (alive.clone(), ended.clone());
            move || {
                assert_eq!(alive.load(SeqCst), 0, "the thread is still there");
                ended.set(ended.get() + 1)
            }
        };
        let piece = || {
            let (start, end) = (start.clone(), end.clone());
            Background::pieces(
                move |pieces| {
                    start();
                    pieces.send(1);
                },
                drop,
                move |_| end(),
            )
        };
        let whole = || {
            let end = end.clone();
            Background::new(start.clone(), move |_| end())
        };
        let prepare = jobs([piece(), piece(), whole(), whole(), piece()]);
        Loop::new().run(&prepare, || ended.get() == 5);
    }

    #[test]
    fn each_and_done_can_ask_for_the_next_job() {
        let log = Rc::new(RefCell::new(String::new()));
        let asked = Rc::new(Cell::new(0));
        let prepare: Prepare = {
            let (log, asked) = (log.clone(), asked.clone());
            Box::new(move || {
                let job = asked.get();
                if job == 0 || job > 3 {
                    return None;
                }
                asked.set(0);
                let (each, done) = (log.clone(), log.clone());
                let (early, late) = (asked.clone(), asked.clone());
                Some(Background::pieces(
                    |pieces| {
                        pieces.send('a');
                        pieces.send('b');
                    },
                    move |c| {
                        if job == 1 {
                            early.set(2)
                        }
                        each.borrow_mut().push(c)
                    },
                    move |_| {
                        if job == 2 {
                            late.set(3)
                        }
                        done.borrow_mut().push_str(&job.to_string())
                    },
                ))
            })
        };
        asked.set(1);
        Loop::new().run(&prepare, || log.borrow().len() == 9);
        assert_eq!(*log.borrow(), "ab1ab2ab3");
    }

    #[test]
    fn a_close_from_a_piece_or_the_end_comes_before_anything_else() {
        // After each of them the loop looks at once whether the window is to close.
        let seen = Rc::new(Cell::new(0));
        let (each, done) = (seen.clone(), seen.clone());
        let mut l = Loop::new();
        l.worker.pump(&jobs([Background::pieces(
            |pieces| (0..3).for_each(|i| assert!(pieces.send(i))),
            move |_| each.set(each.get() + 1),
            move |_| done.set(done.get() + 1),
        )]));
        while l.worker.slot.ready.is_none() {
            let note = l.notes.recv_timeout(LONG).unwrap();
            l.worker.hear(note);
        }
        for i in 1..=3 {
            assert!(l.worker.pump(&busy()));
            assert_eq!(seen.get(), i);
        }
        assert!(!l.worker.pump(&busy()));
        assert_eq!(l.worker.slot.until(7), 0);
        assert!(l.worker.pump(&busy()));
        assert_eq!(seen.get(), 4);
        assert!(!l.worker.pump(&idle()));
    }

    #[test]
    fn pieces_without_a_thread_end_once() {
        let ended = Rc::new(RefCell::new(Vec::new()));
        let end = ended.clone();
        let prepare = jobs([Background::pieces(
            |pieces| {
                pieces.send(1);
            },
            never,
            move |started| end.borrow_mut().push(started),
        )]);
        let mut slot = Slot::default();
        assert!(slot.pump(&prepare, |_| false));
        assert!(!slot.pump(&prepare, |_| unreachable!()));
        assert_eq!(*ended.borrow(), [false]);
    }

    // In Sumi a panic ends the whole app, wherever it is. Here the stack unwinds, and that shows that
    // nothing hides it and nothing runs twice.
    #[test]
    fn a_panic_is_not_taken_for_an_end() {
        let mut l = Loop::new();
        l.worker.pump(&jobs([Background::pieces(
            |_: &Pieces<()>| panic!("work"),
            never,
            never,
        )]));
        l.until(|| l.worker.thread.as_ref().unwrap().is_finished());
        assert!(l.notes.try_recv().is_err());
        assert!(!l.worker.pump(&busy()));

        let (work, _, ended) = endless();
        let mut l = Loop::new();
        let prepare = jobs([Background::pieces(work, |_| panic!("each"), never)]);
        let turns = catch_unwind(AssertUnwindSafe(|| l.run(&prepare, || false)));
        assert!(turns.is_err());
        drop(l);
        ended.recv_timeout(LONG).unwrap();

        let mut l = Loop::new();
        let prepare = jobs([Background::pieces(
            |_: &Pieces<()>| (),
            never,
            |_| panic!("done"),
        )]);
        let turns = catch_unwind(AssertUnwindSafe(|| l.run(&prepare, || false)));
        assert!(turns.is_err());
        assert!(!l.worker.pump(&idle()));
    }

    #[test]
    fn only_one_job_runs_and_only_the_ui_delivers_its_result() {
        let ui = std::thread::current().id();
        let calls = Rc::new(Cell::new(0));
        let queued = Rc::new(Cell::new(true));
        let prepare: Prepare = Box::new({
            let calls = calls.clone();
            let queued = queued.clone();
            move || {
                let calls = calls.clone();
                queued.replace(false).then(|| {
                    Background::new(
                        move || {
                            assert_ne!(std::thread::current().id(), ui);
                            42
                        },
                        move |result| {
                            assert_eq!(std::thread::current().id(), ui);
                            assert_eq!(result, Some(42));
                            calls.set(calls.get() + 1);
                        },
                    )
                })
            }
        });
        let mut slot = Slot::default();
        let mut worker = None;
        slot.pump(&prepare, |work| {
            worker = Some(std::thread::spawn(work));
            true
        });
        let busy: Prepare = Box::new(|| panic!("busy slot polled"));
        assert!(!slot.pump(&busy, |_| unreachable!()));
        slot.ready = Some(worker.unwrap().join().unwrap());
        assert_eq!(calls.get(), 0);
        assert!(slot.pump(&busy, |_| unreachable!()));
        assert!(!slot.pump(&prepare, |_| unreachable!()));
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn direct_peer_loss_notifies_once_before_a_late_worker_returns() {
        use super::super::{Closing, Observer, direct_event, next_event};
        use sumi::{
            Intent,
            lifecycle::{Dispatcher, Event, Launch},
        };
        let mut app = Dispatcher::new(Launch {
            reason: Intent::Direct,
            instance: None,
            window: 0,
            generation: 0,
        });
        let losses = Rc::new(Cell::new(0));
        let count = losses.clone();
        let mut observer: Option<Observer> = Some(Box::new(move |event| {
            if matches!(event, Event::DesktopLost) {
                count.set(count.get() + 1);
            }
        }));
        let mut closing = Closing::default();
        let mut poll = |app: &mut Dispatcher<()>| next_event(app, &mut observer, &mut closing);
        while let Some(event) = poll(&mut app) {
            if matches!(event, Event::DidFinishLaunching(_)) {
                assert!(app.attach_direct(1, 4));
            }
        }
        app.opened();
        assert!(matches!(poll(&mut app), Some(Event::DidOpen(4))));
        let mut late = None;
        let mut slot = Slot::default();
        let prepare: Prepare =
            Box::new(|| Some(Background::new(|| (), |_| panic!("late callback"))));
        slot.pump(&prepare, |work| {
            late = Some(work);
            true
        });
        assert!(
            direct_event::<()>(&mut app, || Err(crate::Error::Platform(
                -8, // sumi_abi::Error::PeerClosed on the wire
            )))
            .is_none()
        );
        assert!(matches!(poll(&mut app), Some(Event::DesktopLost)));
        assert!(app.ended());
        assert!(poll(&mut app).is_none());
        drop(slot);
        drop(late.unwrap()());
        assert_eq!(losses.get(), 1);
    }

    #[test]
    fn failed_spawn_reports_once_and_exit_discards_late_completion() {
        let failed = Rc::new(Cell::new(0));
        let prepare: Prepare = Box::new({
            let failed = failed.clone();
            move || {
                let failed = failed.clone();
                Some(Background::new(
                    || 1,
                    move |result| {
                        assert!(result.is_none());
                        failed.set(failed.get() + 1);
                    },
                ))
            }
        });
        let mut slot = Slot::default();
        assert!(slot.pump(&prepare, |_| false));
        assert_eq!(failed.get(), 1);
        let mut late = None;
        slot.pump(&prepare, |work| {
            late = Some(work);
            true
        });
        drop(slot);
        drop(late.unwrap()());
        assert_eq!(failed.get(), 1);
    }
}
