//! What only counts as it was shown, see [`View::only_as_shown`]: the person has to have seen this
//! version of it before the press. And what only counts with something else in view, see
//! [`View::only_with_in_view`], or some time after it, see [`View::only_after_seeing`].
use super::{
    super::pointer_input::{show, show_at},
    *,
};
use crate::keys::ESCAPE;

const FIELD: Id = 1;
const ASK: Id = 2;

/// A window that sends what is in its field to a place, and that says when it did.
struct Desk {
    scene: Scene,
    to: State<u64>,
    words: State<String>,
    log: Log,
}
impl Desk {
    fn new() -> Self {
        let (to, words, log) = (
            State::new(1),
            State::new(String::new()),
            Log::new(RefCell::new(vec![])),
        );
        let (place, field, said) = (to.clone(), words.clone(), log.clone());
        let mut scene = Scene::new(move |_| {
            let to = place.get();
            let send = {
                let (field, said) = (field.clone(), said.clone());
                move || {
                    said.borrow_mut().push(format!("{} to {to}", field.get()));
                }
            };
            let (enter, said) = (send.clone(), said.clone());
            Column::new((
                TextEditor::new(field.binding())
                    .key(FIELD)
                    .autofocus(true)
                    .only_as_shown(to)
                    .on_key(move |code, _, _| {
                        match code {
                            RETURN => enter(),
                            ESCAPE => said.borrow_mut().push("stop".into()),
                            _ => return false,
                        }
                        true
                    }),
                Button::new(format!("Send to {to}"), send)
                    .key(ASK)
                    .only_as_shown(to),
            ))
        });
        show(&mut scene);
        Self {
            scene,
            to,
            words,
            log,
        }
    }
    fn press(&mut self, code: u16) {
        self.input(vec![key(code)])
    }
    fn input(&mut self, events: Vec<LocalInput>) {
        self.scene.dispatch_input(events, vec![]).unwrap()
    }
    /// Paints the window. The picture is not on screen yet.
    fn paint(&mut self) {
        self.scene.update(300, 200, 1).unwrap();
        let mut pixels = vec![0; 300 * 200];
        let format = sumi_gfx::Format::Opaque;
        let mut canvas = Canvas::new(&mut pixels, 300, 200, 300, 1, format).unwrap();
        self.scene.paint(&mut canvas, true).unwrap();
        self.scene.tree.picture_sent()
    }
    fn said(&self) -> Vec<String> {
        std::mem::take(&mut *self.log.borrow_mut())
    }
}

