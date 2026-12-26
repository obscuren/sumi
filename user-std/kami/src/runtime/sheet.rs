//! The sheet: one program has a place at the top of the desktop, from where its window comes down while
//! the windows of the others make room below it. The desktop starts it by itself, before anybody asks for
//! it. It draws once then, closed, so that it can show at once later, and until then the desktop does not
//! take it for ready.
use crate::State;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
#[cfg(any(test, target_os = "sumi"))]
use {
    super::{
        Result,
        draw::{Memory, Screen},
    },
    sumi_proto::window::desktop::sheet::{CLOSED, CONVERSATION, LEAST, RUNNER, STARTED, WINDOW},
};

/// Where the window of an app with a [`Sheet`] is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum At {
    /// Out of sight, above the screen. The app runs on.
    Closed,
    /// At the top, and so high: a line or two.
    Runner(u32),
    /// At the top, and so high: with room to read.
    Conversation(u32),
    /// An ordinary window. So is every app that has no place at the top.
    #[default]
    Window,
}
/// The place of an app at the top of the desktop. The desktop gives it to one program, and in all others
/// this stays at [`At::Window`] and does nothing. Take it with [`App::sheet`](super::App::sheet). All
/// clones are the same one.
///
/// The app asks for a place with [`go`](Self::go), and the person moves the edge with the mouse. What
/// came of both is in [`at`](Self::at). A view that asks for it is made anew when it changes. If the app is
/// asked for again while it is closed, Kami opens it as the runner, or as high as the app
/// [wants](Self::opens). If the person closes its window, it goes
/// back to the top, closed, and does not end.
///
/// ```
/// use kami::prelude::*;
///
/// let app = App::new("Search");
/// let sheet = app.sheet();
/// sheet.runner(65);
/// let app = app.window("Search", move |_| match sheet.at() {
///     At::Conversation(_) => Text::new("With room for what was found"),
///     _ => Text::new("One line"),
/// });
/// ```
#[derive(Clone, Default)]
pub struct Sheet(Rc<Inner>);
type Moved = Rc<dyn Fn(At)>;
#[cfg_attr(not(any(test, target_os = "sumi")), allow(dead_code))]
#[derive(Default)]
struct Inner {
    place: Cell<Place>,
    at: State<At>,
    wish: Cell<Option<Wish>>,
    /// The person asked for the app, and where the sheet is then is still to be read. `until` as in `Wish`.
    chosen: Cell<Option<Option<u64>>>,
    runner: Cell<u32>,
    opens: Cell<Option<u32>>,
    /// It was closed, and has not stood still since at the place where it opens.
    opening: Cell<bool>,
    /// The one that the desktop knows of.
    told: Cell<u32>,
    key: Cell<Key>,
    terminal: RefCell<Option<Rc<dyn Fn()>>>,
    /// Until when the edge moves at least.
    moves: State<bool>,
    until: Cell<Option<u64>>,
    /// When the memory of a picture was last given back, and until when it is kept now.
    given: Cell<Option<u64>>,
    keeps: Cell<Option<u64>>,
    /// It has opened, and has no new picture since.
    opened: Cell<bool>,
    /// When it closes again, as there is no memory for that picture.
    ends: Cell<Option<u64>>,
    rests: State<u64>,
    moved: RefCell<Option<Moved>>,
}
/// What the desktop still has to do.
#[cfg_attr(not(any(test, target_os = "sumi")), allow(dead_code))]
#[derive(Clone, Copy)]
struct Wish {
    to: At,
    /// The app says too that the person has started another one from it.
    started: bool,
    /// How long it is worth it. The time is known at the next turn.
    until: Option<u64>,
    /// The desktop took the request. Its next word is the answer, so it is not made again before that.
    taken: bool,
}
#[cfg_attr(not(any(test, target_os = "sumi")), allow(dead_code))]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Place {
    #[default]
    None,
    /// It has to close before its first picture, or that would show.
    Closing,
    Drawing,
    Ready,
}
/// The key for the sheet.
#[cfg_attr(not(any(test, target_os = "sumi")), allow(dead_code))]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Key {
    #[default]
    Free,
    Wanted,
    Bound,
}
/// The desktop slides for 0.3 seconds, and says where to only at the start.
#[cfg(any(test, target_os = "sumi"))]
const SLIDE: u64 = 400_000_000;
/// A place that the desktop refuses for so long is not asked for any more. Nobody wants a sheet that comes
/// down by itself after a lock.
#[cfg(any(test, target_os = "sumi"))]
const PATIENCE: u64 = 2_000_000_000;
/// A closed sheet that draws again within this time keeps its memory until it draws no more. An app that counts
/// seconds draws once in each.
#[cfg(any(test, target_os = "sumi"))]
const QUIET: u64 = 1_500_000_000;
/// An open sheet without memory for a picture closes after this. The desktop waits for 3 seconds, and then
/// takes the app for hung and ends it. It ignores a close in the first second.
#[cfg(any(test, target_os = "sumi"))]
const SHORT: u64 = 2_000_000_000;
/// How soon it is asked again if the sheet is still open then.
#[cfg(any(test, target_os = "sumi"))]
const AGAIN: u64 = 250_000_000;

