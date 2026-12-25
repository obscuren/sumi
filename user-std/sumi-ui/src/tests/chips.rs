//! Labels in a field.
use super::{
    scrolling::{arabic, english},
    *,
};
use sumi_style::{CHIP_GAP_PX, CHIP_HEIGHT_PX, FIELD_ROW_PX};

const FIELD: Id = 2;
/// The first label. The `×` of each is 100 further.
const FIRST: Id = 10;
const WIDE: u32 = 301;

/// A field with these labels above a button, in a window of its own.
fn window(labels: &[&str], text: &str) -> Tree {
    let mut t = Tree::new(1, Kind::Column).unwrap();
    let field = Node::new(FIELD, Kind::Field).label("To").grow(0);
    t.add(1, field).unwrap();
    for (id, label) in (FIRST..).zip(labels) {
        t.add(FIELD, Node::new(id, Kind::Chip).label(label))
            .unwrap();
        let cross = Node::new(id + 100, Kind::Remove).label(&format!("Remove {label}"));
        t.add(id, cross).unwrap()
    }
    t.add(1, Node::new(3, Kind::Button).label("Send")).unwrap();
    t.set_value(FIELD, text).unwrap();
    t
}
fn shown(labels: &[&str], text: &str, s: &Snapshot) -> Tree {
    let mut t = window(labels, text);
    t.layout(WIDE, 160, 1, s).unwrap();
    t
}
fn many(count: usize) -> Vec<String> {
    (1..=count).map(|n| format!("Order {}", 1041 + n)).collect()
}
fn twenty() -> Tree {
    let labels = many(20);
    let labels: Vec<_> = labels.iter().map(|label| &**label).collect();
    shown(&labels, "", &english())
}
fn again(t: &mut Tree) {
    t.layout(WIDE, 160, 1, &english()).unwrap()
}
fn places(t: &Tree, count: u64) -> Vec<Rect> {
    (FIRST..FIRST + count).map(|id| t.nodes[&id].rect).collect()
}
fn end(r: Rect) -> i32 {
    r.x + r.w as i32
}
fn middle(r: Rect) -> (i32, i32) {
    (r.x + r.w as i32 / 2, r.y + r.h as i32 / 2)
}
/// Those that are in view to their edges.
fn whole(t: &Tree) -> Vec<Id> {
    let ids = (FIRST..FIRST + 100).filter(|id| t.nodes.contains_key(id));
    let whole = |id: &Id| t.nodes[id].clip != EMPTY && t.nodes[id].rect == t.nodes[id].clip;
    ids.filter(whole).collect()
}

