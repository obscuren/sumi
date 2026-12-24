//! A press on a button or a choice goes on until the release, also if the tree changes in between.
use super::{scrolling::english, *};

const WIDE: u32 = 301;
const HIGH: u32 = 160;
const STOP: Id = 2;
const TEXT: Id = 3;
const OTHER: Id = 4;
const KINDS: [Kind; 4] = [Kind::Button, Kind::MenuItem, Kind::Checkbox, Kind::Radio];

/// What can be pressed is at the top, then a text and another button. All are equally high.
fn window(kind: Kind) -> Part {
    let mut all = part(1, Kind::Column, "", vec![]);
    for (id, kind) in [(STOP, kind), (TEXT, Kind::Label), (OTHER, Kind::Button)] {
        let mut one = part(id, kind, "Stop", vec![]);
        one.min = (60, 30);
        all.parts.push(one)
    }
    all
}
fn lay_out(t: &mut Tree) {
    t.layout(WIDE, HIGH, 1, &english()).unwrap()
}
fn build(window: &Part) -> Tree {
    let mut t = window.build();
    lay_out(&mut t);
    t
}
fn next(window: &Part, t: &mut Tree) -> Tree {
    let mut t = window.rebuild(t);
    lay_out(&mut t);
    t
}
fn middle(t: &Tree, id: Id) -> (i32, i32) {
    let r = t.bounds(id).unwrap();
    (r.x + 9, r.y + r.h as i32 / 2)
}
/// Change the window and put the button up. Returns what was clicked.
fn click(from: &Part, to: &Part, up: Option<Id>) -> Option<Id> {
    let mut t = build(from);
    let mut at = middle(&t, STOP);
    t.press(at.0, at.1);
    let mut t = next(to, &mut t);
    if let Some(id) = up {
        at = middle(&t, id)
    }
    let done = t.release(at.0, at.1);
    // It is over.
    assert_eq!(t.release(at.0, at.1), None);
    done
}
#[test]
fn a_click_counts_after_a_layout_and_in_the_next_tree() {
    for kind in KINDS {
        for rebuild in [false, true] {
            let mut from = window(kind);
            let mut t = build(&from);
            let (x, y) = middle(&t, STOP);
            t.press(x, y);
            for text in ["one", "one two"] {
                if rebuild {
                    from.parts[1].label = text.into();
                    t = next(&from, &mut t)
                } else {
                    t.set_label(TEXT, text).unwrap();
                    lay_out(&mut t)
                }
                assert!(t.is_pressed(STOP), "{kind:?}")
            }
            assert_eq!(t.release(x, y), Some(STOP), "{kind:?} {rebuild}");
            assert!(!t.is_pressed(STOP));
            assert_eq!(t.release(x, y), None);
            assert_ne!(t.checked(STOP), Some(false))
        }
    }
}
#[test]
fn it_looks_pressed_in_the_next_tree() {
    let s = english();
    for kind in KINDS {
        let from = window(kind);
        let mut t = build(&from);
        let (x, y) = middle(&t, STOP);
        t.focus(STOP).unwrap();
        let up = paint(&t, &s, 1, true);
        t.press(x, y);
        let down = paint(&t, &s, 1, true);
        assert!(up != down, "{kind:?}");
        let mut t = next(&from, &mut t);
        assert!(paint(&t, &s, 1, true) == down, "{kind:?}");
        t.take_damage();
        t.unpress();
        assert!(paint(&t, &s, 1, true) == up, "{kind:?}");
        assert!(t.take_damage().is_some())
    }
}
/// The pointer stays, goes with the button, or goes elsewhere.
#[test]
fn a_click_counts_where_the_button_was_if_nothing_else_is_there() {
    for kind in KINDS {
        let from = window(kind);
        // The text comes first, or the other button.
        let (mut text, mut other) = (from.clone(), from.clone());
        text.parts.swap(0, 1);
        other.parts.rotate_right(1);
        assert_eq!(click(&from, &text, None), Some(STOP), "{kind:?}");
        assert_eq!(click(&from, &text, Some(STOP)), Some(STOP), "{kind:?}");
        assert_eq!(click(&from, &text, Some(OTHER)), None, "{kind:?}");
        assert_eq!(click(&from, &other, None), None, "{kind:?}");
        assert_eq!(click(&from, &other, Some(STOP)), Some(STOP), "{kind:?}");
        // Elsewhere on a text, where it never was.
        assert_eq!(click(&from, &from, Some(TEXT)), None, "{kind:?}");
        // All that can be pressed counts, and a button that is off now may be on for the person.
        for there in [Kind::Field, Kind::List, Kind::Table, Kind::Checkbox] {
            other.parts[0].kind = there;
            assert_eq!(click(&from, &other, None), None, "{there:?}")
        }
        other.parts[0].kind = Kind::Button;
        let mut t = build(&from);
        let (x, y) = middle(&t, STOP);
        t.press(x, y);
        let mut t = other.rebuild(&mut t);
        t.nodes.get_mut(&OTHER).unwrap().enabled = false;
        lay_out(&mut t);
        assert_eq!(t.release(x, y), None);
    }
}
/// A scroll bar comes where the button was, and then a text of the same area.
#[test]
fn a_scroll_bar_is_something_to_press_and_the_area_is_not() {
    let wide = |high: u32, width: u32| {
        let mut all = window(Kind::Button);
        all.parts[0].min = (width, 30);
        let mut text = part(9, Kind::Label, "Text", vec![]);
        text.min = (60, high);
        all.kind = Kind::Scroll;
        all.id = 5;
        all.parts.insert(0, text);
        all.grow = 1;
        part(1, Kind::Column, "", vec![all])
    };
    let (from, to) = (wide(0, WIDE), wide(100, WIDE));
    for (x, done) in [(9, Some(STOP)), (WIDE as i32 - 4, None)] {
        let mut t = build(&from);
        let y = middle(&t, STOP).1;
        t.press(x, y);
        assert!(t.is_pressed(STOP));
        let mut t = next(&to, &mut t);
        assert_eq!(t.bar_at(x, y).is_some(), done.is_none());
        assert_eq!(t.release(x, y), done, "{x}")
    }
    // The wheel moves the button up a little, and then out of view.
    for (lines, done) in [(1, Some(STOP)), (99, None)] {
        let mut long = wide(0, 60);
        long.parts[0].parts[2].min = (60, 400);
        let mut t = build(&long);
        let (x, y) = middle(&t, STOP);
        t.press(x, y);
        assert!(t.wheel(x, y, lines));
        lay_out(&mut t);
        assert_eq!(t.bounds(STOP) == Some(EMPTY), done.is_none());
        assert_eq!(t.release(x, y), done, "{lines}")
    }
}
#[test]
fn a_click_on_what_is_gone_or_off_is_for_nothing() {
    for kind in KINDS {
        let from = window(kind);
        let press = || {
            let mut t = build(&from);
            let (x, y) = middle(&t, STOP);
            t.press(x, y);
            (t, x, y)
        };
        // Another kind has the same id.
        for other in KINDS.into_iter().filter(|other| *other != kind) {
            assert_eq!(
                click(&from, &window(other), None),
                None,
                "{kind:?} {other:?}"
            )
        }
        // It is not in one of the trees.
        let (mut t, x, y) = press();
        let mut without = from.clone();
        without.parts.remove(0);
        let mut t = next(&without, &mut t);
        assert!(!t.is_pressed(STOP));
        let mut t = next(&from, &mut t);
        assert_eq!(t.release(x, y), None);
        // It is off in one of the trees.
        let (mut t, x, y) = press();
        for enabled in [false, true] {
            let mut new = from.build();
            new.nodes.get_mut(&STOP).unwrap().enabled = enabled;
            new.retain_controls(&t);
            new.adopt(&mut t);
            t = new;
            lay_out(&mut t);
            assert!(!t.is_pressed(STOP), "{kind:?} {enabled}")
        }
        assert_eq!(t.release(x, y), None);
        // It is taken out of this tree, hidden or off, or a dialog is in front, for a moment or not.
        let (mut t, x, y) = press();
        t.remove(STOP).unwrap();
        t.reset();
        lay_out(&mut t);
        assert_eq!(t.release(x, y), None);
        for back in [false, true] {
            for how in 0..3 {
                let (mut t, x, y) = press();
                t.add(1, Node::new(8, Kind::Dialog)).unwrap();
                for off in [true, false].into_iter().take(1 + usize::from(back)) {
                    match how {
                        0 => t.show(STOP, !off).unwrap(),
                        1 => t.enable(STOP, !off).unwrap(),
                        _ => t.modal(off.then_some(8)).unwrap(),
                    }
                    lay_out(&mut t);
                    assert!(!t.is_pressed(STOP), "{kind:?} {how}")
                }
                assert_eq!(t.release(x, y), None, "{kind:?} {how} {back}")
            }
        }
    }
}
/// The app turns it on, or a key does, while the button of the mouse is down on it.
#[test]
fn a_click_does_not_turn_back_what_was_turned_meanwhile() {
    let set = |t: &mut Tree, checked, latched, tab| {
        let n = t.nodes.get_mut(&STOP).unwrap();
        (n.checked, n.latched, n.tab) = (checked, latched, tab);
    };
    let page = Some(false);
    // The kind, whether it is a tab, whether that turned it on or made it look pressed in, and
    // whether the click counts.
    for (kind, tab, checked, latched, counts) in [
        (Kind::Checkbox, None, true, false, false),
        (Kind::Checkbox, None, false, false, true),
        (Kind::Button, None, false, true, false),
        (Kind::Button, page, false, true, true),
        (Kind::Radio, None, true, false, true),
        (Kind::MenuItem, None, false, true, true),
    ] {
        let from = window(kind);
        let mut t = build(&from);
        set(&mut t, false, false, tab);
        let (x, y) = middle(&t, STOP);
        t.press(x, y);
        let mut t = {
            let mut next = from.build();
            set(&mut next, checked, latched, tab);
            next.retain_controls(&t);
            next.adopt(&mut t);
            next
        };
        lay_out(&mut t);
        assert_eq!(t.is_pressed(STOP), counts, "{kind:?}");
        assert_eq!(t.release(x, y).is_some(), counts, "{kind:?}")
    }
    let mut t = build(&window(Kind::Checkbox));
    let (x, y) = middle(&t, STOP);
    t.press(x, y);
    t.activate(STOP);
    assert_eq!((t.release(x, y), t.checked(STOP)), (None, Some(true)));
}
#[test]
fn a_press_goes_on_if_the_app_moves_the_focus() {
    for app in [false, true] {
        let mut t = build(&window(Kind::Button));
        let (x, y) = middle(&t, STOP);
        t.press(x, y);
        assert!(t.move_focus(TEXT).is_err() && t.is_pressed(STOP));
        if app {
            t.move_focus(OTHER).unwrap()
        } else {
            t.focus(OTHER).unwrap()
        }
        assert_eq!(t.focused(), Some(OTHER));
        assert_eq!(t.release(x, y).is_some(), app)
    }
}
/// The row that is chosen is where the keys go on, so the focus has to be on its list.
#[test]
fn a_press_on_a_row_ends_if_the_app_moves_the_focus() {
    for app in [false, true] {
        let mut all = window(Kind::List);
        all.parts[0].rows = vec![(1, "Order 1".into())];
        let mut t = build(&all);
        let (x, y) = middle(&t, STOP);
        paint(&t, &english(), 1, true);
        t.picture_sent();
        t.picture_ended(true);
        t.press(x, y);
        assert!(t.is_pressed(STOP));
        if app {
            t.move_focus(OTHER).unwrap();
            assert!(!t.is_pressed(STOP))
        }
        assert_eq!(t.release(x, y).is_some(), !app);
        assert_eq!(t.chosen(STOP), (!app).then_some(1))
    }
}
/// A drawing that takes the pointer is something to press, and another one is not.
#[test]
fn a_drawing_is_something_to_press_if_it_takes_the_pointer() {
    for takes in [false, true] {
        let from = window(Kind::Button);
        let mut to = from.clone();
        to.parts.rotate_right(1);
        to.parts[0].kind = Kind::Canvas;
        let mut t = build(&from);
        let (x, y) = middle(&t, STOP);
        t.press(x, y);
        let mut t = to.rebuild(&mut t);
        t.nodes.get_mut(&OTHER).unwrap().interactive_canvas = takes;
        lay_out(&mut t);
        assert_eq!(t.release(x, y), (!takes).then_some(STOP))
    }
}
/// Before a layout nobody knows what has come there.
#[test]
fn a_release_before_the_layout_is_for_nothing() {
    let mut t = build(&window(Kind::Button));
    let (x, y) = middle(&t, STOP);
    t.press(x, y);
    t.set_label(TEXT, "another text").unwrap();
    assert_eq!(t.release(x, y), None)
}