impl Sheet {
    #[must_use]
    pub fn at(&self) -> At {
        self.0.at.get()
    }
    /// Asks the desktop for this place. The height is a wish, as there can be less room.
    pub fn go(&self, to: At) {
        if let At::Runner(height) = to {
            self.0.runner.set(height)
        }
        let asked = |wish: Wish| wish.taken && wish.to == to && !wish.started;
        if self.0.place.get() != Place::None
            && to != self.at()
            && !self.0.wish.get().is_some_and(asked)
        {
            self.0.wish.set(Some(Wish {
                to,
                started: false,
                until: None,
                taken: false,
            }))
        }
    }
    /// The person has just started another app from this one, by Return or a click. The sheet closes, and
    /// what they type from now on waits for the window of that app. As a window it stays where it is. The
    /// desktop only believes it after such a press here, so call this at once.
    pub fn started(&self) {
        if self.0.place.get() != Place::None {
            let window = self.at() == At::Window;
            self.0.wish.set(Some(Wish {
                to: if window { At::Window } else { At::Closed },
                started: true,
                until: None,
                taken: false,
            }))
        }
    }
    /// From now on Super+Space opens the sheet, and closes it again. Super+Enter calls `terminal`. As
    /// long as another program has the key, the app asks again. It does nothing without the place.
    pub fn takes_key(&self, terminal: impl Fn() + 'static) {
        self.0.terminal.replace(Some(Rc::new(terminal)));
        if self.0.key.get() == Key::Free {
            self.0.key.set(Key::Wanted)
        }
    }
    /// How high the runner is to be, now or at the next opening. The person can also pull it down by the
    /// edge of the screen, and then it takes this height too.
    pub fn runner(&self, height: u32) {
        self.0.runner.set(height)
    }
    /// Whether the next opening gives room to read, and how high, as when there is something that the
    /// person has not seen. With `None` it opens as the runner. From the launcher it comes down to
    /// this height at once. If the person pulls it down only as far as the runner, it goes on to this
    /// height when it stands still.
    pub fn opens(&self, height: Option<u32>) {
        self.0.opens.set(height)
    }
    /// Whether the app has the place at all, wherever it is now.
    #[must_use]
    pub fn has_place(&self) -> bool {
        self.0.place.get() != Place::None
    }
    /// Called when the place or the height is another one, also if the person moved the edge. The desktop can
    /// say the same place once more, such as after another height for the closed runner.
    pub fn on_moved(&self, moved: impl Fn(At) + 'static) {
        self.0.moved.replace(Some(Rc::new(moved)));
    }
    /// The edge moves, by the person or in a slide. Nobody can read in it now.
    #[must_use]
    pub fn moving(&self) -> bool {
        self.0.moves.get()
    }
    /// How often it came to stand still. Give this as a [version](crate::View::only_as_shown) to what the
    /// person has to read before a press: the time for that begins then.
    #[must_use]
    pub fn rests(&self) -> u64 {
        self.0.rests.get()
    }
}
/// What happens to it, for the loop and for tests.
#[cfg(any(test, feature = "testing", target_os = "sumi"))]
impl Sheet {
    fn came(&self, at: At) {
        let top = !matches!(at, At::Closed | At::Window);
        let opens = top && self.at() == At::Closed;
        if opens {
            self.0.opened.set(true)
        }
        let ours = self.0.wish.get().filter(|its| its.taken && its.to == at);
        if at == At::Closed && ours.is_some() {
            // It closed by itself, so the next opening has all the time again.
            self.0.ends.set(None)
        }
        // The person or a lock closed it, so nothing from before may open it.
        // And what the app had still to say of that close would close it again.
        let old = |wish: &Wish| wish.taken || opens && wish.to == At::Closed;
        let stays = |wish: &Wish| at != At::Closed && !old(wish);
        self.0.wish.set(self.0.wish.get().filter(stays));
        if at == At::Closed && self.0.ends.get().is_some() {
            // The person closed it. The desktop goes on counting at the next opening, unless it hears that
            // the app lives.
            self.0.wish.set(Some(Wish {
                to: at,
                started: false,
                until: None,
                taken: false,
            }))
        }
        let closed = self.0.at.get() == At::Closed || self.0.opening.get();
        self.0.opening.set(closed && top);
        self.0.at.set(at);
        // A window does not slide.
        self.0.moves.set(at != At::Window);
        let moved = self.0.moved.borrow().clone();
        if let Some(moved) = moved {
            moved(at)
        }
    }
    fn stands(&self) {
        if self.0.moves.get() {
            self.0.moves.set(false);
            self.0.rests.update(|rests| *rests += 1);
            self.goes_on()
        }
        self.0.until.set(None)
    }
    /// The person can still hold the edge. Then nothing comes of this, and it is asked again when they have
    /// let go and the edge has moved to its place.
    fn goes_on(&self) {
        let higher = self.0.opens.get().filter(|_| self.0.opening.get());
        match (self.at(), higher) {
            (At::Runner(_), Some(height)) => self.go(At::Conversation(height)),
            _ => self.0.opening.set(false),
        }
    }
    /// The person wants to see the app, wherever it seems to be. What waits to be read is older than that,
    /// so [`turn`](Self::turn) opens it once that is read, if it is closed then.
    pub(super) fn asked(&self) {
        if self.0.place.get() == Place::Ready {
            let closes = |wish: &Wish| !wish.taken && wish.to == At::Closed;
            self.0
                .wish
                .set(self.0.wish.get().filter(|its| !closes(its)));
            self.0.chosen.set(Some(None))
        }
    }
    pub(super) fn terminal(&self) {
        let terminal = self.0.terminal.borrow().clone();
        if let Some(terminal) = terminal {
            terminal()
        }
    }
    fn opens_if_closed(&self, until: Option<u64>) {
        self.0.chosen.set(None);
        if self.at() == At::Closed {
            let runner = At::Runner(self.0.runner.get());
            self.0.wish.set(Some(Wish {
                to: self.0.opens.get().map_or(runner, At::Conversation),
                started: false,
                until,
                taken: false,
            }))
        }
    }
}
/// For the app's own tests. They run without a desktop, and play its part with these. Only the feature
/// `testing` has them: an app that calls them would not know any more where it is.
#[cfg(any(test, feature = "testing"))]
impl Sheet {
    /// A sheet with a place, closed.
    #[must_use]
    pub fn without_desktop() -> Self {
        let sheet = Self::default();
        sheet.0.place.set(Place::Ready);
        sheet.0.at.set(At::Closed);
        sheet
    }
    /// What the app has asked for since the last call.
    #[must_use]
    pub fn asked_for(&self) -> Option<At> {
        self.0.wish.take().map(|wish| wish.to)
    }
    /// Whether what it asks for says that the person has [started](Self::started) an app from it. Look
    /// before [`asked_for`](Self::asked_for) takes that.
    #[must_use]
    pub fn says_started(&self) -> bool {
        self.0.wish.get().is_some_and(|wish| wish.started)
    }
    /// Whether it wants [the key](Self::takes_key) or has it.
    #[must_use]
    pub fn has_key(&self) -> bool {
        self.0.key.get() != Key::Free
    }
    /// The person presses Super+Enter.
    pub fn terminal_key(&self) {
        self.terminal()
    }
    /// What it has said last of the height of its [`runner`](Self::runner).
    #[must_use]
    pub fn runner_height(&self) -> u32 {
        self.0.runner.get()
    }
    /// The person chooses the app in the launcher.
    pub fn is_chosen(&self) {
        self.asked();
        self.opens_if_closed(None)
    }
    /// The edge moves here, and goes on moving until [`stands_still`](Self::stands_still).
    pub fn moves_to(&self, at: At) {
        self.came(at)
    }
    pub fn stands_still(&self) {
        self.stands()
    }
}
/// For the loop.
#[cfg(any(test, target_os = "sumi"))]
impl Sheet {
    /// `appd` has given this program the place of the sheet.
    pub(super) fn takes_place(&self) {
        self.0.place.set(Place::Closing);
        self.0.at.set(At::Closed)
    }
    /// Whether the desktop hears that the app is ready at its first size, and not at its first picture.
    pub(super) fn ready_at_once(&self) -> bool {
        !self.has_place()
    }
    /// Asks for what is due, and says whether the app may draw. What is refused for a while is asked
    /// again in the next turn, like all that `draw` asks for.
    pub(super) fn turn(&self, w: &mut impl Screen, now: u64) -> Result<bool> {
        let place = self.0.place.get();
        if matches!(place, Place::None | Place::Drawing) {
            return Ok(true);
        }
        // The desktop gives it only to who has the place.
        if place == Place::Ready && self.0.key.get() == Key::Wanted && w.sheet_key()? {
            self.0.key.set(Key::Bound)
        }
        let old = |wish: &Wish| wish.until.is_some_and(|until| now >= until);
        self.0.wish.set(self.0.wish.get().filter(|its| !old(its)));
        self.was_chosen(w, now);
        let runner = self.0.runner.get().max(LEAST);
        let wish = self.0.wish.get().filter(|_| place == Place::Ready);
        if wish.is_some_and(|wish| wish.taken) {
            // Where it is by now is still to be heard. The person can have closed it since.
            return Ok(true);
        }
        let (position, height) = match wish.map_or(self.at(), |wish| wish.to) {
            _ if wish.is_some_and(|wish| wish.started) => (STARTED, 0),
            At::Closed => (CLOSED, runner),
            At::Runner(_) => (RUNNER, runner),
            At::Conversation(height) => (CONVERSATION, height.max(LEAST)),
            At::Window => (WINDOW, 0),
        };
        let has_runner = matches!(position, CLOSED | RUNNER);
        // The app knows the height only with a picture, and it can change. There can be less room, so what
        // it has is no reason to ask again.
        if wish.is_none() && !(has_runner && self.0.told.get() != runner) {
            return Ok(true);
        }
        let until = Some(now.saturating_add(PATIENCE));
        let wish = wish.map(|wish| Wish {
            until: wish.until.or(until),
            ..wish
        });
        // The person can have closed the sheet while the app was busy. Asked before that is read, it would
        // open again and take the keys.
        let done = !w.sheet_waits() && w.sheet(position, height)?;
        if done && has_runner {
            self.0.told.set(runner)
        }
        if let Some(wish) = wish {
            self.0.wish.set(Some(Wish {
                taken: done,
                ..wish
            }))
        }
        if place == Place::Closing && done {
            self.0.place.set(Place::Drawing)
        }
        Ok(place == Place::Ready || done)
    }
    /// Closed, it waits without the memory of its picture, which is as wide as the screen. It can wait so
    /// all day. When it opens, the desktop shows its own copy until the next picture. `due` is that the
    /// app still has to draw. Says when the loop has to come round for this.
    pub(super) fn gives_back(&self, w: &mut impl Screen, due: bool, now: u64) -> u64 {
        const NOT_NOW: u64 = u64::MAX;
        let memory = w.memory();
        if matches!(memory, Memory::Sent | Memory::Idle) {
            self.0.ends.set(None)
        }
        if self.0.place.get() != Place::Ready {
            return NOT_NOW;
        }
        if self.at() != At::Closed {
            return self.closes_again(memory, due, now);
        }
        if due || memory == Memory::Sent {
            // An answer can come in pieces while nobody looks. New memory for each would be two more
            // requests every time.
            let again = self
                .0
                .given
                .get()
                .is_some_and(|at| now < at.saturating_add(QUIET));
            if again || self.0.keeps.get().is_some() {
                self.0.keeps.set(Some(now.saturating_add(QUIET)))
            }
            return NOT_NOW;
        }
        let asks = self.0.wish.get().is_some() || self.0.chosen.get().is_some();
        if memory != Memory::Idle || asks {
            return NOT_NOW;
        }
        if let Some(until) = self.0.keeps.get().filter(|until| now < *until) {
            return until;
        }
        // It can be about to open. The loop reads that next, and comes back here.
        if !w.sheet_waits() {
            w.give_back();
            self.0.given.set(Some(now));
            self.0.keeps.set(None)
        }
        NOT_NOW
    }
    /// An opening for which there is no memory. The app lives and keeps all that it has, and the next opening
    /// tries again.
    fn closes_again(&self, memory: Memory, due: bool, now: u64) -> u64 {
        if !due && memory == Memory::Idle || self.at() == At::Window {
            self.0.opened.set(false)
        }
        if memory != Memory::Refused || !due || !self.0.opened.get() {
            return u64::MAX;
        }
        let ends = self.0.ends.get().unwrap_or(now.saturating_add(SHORT));
        self.0.ends.set(Some(ends));
        if now < ends {
            return ends;
        }
        let again = now.saturating_add(AGAIN);
        self.0.ends.set(Some(again));
        if self.0.wish.get().is_some_and(|wish| wish.started) {
            // That closes it too, and says whom the next keys are for.
            return again;
        }
        self.go(At::Closed);
        0
    }
    /// An answer that is due says too where the sheet was before the person chose.
    fn was_chosen(&self, w: &mut impl Screen, now: u64) {
        let Some(until) = self.0.chosen.get() else {
            return;
        };
        let until = until.unwrap_or(now.saturating_add(PATIENCE));
        if now >= until {
            self.0.chosen.set(None)
        } else if w.sheet_waits() || self.0.wish.get().is_some_and(|wish| wish.taken) {
            self.0.chosen.set(Some(Some(until)))
        } else {
            self.opens_if_closed(Some(until))
        }
    }
    /// When to come round to forget a wish.
    pub(super) fn wakes(&self) -> u64 {
        let wish = self.0.wish.get().and_then(|wish| wish.until);
        let chosen = self.0.chosen.get().flatten();
        wish.into_iter().chain(chosen).min().unwrap_or(u64::MAX)
    }
    /// When the edge stands still, if nothing more is heard of it. The loop has to come round then. What
    /// it has still to read can be a move, so the edge does not stand still before that.
    pub(super) fn rest(&self, w: &mut impl Screen, now: u64) -> u64 {
        if !self.0.moves.get() {
            return u64::MAX;
        }
        let until = self.0.until.get().unwrap_or(now.saturating_add(SLIDE));
        self.0.until.set(Some(until));
        if now < until || w.sheet_waits() {
            return until;
        }
        self.stands();
        u64::MAX
    }
    /// The desktop says where it is now.
    pub(super) fn event(&self, position: u32, height: u32) {
        let at = match position {
            CLOSED => At::Closed,
            RUNNER => At::Runner(height),
            CONVERSATION => At::Conversation(height),
            _ => At::Window,
        };
        if at == self.at() && self.0.wish.get().is_some_and(|wish| wish.taken) {
            // The person holds the edge, or there is no more room. Nothing has moved, so nothing comes to
            // rest, and asked again at once this would go on for as long as they hold it.
            if at == At::Closed {
                self.0.ends.set(None)
            }
            return self.0.wish.set(None);
        }
        self.0.until.set(None);
        self.came(at)
    }
    /// A picture was taken. Whether it is the one that makes the app ready.
    pub(super) fn drawn(&self) -> bool {
        let first = self.0.place.get() == Place::Drawing;
        if first {
            self.0.place.set(Place::Ready)
        }
        first
    }
    /// The person closes the window. Whether it goes back to its place, and the app does not end.
    pub(super) fn closes(&self) -> bool {
        self.go(At::Closed);
        self.0.place.get() == Place::Ready
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    /// Takes what it is asked, unless it `refuses` for a while. Then it always says where the sheet is, as
    /// `Told::asked` in `windowd` has it, also if the person `holds` the edge there and nothing came of it.
    #[derive(Default)]
    struct Desktop {
        refuses: bool,
        holds: Option<(u32, u32)>,
        says: Option<(u32, u32)>,
        /// What the loop has not read yet.
        unread: VecDeque<(u32, u32)>,
        asked: Vec<(u32, u32)>,
        memory: Memory,
        /// Too much to do to take the memory.
        busy: bool,
        given_back: u32,
        /// Another program has the key.
        taken: bool,
        keys: u32,
    }
    impl Screen for Desktop {
        fn input_supported(&self) -> bool {
            true
        }
        fn set_text_input(&mut self) -> Result<bool> {
            unreachable!()
        }
        fn set_title(&mut self, _: &str) -> Result<bool> {
            unreachable!()
        }
        fn prepare_single(&mut self, _: u64) -> Result<bool> {
            unreachable!()
        }
        fn show(&mut self, _: impl FnOnce(&mut [u32]) -> Result<()>) -> Result<bool> {
            unreachable!()
        }
        fn sheet(&mut self, position: u32, height: u32) -> Result<bool> {
            self.asked.push((position, height));
            if !self.refuses {
                let closed = (position == STARTED).then_some((CLOSED, 0));
                self.says = Some(self.holds.or(closed).unwrap_or((position, height)))
            }
            Ok(!self.refuses)
        }
        fn sheet_waits(&mut self) -> bool {
            !self.unread.is_empty()
        }
        fn memory(&self) -> Memory {
            self.memory
        }
        fn give_back(&mut self) {
            assert_eq!(self.memory, Memory::Idle);
            self.given_back += 1;
            if !self.busy {
                self.memory = Memory::None
            }
        }
        fn sheet_key(&mut self) -> Result<bool> {
            self.keys += 1;
            Ok(!self.taken)
        }
    }
    /// It has drawn, and waits closed.
    fn waiting(w: &mut Desktop) -> Sheet {
        let sheet = Sheet::default();
        sheet.runner(65);
        sheet.takes_place();
        assert!(sheet.turn(w, 0).unwrap() && sheet.drawn());
        (w.asked, w.says) = Default::default();
        sheet
    }

    #[test]
    fn it_is_closed_before_its_first_picture_and_ready_after_it() {
        let mut w = Desktop {
            refuses: true,
            ..Default::default()
        };
        let sheet = Sheet::default();
        sheet.takes_place();
        assert!(!sheet.ready_at_once());
        for _ in 0..3 {
            assert!(!sheet.turn(&mut w, 0).unwrap());
            // No picture is on its way, so none can make it ready.
            assert!(!sheet.drawn());
        }
        w.refuses = false;
        assert!(sheet.turn(&mut w, 0).unwrap());
        assert_eq!(w.asked, [(CLOSED, LEAST); 4]);
        assert!(sheet.turn(&mut w, 0).unwrap());
        assert!(sheet.drawn() && !sheet.drawn());
        assert!(sheet.turn(&mut w, 0).unwrap());
        assert_eq!((w.asked.len(), sheet.at()), (4, At::Closed));
    }

    /// Whether it gives the memory of a picture back that the desktop has taken.
    fn gives(sheet: &Sheet, w: &mut Desktop, now: u64) -> bool {
        (w.memory, w.given_back) = (Memory::Idle, 0);
        sheet.gives_back(w, false, now);
        w.given_back == 1
    }

    #[test]
    fn it_waits_without_the_memory_of_its_picture() {
        let mut w = Desktop::default();
        // Its first picture makes it ready.
        let new = Sheet::default();
        new.takes_place();
        assert!(!gives(&new, &mut w, 0));
        new.turn(&mut w, 0).unwrap();
        assert!(!gives(&new, &mut w, 0));
        new.drawn();
        assert!(gives(&new, &mut w, 0));
        for (position, closed) in [
            (RUNNER, false),
            (CONVERSATION, false),
            (WINDOW, false),
            (CLOSED, true),
        ] {
            let sheet = waiting(&mut w);
            sheet.event(position, 65);
            assert_eq!(gives(&sheet, &mut w, 0), closed, "{position}");
        }
        // Every other app keeps its picture.
        assert!(!gives(&Sheet::default(), &mut w, 0));
    }

    #[test]
    fn it_keeps_the_memory_while_a_request_is_on_its_way() {
        let mut w = Desktop {
            refuses: true,
            ..Default::default()
        };
        let sheet = waiting(&mut Desktop::default());
        // The person chose the app, and no turn has come since. Its first picture is about to follow.
        sheet.asked();
        assert!(!gives(&sheet, &mut w, 0));
        // Refused, and then taken.
        for refuses in [true, false] {
            w.refuses = refuses;
            sheet.turn(&mut w, 0).unwrap();
            assert!(!gives(&sheet, &mut w, 0));
        }
        sheet.turn(&mut w, PATIENCE).unwrap();
        assert!(gives(&sheet, &mut w, PATIENCE));
    }

    #[test]
    fn it_keeps_the_memory_while_a_word_waits() {
        let mut w = Desktop::default();
        let sheet = waiting(&mut w);
        w.unread = [(RUNNER, 65)].into();
        assert!(!gives(&sheet, &mut w, 0));
        comes_round(&sheet, &mut w, 0);
        assert!(!gives(&sheet, &mut w, 0));
        w.unread = [(CLOSED, 0)].into();
        comes_round(&sheet, &mut w, 0);
        assert!(gives(&sheet, &mut w, 0));
    }

    #[test]
    fn it_keeps_the_memory_of_a_picture_that_is_not_answered_or_still_due() {
        let mut w = Desktop::default();
        let sheet = waiting(&mut w);
        w.memory = Memory::Sent;
        assert_eq!(sheet.gives_back(&mut w, false, 0), u64::MAX);
        w.memory = Memory::Idle;
        assert_eq!(sheet.gives_back(&mut w, true, 0), u64::MAX);
        assert_eq!(w.given_back, 0);
        sheet.gives_back(&mut w, false, 0);
        assert_eq!(w.given_back, 1);
    }

    #[test]
    fn a_closed_sheet_gives_back_once_and_sleeps() {
        let mut w = Desktop::default();
        let sheet = waiting(&mut w);
        w.memory = Memory::Idle;
        for now in 0..100 {
            assert_eq!(sheet.gives_back(&mut w, false, now * QUIET / 10), u64::MAX);
            // It is no reason to ask for anything.
            assert!(sheet.turn(&mut w, now).unwrap());
        }
        assert_eq!((w.given_back, w.asked.len()), (1, 0));
    }

    #[test]
    fn a_busy_desktop_is_asked_again_to_take_the_memory() {
        let mut w = Desktop {
            memory: Memory::Idle,
            busy: true,
            ..Default::default()
        };
        let sheet = waiting(&mut w);
        for round in 1..4 {
            // Nothing wakes the loop for this alone. It tries at each round that something else brings.
            assert_eq!(sheet.gives_back(&mut w, false, round), u64::MAX);
            assert_eq!((w.memory, w.given_back), (Memory::Idle, round as u32));
            // The app goes on as before.
            assert!(sheet.turn(&mut w, round).unwrap());
            assert_eq!((sheet.at(), w.asked.len()), (At::Closed, 0));
        }
        w.busy = false;
        for round in 4..9 {
            sheet.gives_back(&mut w, false, round);
        }
        assert_eq!((w.memory, w.given_back), (Memory::None, 4));
    }

    /// The end of a round of the loop, in which a picture was due and there was no memory.
    fn lacks(sheet: &Sheet, w: &mut Desktop, now: u64) -> u64 {
        w.memory = Memory::Refused;
        sheet.gives_back(w, true, now)
    }

    #[test]
    fn an_opening_without_memory_closes_again_and_the_next_one_tries_anew() {
        for (position, opens) in [(RUNNER, None), (CONVERSATION, None), (RUNNER, Some(222))] {
            let mut w = Desktop::default();
            let sheet = waiting(&mut w);
            sheet.opens(opens);
            for start in [0, 100 * SHORT] {
                w.asked.clear();
                sheet.event(position, 65);
                assert_eq!(lacks(&sheet, &mut w, start), start + SHORT);
                assert_eq!(lacks(&sheet, &mut w, start + SHORT - 1), start + SHORT);
                sheet.turn(&mut w, start + SHORT - 1).unwrap();
                assert_eq!(w.asked, []);
                // The loop comes round at once to ask.
                assert_eq!(lacks(&sheet, &mut w, start + SHORT), 0);
                comes_round(&sheet, &mut w, start + SHORT);
                assert_eq!(
                    (w.asked.as_slice(), sheet.at()),
                    (&[(CLOSED, 65)][..], At::Closed)
                );
                for round in 1..99 {
                    assert_eq!(lacks(&sheet, &mut w, start + round * SHORT), u64::MAX);
                    comes_round(&sheet, &mut w, start + round * SHORT);
                }
                assert_eq!((w.asked.len(), sheet.at()), (1, At::Closed));
            }
            assert!(sheet.has_place());
        }
    }

    /// `windowd` ignores a close at first, and says the old place.
    #[test]
    fn it_asks_again_to_close() {
        let mut w = Desktop {
            holds: Some((RUNNER, 65)),
            ..Default::default()
        };
        let sheet = waiting(&mut w);
        sheet.event(RUNNER, 65);
        lacks(&sheet, &mut w, 0);
        for asked in 0..3 {
            let now = SHORT + asked * AGAIN;
            assert_eq!(lacks(&sheet, &mut w, now), 0);
            comes_round(&sheet, &mut w, now);
            assert_eq!(
                (w.asked.len() as u64, sheet.at()),
                (asked + 1, At::Runner(65))
            );
            // Not at each turn of the loop.
            assert_eq!(lacks(&sheet, &mut w, now + 1), now + AGAIN);
        }
    }

    /// The desktop goes on counting unless it hears that the app lives. So the app says that first.
    #[test]
    fn after_a_close_by_the_person_the_next_opening_has_all_its_time() {
        for heard in [false, true] {
            let mut w = Desktop::default();
            let sheet = waiting(&mut w);
            sheet.event(RUNNER, 65);
            assert_eq!(lacks(&sheet, &mut w, 0), SHORT);
            sheet.event(CLOSED, 0);
            sheet.turn(&mut w, SHORT / 2).unwrap();
            assert_eq!(w.asked, [(CLOSED, 65)]);
            if heard {
                sheet.event(CLOSED, 0);
                for now in 1..9 {
                    comes_round(&sheet, &mut w, SHORT * now);
                    assert_eq!(lacks(&sheet, &mut w, SHORT * now), u64::MAX);
                }
                assert_eq!(w.asked.len(), 1);
            }
            // Else the person has opened it again before the desktop read that.
            sheet.event(RUNNER, 65);
            let (now, ends) = if heard {
                (9 * SHORT, 10 * SHORT)
            } else {
                (SHORT / 2, SHORT)
            };
            assert_eq!(lacks(&sheet, &mut w, now), ends);
        }
        // Without a shortage it says nothing.
        let mut w = Desktop::default();
        let sheet = waiting(&mut w);
        sheet.event(RUNNER, 65);
        sheet.event(CLOSED, 0);
        sheet.turn(&mut w, 0).unwrap();
        assert_eq!(w.asked, []);
    }

    /// The desktop was busy when the person closed it, and they open it again before the app could say that
    /// it lives. Said now, that would close it.
    #[test]
    fn what_was_to_be_said_after_a_close_is_not_said_after_the_next_opening() {
        for position in [RUNNER, CONVERSATION] {
            let mut w = Desktop {
                refuses: true,
                ..Default::default()
            };
            let sheet = waiting(&mut Desktop::default());
            sheet.event(RUNNER, 65);
            lacks(&sheet, &mut w, 0);
            sheet.event(CLOSED, 0);
            sheet.turn(&mut w, 1).unwrap();
            assert_eq!(w.asked, [(CLOSED, 65)]);
            sheet.event(position, 65);
            (w.refuses, w.asked) = (false, vec![]);
            sheet.turn(&mut w, 2).unwrap();
            assert_eq!(w.asked, []);
        }
    }

    #[test]
    fn only_an_opening_that_gets_no_memory_closes_again() {
        let late = 9 * SHORT;
        let mut w = Desktop::default();
        // It has shown its picture. A new size that gets no memory leaves the old one there.
        let sheet = waiting(&mut w);
        sheet.event(RUNNER, 65);
        w.memory = Memory::Idle;
        sheet.gives_back(&mut w, false, 0);
        sheet.event(CONVERSATION, 222);
        for now in [1, late] {
            assert_eq!(lacks(&sheet, &mut w, now), u64::MAX);
        }
        // The memory came in the end, or the desktop has not refused it.
        for memory in [Memory::Sent, Memory::Idle, Memory::None] {
            let sheet = waiting(&mut w);
            sheet.event(RUNNER, 65);
            if memory != Memory::None {
                lacks(&sheet, &mut w, 0);
            }
            w.memory = memory;
            assert_eq!(sheet.gives_back(&mut w, true, late), u64::MAX);
            assert_eq!(lacks(&sheet, &mut w, late), late + SHORT);
        }
        // A window is no opening, and other apps have no such place.
        let sheet = waiting(&mut w);
        sheet.event(WINDOW, 0);
        for sheet in [sheet, Sheet::default()] {
            for now in [0, late] {
                assert_eq!(lacks(&sheet, &mut w, now), u64::MAX);
            }
        }
        assert_eq!(w.asked, []);
    }

    /// New memory for each picture would be two more requests for each piece of an answer.
    #[test]
    fn pictures_in_a_row_share_their_memory_until_the_last_one() {
        const MS: u64 = 1_000_000;
        // Pieces of an answer, and the seconds that somebody waits.
        for pace in [16 * MS, 200 * MS, 1000 * MS] {
            let mut w = Desktop::default();
            let sheet = waiting(&mut w);
            let mut taken = 0;
            let mut sent = 0;
            for piece in 0..50 {
                sent = piece * pace;
                taken += u32::from(w.memory == Memory::None);
                w.memory = Memory::Sent;
                sheet.gives_back(&mut w, false, sent);
                w.memory = Memory::Idle;
                sheet.gives_back(&mut w, false, sent + 5 * MS);
            }
            assert_eq!((taken, w.given_back), (2, 1), "{pace}");
            // The loop wakes for the end by itself.
            let until = sheet.gives_back(&mut w, false, sent + 6 * MS);
            assert_eq!(until, sent + QUIET);
            assert_eq!(sheet.gives_back(&mut w, false, until), u64::MAX);
            assert_eq!(w.given_back, 2);
            // One alone much later goes back at once.
            w.memory = Memory::Sent;
            sheet.gives_back(&mut w, false, until + QUIET);
            assert!(gives(&sheet, &mut w, until + QUIET));
        }
    }

    #[test]
    fn it_opens_only_when_it_is_asked_for() {
        let mut w = Desktop::default();
        let sheet = Sheet::default();
        sheet.runner(65);
        sheet.takes_place();
        sheet.turn(&mut w, 0).unwrap();
        // Not before it is ready: the desktop asks nobody earlier.
        sheet.asked();
        sheet.drawn();
        w.asked.clear();
        sheet.turn(&mut w, 0).unwrap();
        assert_eq!(w.asked, []);
        sheet.asked();
        w.refuses = true;
        assert!(sheet.turn(&mut w, 0).unwrap());
        w.refuses = false;
        assert!(sheet.turn(&mut w, 1).unwrap());
        assert_eq!(w.asked, [(RUNNER, 65); 2]);
        // It is where the desktop says, and an open one is not opened again.
        assert_eq!(sheet.at(), At::Closed);
        sheet.event(CONVERSATION, 222);
        for _ in 0..2 {
            sheet.asked();
            sheet.turn(&mut w, 2).unwrap();
        }
        assert_eq!((sheet.at(), w.asked.len()), (At::Conversation(222), 2));
    }

    /// The answer to a new height of the runner is still to be read when the person asks for the app. It
    /// says only that the sheet is closed, as it was.
    #[test]
    fn the_answer_to_a_height_ends_no_opening() {
        let mut w = Desktop::default();
        let sheet = waiting(&mut w);
        sheet.runner(98);
        assert!(sheet.turn(&mut w, 0).unwrap());
        w.unread.extend(w.says.take());
        sheet.asked();
        for now in 1..4 {
            comes_round(&sheet, &mut w, now);
        }
        assert_eq!(w.asked, [(CLOSED, 98), (RUNNER, 98)]);
        assert_eq!(sheet.at(), At::Runner(98));
    }

    /// Kami has not heard yet that it is closed, whoever closed it.
    #[test]
    fn closed_and_asked_for_again_at_once_it_opens() {
        for (opens, to) in [(None, (RUNNER, 65)), (Some(222), (CONVERSATION, 222))] {
            for by_the_app in [true, false] {
                let mut w = Desktop::default();
                let sheet = waiting(&mut w);
                sheet.event(RUNNER, 65);
                sheet.opens(opens);
                if by_the_app {
                    sheet.go(At::Closed);
                    sheet.turn(&mut w, 0).unwrap();
                } else {
                    w.unread = [(CLOSED, 0)].into()
                }
                sheet.asked();
                for now in 1..5 {
                    comes_round(&sheet, &mut w, now);
                }
                assert_eq!(w.asked.pop(), Some(to), "{by_the_app}");
                assert_ne!(sheet.at(), At::Closed);
                // That was for the closing before it. The next one stays.
                w.asked.clear();
                w.unread = [(CLOSED, 0)].into();
                for now in 5..9 {
                    comes_round(&sheet, &mut w, now);
                }
                assert_eq!((w.asked.len(), sheet.at()), (0, At::Closed));
            }
        }
    }

    /// It is open, and only its height is still to be heard. It stays as high as the person made it.
    #[test]
    fn asked_for_while_it_is_open_it_stays_as_it_is() {
        let mut w = Desktop::default();
        let sheet = waiting(&mut w);
        sheet.event(CONVERSATION, 222);
        w.unread = [(CONVERSATION, 300)].into();
        sheet.asked();
        for now in 1..5 {
            comes_round(&sheet, &mut w, now);
        }
        assert_eq!((w.asked.len(), sheet.at()), (0, At::Conversation(300)));
    }

    /// The loop had so much to read that the choice is old by then.
    #[test]
    fn a_choice_opens_nothing_after_two_seconds() {
        let mut w = Desktop::default();
        let sheet = waiting(&mut w);
        w.unread = [(CLOSED, 0)].into();
        sheet.asked();
        sheet.turn(&mut w, 0).unwrap();
        assert_eq!(sheet.wakes(), PATIENCE);
        w.unread.clear();
        for now in PATIENCE..PATIENCE + 3 {
            comes_round(&sheet, &mut w, now);
        }
        assert_eq!((w.asked.len(), sheet.at()), (0, At::Closed));
        assert_eq!(sheet.wakes(), u64::MAX);
    }

    /// The closing of a lock comes after the person asked for it, while the desktop refuses.
    #[test]
    fn it_does_not_come_back_after_a_lock() {
        let mut w = Desktop::default();
        let sheet = waiting(&mut w);
        sheet.event(RUNNER, 65);
        w.unread = [(RUNNER, 70)].into();
        sheet.asked();
        w.refuses = true;
        comes_round(&sheet, &mut w, 1);
        comes_round(&sheet, &mut w, 2);
        w.unread = [(CLOSED, 0)].into();
        comes_round(&sheet, &mut w, 3);
        (w.refuses, w.asked) = Default::default();
        for now in 4..7 {
            comes_round(&sheet, &mut w, now);
        }
        assert_eq!((w.asked.len(), sheet.at()), (0, At::Closed));
    }

    #[test]
    fn it_says_that_the_person_has_started_an_app() {
        for refuses in [false, true] {
            let mut w = Desktop::default();
            let sheet = waiting(&mut w);
            sheet.event(RUNNER, 65);
            sheet.started();
            w.refuses = refuses;
            comes_round(&sheet, &mut w, 1);
            w.refuses = false;
            for now in 2..5 {
                comes_round(&sheet, &mut w, now);
            }
            assert_eq!(w.asked.len(), 1 + usize::from(refuses));
            assert!(w.asked.iter().all(|asked| *asked == (STARTED, 0)));
            assert_eq!(sheet.at(), At::Closed);
            // It is over, and the runner has the height that the desktop knows.
            sheet.go(At::Runner(65));
            sheet.turn(&mut w, 5).unwrap();
            assert_eq!(w.asked.pop(), Some((RUNNER, 65)));
        }
    }

    /// A plain close would send what the person types next to the window from before.
    #[test]
    fn a_shortage_of_memory_does_not_replace_what_it_says_of_a_start() {
        for refuses in [true, false] {
            let mut w = Desktop {
                refuses,
                ..Default::default()
            };
            let sheet = waiting(&mut Desktop::default());
            sheet.event(RUNNER, 65);
            assert_eq!(lacks(&sheet, &mut w, 0), SHORT);
            sheet.started();
            // Refused, or taken and not answered yet, just as the time is over.
            sheet.turn(&mut w, SHORT).unwrap();
            assert_eq!(lacks(&sheet, &mut w, SHORT), SHORT + AGAIN);
            w.refuses = false;
            for now in 1..4 {
                comes_round(&sheet, &mut w, SHORT + now);
            }
            assert!(w.asked.iter().all(|asked| *asked == (STARTED, 0)));
            assert_eq!(
                (w.asked.len(), sheet.at()),
                (1 + usize::from(refuses), At::Closed)
            );
        }
        // The desktop ignored it. Then the shortage still closes the sheet.
        let mut w = Desktop {
            holds: Some((RUNNER, 65)),
            ..Default::default()
        };
        let sheet = waiting(&mut w);
        sheet.event(RUNNER, 65);
        lacks(&sheet, &mut w, 0);
        sheet.started();
        comes_round(&sheet, &mut w, SHORT);
        assert_eq!(lacks(&sheet, &mut w, SHORT), 0);
        comes_round(&sheet, &mut w, SHORT);
        assert_eq!(w.asked, [(STARTED, 0), (CLOSED, 65)]);
    }

    /// The two are not the same request, so the one does not stand for the other.
    #[test]
    fn a_close_after_a_start_is_asked_for_too() {
        let mut w = Desktop::default();
        let sheet = waiting(&mut w);
        sheet.event(RUNNER, 65);
        sheet.started();
        sheet.turn(&mut w, 0).unwrap();
        sheet.go(At::Closed);
        sheet.turn(&mut w, 1).unwrap();
        assert_eq!(w.asked, [(STARTED, 0), (CLOSED, 65)]);
        // Of the same kind one is enough.
        sheet.go(At::Closed);
        sheet.turn(&mut w, 2).unwrap();
        assert_eq!(w.asked.len(), 2);
    }

    #[test]
    fn as_a_window_it_says_so_and_stays() {
        let mut w = Desktop::default();
        let sheet = waiting(&mut w);
        sheet.event(WINDOW, 0);
        sheet.started();
        w.holds = Some((WINDOW, 0));
        for now in 1..5 {
            comes_round(&sheet, &mut w, now);
        }
        assert_eq!((&*w.asked, sheet.at()), (&[(STARTED, 0)][..], At::Window));
        // Without a place there is nobody to tell.
        let sheet = Sheet::default();
        sheet.started();
        sheet.turn(&mut w, 6).unwrap();
        assert_eq!(w.asked.len(), 1);
    }

    #[test]
    fn it_asks_for_the_key_until_it_has_it() {
        let mut w = Desktop::default();
        let sheet = Sheet::default();
        let times = Rc::new(Cell::new(0));
        let count = times.clone();
        sheet.takes_key(move || count.set(count.get() + 1));
        sheet.turn(&mut w, 0).unwrap();
        sheet.takes_place();
        sheet.turn(&mut w, 0).unwrap();
        // The desktop gives nobody the key without the place, and that is only there with the picture.
        assert_eq!(w.keys, 0);
        sheet.drawn();
        w.taken = true;
        for now in 1..4 {
            sheet.turn(&mut w, now).unwrap();
        }
        w.taken = false;
        for now in 4..7 {
            sheet.turn(&mut w, now).unwrap();
        }
        assert_eq!(w.keys, 4);
        sheet.terminal();
        assert_eq!((times.get(), w.keys), (1, 4));
    }

    #[test]
    fn a_place_that_is_refused_for_long_is_not_wanted_any_more() {
        let mut w = Desktop::default();
        let sheet = waiting(&mut w);
        w.refuses = true;
        sheet.asked();
        sheet.turn(&mut w, 7).unwrap();
        sheet.turn(&mut w, 6 + PATIENCE).unwrap();
        assert_eq!(w.asked.len(), 2);
        sheet.turn(&mut w, 7 + PATIENCE).unwrap();
        assert_eq!(w.asked.len(), 2);
        // The screen was locked, say.
        w.refuses = false;
        for _ in 0..2 {
            sheet.turn(&mut w, 8 + PATIENCE).unwrap();
        }
        assert_eq!(w.asked.len(), 2);
    }

    /// Nothing wakes the loop at an unlock but the unlock itself, and that can be hours later.
    #[test]
    fn an_old_wish_is_not_asked_once_more() {
        for opens in [None, Some(222)] {
            let mut w = Desktop::default();
            let sheet = waiting(&mut w);
            sheet.opens(opens);
            w.refuses = true;
            sheet.asked();
            assert_eq!(sheet.wakes(), u64::MAX);
            sheet.turn(&mut w, 7).unwrap();
            // The loop comes round to forget it.
            assert_eq!(sheet.wakes(), 7 + PATIENCE);
            w.asked.clear();
            w.refuses = false;
            sheet.turn(&mut w, 600_000_000_000).unwrap();
            assert_eq!((w.asked.len(), sheet.wakes()), (0, u64::MAX));
        }
    }

    #[test]
    fn a_close_ends_every_wish() {
        for to in [At::Runner(65), At::Conversation(222), At::Window] {
            for refuses in [true, false] {
                let mut w = Desktop::default();
                let sheet = waiting(&mut w);
                sheet.event(CONVERSATION, 180);
                sheet.go(to);
                w.refuses = refuses;
                sheet.turn(&mut w, 0).unwrap();
                sheet.event(CLOSED, 0);
                w.asked.clear();
                w.refuses = false;
                sheet.turn(&mut w, 1_000_000_000).unwrap();
                assert_eq!(w.asked, [], "{to:?}");
            }
        }
        // Also the one to go on after the person pulled it down a little.
        let mut w = Desktop::default();
        let sheet = waiting(&mut w);
        sheet.opens(Some(222));
        sheet.event(RUNNER, 65);
        sheet.rest(&mut w, 0);
        sheet.rest(&mut w, SLIDE);
        sheet.event(CLOSED, 0);
        sheet.turn(&mut w, SLIDE).unwrap();
        assert_eq!(w.asked, []);
    }

    /// One turn of the loop, in its order: it asks first, and reads one word of the desktop after that.
    /// `the_loop_asks_before_it_draws_and_before_it_answers` holds the loop to it.
    fn comes_round(sheet: &Sheet, w: &mut Desktop, now: u64) {
        sheet.rest(w, now);
        assert!(sheet.turn(w, now).unwrap(), "it can always draw");
        w.unread.extend(w.says.take());
        if let Some((position, height)) = w.unread.pop_front() {
            sheet.event(position, height)
        }
    }

    /// The app was busy while the edge came to rest and the person closed the sheet. Asked now, it would
    /// come down again and take the keys.
    #[test]
    fn what_waits_is_read_before_anything_is_asked() {
        let mut w = Desktop::default();
        let sheet = waiting(&mut w);
        sheet.opens(Some(222));
        w.unread = [(RUNNER, 65)].into();
        for now in [0, 1] {
            comes_round(&sheet, &mut w, now);
        }
        assert!(sheet.moving());
        w.unread = [(RUNNER, 40), (CLOSED, 0)].into();
        for now in 2..9 {
            comes_round(&sheet, &mut w, now * SLIDE);
        }
        assert_eq!(w.asked, []);
        assert_eq!((sheet.at(), sheet.rests()), (At::Closed, 1));
    }

    /// The edge had come to rest, and the wish was made. Then the app's own work took long.
    #[test]
    fn a_close_that_comes_after_the_rest_is_read_too() {
        let mut w = Desktop::default();
        let sheet = waiting(&mut w);
        sheet.opens(Some(222));
        sheet.event(RUNNER, 65);
        sheet.rest(&mut w, 0);
        sheet.rest(&mut w, SLIDE);
        w.unread = [(CLOSED, 0)].into();
        for now in [SLIDE, 2 * SLIDE] {
            assert!(sheet.turn(&mut w, now).unwrap());
        }
        assert_eq!(w.asked, []);
        comes_round(&sheet, &mut w, 2 * SLIDE);
        comes_round(&sheet, &mut w, 2 * SLIDE);
        assert_eq!((w.asked.len(), sheet.at()), (0, At::Closed));
        // The height of the runner is asked for at the place where the sheet is, so that waits as well.
        sheet.event(RUNNER, 65);
        sheet.runner(98);
        w.unread = [(CLOSED, 0)].into();
        for now in [3, 4] {
            comes_round(&sheet, &mut w, now * SLIDE);
        }
        assert_eq!(w.asked, [(CLOSED, 98)]);
    }

    /// What an event wishes goes out, only after the words that were waiting.
    #[test]
    fn a_wish_outlives_the_words_before_it() {
        let mut w = Desktop::default();
        let sheet = waiting(&mut w);
        sheet.event(RUNNER, 65);
        w.unread = [(RUNNER, 70), (RUNNER, 65)].into();
        sheet.go(At::Conversation(222));
        for now in 0..2 {
            comes_round(&sheet, &mut w, now);
            assert_eq!(w.asked, []);
        }
        comes_round(&sheet, &mut w, 2);
        assert_eq!(
            (w.asked.pop(), sheet.at()),
            (Some((CONVERSATION, 222)), At::Conversation(222))
        );
        // It gets no more time than any other, however long the words go on.
        sheet.go(At::Runner(65));
        w.unread = [(CONVERSATION, 230)].into();
        sheet.turn(&mut w, 7).unwrap();
        assert_eq!(sheet.wakes(), 7 + PATIENCE);
    }

    #[test]
    fn a_word_from_the_old_place_ends_only_what_was_taken() {
        let mut w = Desktop {
            refuses: true,
            ..Default::default()
        };
        let sheet = waiting(&mut Desktop::default());
        sheet.event(RUNNER, 65);
        sheet.rest(&mut w, 0);
        sheet.go(At::Conversation(222));
        sheet.turn(&mut w, 0).unwrap();
        sheet.event(RUNNER, 65);
        w.refuses = false;
        assert!(sheet.turn(&mut w, 1).unwrap());
        assert_eq!(w.asked, [(CONVERSATION, 222); 2]);
        // Taken, it still draws, and the word starts no new time to rest.
        assert_eq!(sheet.rest(&mut w, 100), 100 + SLIDE);
        assert!(sheet.turn(&mut w, 100).unwrap());
        sheet.event(RUNNER, 65);
        assert_eq!(sheet.rest(&mut w, 200), 100 + SLIDE);
        assert_eq!((sheet.wakes(), w.asked.len()), (u64::MAX, 2));
    }

    /// Without the word that follows, nothing could be asked for any more.
    #[test]
    fn a_wish_that_was_taken_ends_too() {
        let mut w = Desktop::default();
        let sheet = waiting(&mut w);
        sheet.asked();
        sheet.turn(&mut w, 7).unwrap();
        assert_eq!(sheet.wakes(), 7 + PATIENCE);
        sheet.turn(&mut w, 7 + PATIENCE).unwrap();
        assert_eq!(sheet.wakes(), u64::MAX);
        sheet.runner(98);
        sheet.turn(&mut w, 8 + PATIENCE).unwrap();
        assert_eq!(w.asked, [(RUNNER, 65), (CLOSED, 98)]);
    }

    #[test]
    fn a_place_wished_twice_is_asked_once() {
        let mut w = Desktop::default();
        let sheet = waiting(&mut w);
        for now in 0..3 {
            sheet.go(At::Conversation(222));
            sheet.go(At::Conversation(222));
            sheet.turn(&mut w, now).unwrap();
        }
        assert_eq!(w.asked, [(CONVERSATION, 222)]);
        // Another place is another wish.
        sheet.go(At::Window);
        sheet.turn(&mut w, 3).unwrap();
        assert_eq!(w.asked.pop(), Some((WINDOW, 0)));
    }

    /// The loop was busy, so what the person did since is still to be read. Asked once more, the sheet
    /// would come back and take the keys.
    #[test]
    fn a_request_that_was_taken_is_not_made_again() {
        let mut w = Desktop::default();
        let sheet = waiting(&mut w);
        sheet.asked();
        for now in [0, 300_000_000, 1_000_000_000, PATIENCE, 2 * PATIENCE] {
            sheet.turn(&mut w, now).unwrap();
        }
        assert_eq!(w.asked, [(RUNNER, 65)]);
        for (position, height) in [(RUNNER, 65), (CLOSED, 0)] {
            sheet.event(position, height);
            sheet.turn(&mut w, 2 * PATIENCE).unwrap();
        }
        assert_eq!((w.asked.len(), sheet.at()), (1, At::Closed));
    }

    /// While the person holds the edge, the desktop takes a request, and says where the sheet still is.
    #[test]
    fn an_edge_in_the_hand_is_asked_once_for_each_rest() {
        let mut w = Desktop::default();
        let sheet = waiting(&mut w);
        sheet.opens(Some(222));
        // The person pulls it down a little, and holds it there for ten seconds.
        w.holds = Some((RUNNER, 80));
        sheet.event(RUNNER, 80);
        for turn in 0..600 {
            comes_round(&sheet, &mut w, turn * 16_000_000);
        }
        assert_eq!(w.asked, [(CONVERSATION, 222)]);
        // Nothing has moved, so what was read stays read.
        assert_eq!((sheet.moving(), sheet.rests()), (false, 1));
        // They let go.
        w.holds = None;
        sheet.event(RUNNER, 65);
        for turn in 600..700 {
            comes_round(&sheet, &mut w, turn * 16_000_000);
        }
        assert_eq!(w.asked, [(CONVERSATION, 222); 2]);
        assert_eq!((sheet.at(), sheet.rests()), (At::Conversation(222), 3));
        // Any other wish goes the same way.
        w.holds = Some((CONVERSATION, 222));
        sheet.go(At::Closed);
        for turn in 700..900 {
            comes_round(&sheet, &mut w, turn * 16_000_000);
        }
        assert_eq!((w.asked.len(), sheet.rests()), (3, 3));
    }

    /// Moved to a window while it opens, it is not opening any more.
    #[test]
    fn a_window_does_not_go_on_opening() {
        let mut w = Desktop::default();
        let sheet = waiting(&mut w);
        sheet.opens(Some(222));
        for (position, height) in [(RUNNER, 65), (WINDOW, 480), (RUNNER, 65)] {
            sheet.event(position, height);
        }
        sheet.rest(&mut w, 0);
        sheet.rest(&mut w, SLIDE);
        sheet.turn(&mut w, SLIDE).unwrap();
        assert_eq!(w.asked, []);
    }

    /// Else the panel would close at once, as it is still closed for all that Kami knows.
    #[test]
    fn the_height_of_the_runner_waits_for_what_was_asked() {
        let mut w = Desktop::default();
        let sheet = waiting(&mut w);
        sheet.opens(Some(222));
        sheet.asked();
        sheet.turn(&mut w, 0).unwrap();
        sheet.runner(98);
        sheet.turn(&mut w, 1).unwrap();
        assert_eq!(w.asked, [(CONVERSATION, 222)]);
        sheet.event(CONVERSATION, 222);
        sheet.event(RUNNER, 65);
        sheet.turn(&mut w, 2).unwrap();
        assert_eq!(w.asked.pop(), Some((RUNNER, 98)));
    }

    #[test]
    fn an_app_without_the_right_stays_a_window() {
        let mut w = Desktop::default();
        let sheet = Sheet::default();
        assert!(sheet.ready_at_once());
        for to in [At::Closed, At::Runner(65), At::Conversation(222)] {
            sheet.go(to);
            sheet.runner(80);
            sheet.asked();
            assert!(sheet.turn(&mut w, 0).unwrap() && !sheet.drawn());
            assert_eq!((sheet.at(), sheet.moving()), (At::Window, false));
        }
        // Closing its window ends it, as with every other app.
        assert!(!sheet.closes() && !sheet.has_place());
        assert_eq!(w.asked, []);
    }

    #[test]
    fn a_move_by_the_person_reaches_the_app() {
        let sheet = waiting(&mut Desktop::default());
        let heard = Rc::new(RefCell::new(Vec::new()));
        let (hears, its) = (heard.clone(), sheet.clone());
        // It can ask for another place at once.
        sheet.on_moved(move |at| {
            hears.borrow_mut().push((at, its.at()));
            its.go(At::Window)
        });
        for (position, height, at) in [
            (RUNNER, 65, At::Runner(65)),
            (CONVERSATION, 300, At::Conversation(300)),
            (CONVERSATION, 316, At::Conversation(316)),
            (WINDOW, 480, At::Window),
            (CLOSED, 0, At::Closed),
        ] {
            sheet.event(position, height);
            assert_eq!(heard.borrow_mut().pop(), Some((at, at)));
        }
    }

    #[test]
    fn it_stands_still_after_the_last_move() {
        let mut w = Desktop::default();
        let sheet = waiting(&mut w);
        assert_eq!((sheet.rest(&mut w, 5), sheet.rests()), (u64::MAX, 0));
        sheet.event(RUNNER, 65);
        assert_eq!(sheet.rest(&mut w, 5), 5 + SLIDE);
        assert_eq!(sheet.rest(&mut w, 4 + SLIDE), 5 + SLIDE);
        // The person takes the edge just then.
        sheet.event(CONVERSATION, 200);
        assert_eq!(sheet.rest(&mut w, 5 + SLIDE), 5 + 2 * SLIDE);
        assert!(sheet.moving());
        assert_eq!(sheet.rest(&mut w, 5 + 2 * SLIDE), u64::MAX);
        assert_eq!((sheet.moving(), sheet.rests()), (false, 1));
        sheet.event(WINDOW, 480);
        assert_eq!(
            (sheet.rest(&mut w, 9), sheet.moving(), sheet.rests()),
            (u64::MAX, false, 1)
        );
    }

    #[test]
    fn it_opens_as_high_as_the_app_wants() {
        let mut w = Desktop::default();
        let sheet = waiting(&mut w);
        let asks = |sheet: &Sheet, w: &mut Desktop| {
            sheet.turn(w, 0).unwrap();
            std::mem::take(&mut w.asked)
        };
        let rests = |sheet: &Sheet| {
            let mut quiet = Desktop::default();
            sheet.rest(&mut quiet, 0);
            sheet.rest(&mut quiet, SLIDE);
        };
        sheet.opens(Some(222));
        // By itself it never opens.
        assert_eq!(asks(&sheet, &mut w), []);
        sheet.asked();
        assert_eq!(asks(&sheet, &mut w), [(CONVERSATION, 222)]);
        sheet.event(CONVERSATION, 222);
        rests(&sheet);
        // The person makes it lower, and it stays so.
        sheet.event(RUNNER, 65);
        rests(&sheet);
        assert_eq!(asks(&sheet, &mut w), []);
        // Pulled down it goes on when it stands still, also if the person was lower on the way. While they
        // hold the edge that changes nothing, so it is asked for after they have moved it too.
        sheet.event(CLOSED, 0);
        sheet.event(CONVERSATION, 180);
        sheet.event(RUNNER, 65);
        assert_eq!(asks(&sheet, &mut w), []);
        for height in [80, 65] {
            rests(&sheet);
            assert_eq!(asks(&sheet, &mut w), [(CONVERSATION, 222)]);
            sheet.event(RUNNER, height);
        }
        // Without anything to read it is the runner.
        sheet.event(CLOSED, 0);
        sheet.opens(None);
        sheet.asked();
        assert_eq!(asks(&sheet, &mut w), [(RUNNER, 65)]);
        sheet.event(RUNNER, 65);
        rests(&sheet);
        sheet.opens(Some(222));
        sheet.event(RUNNER, 98);
        rests(&sheet);
        assert_eq!(asks(&sheet, &mut w), []);
    }

    #[test]
    fn the_height_of_the_runner_is_also_for_the_next_opening() {
        let mut w = Desktop::default();
        let sheet = waiting(&mut w);
        let mut asks = |sheet: &Sheet| {
            sheet.turn(&mut w, 0).unwrap();
            std::mem::take(&mut w.asked)
        };
        sheet.runner(65);
        assert_eq!(asks(&sheet), []);
        sheet.runner(98);
        assert_eq!(asks(&sheet), [(CLOSED, 98)]);
        sheet.event(RUNNER, 98);
        sheet.runner(65);
        assert_eq!(asks(&sheet), [(RUNNER, 65)]);
        // The app says it first in its first picture.
        let new = Sheet::default();
        new.takes_place();
        assert!(new.turn(&mut w, 0).unwrap());
        new.runner(65);
        assert!(new.turn(&mut w, 0).unwrap() && new.drawn());
        for _ in 0..2 {
            new.turn(&mut w, 0).unwrap();
        }
        assert_eq!(
            std::mem::take(&mut w.asked),
            [(CLOSED, LEAST), (CLOSED, 65)]
        );
        // One that waits for the desktop is not for the place that the person chose meanwhile.
        w.refuses = true;
        new.runner(80);
        new.turn(&mut w, 0).unwrap();
        new.event(CONVERSATION, 222);
        w.refuses = false;
        new.turn(&mut w, 0).unwrap();
        assert_eq!(std::mem::take(&mut w.asked), [(CLOSED, 80)]);
        let mut asks = |sheet: &Sheet| {
            sheet.turn(&mut w, 0).unwrap();
            std::mem::take(&mut w.asked)
        };
        // There was no more room. That is no reason to ask for ever.
        sheet.event(RUNNER, 40);
        sheet.runner(65);
        assert_eq!(asks(&sheet), []);
        // The person made it higher, and it stays so.
        sheet.event(CONVERSATION, 222);
        sheet.runner(98);
        assert_eq!(asks(&sheet), []);
        assert!(sheet.closes());
        assert_eq!(asks(&sheet), [(CLOSED, 98)]);
    }

    /// The loop builds only for Sumi, so this reads its text.
    #[test]
    fn the_loop_asks_before_it_draws_and_before_it_answers() {
        let code: String = include_str!("../runtime.rs").split_whitespace().collect();
        let at = |text: &str| {
            assert_eq!(code.matches(text).count(), 1, "{text}");
            code.find(text).unwrap()
        };
        let may = at("letmay=services.6.turn(w,sumi_rt::clock_get());");
        let rest = at("letrest=services.6.rest(w,sumi_rt::clock_get());");
        // What the app does with a rest is in the same picture.
        assert!(rest < at("ticking::turn(&mutservices.5") && rest < may);
        at("}.min(rest);");
        // One event is read in each turn, after all this, and the words of the sheet in their order.
        assert!(may < at("matchbroker.wait(w,&mutapp,&mutscene,shown,tick)"));
        let draws = at("draw::draw(w,");
        let gives = at("tick=tick.min(services.6.gives_back(w,redraw,sumi_rt::clock_get()));");
        assert!(may < draws && draws < gives);
        let asked = at(
            "ifwork.intent==Intent::Reopen{self.sheet.asked();self.sheet.turn(w,clock_get())?;}",
        );
        assert!(asked < at("self.connection.complete(work.request,answer)?;"));
        at("&&services.6.drawn(){broker.register(&app)?;}");
        at("ifstd::env::var_os(\"SUMI_SHEET\").is_some(){services.6.takes_place()}");
        // It also wakes for a wish, and only where it asks, or it would not sleep.
        assert!(may < at("tick=tick.min(services.6.wakes());"));
        at("b.sheet=services.6.clone()");
        // Each opening needs a picture, also at the same size: `windowd` waits for it.
        at("Ok(Wire::Sheet{position,height})=>{services.6.event(position,height);redraw=true}");
        // Only an app of the broker has a place, and its loop gets the wish to close from there.
        at("Left::Closeifself.sheet.closes()=>(),Left::Close=>app.close(),");
    }
}