#[test]
fn a_key_counts_from_when_the_new_version_is_on_screen() {
    for (on, code) in [(FIELD, RETURN), (ASK, RETURN), (ASK, SPACE)] {
        let mut d = Desk::new();
        let id = d.scene.id(on).unwrap();
        d.scene.focus(id).unwrap();
        d.press(code);
        assert_eq!(d.said(), [" to 1"]);
        d.to.set(2);
        d.press(code);
        d.paint();
        // On its way is not there: the key was pressed before the person could see it.
        d.press(code);
        assert_eq!(d.said(), [""; 0]);
        d.scene.tree.picture_ended(true);
        d.press(code);
        assert_eq!(d.said(), [" to 2"]);
        // One that was dropped may not have come.
        d.to.set(3);
        d.paint();
        d.scene.tree.picture_ended(false);
        d.press(code);
        assert_eq!(d.said(), [""; 0]);
    }
}
/// Something earlier in the same batch changes the version.
#[test]
fn a_key_in_the_batch_of_the_change_does_not_count() {
    let mut d = Desk::new();
    let to = d.to.clone();
    let words = d.words.clone();
    // The app hears of the first key, and says something new.
    let (now, field, log) = (to.clone(), words, d.log.clone());
    d.scene = Scene::new(move |_| {
        let (to, log) = (now.clone(), log.clone());
        TextEditor::new(field.binding())
            .autofocus(true)
            .only_as_shown(now.get())
            .on_key(move |code, _, _| {
                match code {
                    RETURN => log.borrow_mut().push(format!("to {}", to.get())),
                    _ => to.set(to.get() + 1),
                }
                true
            })
    });
    show(&mut d.scene);
    d.input(vec![key(RETURN), key(DOWN), key(RETURN), key(RETURN)]);
    assert_eq!(d.said(), ["to 1"]);
    show(&mut d.scene);
    d.press(RETURN);
    assert_eq!(d.said(), ["to 2"]);
}
#[test]
fn text_and_the_other_keys_need_no_picture() {
    let mut d = Desk::new();
    d.to.set(2);
    d.scene.commit_text("Why?");
    d.press(ESCAPE);
    assert_eq!(
        (d.words.get().as_str(), d.said()),
        ("Why?", vec!["stop".into()])
    );
    // What the person types is no new version.
    show(&mut d.scene);
    d.scene.commit_text(" Now");
    d.press(RETURN);
    assert_eq!(d.said(), ["Why? Now to 2"]);
}
#[test]
fn a_click_counts_if_the_version_is_the_same_from_the_press_to_the_release() {
    // Whether it changes before the press, between the two, or not at all.
    for (before, between) in [(false, false), (true, false), (false, true)] {
        for one_batch in [false, true] {
            let mut d = Desk::new();
            let [down, up] = click(at(&d.scene, ASK));
            if before {
                d.to.set(2)
            }
            if one_batch && !between {
                d.input(vec![down, up])
            } else {
                d.input(vec![down]);
                if between {
                    d.to.set(2)
                }
                d.input(vec![up])
            }
            let right = !before && !between;
            assert_eq!(d.said().len(), usize::from(right), "{before} {between}");
            // The next one is as any other.
            show(&mut d.scene);
            let events = click(at(&d.scene, ASK));
            d.input(events.into());
            assert_eq!(d.said().len(), 1);
        }
    }
    // The picture comes while the button is down: it was pressed for the old one.
    let mut d = Desk::new();
    let [down, up] = click(at(&d.scene, ASK));
    d.to.set(2);
    d.input(vec![down]);
    show(&mut d.scene);
    d.input(vec![up]);
    assert_eq!(d.said(), [""; 0]);
}
/// It waits for a text from the clipboard, and meanwhile the window changes and is shown.
#[test]
fn input_that_waits_goes_by_what_was_on_screen_when_it_came() {
    let mut d = Desk::new();
    let events = [vec![key(RETURN)], click(at(&d.scene, ASK)).into()];
    let looks = events.each_ref().map(|events| d.scene.look_at(events));
    d.to.set(2);
    show(&mut d.scene);
    for (events, look) in events.into_iter().zip(looks) {
        d.scene.dispatch_seen(events, vec![], look).unwrap();
        assert_eq!(d.said(), [""; 0]);
    }
    d.press(RETURN);
    assert_eq!(d.said(), [" to 2"]);
}

const NAME: Id = 3;

