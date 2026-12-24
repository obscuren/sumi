use super::*;
use crate::table::{Column, Pick, Picked, RowData, Rows, Sort, Version};
use std::{cell::Cell, collections::BTreeSet, rc::Rc};

const ORDER: Id = 31;
const TOTAL: Id = 30;

/// The rows of a table: their keys, and how many were read.
struct Sold {
    keys: Vec<Id>,
    version: Version,
    asked: Cell<usize>,
}
impl Sold {
    fn new(keys: impl IntoIterator<Item = Id>) -> Rc<Self> {
        Self::with(keys, Version::new())
    }
    fn with(keys: impl IntoIterator<Item = Id>, version: Version) -> Rc<Self> {
        Rc::new(Self {
            keys: keys.into_iter().collect(),
            version,
            asked: Cell::new(0),
        })
    }
}
impl Rows for Sold {
    fn len(&self) -> usize {
        self.keys.len()
    }
    fn version(&self) -> Version {
        self.version
    }
    fn row(&self, at: usize) -> RowData {
        self.asked.set(self.asked.get() + 1);
        let key = self.keys[at];
        RowData {
            cells: vec![(TOTAL, format!("€ {key}\n")), (ORDER, format!("{key}"))],
            thing: key.is_multiple_of(2).then(|| Thing {
                kind: "order".into(),
                media: String::new(),
                name: format!("Order {key}"),
            }),
        }
    }
    fn key(&self, at: usize) -> Id {
        self.keys[at]
    }
}
fn columns() -> Vec<Column> {
    let column = |key, name| Column {
        width: 80,
        ..Column::new(key, name)
    };
    vec![column(ORDER, "Order"), column(TOTAL, "Total")]
}
fn picked(keys: &[Id]) -> Picked {
    Picked {
        keys: keys.iter().copied().collect(),
        ..Picked::default()
    }
}
/// A field, and below it a table with room for its header and 5 rows.
fn window(rows: Rc<dyn Rows>, keys: &[Id]) -> Tree {
    let mut t = tree(
        (300, 100),
        [
            (1, Widget::new(3, Kind::Field).label("Find")),
            (1, Widget::new(2, Kind::Table).label("Orders").grow(1)),
        ],
    );
    t.table(2, columns(), rows, picked(keys), None).unwrap();
    lay_out(&mut t, (300, 100));
    let high = t.nodes[&2].rect.y as u32 + 6 * t.nodes[&2].line_height;
    lay_out(&mut t, (300, high));
    t
}
fn again(t: &mut Tree) {
    lay_out(t, (300, t.viewport.h))
}
fn table(s: &Snapshot) -> &Node {
    s.nodes.iter().find(|n| n.role == Role::Table).unwrap()
}
#[test]
fn visible_rows_are_described_with_total_and_position() {
    let rows = Sold::new(1..=50);
    let mut t = window(rows.clone(), &[2, 3]);
    assert_eq!(
        contents(&described(&t)),
        r#"contents:
  field "Find", empty
  table "Orders", 50 rows, rows 1 to 5 shown
    column "Order"
    column "Total"
    row 1 of 50, cells "1" | "€ 1�"
    row 2 of 50, "order" "Order 2", selected, cells "2" | "€ 2�"
    row 3 of 50, selected, cells "3" | "€ 3�"
    row 4 of 50, "order" "Order 4", cells "4" | "€ 4�"
    row 5 of 50, cells "5" | "€ 5�"
"#
    );
    // Some pixels down, a row is there in part at each end.
    t.nodes.get_mut(&2).unwrap().scroll = 7;
    t.invalidate(2);
    again(&mut t);
    rows.asked.set(0);
    let s = described(&t);
    assert!(contents(&s).contains("50 rows, rows 1 to 6 shown\n"));
    // What is on screen was read already.
    assert_eq!(rows.asked.get(), 0);
    let whole = table(&s);
    assert_eq!((whole.rows, whole.position), (Some(50), None));
    assert_eq!(whole.actions, FOCUS);
    let area = whole.bounds.unwrap();
    let line = t.nodes[&2].line_height;
    let inside = s.nodes.iter().filter(|n| n.parent == Some(whole.id));
    let inside: Vec<_> = inside.collect();
    let bounds = |at: usize| inside[at].bounds.unwrap();
    assert!(inside[..2].iter().all(|n| n.role == Role::Header));
    assert_eq!((bounds(0).y, bounds(0).h), (area.y, line));
    assert_eq!(bounds(1).x, bounds(0).x + bounds(0).w);
    // The first row does not lie over the header.
    assert_eq!((inside[2].role, inside[2].key), (Role::Row, Some(1)));
    assert_eq!((bounds(2).y, bounds(2).h), (area.y + line, line - 7));
    assert_eq!(bounds(2).w, area.w - crate::scrollbar::BAR);
    assert_eq!(bounds(7).h, 7);
    // No two have the same number, and nothing can be done with these, as no column sorts.
    let ids: BTreeSet<_> = s.nodes.iter().map(|n| n.id).collect();
    assert_eq!(ids.len(), s.nodes.len());
    assert!(inside.iter().all(|n| n.actions == 0 && n.enabled));
    // A row has the same number wherever it is in the view.
    assert!(t.wheel(20, 60, 1));
    again(&mut t);
    let third = |s: &Snapshot| s.nodes.iter().find(|n| n.key == Some(3)).unwrap().id;
    assert_eq!(third(&described(&t)), third(&s));
}
#[test]
fn an_empty_table_says_so_and_a_sorted_column_too() {
    let mut t = window(Sold::new([]), &[]);
    let expected = |sorted: &str| {
        format!(
            "contents:\n  field \"Find\", empty\n  table \"Orders\", 0 rows\n    \
             column \"Order\"\n    column \"Total\"{sorted}\n"
        )
    };
    assert_eq!(contents(&described(&t)), expected(""));
    for (down, sorted) in [(false, ", sorted up"), (true, ", sorted down")] {
        let sort = Some(Sort {
            column: TOTAL,
            down,
        });
        t.table(2, columns(), Sold::new([]), picked(&[]), sort)
            .unwrap();
        again(&mut t);
        assert_eq!(contents(&described(&t)), expected(sorted));
    }
    // An element that was given no rows so far.
    let t = tree((300, 100), [(1, Widget::new(2, Kind::Table))]);
    assert_eq!(contents(&described(&t)), "contents:\n  table, 0 rows\n");
}
#[test]
fn a_table_in_an_area_of_its_own_says_which_rows_are_shown() {
    let rows = Sold::new(1..=8);
    let mut t = tree(
        (300, 80),
        [
            (1, Widget::new(3, Kind::Scroll).grow(1)),
            (3, Widget::new(2, Kind::Table).label("Orders")),
        ],
    );
    t.table(2, columns(), rows.clone(), picked(&[]), None)
        .unwrap();
    lay_out(&mut t, (300, 80));
    let line = t.nodes[&2].line_height;
    // The header, two rows and a part of the third.
    lay_out(&mut t, (300, 3 * line + 2));
    assert!(contents(&described(&t)).contains("8 rows, rows 1 to 3 shown\n"));
    t.scroll(3, (5 * line) as i32).unwrap();
    rows.asked.set(0);
    again(&mut t);
    let said = contents(&described(&t));
    assert!(said.contains("8 rows, rows 5 to 8 shown\n"), "{said}");
    let header = |t: &Tree| {
        let s = described(t);
        let mut headers = s.nodes.iter().filter(|n| n.role == Role::Header);
        headers.next().unwrap().bounds
    };
    assert_eq!(header(&t), None);
    // The columns still have their names.
    assert!(said.contains("column \"Total\", out of sight\n"), "{said}");
    assert_eq!(rows.asked.get(), 4);
    // Of a header that is cut off, the part that can be seen.
    t.scroll(3, -5_000).unwrap();
    t.scroll(3, 7).unwrap();
    again(&mut t);
    let seen = header(&t).unwrap();
    assert_eq!((seen.y, seen.h), (0, line - 7));
}
#[test]
fn a_table_takes_part_in_this_like_a_list() {
    let rows = Sold::new((1..=50).rev());
    let mut t = window(rows.clone(), &[]);
    t.set_value(3, "North").unwrap();
    t.focus(3).unwrap();
    t.edit(crate::Edit::SelectAll).unwrap();
    t.focus(2).unwrap();
    // Nothing is selected in the table.
    assert!(matches!(described(&t).subject, Subject::Text { .. }));
    // In the order on screen, also what is out of sight, and without a row that is gone.
    let keys = picked(&[4, 9, 50, 77]);
    t.table(2, columns(), rows.clone(), keys, None).unwrap();
    again(&mut t);
    rows.asked.set(0);
    let s = described(&t);
    let Subject::Items { node, total, items } = &s.subject else {
        panic!("no items")
    };
    assert_eq!((*node, *total), (table(&s).id, 3));
    let keys: Vec<_> = items.iter().map(|i| i.key).collect();
    assert_eq!(keys, [50, 9, 4]);
    assert_eq!(items[1].thing, None);
    assert_eq!(items[2].thing.as_ref().unwrap().name, "Order 4");
    let cell = |column: &str, text: &str| (column.to_owned(), text.to_owned());
    assert_eq!(items[1].cells, [cell("Order", "9"), cell("Total", "€ 9�")]);
    // Only the two that are not on screen were read.
    assert_eq!(rows.asked.get(), 2);
    // If only rows that are gone were selected, that is nothing, and the text is still "this".
    t.table(2, columns(), rows.clone(), picked(&[77]), None)
        .unwrap();
    again(&mut t);
    assert!(matches!(described(&t).subject, Subject::Text { .. }));
    t.table(2, columns(), rows.clone(), picked(&[4]), None)
        .unwrap();
    again(&mut t);
    // The later focus wins.
    t.focus(3).unwrap();
    assert!(matches!(described(&t).subject, Subject::Text { .. }));
    t.focus(2).unwrap();
    assert!(matches!(described(&t).subject, Subject::Items { .. }));
    // Of a private table nothing is asked, and nothing is said.
    t.nodes.get_mut(&2).unwrap().private = true;
    rows.asked.set(0);
    let s = described(&t);
    assert!(matches!(s.subject, Subject::Text { .. }));
    assert!(contents(&s).ends_with("  (private part)\n"));
    assert_eq!(rows.asked.get(), 0);
}
#[test]
fn of_many_selected_rows_64_are_read() {
    let rows = Sold::new(1..=5_000);
    let keys: Vec<_> = (1..=5_000).collect();
    let mut t = window(rows.clone(), &keys);
    t.focus(2).unwrap();
    rows.asked.set(0);
    let s = described(&t);
    let Subject::Items { total, items, .. } = &s.subject else {
        panic!("no items")
    };
    assert_eq!((*total, items.len()), (5_000, 64));
    assert!(items.iter().zip(1..).all(|(item, key)| item.key == key));
    // Five of them are on screen.
    assert_eq!(rows.asked.get(), 59);
    assert!(s.cut_short);
}
/// Three rows with long texts.
struct Long;
impl Rows for Long {
    fn len(&self) -> usize {
        3
    }
    fn version(&self) -> Version {
        Version::new()
    }
    fn key(&self, at: usize) -> Id {
        at as Id
    }
    fn row(&self, _: usize) -> RowData {
        RowData {
            cells: vec![(ORDER, "a".repeat(1_030)), (TOTAL, "b".repeat(1_025))],
            ..RowData::default()
        }
    }
}
#[test]
fn a_cell_that_was_cut_says_how_much_is_missing() {
    let mut t = window(Rc::new(Long), &[0]);
    let s = described(&t);
    let row = s.nodes.iter().find(|n| n.role == Role::Row).unwrap();
    assert_eq!((row.more, row.cells[0].len()), (7, 1_024));
    assert!(s.cut_short);
    // Out of sight it is cut as well, and the description says so.
    t.focus(2).unwrap();
    lay_out(&mut t, (300, 1));
    let s = described(&t);
    assert!(s.nodes.iter().all(|n| n.role != Role::Row && n.more == 0));
    let Subject::Items { items, .. } = &s.subject else {
        panic!("no items")
    };
    assert_eq!(items[0].cells[0].1.len(), 1_024);
    assert!(s.cut_short);
}
#[test]
fn a_thing_that_cannot_be_is_left_out_and_the_window_is_still_described() {
    struct Odd;
    impl Rows for Odd {
        fn len(&self) -> usize {
            1
        }
        fn version(&self) -> Version {
            Version::new()
        }
        fn key(&self, _: usize) -> Id {
            1
        }
        fn row(&self, _: usize) -> RowData {
            let thing = Thing {
                kind: "Not A Kind".into(),
                media: "\n".into(),
                name: "x\n\u{202e}".repeat(9_000),
            };
            RowData {
                cells: vec![(ORDER, "Ink".into())],
                thing: Some(thing),
            }
        }
    }
    let mut t = window(Rc::new(Odd), &[1]);
    t.focus(2).unwrap();
    let s = described(&t);
    let row = s.nodes.iter().find(|n| n.role == Role::Row).unwrap();
    assert_eq!(
        (row.key, &*row.cells[0], &row.thing),
        (Some(1), "Ink", &None)
    );
    assert!(matches!(&s.subject, Subject::Items { items, .. } if items[0].thing.is_none()));
}
#[test]
fn a_new_version_or_selection_of_a_table_counts_and_its_order_does_not() {
    let rows = Sold::new(1..=50);
    let mut t = window(rows.clone(), &[]);
    let mut names = Names::default();
    assert_eq!(risen(&mut names, &t), 1);
    let mut told = |t: &mut Tree| {
        again(t);
        risen(&mut names, t)
    };
    // Another place, focus, order, mark for sorting, width or lead.
    assert!(t.wheel(20, 60, 9));
    t.focus(2).unwrap();
    assert_eq!(told(&mut t), 0);
    for down in [true, false] {
        let mut columns = columns();
        columns[0].width = 200;
        let sort = Some(Sort {
            column: ORDER,
            down,
        });
        let sorted = Sold::with((1..=50).rev(), rows.version);
        t.table(2, columns, sorted, picked(&[]), sort).unwrap();
        t.move_lead(2, 1, Pick::Toggle).unwrap();
        assert_eq!(told(&mut t), 0);
    }
    let rows = Sold::new(1..=50);
    let mut give = |columns: Vec<Column>, keys: &[Id]| {
        t.table(2, columns, rows.clone(), picked(keys), None)
            .unwrap();
        told(&mut t)
    };
    // The same keys with other content.
    assert_eq!(give(columns(), &[]), 1);
    // What is selected, also out of sight, and as many as before.
    assert_eq!(give(columns(), &[33]), 1);
    assert_eq!(give(columns(), &[34]), 1);
    // One that is not there is not selected.
    assert_eq!(give(columns(), &[34, 999]), 0);
    // The columns, and their order.
    let mut turned = columns();
    turned.reverse();
    assert_eq!(give(turned.clone(), &[34]), 1);
    turned[0].name = "Sum".into();
    assert_eq!(give(turned, &[34]), 1);
}
#[test]
fn the_same_content_in_another_rc_does_not_count() {
    fn next(t: &mut Tree, rows: Rc<Sold>, keys: &[Id]) {
        let mut next = window(rows, keys);
        next.retain_controls(t);
        next.adopt(t);
        *t = next;
        again(t)
    }
    let version = Version::new();
    let mut t = window(Sold::with(1..=50, version), &[40]);
    t.focus(2).unwrap();
    let mut names = Names::default();
    assert_eq!(risen(&mut names, &t), 1);
    // An app that makes its rows anew for each window.
    for _ in 0..3 {
        next(&mut t, Sold::with(1..=50, version), &[40]);
        assert_eq!(risen(&mut names, &t), 0);
    }
    // Another folder with as many files, and back to the first.
    for version in [Version::new(), version] {
        next(&mut t, Sold::with(1..=50, version), &[40]);
        assert_eq!(risen(&mut names, &t), 1);
    }
    // The table was gone for a while, and nobody looked.
    let mut without = tree((300, 100), []);
    without.retain_controls(&t);
    next(&mut without, Sold::new(1..=50), &[40]);
    assert_eq!(risen(&mut names, &without), 1);
}
#[test]
fn no_version_is_given_twice() {
    let all: Vec<_> = (0..100).map(|_| Version::new()).collect();
    let different: std::collections::HashSet<_> = all.iter().collect();
    assert_eq!(different.len(), 100);
}
/// They are given in another order then, and of more than 64 other ones. That is so for the rows on
/// screen as well, and a reader that wants the order asks again.
#[test]
fn sorting_rows_that_are_selected_does_not_count() {
    let keys: Vec<Id> = (1..=70).collect();
    let rows = Sold::new(1..=100);
    let mut t = window(rows.clone(), &keys);
    t.focus(2).unwrap();
    let mut names = Names::default();
    assert_eq!(risen(&mut names, &t), 1);
    let first = |t: &Tree| match described(t).subject {
        Subject::Items { total, items, .. } => (total, items[0].key),
        subject => panic!("{subject:?}"),
    };
    assert_eq!(first(&t), (70, 1));
    let sorted = Sold::with((1..=100).rev(), rows.version);
    t.table(2, columns(), sorted, picked(&keys), None).unwrap();
    again(&mut t);
    assert_eq!(first(&t), (70, 70));
    assert_eq!(risen(&mut names, &t), 0);
}
/// The names of the columns can have the focus and be pressed, if they sort.
#[test]
fn a_reader_sorts_by_pressing_a_name() {
    // The same rows all the time, so that only the columns can make a request too old.
    let rows = Sold::new(1..=50);
    let mut t = window(rows.clone(), &[]);
    let mut own = columns();
    own[1].sorts = true;
    let give = |t: &mut Tree, own: &[Column]| {
        t.table(2, own.to_vec(), rows.clone(), picked(&[]), None)
            .unwrap();
        again(t)
    };
    give(&mut t, &own);
    let surface = described(&t).surface;
    let mut p = Publisher::new(surface);
    let s = p.publish(&t).unwrap().clone();
    let name = |s: &Snapshot, label: &str| s.nodes.iter().find(|n| n.label == label).cloned();
    let [order, total] = ["Order", "Total"].map(|label| name(&s, label).unwrap());
    assert_eq!((order.actions, total.actions), (0, FOCUS | PRESS));
    assert!(s.request(order.id, PRESS).is_err());
    let caller = Peer {
        session: surface.session,
        uid: 0,
        app: 2,
        pid: 3,
    };
    let ask = |s: &Snapshot, id, action| Synthetic {
        caller,
        request: s.request(id, action).unwrap(),
    };
    let pressed = p.receive(&mut t, ask(&s, total.id, PRESS));
    assert_eq!(pressed, Ok(Some(Pressed::Column(2, TOTAL))));
    // One thing has the focus: the name, and not the table too.
    assert_eq!(p.receive(&mut t, ask(&s, total.id, FOCUS)), Ok(None));
    assert_eq!((t.focused(), t.focused_column()), (Some(2), Some(TOTAL)));
    let now = p.publish(&t).unwrap().clone();
    let focused: Vec<_> = now.nodes.iter().filter(|n| n.focused).collect();
    assert_eq!(focused.len(), 1);
    assert_eq!(focused[0].id, total.id);
    assert_eq!(now.revision, s.revision);
    assert!(contents(&now).contains("column \"Total\", focused\n"));
    // The number of a row or of a column that is not there is none of a column.
    let row = now.nodes.iter().find(|n| n.role == Role::Row).unwrap().id;
    let table = table(&now).id;
    for (number, column) in [
        (order.id, Some((2, ORDER))),
        (total.id, Some((2, TOTAL))),
        (total.id + 1, None),
        (row, None),
        (table, None),
        (table << 32, None),
        (0, None),
        (u64::MAX, None),
    ] {
        assert_eq!(p.names.column(number), column, "{number}");
        assert!(column.is_none() || p.names.element(number).is_none());
    }
    // Another column of the same name is at its place, or it does not sort any more, though the last
    // description said so.
    let press = ask(&now, total.id, PRESS);
    let mut other = own.clone();
    other[1].key = 32;
    give(&mut t, &other);
    assert_eq!(p.receive(&mut t, press), Err(Error::Stale));
    give(&mut t, &own);
    let now = p.publish(&t).unwrap().clone();
    let press = ask(&now, name(&now, "Total").unwrap().id, PRESS);
    assert!(p.receive(&mut t, press).is_ok());
    give(&mut t, &columns());
    assert_eq!(p.receive(&mut t, press), Err(Error::Stale));
    // Nobody can press it if the table is off.
    give(&mut t, &own);
    t.enable(2, false).unwrap();
    again(&mut t);
    let s = described(&t);
    let total = name(&s, "Total").unwrap();
    assert_eq!((total.actions, total.enabled), (0, false));
}
/// A window that is open for days can have shown many tables.
#[test]
fn the_columns_of_a_table_that_is_gone_are_forgotten() {
    let t = window(Sold::new(1..=50), &[]);
    let mut names = Names::default();
    risen(&mut names, &t);
    assert_eq!(names.columns.len(), 1);
    risen(&mut names, &tree((300, 100), []));
    assert!(names.columns.is_empty())
}
#[test]
fn a_status_bar_is_one_line_with_its_texts() {
    let mut t = tree(
        (300, 100),
        [
            (1, Widget::new(2, Kind::Canvas).grow(1)),
            (1, Widget::new(3, Kind::StatusBar).label("State")),
            (3, Widget::new(4, Kind::Label).label("3 of 50")),
            (3, Widget::new(5, Kind::Progress).progress(40).min(60, 12)),
        ],
    );
    lay_out(&mut t, (300, 100));
    let expected = "contents:\n  status line \"State\"\n    text \"3 of 50\"\n    \
                    progress: \"40%\"\n";
    assert!(contents(&described(&t)).ends_with(&expected["contents:\n".len()..]));
    let [canvas, bar, text, progress] = [2, 3, 4, 5].map(|id| t.nodes[&id].rect);
    // At the bottom, as wide as the window, and what is in it is beside each other.
    assert_eq!((bar.x, bar.w, bar.y + bar.h as i32), (0, 300, 100));
    assert!(canvas.h > 50 && canvas.y + canvas.h as i32 <= bar.y);
    assert_eq!(text.y, progress.y);
    assert!(text.x < progress.x);
    // The line on top of it does not touch the text, and it is as high without any.
    assert!(bar.h > t.line());
    let mut empty = tree((300, 100), [(1, Widget::new(3, Kind::StatusBar))]);
    lay_out(&mut empty, (300, 100));
    assert_eq!(empty.nodes[&3].preferred.h, bar.h);
    // Nobody can operate it, so it is never disabled.
    t.enable(3, false).unwrap();
    let s = described(&t);
    let bar = s.nodes.iter().find(|n| n.role == Role::Status).unwrap();
    assert!(bar.enabled);
}
