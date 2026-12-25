use super::{scrolling::english, *};
use crate::table::{Column, Pick, Picked, RowData, Rows, Spot, Version};

const WIDE: u32 = 301;
const HIGH: u32 = 160;

/// A window with one list, and these rows in it.
fn window(rows: impl IntoIterator<Item = Id>) -> Part {
    let mut list = part(2, Kind::List, "", vec![]);
    list.rows = rows.into_iter().map(|i| (i, format!("Row {i}"))).collect();
    list.grow = 1;
    part(1, Kind::Column, "", vec![list])
}
fn lay_out(t: &mut Tree, s: &Snapshot) {
    t.layout(WIDE, HIGH, 1, s).unwrap()
}
/// What the desktop does with a picture if nothing goes wrong.
fn show(t: &mut Tree, s: &Snapshot) {
    paint(t, s, 1, true);
    t.picture_sent();
    t.picture_ended(true)
}
fn on_screen(rows: impl IntoIterator<Item = Id>, s: &Snapshot) -> Tree {
    let mut t = window(rows).build();
    lay_out(&mut t, s);
    show(&mut t, s);
    t
}
/// The middle of a row, counted from the top of the list.
fn place(t: &Tree, nth: u32) -> i32 {
    let n = &t.nodes[&2];
    n.rect.y + (n.line_height * nth + n.line_height / 2) as i32
}
/// The rows change as in the next window, or in this one.
fn change(t: &mut Tree, rebuild: bool, rows: &[Id], s: &Snapshot) {
    if rebuild {
        *t = window(rows.iter().copied()).rebuild(t)
    } else {
        let rows: Vec<_> = rows.iter().map(|id| (*id, "Row")).collect();
        t.items(2, &rows).unwrap()
    }
    lay_out(t, s)
}
fn click(t: &mut Tree, y: i32) -> Option<Id> {
    t.press(9, y);
    t.release(9, y).map(|_| t.chosen(2).unwrap())
}
#[test]
fn a_click_in_a_list_is_for_the_row_on_screen() {
    let s = english();
    for (down, key) in [(0, 3), (9, 12)] {
        let without = |gone: &[Id]| (1..=30).filter(|id| !gone.contains(id)).collect();
        let cases: [(&str, Vec<Id>, _); 6] = [
            ("above", (101..104).chain(1..=30).collect(), Some(key)),
            ("between", without(&[key - 1]), Some(key)),
            ("sorted", (1..=30).rev().collect(), Some(key)),
            ("replaced", (201..=230).collect(), None),
            ("gone", without(&[key]), None),
            ("empty", vec![], None),
        ];
        for ((what, rows, right), rebuild) in
            cases.iter().flat_map(|case| [(case, false), (case, true)])
        {
            let mut t = window(1..=30).build();
            lay_out(&mut t, &s);
            t.wheel(9, 9, down);
            lay_out(&mut t, &s);
            show(&mut t, &s);
            let y = place(&t, 2);
            assert_eq!(t.row_at(2, 9, y), Some(key));
            change(&mut t, rebuild, rows, &s);
            assert_eq!(t.row_at(2, 9, y), *right, "{what} {down} {rebuild}");
            assert_eq!(click(&mut t, y), *right, "{what} {down} {rebuild}");
        }
    }
}
/// Input that waits for something keeps what the person saw when it came.
#[test]
fn a_click_that_waits_is_for_the_rows_of_its_moment() {
    let s = english();
    for shown in [true, false] {
        let mut t = window(1..=30).build();
        lay_out(&mut t, &s);
        // A window that is told nothing of its pictures goes by the one painted last.
        let picture = |t: &mut Tree| {
            if shown {
                show(t, &s)
            } else {
                paint(t, &s, 1, true);
            }
        };
        picture(&mut t);
        let y = place(&t, 2);
        let then = t.on_screen();
        let turned: Vec<Id> = (1..=30).rev().collect();
        change(&mut t, true, &turned, &s);
        picture(&mut t);
        assert_eq!(t.row_at(2, 9, y), Some(28));
        t.look_at(then);
        assert_eq!(click(&mut t, y), Some(3));
        t.look_at(OnScreen::default());
        lay_out(&mut t, &s);
        assert_eq!(t.row_at(2, 9, y), Some(28));
    }
}
/// "This" is what the person sees now, also for a command that had to wait.
#[test]
fn a_list_that_came_on_screen_meanwhile_was_shown() {
    let s = english();
    let mut t = part(
        1,
        Kind::Column,
        "",
        vec![part(3, Kind::Label, "Notes", vec![])],
    )
    .build();
    lay_out(&mut t, &s);
    show(&mut t, &s);
    let then = t.on_screen();
    t = window(1..=30).rebuild(&mut t);
    lay_out(&mut t, &s);
    show(&mut t, &s);
    t.look_at(then);
    assert!(t.was_shown(2));
    paint(&t, &s, 1, true);
    assert!(t.was_shown(2));
}
#[test]
fn a_picture_counts_from_when_it_is_on_screen() {
    let s = english();
    let mut t = on_screen(1..=30, &s);
    let y = place(&t, 2);
    let turned: Vec<Id> = (1..=30).rev().collect();
    change(&mut t, true, &turned, &s);
    // Painted, on its way, and then dropped, as when the window was covered.
    paint(&t, &s, 1, true);
    assert_eq!(click(&mut t, y), Some(3));
    t.picture_sent();
    assert_eq!(click(&mut t, y), Some(3));
    // It can have been on screen for a moment all the same, so no row there is sure.
    t.picture_ended(false);
    assert_eq!(click(&mut t, y), None);
    // It is not on its way any more.
    t.picture_ended(true);
    assert_eq!(click(&mut t, y), None);
    // The next one that is shown counts.
    change(&mut t, true, &(1..=30).collect::<Vec<_>>(), &s);
    show(&mut t, &s);
    assert_eq!(click(&mut t, y), Some(3));
    let mut t = on_screen(1..=30, &s);
    change(&mut t, true, &turned, &s);
    // Another change does not lose what is on screen, nor what is on its way.
    paint(&t, &s, 1, true);
    t.picture_sent();
    let again: Vec<Id> = (1..=30).collect();
    change(&mut t, true, &again, &s);
    assert_eq!(click(&mut t, y), Some(3));
    t.picture_ended(true);
    assert_eq!(click(&mut t, y), Some(28));
    // An end without a picture that was sent changes nothing.
    t.picture_ended(true);
    assert_eq!(click(&mut t, y), Some(28));
    show(&mut t, &s);
    assert_eq!(click(&mut t, y), Some(3));
}
#[test]
fn ordinary_clicks_and_keys_do_what_they_did() {
    let s = english();
    let mut t = on_screen(1..=30, &s);
    let mut plain = window(1..=30).build();
    lay_out(&mut plain, &s);
    for t in [&mut t, &mut plain] {
        for nth in [0, 2, 2, 4] {
            assert_eq!(click(t, place(t, nth)), Some(u64::from(nth) + 1));
        }
        assert_eq!((t.choose(false), t.choose(true)), (Some(6), Some(5)));
        // The next row is the one beside it now.
        let turned: Vec<Id> = (1..=30).rev().collect();
        change(t, true, &turned, &s);
        assert_eq!(t.choose(false), Some(4));
        // Pressed on one row and released on another is no click.
        t.press(9, place(t, 1));
        assert_eq!(t.release(9, place(t, 2)), None);
    }
    // Below the last row is nothing.
    let mut t = on_screen(1..=2, &s);
    let below = place(&t, 3);
    assert_eq!(click(&mut t, below), None);
}
#[test]
fn what_scrolled_or_came_up_is_clicked_when_it_is_shown() {
    let s = english();
    let mut t = on_screen(1..=30, &s);
    let y = place(&t, 2);
    t.wheel(9, 9, 9);
    lay_out(&mut t, &s);
    assert_eq!(t.row_at(2, 9, y), Some(3));
    show(&mut t, &s);
    assert_eq!(t.row_at(2, 9, y), Some(12));
    // A list that was not in the picture yet.
    let mut before = part(1, Kind::Column, "", vec![]).build();
    lay_out(&mut before, &s);
    show(&mut before, &s);
    let mut t = window(1..=30).rebuild(&mut before);
    lay_out(&mut t, &s);
    assert_eq!(click(&mut t, y), None);
    show(&mut t, &s);
    assert_eq!(click(&mut t, y), Some(3));
}
struct Orders(Vec<Id>);
impl Rows for Orders {
    fn len(&self) -> usize {
        self.0.len()
    }
    fn version(&self) -> Version {
        Version::new()
    }
    fn row(&self, at: usize) -> RowData {
        RowData {
            cells: vec![(1, format!("Order {}", self.0[at]))],
            ..RowData::default()
        }
    }
    fn key(&self, at: usize) -> Id {
        self.0[at]
    }
}
#[test]
fn a_click_in_a_table_is_for_the_row_on_screen_too() {
    let s = english();
    let give = |t: &mut Tree, keys: Vec<Id>| {
        let column = Column {
            width: 90,
            grow: 1,
            ..Column::new(1, "Order")
        };
        let rows = Rc::new(Orders(keys));
        t.table(2, vec![column], rows, Picked::default(), None)
            .unwrap();
        lay_out(t, &s)
    };
    let mut t = Tree::new(1, Kind::Column).unwrap();
    t.add(1, Node::new(2, Kind::Table).grow(1)).unwrap();
    give(&mut t, (1..=30).collect());
    show(&mut t, &s);
    // The header is the first line.
    let y = place(&t, 3);
    for turned in [false, true] {
        if turned {
            give(&mut t, (1..=30).rev().collect())
        }
        assert_eq!(t.table_at(2, 9, y), Some(Spot::Row(3)));
        assert_eq!(t.row_at(2, 9, y), Some(3));
    }
    assert!(t.pick(2, 3, Pick::Only).is_some());
    give(&mut t, (10..=30).collect());
    assert_eq!((t.table_at(2, 9, y), t.row_at(2, 9, y)), (None, None));
    show(&mut t, &s);
    // The selected row had come into view, so the end is shown.
    let seen = (t.table_at(2, 9, y), t.row_at(2, 9, y));
    assert_eq!(seen, (Some(Spot::Row(28)), Some(28)));
}
/// Nobody told what became of the picture, as in a program that paints by itself.
#[test]
fn a_row_is_named_as_it_was_painted() {
    let s = english();
    let mut list = window(1..=30).build();
    let mut table = Tree::new(1, Kind::Column).unwrap();
    table.add(1, Node::new(2, Kind::Table).grow(1)).unwrap();
    let column = Column {
        width: 90,
        ..Column::new(1, "Order")
    };
    let rows = Rc::new(Orders((1..=30).collect()));
    table
        .table(2, vec![column], rows, Picked::default(), None)
        .unwrap();
    // A list scrolls without a layout, and a table needs one.
    for (t, header, due) in [(&mut list, 0, Some(3)), (&mut table, 1, None)] {
        lay_out(t, &s);
        let y = place(t, 2 + header);
        paint(t, &s, 1, true);
        assert_eq!(t.row_at(2, 9, y), Some(3));
        assert!(t.wheel(9, 60, 2));
        assert_eq!(t.row_at(2, 9, y), due);
        lay_out(t, &s);
        assert_eq!(t.row_at(2, 9, y), Some(3));
        paint(t, &s, 1, true);
        assert_eq!(t.row_at(2, 9, y), Some(5));
        // While a layout is due, neither says anything.
        t.set_label(2, "Other").unwrap();
        assert_eq!(t.row_at(2, 9, y), None);
    }
}
#[test]
fn a_row_that_an_area_cuts_off_is_not_there() {
    let s = english();
    let mut area = part(3, Kind::Scroll, "", window(1..=8).parts);
    area.grow = 1;
    let mut t = part(1, Kind::Column, "", vec![area]).build();
    t.layout(WIDE, 60, 1, &s).unwrap();
    assert!(t.nodes[&2].rect.h > 60);
    for painted in [false, true] {
        if painted {
            paint(&t, &s, 1, true);
        }
        assert!(t.row_at(2, 9, 59).is_some());
        assert_eq!(t.row_at(2, 9, 60), None);
    }
}
#[test]
fn after_a_drop_only_a_row_that_did_not_move_is_sure() {
    let s = english();
    let mut t = on_screen(1..=30, &s);
    // The third one changes places, and then the second does as well.
    for (order, sure) in [([1, 2, 4, 3], [1, 2]), ([1, 4, 2, 3], [1, 0])] {
        let rows: Vec<Id> = order.into_iter().chain(5..=30).collect();
        change(&mut t, true, &rows, &s);
        paint(&t, &s, 1, true);
        t.picture_sent();
        t.picture_ended(false);
        let rows = [0, 1, 2].map(|nth| t.row_at(2, 9, place(&t, nth)).unwrap_or(0));
        assert_eq!(rows, [sure[0], sure[1], 0]);
    }
    // The first picture of all has nothing before it.
    let mut t = window(1..=30).build();
    lay_out(&mut t, &s);
    paint(&t, &s, 1, true);
    t.picture_sent();
    t.picture_ended(false);
    assert_eq!(t.row_at(2, 9, place(&t, 2)), Some(3));
    // It can be on screen all the same, and what is painted after it is not yet.
    let turned: Vec<Id> = (1..=30).rev().collect();
    change(&mut t, true, &turned, &s);
    paint(&t, &s, 1, true);
    let y = place(&t, 2);
    assert_eq!(click(&mut t, y), Some(3));
}
#[test]
fn a_click_counts_if_a_picture_comes_between_press_and_release() {
    let s = english();
    let first = |rows: &mut dyn Iterator<Item = Id>| -> Vec<Id> { rows.collect() };
    // Where the pointer goes until the release, counted in rows, and what is chosen then.
    let cases = [
        ("above", first(&mut (101..104).chain(1..=30)), 0, Some(3)),
        (
            "above, and the pointer goes with it",
            first(&mut (101..104).chain(1..=30)),
            3,
            Some(3),
        ),
        (
            "above, and the pointer goes elsewhere",
            first(&mut (101..104).chain(1..=30)),
            1,
            None,
        ),
        ("gone", first(&mut (4..=30)), 0, None),
        ("nothing new, elsewhere", first(&mut (1..=30)), 1, None),
    ];
    for (what, rows, by, right) in cases {
        // The rows change before the press or after it.
        for before in [false, true] {
            let mut t = on_screen(1..=30, &s);
            let y = place(&t, 2);
            let other = place(&t, 0);
            assert_eq!(click(&mut t, other), Some(1));
            if before {
                change(&mut t, true, &rows, &s);
            }
            t.press(9, y);
            if !before {
                change(&mut t, true, &rows, &s);
            }
            show(&mut t, &s);
            let up = place(&t, 2 + by);
            assert_eq!(t.release(9, up), right.map(|_| 2), "{what} {before}");
            // What does not count changes nothing, so keys go on from the row before.
            let still = rows.contains(&1).then_some(1);
            assert_eq!(t.chosen(2), right.or(still), "{what} {before}");
            // It is over.
            assert_eq!(t.release(9, y), None);
        }
    }
}
#[test]
fn a_press_that_is_called_off_chooses_nothing_later() {
    let s = english();
    let y = |t: &Tree| place(t, 2);
    let mut t = on_screen(1..=30, &s);
    t.press(9, y(&t));
    t.reset();
    assert_eq!(t.release(9, y(&t)), None);
    // The list is hidden for a moment.
    t.press(9, y(&t));
    t.show(2, false).unwrap();
    t.show(2, true).unwrap();
    lay_out(&mut t, &s);
    assert_eq!(t.release(9, y(&t)), None);
    // It is not in the next window.
    t.press(9, y(&t));
    let mut without = part(1, Kind::Column, "", vec![]).rebuild(&mut t);
    let mut t = window(1..=30).rebuild(&mut without);
    lay_out(&mut t, &s);
    show(&mut t, &s);
    assert_eq!((t.release(9, y(&t)), t.chosen(2)), (None, None));
}
#[test]
fn a_click_in_a_table_is_for_the_row_at_the_press() {
    let s = english();
    let column = || Column {
        width: 90,
        ..Column::new(1, "Order")
    };
    let give = |t: &mut Tree, keys: Vec<Id>, picked| {
        t.table(2, vec![column()], Rc::new(Orders(keys)), picked, None)
            .unwrap();
        lay_out(t, &s)
    };
    let mut t = Tree::new(1, Kind::Column).unwrap();
    t.add(1, Node::new(2, Kind::Table).grow(1)).unwrap();
    give(&mut t, (1..=30).collect(), Picked::default());
    show(&mut t, &s);
    let y = place(&t, 3);
    // Who shows a table selects at the press, so nothing is left for the release.
    let Some(Spot::Row(key)) = t.table_at(2, 9, y) else {
        panic!("no row")
    };
    t.press(9, y);
    let picked = t.pick(2, key, Pick::Only).unwrap();
    give(&mut t, (101..104).chain(1..=30).collect(), picked.clone());
    show(&mut t, &s);
    assert_eq!(t.release(9, y), None);
    assert_eq!((t.picked(2), key), (Some(picked), 3));
}
#[test]
fn a_press_on_a_row_is_never_for_another_kind_of_element() {
    let s = english();
    let y = |t: &Tree| place(t, 2);
    for kind in [Kind::Checkbox, Kind::Radio, Kind::Button, Kind::MenuItem] {
        let mut t = on_screen(1..=30, &s);
        t.press(9, y(&t));
        // The next window has something else under this id, at the same place.
        let mut other = part(2, kind, "Delete", vec![]);
        other.min = (WIDE, HIGH);
        let mut next = part(1, Kind::Column, "", vec![other]).rebuild(&mut t);
        lay_out(&mut next, &s);
        assert_eq!(next.hit(9, y(&next)), Some(2));
        assert_eq!(next.release(9, y(&next)), None, "{kind:?}");
        assert_ne!(next.checked(2), Some(true), "{kind:?}");
    }
    // A menu has rows as well.
    let mut t = on_screen(1..=30, &s);
    t.press(9, y(&t));
    let mut menu = window(1..=30);
    menu.parts[0].kind = Kind::Menu;
    let mut next = menu.rebuild(&mut t);
    lay_out(&mut next, &s);
    assert_eq!(
        (next.release(9, y(&next)), next.chosen(2)),
        (Some(2), Some(3))
    );
}
/// Two lists beside each other, and then only the right one, which takes the place of both.
#[test]
fn a_click_is_for_nothing_where_the_list_was_not_on_screen() {
    let s = english();
    let list = |id: Id, first: Id| {
        let mut list = window(first..first + 30).parts.remove(0);
        list.id = id;
        list
    };
    let both = || {
        let mut row = part(3, Kind::Row, "", vec![list(4, 1), list(2, 101)]);
        row.grow = 1;
        part(1, Kind::Column, "", vec![row])
    };
    let one = || {
        let mut window = both();
        window.parts[0].parts.remove(0);
        window
    };
    let shown = || {
        let mut t = both().build();
        lay_out(&mut t, &s);
        show(&mut t, &s);
        t
    };
    let mut t = shown();
    let (left, right) = (t.nodes[&4].rect, t.nodes[&2].rect);
    assert!(left.x + (left.w as i32) <= right.x, "{left:?} {right:?}");
    let y = place(&t, 1);
    let mut next = one().rebuild(&mut t);
    lay_out(&mut next, &s);
    assert_eq!(next.hit(left.x + 2, y), Some(2));
    next.press(left.x + 2, y);
    assert_eq!((next.release(left.x + 2, y), next.chosen(2)), (None, None));
    // Where it was, a click is for its row. It counts too if the list grew after the press.
    let x = right.x + 2;
    for late in [false, true] {
        let mut t = shown();
        if late {
            t.press(x, y);
        }
        let mut next = one().rebuild(&mut t);
        lay_out(&mut next, &s);
        if !late {
            next.press(x, y);
        }
        assert_eq!((next.release(x, y), next.chosen(2)), (Some(2), Some(102)));
    }
    // The left one was pressed, and is gone.
    let mut t = shown();
    t.press(left.x + 2, y);
    let mut next = one().rebuild(&mut t);
    lay_out(&mut next, &s);
    show(&mut next, &s);
    assert_eq!((next.release(left.x + 2, y), next.chosen(2)), (None, None));
    // The new picture was dropped. Only where both show the right list its rows are sure.
    let mut t = shown();
    let mut next = one().rebuild(&mut t);
    lay_out(&mut next, &s);
    paint(&next, &s, 1, true);
    next.picture_sent();
    next.picture_ended(false);
    for (x, row) in [(left.x + 2, None), (x, Some(102))] {
        next.press(x, y);
        next.release(x, y);
        assert_eq!(next.chosen(2), row);
    }
}
#[test]
fn a_click_in_a_menu_is_for_the_row_on_screen() {
    let s = english();
    let menu = |rows: &mut dyn Iterator<Item = Id>| {
        let mut menu = window(rows);
        menu.parts[0].kind = Kind::Menu;
        menu
    };
    let mut t = menu(&mut (1..=5)).build();
    lay_out(&mut t, &s);
    show(&mut t, &s);
    let y = place(&t, 2);
    assert_eq!(click(&mut t, y), Some(3));
    let mut t = menu(&mut (1..=5).rev().skip(1)).rebuild(&mut t);
    lay_out(&mut t, &s);
    assert_eq!(click(&mut t, y), Some(3));
    show(&mut t, &s);
    assert_eq!(click(&mut t, y), Some(2));
}
#[test]
fn the_row_that_is_chosen_is_drawn_again() {
    let s = english();
    let mut t = on_screen(1..=30, &s);
    let y = place(&t, 2);
    t.press(9, y);
    let same: Vec<Id> = (1..=30).collect();
    change(&mut t, false, &same, &s);
    show(&mut t, &s);
    t.take_damage();
    assert_eq!(t.release(9, y), Some(2));
    let damage = t.take_damage().expect("nothing is drawn again");
    assert!(contains(damage, 9, y), "{damage:?}");
    // Nothing else changed, so only this tells that a picture is due.
    show(&mut t, &s);
    assert!(t.choose_row(2, 5));
    let damage = t.take_damage().expect("nothing is drawn again");
    assert!(contains(damage, 9, place(&t, 4)), "{damage:?}");
}
/// A button, and beside it one without a version. In a low window neither can be seen.
fn versioned(version: u64) -> Tree {
    let mut t = Tree::new(1, Kind::Column).unwrap();
    let ask = Node::new(2, Kind::Button).label("Ask");
    t.add(1, ask.version(Some(version))).unwrap();
    t.add(1, Node::new(3, Kind::Button).label("New")).unwrap();
    t
}
fn next_version(t: &mut Tree, version: u64, s: &Snapshot) {
    let mut next = versioned(version);
    next.retain_controls(t);
    next.adopt(t);
    *t = next;
    lay_out(t, s)
}
#[test]
fn the_version_that_counts_is_the_one_on_screen() {
    let s = english();
    let mut t = versioned(1);
    lay_out(&mut t, &s);
    // Before the first picture nobody saw anything.
    assert_eq!((t.version(2), t.saw(2)), (Some(1), None));
    paint(&t, &s, 1, true);
    // A window that is told nothing of its pictures goes by the one painted last.
    assert_eq!(t.saw(2), Some(1));
    // One that is on its way is not there yet.
    t.picture_sent();
    assert_eq!(t.saw(2), None);
    t.picture_ended(true);
    assert_eq!((t.saw(2), t.saw(3), t.version(3)), (Some(1), None, None));
    next_version(&mut t, 2, &s);
    assert_eq!((t.version(2), t.saw(2)), (Some(2), Some(1)));
    paint(&t, &s, 1, true);
    assert_eq!(t.saw(2), Some(1));
    t.picture_sent();
    assert_eq!(t.saw(2), Some(1));
    t.picture_ended(true);
    assert_eq!(t.saw(2), Some(2));
    // One that the desktop did not take never comes.
    next_version(&mut t, 3, &s);
    paint(&t, &s, 1, true);
    t.picture_refused();
    assert_eq!(t.saw(2), Some(2));
}
#[test]
fn after_a_dropped_picture_only_a_version_that_both_have_counts() {
    let s = english();
    let mut t = versioned(1);
    lay_out(&mut t, &s);
    // The first one of all: maybe it never came.
    paint(&t, &s, 1, true);
    t.picture_sent();
    t.picture_ended(false);
    assert_eq!(t.saw(2), None);
    show(&mut t, &s);
    paint(&t, &s, 1, true);
    t.picture_sent();
    t.picture_ended(false);
    assert_eq!(t.saw(2), Some(1));
    next_version(&mut t, 2, &s);
    paint(&t, &s, 1, true);
    t.picture_sent();
    t.picture_ended(false);
    assert_eq!(t.saw(2), None);
    show(&mut t, &s);
    assert_eq!(t.saw(2), Some(2));
}
#[test]
fn input_that_waits_goes_by_the_version_of_its_moment() {
    let s = english();
    let mut t = versioned(1);
    lay_out(&mut t, &s);
    paint(&t, &s, 1, true);
    t.picture_sent();
    let nothing = t.on_screen();
    t.picture_ended(true);
    let then = t.on_screen();
    next_version(&mut t, 2, &s);
    show(&mut t, &s);
    t.look_at(then);
    assert_eq!(t.saw(2), Some(1));
    t.look_at(nothing);
    assert_eq!(t.saw(2), None);
    t.look_at(OnScreen::default());
    assert_eq!(t.saw(2), Some(2));
}
/// It is in the window, but below its edge.
#[test]
fn what_cannot_be_seen_was_not_seen() {
    let s = english();
    let mut t = Tree::new(1, Kind::Column).unwrap();
    t.add(1, Node::new(3, Kind::Canvas).min(10, HIGH)).unwrap();
    let ask = Node::new(2, Kind::Button).label("Ask");
    t.add(1, ask.version(Some(1))).unwrap();
    lay_out(&mut t, &s);
    show(&mut t, &s);
    assert_eq!((t.version(2), t.saw(2)), (Some(1), None));
}
#[test]
fn what_is_cut_off_at_an_edge_was_not_seen_whole() {
    let s = english();
    let mut t = Tree::new(1, Kind::Column).unwrap();
    t.add(1, Node::new(2, Kind::Button).label("Ask")).unwrap();
    t.add(1, Node::new(3, Kind::Canvas).min(10, HIGH)).unwrap();
    t.add(1, Node::new(4, Kind::Button).label("New")).unwrap();
    lay_out(&mut t, &s);
    let whole = |t: &Tree| [2, 3, 4].map(|id| t.saw_whole(id));
    assert_eq!(whole(&t), [false; 3]);
    // The second one goes on below the edge, and the third one is there altogether.
    show(&mut t, &s);
    assert_eq!(whole(&t), [true, false, false]);
    // A picture that may not have come takes back what only the one before had.
    let shown = t.on_screen();
    let mut low = Tree::new(1, Kind::Column).unwrap();
    low.add(1, Node::new(3, Kind::Canvas).min(10, HIGH))
        .unwrap();
    low.add(1, Node::new(2, Kind::Button).label("Ask")).unwrap();
    low.retain_controls(&t);
    low.adopt(&mut t);
    lay_out(&mut low, &s);
    paint(&low, &s, 1, true);
    low.picture_sent();
    assert_eq!(whole(&low), [true, false, false]);
    low.picture_ended(false);
    assert_eq!(whole(&low), [false; 3]);
    // Input that waited goes by the picture of its moment.
    low.look_at(shown);
    assert_eq!(whole(&low), [true, false, false]);
}