/// A button that sends, and below it to whom. The window is as low as `show_at` makes it.
fn named(log: &Log, name: &State<Option<&'static str>>) -> Scene {
    let (log, name) = (log.clone(), name.clone());
    Scene::new(move |_| {
        let (log, enter) = (log.clone(), log.clone());
        let send = Button::new("Send", move || log.borrow_mut().push("click".into()));
        let send = send.on_key(move |code, _, _| {
            enter.borrow_mut().push(format!("key {code}"));
            false
        });
        let mut all = vec![send.key(ASK).autofocus(true).only_with_in_view([NAME])];
        all.extend(name.get().map(|name| Text::new(name).key(NAME)));
        Column::new(all)
    })
}
#[test]
fn a_press_counts_only_while_what_belongs_to_it_is_in_view() {
    let said = |log: &Log| std::mem::take(&mut *log.borrow_mut()).len();
    let (log, name) = (Log::default(), State::new(Some("to Ada")));
    let mut scene = named(&log, &name);
    // Whole, cut off by one pixel, not at all.
    show(&mut scene);
    let r = scene.tree.bounds(scene.id(NAME).unwrap()).unwrap();
    for (low, counts) in [
        (200, true),
        (r.y as u32 + 16, false),
        (r.y as u32 - 4, false),
    ] {
        show_at(&mut scene, low);
        for code in [RETURN, SPACE] {
            scene.dispatch_input(vec![key(code)], vec![]).unwrap();
            assert_eq!(said(&log), if counts { 2 } else { 0 }, "{low} {code}");
        }
        let events = click(at(&scene, ASK));
        scene.dispatch_input(events.into(), vec![]).unwrap();
        assert_eq!(said(&log), usize::from(counts), "{low}");
        // The other keys go on.
        scene.dispatch_input(vec![key(DOWN)], vec![]).unwrap();
        assert_eq!(said(&log), 1, "{low}");
    }
    // It is not in the window at all.
    name.set(None);
    show(&mut scene);
    scene.dispatch_input(vec![key(RETURN)], vec![]).unwrap();
    assert_eq!(said(&log), 0);
}
/// Something comes above the name between the press and the release and pushes it out, or goes.
#[test]
fn what_belongs_to_a_click_is_in_view_from_the_press_to_the_release() {
    let (log, lines) = (Log::default(), State::new(0));
    let (said, more) = (log.clone(), lines.clone());
    let mut scene = Scene::new(move |_| {
        let log = said.clone();
        let send = Button::new("Send", move || log.borrow_mut().push("click".into()));
        let mut all = vec![send.key(ASK).only_with_in_view([NAME])];
        all.extend((0..more.get()).map(|_| Text::new("more")));
        all.push(Text::new("to Ada").key(NAME));
        Column::new(all)
    });
    for (first, then, counts) in [(0, 0, 1), (0, 20, 0), (20, 0, 0), (1, 0, 1)] {
        lines.set(first);
        show(&mut scene);
        let [down, up] = click(at(&scene, ASK));
        scene.dispatch_input(vec![down], vec![]).unwrap();
        lines.set(then);
        show(&mut scene);
        scene.dispatch_input(vec![up], vec![]).unwrap();
        assert_eq!(log.take().len(), counts, "{first} {then}");
    }
}
/// The person scrolls while the button is down. The window is not made anew for that.
#[test]
fn what_is_scrolled_into_view_after_the_press_was_not_seen_at_it() {
    let log = Log::default();
    let said = log.clone();
    let mut scene = Scene::new(move |_| {
        let log = said.clone();
        let send = Button::new("Send", move || log.borrow_mut().push("click".into()));
        let mut all: Vec<_> = (0..40).map(|_| Text::new("more")).collect();
        all.push(Text::new("to Ada").key(NAME));
        Column::new((
            send.key(ASK).only_with_in_view([NAME]),
            Scroll::new(Column::new(all).grow(0)),
        ))
    });
    for (before, between, counts) in [(0, 1000, 0), (0, 0, 1), (0, -1000, 0), (1000, 0, 1)] {
        let wheel = |scene: &mut Scene, lines| {
            scene.wheel(20, 100, lines).unwrap();
            show(scene)
        };
        wheel(&mut scene, before);
        let [down, up] = click(at(&scene, ASK));
        scene.dispatch_input(vec![down], vec![]).unwrap();
        wheel(&mut scene, between);
        scene.dispatch_input(vec![up], vec![]).unwrap();
        assert_eq!(log.take().len(), counts, "{before} {between}");
    }
}
/// Two elements with one key are in different parts of a window. Nobody can tell which is meant.
#[test]
fn of_two_with_the_same_key_both_have_to_be_in_view() {
    let log = Log::default();
    let said = log.clone();
    let mut scene = Scene::new(move |_| {
        let log = said.clone();
        let send = Button::new("Send", move || log.borrow_mut().push("click".into()));
        Column::new((
            send.autofocus(true).only_with_in_view([NAME]),
            Column::new(Text::new("to Ada").key(NAME)).grow(0),
            Column::new(Text::new("and Ben").key(NAME)).grow(0),
        ))
    });
    for (high, counts) in [(200, 1), (50, 0)] {
        show_at(&mut scene, high);
        scene.dispatch_input(vec![key(RETURN)], vec![]).unwrap();
        assert_eq!(log.take().len(), counts, "{high}");
    }
}