#[test]
fn labels_come_before_the_text() {
    for (s, rtl) in [(english(), false), (arabic(), true)] {
        let mut t = shown(&["Order 1042", "Prices"], "Is it paid?", &s);
        let field = t.bounds(FIELD).unwrap();
        assert_eq!(field.h, FIELD_ROW_PX as u32);
        let mut all = places(&t, 2);
        assert!(all.iter().all(|r| r.h == CHIP_HEIGHT_PX as u32));
        all.push(t.nodes[&FIELD].text_place());
        // From the side where a line begins.
        let from = |r: &Rect| if rtl { WIDE as i32 - end(*r) } else { r.x };
        assert!(from(&all[0]) > 0);
        for pair in all.windows(2) {
            assert!(from(&pair[0]) + pair[0].w as i32 <= from(&pair[1]), "{rtl}");
            assert_eq!(pair[0].y, pair[1].y)
        }
        // The space between the labels, and between the last one and the letters.
        let gap = |a: Rect, b: Rect| if rtl { a.x - end(b) } else { b.x - end(a) };
        assert_eq!(gap(all[0], all[1]), CHIP_GAP_PX as i32);
        assert_eq!(
            gap(all[1], all[2]) + i32::from(s.theme.spacing),
            CHIP_GAP_PX as i32
        );
        // The caret and a click into the text go by that place.
        t.focus(FIELD).unwrap();
        let (x, y) = (t.caret_x(FIELD, &s).unwrap(), field.y + 19);
        assert!(x > all[2].x && x < end(all[2]));
        assert_eq!(t.hit(all[2].x + 20, y), Some(FIELD));
        t.place_caret(FIELD, all[2].x, false, &s).unwrap();
        assert!(t.nodes[&FIELD].field.is_at_start());
        assert_eq!(t.hit(middle(all[0]).0, y), Some(FIRST));
        assert_eq!(t.value_in_view(FIELD), Some(0..11));
    }
}
/// Behind the name, on the side where the line ends.
#[test]
fn the_cross_is_at_the_end_of_its_label() {
    for (s, rtl) in [(english(), false), (arabic(), true)] {
        let t = shown(&["Order 1042", "Prices"], "", &s);
        for id in [FIRST, FIRST + 1] {
            let (chip, cross) = (t.nodes[&id].rect, t.nodes[&(id + 100)].rect);
            let name = t.nodes[&id].chip_text(rtl);
            let (before, behind) = if rtl { (cross, name) } else { (name, cross) };
            assert!(chip.x < before.x && end(before) <= behind.x, "{rtl}");
            assert!(end(behind) < end(chip), "{rtl}");
            assert_eq!(t.hit(middle(cross).0, middle(cross).1), Some(id + 100));
            assert_eq!(t.hit(middle(name).0, middle(name).1), Some(id));
        }
    }
}
#[test]
fn a_field_without_labels_is_as_ever() {
    let t = shown(&[], "Is it paid?", &english());
    let n = &t.nodes[&FIELD];
    assert!(n.rect.h < FIELD_ROW_PX as u32);
    assert_eq!((n.text_place(), n.text_clip()), (n.rect, n.clip));
}
#[test]
fn only_a_field_has_labels() {
    let mut t = window(&["Order 1042"], "");
    let chip = |id| Node::new(id, Kind::Chip);
    let cross = |id| Node::new(id, Kind::Remove);
    assert_eq!(t.add(1, chip(50)), Err(Error::Parent));
    assert_eq!(t.add(3, chip(50)), Err(Error::Parent));
    assert_eq!(t.add(FIELD, cross(50)), Err(Error::Parent));
    assert_eq!(t.add(FIRST, cross(50)), Err(Error::Parent), "a second one");
    let button = Node::new(50, Kind::Button);
    assert_eq!(t.add(FIELD, button), Err(Error::Parent));
    assert_eq!(t.add(FIELD, chip(50)), Ok(()));
}
#[test]
fn a_long_label_is_cut_with_a_sign() {
    let long = "The orders of North Paper that are not paid yet, with all their lines and prices";
    for scale in [1, 2] {
        let mut t = window(&["Prices", long], "Which?");
        t.layout(WIDE, 160, scale, &english()).unwrap();
        paint(&t, &english(), scale, true);
        let drawn = t.drawn();
        let cut = drawn.iter().find(|text| text.starts_with("The orders"));
        let cut = cut.unwrap().strip_suffix('…').unwrap();
        assert!(long.starts_with(cut) && cut.len() > 20, "{cut}");
        // A line of its own, with its `×` in view.
        let (field, all) = (t.bounds(FIELD).unwrap(), places(&t, 2));
        assert!(all[1].y > all[0].y);
        assert!(all[1].x > field.x && end(all[1]) < end(field));
        assert!(whole(&t).contains(&(FIRST + 1)));
        let cross = t.nodes[&(FIRST + 101)].rect;
        assert!(end(cross) < end(all[1]) && cross.w == 18);
        // The text comes in the line after it.
        assert!(t.nodes[&FIELD].text_place().y > all[1].y)
    }
}
#[test]
fn typing_does_not_move_the_labels() {
    let s = english();
    let mut t = shown(&["Order 1042", "Prices"], "", &s);
    t.focus(FIELD).unwrap();
    let (field, before) = (t.bounds(FIELD), places(&t, 2));
    assert!(before[1].x > end(before[0]));
    t.take_work();
    for _ in 0..200 {
        t.edit(Edit::Insert("m")).unwrap();
        again(&mut t);
        assert_eq!((t.bounds(FIELD), places(&t, 2)), (field, before.clone()));
        let caret = t.caret_x(FIELD, &s).unwrap();
        assert!(caret > end(before[1]) && caret < end(field.unwrap()))
    }
    assert_eq!(t.take_work().arranged, 0);
}
/// Three lines at most, and the text is in the last one.
#[test]
fn twenty_labels_scroll() {
    let t = twenty();
    let field = t.bounds(FIELD).unwrap();
    let line = (CHIP_HEIGHT_PX + CHIP_GAP_PX) as u32;
    assert_eq!(field.h, FIELD_ROW_PX as u32 + 2 * line);
    let n = &t.nodes[&FIELD];
    assert!(n.has_bar() && n.overflow > 0 && n.overflow.is_multiple_of(line));
    let clip = n.text_clip();
    assert_eq!(layout::clip(clip, n.text_place()), n.text_place());
    let last = whole(&t);
    assert!(last.contains(&(FIRST + 19)) && !last.contains(&FIRST));
    // By the wheel, by the bar and by the keys. Only whole lines are seen each time.
    let (x, y) = middle(field);
    let ways: [&dyn Fn(&mut Tree) -> bool; 3] = [
        &|t| t.wheel(x, y, -1),
        &|t| {
            let bar = t.nodes[&FIELD].bar;
            t.nodes[&FIELD].scroll > 0 && {
                t.press(bar.x + 5, bar.y + 1);
                t.release(bar.x + 5, bar.y + 1);
                true
            }
        },
        &|t| {
            t.focus(FIELD).unwrap();
            t.step(Step::Pages(-1))
        },
    ];
    for way in ways {
        let mut t = twenty();
        let mut seen = whole(&t);
        while way(&mut t) {
            again(&mut t);
            let now = whole(&t);
            let cut = (FIRST..FIRST + 20).filter(|id| t.bounds(*id).unwrap() != EMPTY);
            assert_eq!(cut.collect::<Vec<_>>(), now);
            seen.extend(now)
        }
        seen.sort();
        seen.dedup();
        assert_eq!(seen, (FIRST..FIRST + 20).collect::<Vec<_>>())
    }
    // What is scrolled away takes no press.
    let mut t = twenty();
    assert_eq!(t.nodes[&FIRST].clip, EMPTY);
    // Typing brings the text back, and a label with the focus is whole in view.
    t.focus(FIRST).unwrap();
    t.reveal(FIRST);
    again(&mut t);
    assert!(whole(&t).contains(&FIRST) && !whole(&t).contains(&(FIRST + 19)));
    t.focus(FIELD).unwrap();
    t.edit(Edit::Insert("a")).unwrap();
    again(&mut t);
    assert!(whole(&t).contains(&(FIRST + 19)));
    assert_eq!(t.value_in_view(FIELD), Some(0..1));
}
/// A window can give it more room, and then nothing has to scroll.
#[test]
fn a_higher_field_shows_more_labels() {
    let mut t = window(&["Order 1042", "Order 1043", "Order 1044"].repeat(5), "");
    t.nodes.get_mut(&FIELD).unwrap().min = Size { w: 0, h: 400 };
    t.layout(WIDE, 600, 1, &english()).unwrap();
    assert_eq!(whole(&t).len(), 15);
    assert!(!t.nodes[&FIELD].has_bar());
}
/// The one press is for the label, and the other one takes it away.
#[test]
fn a_label_and_its_cross_are_two_things_to_press() {
    let mut t = shown(&["Order 1042", "Prices"], "Paid?", &english());
    let (chip, cross) = (t.nodes[&FIRST].rect, t.nodes[&(FIRST + 100)].rect);
    let on = (chip.x + 5, chip.y + 5);
    let click = |t: &mut Tree, down: (i32, i32), up: (i32, i32)| {
        t.press(down.0, down.1);
        t.release(up.0, up.1)
    };
    assert_eq!(click(&mut t, on, on), Some(FIRST));
    assert_eq!(
        click(&mut t, middle(cross), middle(cross)),
        Some(FIRST + 100)
    );
    // The focus is on the label also then.
    assert_eq!(t.focused(), Some(FIRST));
    assert_eq!(click(&mut t, on, middle(cross)), None);
    assert_eq!(click(&mut t, middle(cross), on), None);
    assert_eq!(click(&mut t, middle(cross), (200, 150)), None);
    assert_eq!(t.cross_of(FIRST), Some(FIRST + 100));
    assert_eq!(t.field_of(FIRST + 100), Some(FIELD));
}
/// Tab goes past them, and the arrows go through them.
#[test]
fn a_field_and_its_labels_are_one_stop() {
    let mut t = shown(&["Order 1042", "Prices"], "ab", &english());
    t.focus(FIELD).unwrap();
    assert_eq!(t.chip_before_caret(), None);
    t.edit(Edit::Move(Direction::Home, true)).unwrap();
    assert_eq!(t.chip_before_caret(), None, "something is selected");
    t.edit(Edit::Move(Direction::Home, false)).unwrap();
    assert_eq!(t.chip_before_caret(), Some(FIRST + 1));
    t.edit(Edit::Preedit("´")).unwrap();
    assert_eq!(t.chip_before_caret(), None, "something is composed");
    t.focus(FIRST + 1).unwrap();
    assert!(t.step_chip(true));
    assert!(t.step_chip(true), "it stays at the first");
    assert_eq!(t.focused(), Some(FIRST));
    assert_eq!(t.traverse(false), Some(3));
    assert_eq!(t.traverse(true), Some(FIELD));
    t.focus(FIRST).unwrap();
    assert_eq!(t.traverse(true), Some(3), "the only other stop");
    t.focus(FIRST).unwrap();
    for to in [FIRST + 1, FIELD] {
        t.step_chip(false);
        assert_eq!(t.focused(), Some(to))
    }
    assert!(!t.step_chip(false));
    assert!(t.nodes[&FIELD].field.is_at_start());
}
#[test]
fn the_focus_goes_to_the_field_if_its_label_is_gone() {
    let s = english();
    let mut old = shown(&["Order 1042", "Prices"], "ab", &s);
    old.focus(FIRST + 1).unwrap();
    let mut t = window(&["Order 1042"], "ab");
    t.retain_controls(&old);
    t.adopt(&mut old);
    t.layout(WIDE, 160, 1, &s).unwrap();
    assert_eq!(t.focused(), Some(FIELD));
}
/// What is seen of a label and its `×` stands out, with the focus and without it, and also in a field
/// without a box.
#[test]
fn a_quiet_field_has_no_box() {
    let s = english();
    let color = |c| sumi_gfx::Color::rgb(c).premultiplied() | 0xff00_0000;
    let look = |quiet: bool, focus: Option<Id>| {
        let mut t = window(&["Order 1042"], "Paid?");
        t.nodes.get_mut(&FIELD).unwrap().quiet = quiet;
        t.layout(WIDE, 160, 1, &s).unwrap();
        if let Some(id) = focus {
            t.focus(id).unwrap()
        }
        let r = t.nodes[&FIELD].rect;
        let chip = t.nodes[&FIRST].rect;
        let px = paint(&t, &s, 1, true);
        let at = |x: i32, y: i32| px[(y * WIDE as i32 + x) as usize] | 0xff00_0000;
        let edge: BTreeSet<u32> = (r.x..end(r)).map(|x| at(x, r.y)).collect();
        (edge, at(chip.x + 3, chip.y + 3))
    };
    for focus in [None, Some(FIELD), Some(FIRST)] {
        let (edge, chip) = look(true, focus);
        assert_eq!(edge, BTreeSet::from([color(s.theme.sheet)]), "{focus:?}");
        assert_ne!(chip, color(s.theme.sheet));
        assert!(!look(false, focus).0.contains(&color(s.theme.sheet)));
        assert_eq!(chip == color(s.theme.inactive), focus == Some(FIRST));
    }
}
/// In windows of every size, with letters of every size, each label is in the field and none is on
/// another one.
#[test]
fn labels_never_lie_on_each_other() {
    let words = [
        "Ok",
        "Order 1042",
        "The orders of North Paper, 14 rows",
        "墨在纸上",
    ];
    let mut dice = Dice(7);
    for _ in 0..400 {
        let mut a = Appearance::new(1);
        let (font, language) = (10 + dice.below(9), ["en", "ar"][dice.below(2)]);
        a.update(1, 2, &format!("font={font}\nlocale={language}"))
            .unwrap();
        let labels: Vec<_> = (0..1 + dice.below(12))
            .map(|_| words[dice.below(4)])
            .collect();
        let mut t = window(&labels, "Is it paid?");
        let (w, h) = (20 + dice.below(600) as u32, 30 + dice.below(300) as u32);
        t.layout(w, h, 1 + dice.below(2) as u8, &a.snapshot())
            .unwrap();
        let n = &t.nodes[&FIELD];
        let mut all = places(&t, labels.len() as u64);
        all.push(n.text_place());
        for (at, one) in all.iter().enumerate() {
            assert!(one.x >= n.rect.x && end(*one) <= end(n.rect) || w < 60);
            for other in &all[..at] {
                // The letters of the text begin further in.
                let inner = |r: &Rect| Rect::new(r.x + 4, r.y, r.w.saturating_sub(8), r.h);
                assert_eq!(clip(inner(one), inner(other)), EMPTY, "{labels:?} {w} {h}")
            }
            if n.has_bar() {
                assert_eq!(clip(clip(*one, n.text_clip()), n.bar), EMPTY)
            }
        }
    }
}
