//! When Kami says that a copy or a paste came to nothing, and for how long.
use super::*;
use sumi_window::{
    hold::LOOK_NS,
    strip::Nothing::{self, Copied, Pasted},
};

// Written out: a person notices if this changes.
const TELL_NS: u64 = 2_000 * MS;
type Do = fn(&mut Rig);
impl Rig {
    fn said(&self) -> Option<Nothing> {
        self.scene.strip.says()
    }
    fn after(&mut self, ns: u64) {
        self.now += ns;
        self.turns()
    }
    /// A letter is in the first field, and selected.
    fn selected() -> Self {
        let mut r = Self::new();
        r.letters("a");
        r.key(HOME, mods::SHIFT);
        r
    }
}
fn lost() -> Rig {
    let mut r = Rig::new();
    r.desktop(PASTE);
    assert_eq!(r.said(), None);
    r.say(Say::No);
    assert_eq!(r.said(), Some(Pasted));
    r
}
#[test]
fn it_stays_two_seconds_and_goes_with_a_picture_of_its_own() {
    let mut r = lost();
    let pictures = r.screen.pictures;
    assert_eq!(r.scene.wake_at(), r.now + TELL_NS);
    r.after(TELL_NS - 1);
    assert_eq!((r.said(), r.screen.pictures), (Some(Pasted), pictures));
    r.after(1);
    assert_eq!((r.said(), r.screen.pictures), (None, pictures + 1));
    assert_eq!(r.scene.wake_at(), u64::MAX);
}
/// Somebody who types on has not read it by that.
#[test]
fn no_key_and_no_click_elsewhere_takes_it_away() {
    let presses: [(Do, &str, usize); 3] = [
        (|r| r.letters("b"), "b", 0),
        (|r| r.key(RETURN, 0), "", 1),
        (|r| r.click(r.at(3)), "", 1),
    ];
    for (press, text, sent) in presses {
        let mut r = lost();
        r.now += LOOK_NS;
        press(&mut r);
        assert_eq!((r.said(), r.text()), (Some(Pasted), text.into()));
        assert_eq!(r.log.borrow().len(), sent);
        r.after(TELL_NS - LOOK_NS);
        assert_eq!(r.said(), None)
    }
}
#[test]
fn a_click_on_it_takes_it_away_and_does_nothing_else() {
    let mut r = lost();
    let on_it = (150, HIGH as i32 - 3);
    r.input(vec![event(MOTION, 0, 0, on_it)]);
    assert_eq!(r.said(), Some(Pasted));
    r.click(on_it);
    assert_eq!((r.said(), r.log.borrow().len()), (None, 0));
    // The keys have to wait for the rest of the half second all the same.
    r.key(RETURN, 0);
    assert_eq!(r.log.borrow().len(), 0);
    r.now += LOOK_NS;
    r.key(RETURN, 0);
    assert_eq!(r.log.borrow().len(), 1);
    // A click that waited for the paste is older than what is said of that.
    let mut r = lost();
    r.now += LOOK_NS;
    r.desktop(PASTE);
    r.click(on_it);
    r.now += MS;
    r.say(Say::No);
    assert_eq!(r.said(), Some(Pasted));
}
/// The time to read it, and the time in which a Return does nothing, begin with the picture that has it.
#[test]
fn both_times_begin_when_it_is_on_the_screen() {
    let mut r = Rig::new();
    r.screen.slow = true;
    r.desktop(PASTE);
    r.say(Say::No);
    for dropped in [true, false] {
        r.after(5 * TELL_NS);
        assert_eq!((r.said(), r.scene.wake_at()), (Some(Pasted), u64::MAX));
        r.key(RETURN, 0);
        assert_eq!((r.said(), r.log.borrow().len()), (Some(Pasted), 0));
        r.shown(!dropped);
        r.turns()
    }
    assert_eq!(r.scene.wake_at(), r.now + TELL_NS);
    r.now += LOOK_NS;
    r.key(RETURN, 0);
    assert_eq!((r.said(), r.log.borrow().len()), (Some(Pasted), 1));
}
#[test]
fn a_copy_that_put_nothing_on_the_clipboard_is_told() {
    let copies: [(&str, Do); 9] = [
        ("refused", |r| {
            r.desktop(COPY);
            assert_eq!(r.said(), None);
            r.say(Say::No)
        }),
        ("the desktop is gone", |r| {
            r.desktop(CUT);
            r.say(Say::Gone)
        }),
        ("nothing is selected", |r| {
            r.key(END, 0);
            r.desktop(COPY)
        }),
        ("no proof", |r| {
            let press = r.arriving(vec![held(CUT, mods::SUPER, 1)]);
            r.clip.batch(press, &r.scene);
            r.turns();
            assert_eq!((r.said(), r.clip.deadline()), (None, r.now + LIMIT_NS));
            r.after(LIMIT_NS)
        }),
        ("another focus before the proof", |r| {
            let press = r.arriving(vec![held(COPY, mods::SUPER, 1)]);
            r.clip.batch(press, &r.scene);
            r.focus(true)
        }),
        ("the channel is full", |r| {
            r.desk().full = true;
            r.desktop(COPY)
        }),
        ("another press in its batch", |r| {
            r.input(vec![held(COPY, mods::SUPER, 1), held(TAB, 0, 1)])
        }),
        ("the app was ready to end", |r| {
            r.session(1, Step::Prepare(Reason::Logout));
            r.answer(Vote::Allow);
            r.desktop(COPY);
            r.session(1, Step::Abort)
        }),
        ("it waited for an answer and a click came", |r| {
            r.desktop(PASTE);
            r.after(LIMIT_NS);
            r.after(TELL_NS);
            assert_eq!(r.said(), None);
            r.desktop(COPY);
            r.after(LIMIT_NS);
            assert_eq!(r.said(), None);
            r.click(r.at(1))
        }),
    ];
    for (why, copy) in copies {
        let mut r = Rig::selected();
        copy(&mut r);
        assert_eq!(r.said(), Some(Copied), "{why}");
        // It holds nothing back.
        r.key(TAB, mods::SHIFT);
        r.scene.focus(r.scene.id(1).unwrap()).unwrap();
        r.key(RETURN, 0);
        assert_eq!(r.log.borrow().len(), 1, "{why}");
        r.after(TELL_NS);
        assert_eq!(r.said(), None, "{why}")
    }
}
#[test]
fn what_went_through_is_not_called_nothing() {
    for (key, say) in [(COPY, Say::Yes), (CUT, Say::Yes), (PASTE, Say::Yes)] {
        let mut r = Rig::selected();
        r.desktop(key);
        r.say(say);
        assert_eq!(r.said(), None, "{key}")
    }
    // The person clicked after the wait, so the cut does not remove the text. It is on the clipboard.
    let mut r = Rig::selected();
    r.desktop(CUT);
    r.after(LIMIT_NS);
    r.click(r.at(1));
    r.say(Say::Yes);
    assert_eq!(
        (r.said(), r.text(), &*r.desk().board),
        (None, "a".into(), "a")
    );
    // The text comes after all, or with the next paste, or the next copy goes through.
    let later: [Do; 3] = [
        |r| {
            r.desktop(PASTE);
            r.after(LIMIT_NS);
            assert_eq!(r.said(), Some(Pasted));
            r.say(Say::Yes)
        },
        |r| {
            r.desktop(PASTE);
            r.say(Say::No);
            r.desktop(PASTE);
            assert_eq!(r.said(), Some(Pasted));
            r.say(Say::Yes)
        },
        |r| {
            r.desktop(COPY);
            r.say(Say::No);
            r.desktop(COPY);
            assert_eq!(r.said(), Some(Copied));
            r.say(Say::Yes)
        },
    ];
    for (i, later) in later.into_iter().enumerate() {
        let mut r = Rig::selected();
        later(&mut r);
        assert_eq!(r.said(), None, "{i}")
    }
    // In a menu these keys are for nothing.
    for key in [COPY, CUT, PASTE] {
        let mut r = Rig::selected();
        r.key(MENU, 0);
        r.desktop(key);
        assert_eq!(r.said(), None, "{key}");
        r.input([key, TAB].map(|key| held(key, mods::SUPER, 1)).into());
        assert_eq!(r.said(), None, "{key}")
    }
    // What goes through takes away only what was said of its own kind.
    let mut r = Rig::selected();
    r.desktop(PASTE);
    r.say(Say::No);
    r.desktop(COPY);
    r.say(Say::Yes);
    assert_eq!(r.said(), Some(Pasted));
    // Whoever has a cut refused has the text, but not on the clipboard.
    let mut r = Rig::selected();
    r.desktop(CUT);
    r.say(Say::No);
    assert_eq!((r.said(), r.text()), (Some(Copied), "a".into()))
}
/// What is said of the paste also tells why Return does nothing now, but only as long as that is so.
#[test]
fn a_lost_copy_does_not_hide_a_lost_paste() {
    let mut r = lost();
    r.now += LOOK_NS - 1;
    r.desktop(COPY);
    assert_eq!(r.said(), Some(Pasted));
    r.now += 1;
    r.desktop(COPY);
    assert_eq!(r.said(), Some(Copied));
    r.desktop(PASTE);
    r.say(Say::No);
    assert_eq!(r.said(), Some(Pasted))
}
#[test]
fn another_window_of_the_app_says_it_too() {
    for (key, says) in [(COPY, Copied), (CUT, Copied), (PASTE, Pasted)] {
        let mut r = Rig::selected();
        let press = vec![held(key, mods::SUPER, 1)];
        r.scene.dispatch_input(press, vec![]).unwrap();
        r.turns();
        assert_eq!((r.said(), r.asked()), (Some(says), vec![]), "{key}");
        r.after(TELL_NS);
        assert_eq!(r.said(), None)
    }
}
/// The loops are only built for Sumi, so this reads them. Without one of these the strip stays until
/// something else happens in that kind of window.
#[test]
fn the_loops_wake_up_to_take_it_away() {
    let one_line = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let main = one_line(include_str!("../../../runtime.rs"));
    let other = one_line(include_str!("../../auxiliary.rs"));
    for (text, line) in [
        (
            &main,
            "scene.tick(sumi_rt::clock_get()); let tick = if app.prepared()",
        ),
        // The main window of an app that the desktop started.
        (
            &main,
            "let until = until.min(scene.wake_at()).min(tick); let Some(key) = self.events.wait(until)?",
        ),
        // One without a desktop, and one that has work in the background too.
        (&main, "return Ok(w.wait_until(scene.wake_at())?);"),
        (
            &main,
            "let until = w.wake_at().min(scene.wake_at()).min(tick); if events.wait(until)?",
        ),
        // Any other window of an app. The loop of the main one asks all of them.
        (&other, "self.scene.tick(clock_get()); for _ in 0..16 {"),
        (&other, "self.window.wake_at().min(self.scene.wake_at())"),
        (
            &main,
            "let roots = self.roots.values().map(|r| r.surface.wake_at()); roots .chain([",
        ),
    ] {
        assert_eq!(text.matches(line).count(), 1, "{line}")
    }
}
/// A text to read is copied in the same way as that of a field, and never cut.
#[test]
fn a_selected_text_goes_to_the_desktop_with_a_proof() {
    let text = "Order 1042 is not paid. ".repeat(3_000);
    let whole = text.clone();
    let mut r = Rig::with(move |_| Some(Scroll::new(Paragraph::new(&*whole).key(7)).grow(9)));
    let id = r.scene.id(7).unwrap();
    let at = r.scene.tree.bounds(id).unwrap();
    r.click((at.x + 2, at.y + 5));
    assert_eq!(r.scene.focused(), Some(id));
    // Nothing is selected.
    r.desktop(COPY);
    assert_eq!((r.said(), r.asked()), (Some(Copied), vec![]));
    for _ in 0..5 {
        r.key(crate::keys::RIGHT, mods::SHIFT)
    }
    r.desktop(COPY);
    assert_eq!(r.asked(), [COPY]);
    r.say(Say::Yes);
    assert_eq!((r.said(), &*r.desk().board), (None, "Order"));
    // Neither a cut nor a paste asks for anything, and the text stays.
    r.desktop(CUT);
    assert_eq!((r.said(), r.asked()), (Some(Copied), vec![COPY]));
    r.desktop(PASTE);
    assert_eq!((r.said(), r.asked()), (Some(Pasted), vec![COPY]));
    assert_eq!(r.scene.selection(id), Some("Order"));
    // More than the desktop takes. The person hears of it, though the text fills the window.
    r.after(TELL_NS);
    assert_eq!(r.said(), None);
    r.key(crate::keys::A, mods::SUPER);
    assert_eq!(r.scene.selection(id), Some(&*text));
    r.desktop(COPY);
    r.say(Say::No);
    assert_eq!(r.said(), Some(Copied));
    assert_eq!(&*r.desk().board, "Order");
    assert!(r.scene.lay_strip().is_some());
}