/// A button that is for what the text with the key [`NAME`] says. Its version is `said`, the one of the
/// button is `other`.
struct Asks {
    scene: Scene,
    said: State<Option<u64>>,
    other: State<u64>,
    log: Log,
}
impl Asks {
    fn new() -> Self {
        let (said, other, log) = (State::new(Some(1)), State::new(1), Log::default());
        let (notice, version, sent) = (said.clone(), other.clone(), log.clone());
        let scene = Scene::new(move |_| {
            let (click, enter) = (sent.clone(), sent.clone());
            let ask = Button::new("Ask", move || click.borrow_mut().push("click".into()))
                .on_key(move |code, _, _| {
                    enter.borrow_mut().push(format!("key {code}"));
                    true
                })
                .key(ASK)
                .autofocus(true)
                .only_as_shown(version.get())
                .only_after_seeing(NAME, Duration::from_millis(500));
            let mut all = vec![ask];
            all.extend(
                notice
                    .get()
                    .map(|said| Text::new("Again?").key(NAME).only_as_shown(said)),
            );
            Column::new(all)
        });
        Asks {
            scene,
            said,
            other,
            log,
        }
    }
    /// A picture is painted, and then it comes on the screen at this time, or is dropped.
    fn shows(&mut self, at: Option<u64>) {
        self.shows_in(200, at)
    }
    /// The same in a window that is so high.
    fn shows_in(&mut self, high: u32, at: Option<u64>) {
        self.scene.update(300, high, 1).unwrap();
        let mut pixels = vec![0; 300 * high as usize];
        let format = sumi_gfx::Format::Opaque;
        let mut canvas = Canvas::new(&mut pixels, 300, high, 300, 1, format).unwrap();
        self.scene.paint(&mut canvas, true).unwrap();
        self.scene.picture_sent();
        let now = at.unwrap_or_default() * 1_000_000;
        self.scene.picture_ended(at.is_some(), now)
    }
    /// Of Return, Space and a click with its press at this time, and how many of them counted.
    fn counts(&mut self, at: u64) -> usize {
        for code in [RETURN, SPACE] {
            self.input([key(code)], at)
        }
        let [down, up] = click(self::at(&self.scene, ASK));
        self.input([down], at);
        // The release is as late as the person likes.
        self.input([up], at + 1000);
        self.log.take().len()
    }
    fn input<const N: usize>(&mut self, events: [LocalInput; N], at: u64) {
        let events = events.map(|e| LocalInput {
            time_ns: at * 1_000_000,
            ..e
        });
        self.scene.dispatch_input(events.into(), vec![]).unwrap()
    }
}
#[test]
fn a_press_counts_when_the_message_was_there_long_enough() {
    let mut a = Asks::new();
    a.shows(Some(1000));
    // Those that are too early change nothing.
    for (at, counts) in [
        (999, 0),
        (1000, 0),
        (1300, 0),
        (1499, 0),
        (1500, 3),
        (9000, 3),
    ] {
        assert_eq!(a.counts(at), counts, "{at}");
    }
    // Other pictures, also with another version of the button, do not begin the time anew.
    a.said.set(Some(2));
    a.shows(Some(2000));
    a.other.set(2);
    a.shows(Some(2400));
    a.shows(None);
    assert_eq!((a.counts(2499), a.counts(2500)), (0, 3));
    // Another message does, also the same one once more.
    for said in [3, 1] {
        a.said.set(Some(said));
        a.shows(Some(5000 + said));
        assert_eq!((a.counts(5499 + said), a.counts(5500 + said)), (0, 3));
    }
    // It counts from when it is on the screen, not from when it is made or was perhaps there.
    a.said.set(Some(4));
    a.shows(None);
    assert_eq!(a.counts(9000), 0);
    a.shows(Some(9000));
    assert_eq!((a.counts(9499), a.counts(9500)), (0, 3));
    // It is gone, and there again.
    a.said.set(None);
    a.shows(Some(10_000));
    assert_eq!(a.counts(20_000), 0);
    a.said.set(Some(4));
    a.shows(Some(20_000));
    assert_eq!((a.counts(20_499), a.counts(20_500)), (0, 3));
}
/// Of a message that is cut off nobody has read the end.
#[test]
fn the_time_begins_when_all_of_the_message_is_in_view() {
    let mut a = Asks::new();
    a.shows(Some(0));
    let r = a.scene.tree.bounds(a.scene.id(NAME).unwrap()).unwrap();
    let whole = r.y as u32 + r.h;
    // One pixel is missing for as long as one likes.
    a.shows_in(whole - 1, Some(1000));
    assert_eq!(a.counts(9000), 0);
    a.shows_in(whole, Some(10_000));
    assert_eq!((a.counts(10_499), a.counts(10_500)), (0, 3));
    // It is cut off for a moment, and then all of it is back.
    a.shows_in(whole - 1, Some(11_000));
    assert_eq!(a.counts(11_100), 0);
    a.shows_in(whole, Some(11_200));
    assert_eq!((a.counts(11_699), a.counts(11_700)), (0, 3));
    // A picture that is dropped may have shown it cut off.
    a.shows_in(whole - 1, None);
    assert_eq!(a.counts(12_000), 0);
    // Another size is no reason to wait as long as all of it stays in view.
    a.shows_in(whole, Some(13_000));
    a.shows_in(200, Some(13_300));
    assert_eq!((a.counts(13_499), a.counts(13_500)), (0, 3));
}
/// It is scrolled in and out, without anything new from the app.
#[test]
fn the_time_begins_when_the_message_is_scrolled_into_view() {
    let log = Log::default();
    let sent = log.clone();
    let mut a = Asks::new();
    a.scene = Scene::new(move |_| {
        let log = sent.clone();
        let ask = Button::new("Ask", move || log.borrow_mut().push("click".into()));
        let mut all: Vec<_> = (0..40).map(|_| Text::new("more")).collect();
        all.push(Text::new("Again?").key(NAME).only_as_shown(1));
        Column::new((
            ask.key(ASK)
                .autofocus(true)
                .only_after_seeing(NAME, Duration::from_millis(500)),
            Scroll::new(Column::new(all).grow(0)),
        ))
    });
    a.log = log;
    a.shows(Some(1000));
    assert_eq!(a.counts(9000), 0);
    a.scene.wheel(20, 100, 1000).unwrap();
    a.shows(Some(10_000));
    assert_eq!((a.counts(10_499), a.counts(10_500)), (0, 3));
    a.scene.wheel(20, 100, -1000).unwrap();
    a.shows(Some(11_000));
    a.scene.wheel(20, 100, 1000).unwrap();
    a.shows(Some(11_100));
    assert_eq!((a.counts(11_599), a.counts(11_600)), (0, 3));
}
/// The app was busy, or the input had to wait for the clipboard.
#[test]
fn a_press_that_is_handled_late_is_as_early_as_it_was() {
    let mut a = Asks::new();
    a.shows(Some(1000));
    // The other version is on the screen by the time that the press for the first one is handled.
    let events = [key(RETURN)].map(|e| LocalInput {
        time_ns: 9_000_000_000,
        ..e
    });
    let look = a.scene.look_at(&events);
    a.said.set(Some(2));
    a.shows(Some(2000));
    a.scene.dispatch_seen(events.into(), vec![], look).unwrap();
    assert_eq!(a.log.take().len(), 0);
    // Two in one batch, each at its own time.
    let [early, late] = [2499, 2500].map(|ms| LocalInput {
        time_ns: ms * 1_000_000,
        ..key(RETURN)
    });
    a.scene.dispatch_input(vec![early.clone()], vec![]).unwrap();
    assert_eq!(a.log.take().len(), 0);
    a.scene.dispatch_input(vec![early, late], vec![]).unwrap();
    assert_eq!(a.log.take().len(), 1);
}
/// Both times to look hold, and each has its own beginning: after a lost paste the first picture that
/// shows the loss, for the message its own first picture.
#[test]
fn a_press_behind_a_lost_paste_waits_for_both() {
    let mut a = Asks::new();
    a.shows(Some(1000));
    assert_eq!(a.counts(1500), 3);
    a.scene.paste_lost();
    // The message has been there for long, but nobody has seen the loss.
    assert_eq!(a.counts(8000), 0);
    a.shows(Some(9000));
    assert_eq!((a.counts(9499), a.counts(9500)), (0, 3));
    // The other way round: the message changes after the loss was shown.
    a.scene.paste_lost();
    a.shows(Some(20_000));
    a.said.set(Some(2));
    a.shows(Some(20_300));
    assert_eq!((a.counts(20_500), a.counts(20_799)), (0, 0));
    assert_eq!(a.counts(20_800), 3);
}
/// Two messages, and each has to have been there for its own time.
#[test]
fn a_press_can_wait_for_more_than_one() {
    let second = State::new(1);
    let (version, sent) = (second.clone(), Log::default());
    let log = sent.clone();
    let mut a = Asks::new();
    a.scene = Scene::new(move |_| {
        let log = log.clone();
        let ask = Button::new("Ask", move || log.borrow_mut().push("click".into()));
        let ask = ask.key(ASK).autofocus(true);
        Column::new((
            ask.only_after_seeing(NAME, Duration::from_millis(500))
                .only_after_seeing(NAME + 1, Duration::from_millis(200)),
            Text::new("One").key(NAME).only_as_shown(1),
            Text::new("Two").key(NAME + 1).only_as_shown(version.get()),
        ))
    });
    a.log = sent;
    a.shows(Some(1000));
    assert_eq!((a.counts(1200), a.counts(1499), a.counts(1500)), (0, 0, 3));
    second.set(2);
    a.shows(Some(3000));
    assert_eq!((a.counts(3199), a.counts(3200)), (0, 3));
}
#[test]
fn without_a_time_nobody_knows_whether_it_was_long_enough() {
    let mut a = Asks::new();
    a.shows(Some(1000));
    // Not the time of the last input either.
    assert_eq!(a.counts(9000), 3);
    a.scene.key(RETURN, 0, false);
    assert_eq!(a.log.take().len(), 0);
}
