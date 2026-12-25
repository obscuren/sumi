//! An area that keeps its end in view while more comes there.
use super::{
    scrolling::{arabic, english},
    *,
};

const AREA: Id = 3;
const TEXT: Id = 4;
const BUTTON: Id = 5;
/// A field, and below it an area with a text and a button.
fn window(text: &str) -> Part {
    let inside = vec![
        part(TEXT, Kind::Paragraph, text, vec![]),
        part(BUTTON, Kind::Button, "Copy", vec![]),
    ];
    let area = Part {
        grow: 1,
        follow_end: true,
        ..part(AREA, Kind::Scroll, "", inside)
    };
    let field = part(2, Kind::Field, "", vec![]);
    part(1, Kind::Column, "", vec![field, area])
}
const WORDS: &str = "An answer that grows. ";
fn text(window: &mut Part) -> &mut String {
    &mut window.parts[1].parts[0].label
}
/// The next window, in the same size.
fn next(window: &Part, old: &mut Tree, s: &Snapshot) -> Tree {
    let mut t = window.rebuild(old);
    t.layout(301, 160, 1, s).unwrap();
    t
}
/// How far the area is down, and how far it can go.
fn down(t: &Tree) -> (u32, u32) {
    (t.nodes[&AREA].scroll, t.nodes[&AREA].overflow)
}
fn is_at_end(t: &Tree) -> bool {
    let (now, last) = down(t);
    let (area, button) = (t.nodes[&AREA].rect, t.nodes[&BUTTON].rect);
    assert_eq!(
        now == last,
        button.y + button.h as i32 <= area.y + area.h as i32
    );
    now == last && last > 0
}

