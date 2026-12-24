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
            assert_eq!(t.row_at(2, y), Some(key));
            change(&mut t, rebuild, rows, &s);
            assert_eq!(t.row_at(2, y), *right, "{what} {down} {rebuild}");
            assert_eq!(click(&mut t, y), *right, "{what} {down} {rebuild}");
        }
    }
}
#[test]
fn a_picture_counts_from_when_it_is_on_screen() {
    let s = english();
    let mut t = on_screen(1..=30, &s);
    let y = place(&t, 2);
    let turned: Vec<Id> = (1..=30).rev().collect();
    change(&mut t, true, &turned, &s);
    // Painted, on its way, and then not shown, as when the window was covered.
    paint(&t, &s, 1, true);
    assert_eq!(click(&mut t, y), Some(3));
    t.picture_sent();
    assert_eq!(click(&mut t, y), Some(3));
    t.picture_ended(false);
    assert_eq!(click(&mut t, y), Some(3));
    // It is not on its way any more.
    t.picture_ended(true);
    assert_eq!(click(&mut t, y), Some(3));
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
    assert_eq!(t.row_at(2, y), Some(3));
    show(&mut t, &s);
    assert_eq!(t.row_at(2, y), Some(12));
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
            cells: vec![format!("Order {}", self.0[at])],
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
            name: "Order".into(),
            width: 90,
            grow: 1,
            ..Column::default()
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
        assert_eq!(t.row_at(2, y), Some(3));
    }
    assert!(t.pick(2, 3, Pick::Only).is_some());
    give(&mut t, (10..=30).collect());
    assert_eq!((t.table_at(2, 9, y), t.row_at(2, y)), (None, None));
    show(&mut t, &s);
    // The selected row had come into view, so the end is shown.
    let seen = (t.table_at(2, 9, y), t.row_at(2, y));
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
        name: "Order".into(),
        width: 90,
        ..Column::default()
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
        assert_eq!(t.row_at(2, y), Some(3));
        assert!(t.wheel(9, 60, 2));
        assert_eq!(t.row_at(2, y), due);
        lay_out(t, &s);
        assert_eq!(t.row_at(2, y), Some(3));
        paint(t, &s, 1, true);
        assert_eq!(t.row_at(2, y), Some(5));
        // While a layout is due, neither says anything.
        t.set_label(2, "Other").unwrap();
        assert_eq!(t.row_at(2, y), None);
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
        assert!(t.row_at(2, 59).is_some());
        assert_eq!(t.row_at(2, 60), None);
    }
}
