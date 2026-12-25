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
    super::{Result, draw::Screen},
    sumi_proto::window::desktop::sheet::{CLOSED, CONVERSATION, LEAST, RUNNER, WINDOW},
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
    runner: Cell<u32>,
    opens: Cell<Option<u32>>,
    /// It was closed, and has not stood still since at the place where it opens.
    opening: Cell<bool>,
    /// The one that the desktop knows of.
    told: Cell<u32>,
    /// Until when the edge moves at least.
    moves: State<bool>,
    until: Cell<Option<u64>>,
    rests: State<u64>,
    moved: RefCell<Option<Moved>>,
}
/// What the desktop still has to do.
#[cfg_attr(not(any(test, target_os = "sumi")), allow(dead_code))]
#[derive(Clone, Copy)]
struct Wish {
    to: At,
    /// How long it is worth it. The time is known at the next turn.
    until: Option<u64>,
    /// The desktop took the request, and nothing has come of it yet. Then it is made again at this time.
    again: Option<u64>,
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
/// The desktop slides for 0.3 seconds, and says where to only at the start.
#[cfg(any(test, target_os = "sumi"))]
const SLIDE: u64 = 400_000_000;
/// A place that the desktop refuses for so long is not asked for any more. Nobody wants a sheet that comes
/// down by itself after a lock.
#[cfg(any(test, target_os = "sumi"))]
const PATIENCE: u64 = 2_000_000_000;
/// While the person holds the edge, the desktop takes a request and does nothing, and it does not say so.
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
        if self.0.place.get() != Place::None && to != self.at() {
            self.0.wish.set(Some(Wish {
                to,
                until: None,
                again: None,
            }))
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
    /// Called when the place or the height is another one, also if the person moved the edge.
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
        // The person or a lock closed it, so nothing from before may open it. And what the desktop had
        // taken is done, or the person has moved the edge since.
        let stays = |wish: &Wish| at != At::Closed && wish.again.is_none();
        self.0.wish.set(self.0.wish.get().filter(stays));
        let closed = self.0.at.get() == At::Closed || self.0.opening.get();
        self.0
            .opening
            .set(closed && !matches!(at, At::Closed | At::Window));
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
    /// The person can still hold the edge. Then this changes nothing, and is asked again after they let go.
    fn goes_on(&self) {
        let higher = self.0.opens.get().filter(|_| self.0.opening.get());
        match (self.at(), higher) {
            (At::Runner(_), Some(height)) => self.go(At::Conversation(height)),
            _ => self.0.opening.set(false),
        }
    }
    /// The person wants to see the app.
    pub(super) fn asked(&self) {
        if self.0.place.get() == Place::Ready && self.at() == At::Closed {
            let runner = At::Runner(self.0.runner.get());
            self.go(self.0.opens.get().map_or(runner, At::Conversation))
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
    /// What it has said last of the height of its [`runner`](Self::runner).
    #[must_use]
    pub fn runner_height(&self) -> u32 {
        self.0.runner.get()
    }
    /// The person chooses the app in the launcher.
    pub fn is_chosen(&self) {
        self.asked()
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
        let old = |wish: &Wish| wish.until.is_some_and(|until| now >= until);
        self.0.wish.set(self.0.wish.get().filter(|its| !old(its)));
        let runner = self.0.runner.get().max(LEAST);
        let wish = self.0.wish.get().filter(|_| place == Place::Ready);
        if wish.is_some_and(|wish| wish.again.is_some_and(|again| now < again)) {
            // Where it is by now is still to be heard.
            return Ok(true);
        }
        let (position, height) = match wish.map_or(self.at(), |wish| wish.to) {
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
        let done = w.sheet(position, height)?;
        if done && has_runner {
            self.0.told.set(runner)
        }
        if let Some(wish) = wish {
            self.0.wish.set(Some(Wish {
                until: wish.until.or(Some(now.saturating_add(PATIENCE))),
                again: done.then_some(now.saturating_add(AGAIN)),
                ..wish
            }))
        }
        if place == Place::Closing && done {
            self.0.place.set(Place::Drawing)
        }
        Ok(place == Place::Ready || done)
    }
    /// When to come round for a wish, to make it again or to forget it.
    pub(super) fn wakes(&self) -> u64 {
        let wish = self.0.wish.get();
        let time = wish.and_then(|wish| Some(wish.until?.min(wish.again.unwrap_or(u64::MAX))));
        time.unwrap_or(u64::MAX)
    }
    /// When the edge stands still, if nothing more is heard of it. The loop has to come round then.
    pub(super) fn rest(&self, now: u64) -> u64 {
        if !self.0.moves.get() {
            return u64::MAX;
        }
        let until = self.0.until.get().unwrap_or(now.saturating_add(SLIDE));
        self.0.until.set(Some(until));
        if now < until {
            return until;
        }
        self.stands();
        u64::MAX
    }
    /// The desktop says where it is now.
    pub(super) fn event(&self, position: u32, height: u32) {
        self.0.until.set(None);
        self.came(match position {
            CLOSED => At::Closed,
            RUNNER => At::Runner(height),
            CONVERSATION => At::Conversation(height),
            _ => At::Window,
        })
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

    /// Takes what it is asked, unless it `refuses` for a while.
    #[derive(Default)]
    struct Desktop {
        refuses: bool,
        asked: Vec<(u32, u32)>,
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
            Ok(!self.refuses)
        }
    }
    /// It has drawn, and waits closed.
    fn waiting(w: &mut Desktop) -> Sheet {
        let sheet = Sheet::default();
        sheet.runner(65);
        sheet.takes_place();
        assert!(sheet.turn(w, 0).unwrap() && sheet.drawn());
        w.asked.clear();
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
        sheet.rest(0);
        sheet.rest(SLIDE);
        sheet.event(CLOSED, 0);
        sheet.turn(&mut w, SLIDE).unwrap();
        assert_eq!(w.asked, []);
    }

    /// `windowd` takes a request while the person holds the edge, and does nothing. If the edge has not
    /// moved, no word follows.
    #[test]
    fn a_request_that_nothing_came_of_is_made_again() {
        let mut w = Desktop::default();
        let sheet = waiting(&mut w);
        sheet.event(RUNNER, 65);
        sheet.go(At::Conversation(222));
        let mut asks = |now| {
            sheet.turn(&mut w, now).unwrap();
            (std::mem::take(&mut w.asked).len(), sheet.wakes())
        };
        assert_eq!(asks(0), (1, AGAIN));
        assert_eq!(asks(AGAIN - 1), (0, AGAIN));
        assert_eq!(asks(AGAIN), (1, 2 * AGAIN));
        // They let go, and it comes.
        sheet.event(CONVERSATION, 222);
        assert_eq!(asks(2 * AGAIN), (0, u64::MAX));
        sheet.go(At::Closed);
        let all: usize = (3..40).map(|at| asks(at * AGAIN).0).sum();
        assert_eq!(all as u64, PATIENCE / AGAIN);
        assert_eq!(asks(40 * AGAIN), (0, u64::MAX));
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
        let sheet = waiting(&mut Desktop::default());
        assert_eq!((sheet.rest(5), sheet.rests()), (u64::MAX, 0));
        sheet.event(RUNNER, 65);
        assert_eq!(sheet.rest(5), 5 + SLIDE);
        assert_eq!(sheet.rest(4 + SLIDE), 5 + SLIDE);
        // The person takes the edge just then.
        sheet.event(CONVERSATION, 200);
        assert_eq!(sheet.rest(5 + SLIDE), 5 + 2 * SLIDE);
        assert!(sheet.moving());
        assert_eq!(sheet.rest(5 + 2 * SLIDE), u64::MAX);
        assert_eq!((sheet.moving(), sheet.rests()), (false, 1));
        sheet.event(WINDOW, 480);
        assert_eq!(
            (sheet.rest(9), sheet.moving(), sheet.rests()),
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
            sheet.rest(0);
            sheet.rest(SLIDE);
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
        // Pulled down it goes on when it stands still. While the person holds the edge that changes
        // nothing, so it is asked for after that too, also if they were lower on the way.
        sheet.event(CLOSED, 0);
        sheet.event(CONVERSATION, 180);
        sheet.event(RUNNER, 65);
        assert_eq!(asks(&sheet, &mut w), []);
        for _ in 0..2 {
            rests(&sheet);
            assert_eq!(asks(&sheet, &mut w), [(CONVERSATION, 222)]);
            sheet.event(RUNNER, 65);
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
        let rest = at("letrest=services.6.rest(sumi_rt::clock_get());");
        // What the app does with a rest is in the same picture.
        assert!(rest < at("ticking::turn(&mutservices.5") && rest < may);
        at("}.min(rest);");
        assert!(may < at("draw::draw(w,"));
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