#[test]
fn a_new_area_shows_its_start_if_all_fits_and_else_its_end() {
    for s in [english(), arabic()] {
        let mut small = window("Yes.").build();
        small.layout(301, 160, 1, &s).unwrap();
        assert_eq!(down(&small), (0, 0));
        assert_eq!(small.nodes[&TEXT].rect.y, small.nodes[&AREA].rect.y);
        let mut large = window(&WORDS.repeat(9)).build();
        large.layout(301, 160, 1, &s).unwrap();
        assert!(is_at_end(&large));
        // Without the wish it starts at the top.
        let mut other = window(&WORDS.repeat(9));
        other.parts[1].follow_end = false;
        let mut other = other.build();
        other.layout(301, 160, 1, &s).unwrap();
        assert_eq!(down(&other).0, 0);
    }
}
#[test]
fn the_end_stays_in_view_while_more_comes() {
    let s = english();
    let mut window = window("");
    let mut t = window.build();
    t.layout(301, 160, 1, &s).unwrap();
    let mut before = 0;
    for _ in 0..30 {
        *text(&mut window) += WORDS;
        t = next(&window, &mut t, &s);
        assert!(down(&t).1 == 0 || is_at_end(&t));
        assert!(down(&t).1 >= before);
        before = down(&t).1;
    }
    assert!(before > 100);
    // Another element counts as well as more text, and so does one that gets higher.
    window.parts[1].parts.push(Part {
        min: (20, 90),
        ..part(9, Kind::Canvas, "", vec![])
    });
    t = next(&window, &mut t, &s);
    assert!(down(&t).1 > before + 90 && down(&t).0 == down(&t).1);
}
/// Every way to go up and back to the end.
#[test]
fn who_scrolled_up_stays_there_until_the_end_is_in_view() {
    type Act = fn(&mut Tree);
    fn drag(t: &mut Tree, by: i32) {
        let handle = t.nodes[&AREA].handle();
        let (x, y) = (handle.x + 3, handle.y + 3);
        t.press(x, y);
        t.drag(x, y + by);
        t.release(x, y + by);
    }
    fn beside(t: &mut Tree, below: bool) {
        let bar = t.nodes[&AREA].bar;
        let y = if below {
            bar.y + bar.h as i32 - 1
        } else {
            bar.y
        };
        t.press(bar.x + 3, y);
        t.release(bar.x + 3, y);
    }
    // However much is wanted, no line of the text is passed over.
    fn to_end(t: &mut Tree, act: fn(&mut Tree) -> bool) {
        while act(t) {
            t.layout(301, 160, 1, &english()).unwrap()
        }
    }
    fn pages_down(t: &mut Tree) {
        for _ in 0..9 {
            beside(t, true);
            t.layout(301, 160, 1, &english()).unwrap()
        }
    }
    let ways: [(Act, Act); 7] = [
        (
            |t| _ = t.wheel(20, 100, -1),
            |t| to_end(t, |t| t.wheel(20, 100, 1)),
        ),
        (
            |t| _ = t.wheel(20, 100, -90),
            |t| to_end(t, |t| t.wheel(20, 100, 900)),
        ),
        (
            |t| _ = t.step(Step::Lines(-1)),
            |t| to_end(t, |t| t.step(Step::Pages(9))),
        ),
        (
            |t| _ = t.step(Step::Pages(-1)),
            |t| to_end(t, |t| t.step(Step::Lines(900))),
        ),
        (|t| _ = t.step(Step::Home), |t| _ = t.step(Step::End)),
        (|t| drag(t, -20), |t| drag(t, 200)),
        (|t| beside(t, false), pages_down),
    ];
    let s = english();
    for (way, (up, back)) in ways.into_iter().enumerate() {
        let mut window = window(&WORDS.repeat(20));
        let mut t = window.build();
        t.layout(301, 160, 1, &s).unwrap();
        t.focus(AREA).unwrap();
        for _ in 0..2 {
            assert!(is_at_end(&t), "{way}");
            up(&mut t);
            t.layout(301, 160, 1, &s).unwrap();
            assert!(!is_at_end(&t), "{way}");
            let place = down(&t).0;
            for _ in 0..4 {
                *text(&mut window) += WORDS;
                t = next(&window, &mut t, &s);
                assert_eq!(down(&t).0, place, "{way}");
            }
            back(&mut t);
            t.layout(301, 160, 1, &s).unwrap();
            assert!(is_at_end(&t), "{way}");
            *text(&mut window) += &WORDS.repeat(4);
            t = next(&window, &mut t, &s);
        }
    }
}
#[test]
fn another_size_keeps_the_end_in_view() {
    let s = english();
    let window = window(&WORDS.repeat(20));
    let mut t = window.build();
    for (w, h) in [(301, 160), (200, 160), (301, 90), (140, 200), (301, 60)] {
        t.layout(w, h, 1, &s).unwrap();
        assert!(is_at_end(&t), "{w} x {h}");
    }
    // So large that all fits, and back.
    for (w, h) in [(301, 2_000), (301, 160)] {
        t.layout(w, h, 1, &s).unwrap();
        assert_eq!(down(&t).0, down(&t).1);
    }
    t.wheel(20, 100, -2);
    t.layout(301, 160, 1, &s).unwrap();
    let place = down(&t).0;
    t.layout(301, 150, 1, &s).unwrap();
    assert_eq!(down(&t).0, place);
    // Now the end came into view by itself, and stays.
    t.layout(301, 400, 1, &s).unwrap();
    t.layout(301, 160, 1, &s).unwrap();
    assert!(is_at_end(&t));
}
/// As when an app shows "Loading…" in place of the old answer.
#[test]
fn an_area_that_was_emptied_follows_again() {
    let s = english();
    let full = window(&WORDS.repeat(20));
    for parts in [vec![], vec![part(8, Kind::Label, "Loading", vec![])]] {
        let mut t = full.build();
        t.layout(301, 160, 1, &s).unwrap();
        t.wheel(20, 100, -2);
        t.layout(301, 160, 1, &s).unwrap();
        assert!(!is_at_end(&t));
        let mut empty = full.clone();
        empty.parts[1].parts = parts;
        t = next(&empty, &mut t, &s);
        t = next(&full, &mut t, &s);
        assert!(is_at_end(&t));
    }
}
/// A new window can come at any time while the button is down on the handle.
#[test]
fn a_held_handle_stays_under_the_pointer() {
    let s = english();
    for up in [0, 25] {
        let mut window = window(&WORDS.repeat(20));
        let mut t = window.build();
        t.layout(301, 160, 1, &s).unwrap();
        let handle = t.nodes[&AREA].handle();
        let (x, y) = (handle.x + 3, handle.y + 5);
        t.press(x, y);
        t.drag(x, y - up);
        t.layout(301, 160, 1, &s).unwrap();
        let place = down(&t).0;
        for i in 0..20 {
            // More of the text, or another element after it.
            if i % 3 > 0 {
                *text(&mut window) += &WORDS.repeat(3)
            } else {
                let more = part(100 + i as Id, Kind::Button, "More", vec![]);
                let last = window.parts[1].parts.len() - 1;
                window.parts[1].parts.insert(last, more)
            }
            t = next(&window, &mut t, &s);
            // The hand is never quite still.
            t.drag(x + i % 2, y - up);
            t.layout(301, 160, 1, &s).unwrap();
            if up == 0 {
                assert!(is_at_end(&t))
            } else {
                assert_eq!(down(&t).0, place)
            }
        }
        // It still goes where the hand goes.
        t.drag(x, y - up - 1);
        t.layout(301, 160, 1, &s).unwrap();
        assert!(down(&t).0 < place.max(down(&t).1));
        t.drag(x, 1_000);
        t.layout(301, 160, 1, &s).unwrap();
        assert!(is_at_end(&t));
        t.drag(x, -1_000);
        t.layout(301, 160, 1, &s).unwrap();
        assert_eq!(down(&t).0, 0);
    }
}
/// It is gone for a moment, as when an app shows another text first.
#[test]
fn a_held_bar_can_go_and_come_back() {
    let s = english();
    let full = window(&WORDS.repeat(20));
    let mut t = full.build();
    t.layout(301, 160, 1, &s).unwrap();
    let handle = t.nodes[&AREA].handle();
    t.press(handle.x + 3, handle.y + 5);
    t = next(&window("Loading"), &mut t, &s);
    assert_eq!(t.nodes[&AREA].bar, EMPTY);
    t = next(&full, &mut t, &s);
    t.drag(handle.x + 4, handle.y + 5);
    t.layout(301, 160, 1, &s).unwrap();
    assert!(t.dragging().is_some() && is_at_end(&t));
}
/// One pixel of the bar stands for many lines of a long text. So the handle is next to the end of the bar
/// until the text is at its own.
#[test]
fn the_bar_reaches_the_very_end() {
    let s = english();
    let window = window(&WORDS.repeat(9_000));
    let mut t = window.build();
    t.layout(301, 160, 1, &s).unwrap();
    let end = t.nodes[&AREA].handle();
    t.wheel(20, 100, -1);
    t.layout(301, 160, 1, &s).unwrap();
    let handle = t.nodes[&AREA].handle();
    assert_eq!((handle.y, handle.h), (end.y - 1, end.h));
    let (x, y) = (handle.x + 3, handle.y + 5);
    t.press(x, y);
    t.drag(x + 9, y);
    assert!(!is_at_end(&t));
    t.drag(x, y + 1);
    t.layout(301, 160, 1, &s).unwrap();
    assert!(is_at_end(&t));
    // The same at the start.
    t.step(Step::Home);
    t.scroll(AREA, i32::MIN).unwrap();
    t.scroll(AREA, 10).unwrap();
    t.layout(301, 160, 1, &s).unwrap();
    let handle = t.nodes[&AREA].handle();
    assert_eq!(handle.y, t.nodes[&AREA].bar.y + 1);
    t.press(x, handle.y + 5);
    t.drag(x, handle.y + 4);
    assert_eq!(down(&t).0, 0);
}
/// In a very low area the handle is as long as the bar, and has nowhere to go.
#[test]
fn a_handle_without_room_can_be_pulled_too() {
    let s = english();
    let mut window = window(&WORDS.repeat(20));
    window.parts.remove(0);
    let mut t = window.build();
    t.layout(301, 12, 1, &s).unwrap();
    let handle = t.nodes[&AREA].handle();
    assert_eq!(handle, t.nodes[&AREA].bar);
    let last = down(&t).1;
    t.press(handle.x + 3, 6);
    for (y, place) in [(6, last), (5, 0), (6, 0), (7, last)] {
        t.drag(handle.x + 3, y);
        t.layout(301, 12, 1, &s).unwrap();
        assert_eq!(down(&t).0, place, "{y}");
    }
}
/// The one around it follows too, by its own rule.
#[test]
fn an_area_in_another_one() {
    let s = english();
    let mut inner = window(&WORDS.repeat(20)).parts.remove(1);
    inner.min = (0, 60);
    let mut outer = part(1, Kind::Scroll, "", vec![inner]);
    let boxes = |id| Part {
        min: (20, 40),
        ..part(id, Kind::Canvas, "", vec![])
    };
    outer.parts.extend((100..105).map(boxes));
    let mut around = Part {
        grow: 1,
        follow_end: true,
        ..part(50, Kind::Column, "", vec![])
    };
    around.kind = Kind::Scroll;
    around.parts = outer.parts;
    let mut window = part(1, Kind::Column, "", vec![around]);
    let mut t = window.build();
    let at_end = |t: &Tree, id| t.nodes[&id].scroll == t.nodes[&id].overflow;
    t.layout(301, 160, 1, &s).unwrap();
    assert!(t.nodes[&50].overflow > 0 && t.nodes[&AREA].overflow > 0);
    assert!(at_end(&t, 50) && at_end(&t, AREA));
    t.scroll(50, i32::MIN).unwrap();
    window.parts[0].parts.push(boxes(105));
    window.parts[0].parts[0].parts[0].label += &WORDS.repeat(4);
    t = next(&window, &mut t, &s);
    assert_eq!(t.nodes[&50].scroll, 0);
    assert!(at_end(&t, AREA));
}
/// Anything in any order, and then what the rule says.
#[test]
fn an_area_follows_exactly_while_its_end_is_in_view() {
    let dice = &mut Dice(0xf0110);
    let (mut followed, mut stayed) = (0, 0);
    for step in 0..60 {
        let s = if step % 2 == 0 { english() } else { arabic() };
        let mut window = window(&WORDS.repeat(dice.below(20)));
        let mut t = window.build();
        let (mut w, mut h) = (301, 160);
        t.layout(w, h, 1, &s).unwrap();
        for _ in 0..60 {
            match dice.below(9) {
                0 => drop(t.wheel(20, 100, dice.below(9) as i32 - 4)),
                1 => drop(t.focus(AREA)),
                2 => drop(t.step(dice.one(&[
                    Step::Lines(-1),
                    Step::Lines(1),
                    Step::Pages(-1),
                    Step::Pages(1),
                    Step::Home,
                    Step::End,
                ]))),
                3 => (w, h) = (100 + dice.below(300) as u32, 80 + dice.below(200) as u32),
                4 => {
                    let handle = t.nodes[&AREA].handle();
                    t.press(handle.x + 3, handle.y + 3);
                    t.drag(handle.x + 3, handle.y + 3 + dice.below(60) as i32 - 30);
                    t.let_go()
                }
                _ => (),
            }
            let (place, last) = down(&t);
            match dice.below(4) {
                0 => {
                    let text = text(&mut window);
                    text.truncate(text.len() / 2)
                }
                1 => (),
                _ => *text(&mut window) += dice.one(&["\n", "a", WORDS, " see /etc/half-open"]),
            }
            if dice.below(5) > 0 {
                t = window.rebuild(&mut t)
            }
            t.layout(w, h, 1, &s).unwrap();
            let now = down(&t);
            if place >= last {
                assert_eq!(now.0, now.1);
                followed += u32::from(now.1 > last && last > 0)
            } else {
                assert_eq!(now.0, place.min(now.1));
                stayed += u32::from(now.1 > last)
            }
        }
    }
    assert!(followed > 100 && stayed > 100, "{followed} {stayed}")
}
