use super::{scrolling::*, *};
use crate::table::*;
use std::cell::{Cell, OnceCell, RefCell};

const NAME: Id = 1;
const TOTAL: Id = 2;

/// The rows of an app, which count what they are asked.
struct Orders {
    rows: Vec<(Id, Vec<String>)>,
    version: Version,
    /// How often `row` was called, and `key`.
    asked: Cell<usize>,
    keys: Cell<usize>,
}
impl Orders {
    fn with(rows: Vec<(Id, Vec<String>)>, version: Version) -> Rc<Self> {
        Rc::new(Self {
            rows,
            version,
            asked: Cell::new(0),
            keys: Cell::new(0),
        })
    }
    fn new(keys: impl IntoIterator<Item = Id>) -> Rc<Self> {
        let row = |key| (key, vec![format!("Order {key}"), format!("{key}.00")]);
        Self::with(keys.into_iter().map(row).collect(), Version::new())
    }
    /// The same ones in another order.
    fn turned(&self) -> Rc<Self> {
        Self::with(self.rows.iter().rev().cloned().collect(), self.version)
    }
}
impl Rows for Orders {
    fn len(&self) -> usize {
        self.rows.len()
    }
    fn version(&self) -> Version {
        self.version
    }
    fn row(&self, at: usize) -> RowData {
        self.asked.set(self.asked.get() + 1);
        let cells = self.rows[at].1.iter().cloned();
        RowData {
            cells: (NAME..).zip(cells).collect(),
            ..RowData::default()
        }
    }
    fn key(&self, at: usize) -> Id {
        self.keys.set(self.keys.get() + 1);
        self.rows[at].0
    }
}
fn column(key: Id, name: &str, width: u16, grow: u8, end: bool) -> Column {
    Column {
        width,
        grow,
        end,
        sorts: true,
        ..Column::new(key, name)
    }
}
fn columns() -> Vec<Column> {
    vec![
        column(NAME, "Name", 100, 1, false),
        column(TOTAL, "Total", 80, 0, true),
    ]
}
fn picked(keys: &[Id], lead: Id, anchor: Id) -> Picked {
    Picked {
        keys: keys.iter().copied().collect(),
        lead: Some(lead),
        anchor: Some(anchor),
    }
}
/// A window with a table, which is element 2, in all of it.
fn window(rows: Rc<dyn Rows>, picked: Picked, sort: Option<Sort>) -> Tree {
    let mut t = Tree::new(1, Kind::Column).unwrap();
    t.add(1, Node::new(2, Kind::Table).grow(1)).unwrap();
    t.table(2, columns(), rows, picked, sort).unwrap();
    t
}
/// The next tree after a change, as a scene makes it.
fn rebuilt(old: &mut Tree, rows: Rc<dyn Rows>, picked: Picked, sort: Option<Sort>) -> Tree {
    let mut t = window(rows, picked, sort);
    // The window has the same size, and its layout is still to come.
    t.viewport = old.viewport;
    t.retain_controls(old);
    t.adopt(old);
    t
}
fn again(t: &mut Tree, s: &Snapshot) {
    let (w, h) = (t.viewport.w, t.viewport.h);
    t.layout(w, h, 1, s).unwrap()
}
/// The app shows other rows, in the next window or in the same one, and with what was selected.
/// The first row on screen after it.
fn change(t: &mut Tree, rebuild: bool, keys: impl IntoIterator<Item = Id>, s: &Snapshot) -> String {
    let (rows, picked) = (
        Orders::new(keys),
        t.nodes[&2].table.as_ref().unwrap().picked.clone(),
    );
    if rebuild {
        *t = rebuilt(t, rows, picked, None)
    } else {
        t.table(2, columns(), rows, picked, None).unwrap()
    }
    again(t, s);
    names(t, s).first().cloned().unwrap_or_default()
}
/// Lay out for `fit` whole rows below the header, and `more` pixels.
fn fit(t: &mut Tree, fit: u32, more: u32, s: &Snapshot) {
    t.layout(301, 160, 1, s).unwrap();
    let line = t.nodes[&2].line_height;
    t.layout(301, line * (fit + 1) + more, 1, s).unwrap()
}
fn picture(t: &Tree, s: &Snapshot, scale: u8) -> Vec<u32> {
    use sumi_gfx::{Canvas, Format, text::Text};
    let (w, h) = (
        t.viewport.w * u32::from(scale),
        t.viewport.h * u32::from(scale),
    );
    let mut px = vec![0; (w * h) as usize];
    let mut c = Canvas::new(&mut px, w, h, w as usize, scale, Format::Opaque).unwrap();
    t.paint(&mut c, &mut Text::default(), s, true, |_, _, _| {})
        .unwrap();
    px
}
/// The names of the orders in the last picture.
fn names(t: &Tree, s: &Snapshot) -> Vec<String> {
    picture(t, s, 1);
    let mut drawn = t.drawn();
    drawn.retain(|text| text.starts_with("Order"));
    drawn
}
/// Click in the middle of the `nth` place for a row on screen, as Kami does.
fn click(t: &mut Tree, nth: u32, how: Pick) -> Picked {
    let (r, line) = (t.nodes[&2].rect, t.nodes[&2].line_height);
    let (x, y) = (r.x + 20, r.y + (line * (nth + 1) + line / 2) as i32);
    let Some(Spot::Row(key)) = t.table_at(2, x, y) else {
        panic!("no row at {x} {y}")
    };
    t.press(x, y);
    assert_eq!(t.focused(), Some(2));
    let picked = t.pick(2, key, how).unwrap();
    assert_eq!(t.release(x, y), None);
    assert_eq!(t.picked(2).as_ref(), Some(&picked));
    // The next layout comes before the next click.
    let (w, h) = (t.viewport.w, t.viewport.h);
    t.layout(w, h, 1, &english()).unwrap();
    picked
}

#[test]
fn a_table_asks_only_for_rows_on_screen() {
    let s = english();
    let rows = Orders::new(1..=50_000);
    let mut t = window(rows.clone(), Picked::default(), None);
    fit(&mut t, 20, 0, &s);
    rows.asked.set(0);
    let paint = |t: &mut Tree, few: std::ops::RangeInclusive<usize>| {
        let size = (t.viewport.w, t.viewport.h);
        t.layout(size.0, size.1, 1, &s).unwrap();
        let drawn = names(t, &s);
        assert!(few.contains(&rows.asked.get()), "{}", rows.asked.get());
        rows.asked.set(0);
        // The same picture again asks for nothing.
        assert_eq!(names(t, &s), drawn);
        assert_eq!(rows.asked.get(), 0);
        drawn
    };
    assert_eq!(paint(&mut t, 0..=22).len(), 20);
    // Dragging the bar can leave a row in part at each end.
    let handle = t.nodes[&2].handle();
    t.press(handle.x + 2, handle.y + 2);
    for y in [40, 41, 77, 200, 311] {
        t.drag(handle.x + 2, handle.y + 2 + y);
        assert!((20..=21).contains(&paint(&mut t, 20..=22).len()));
    }
    t.release(0, 0);
    assert!(t.wheel(20, 60, i32::MAX));
    let last = paint(&mut t, 20..=22);
    assert_eq!((last.len(), &*last[19]), (20, "Order 50000"));
    // The next tree of the same window reads them anew, as their texts may be other ones.
    let mut t = rebuilt(&mut t, rows.clone(), Picked::default(), None);
    assert_eq!(paint(&mut t, 20..=22), last);
}
#[test]
fn clicks_with_and_without_modifiers() {
    let s = english();
    let mut t = window(Orders::new(11..=99), Picked::default(), None);
    fit(&mut t, 8, 0, &s);
    let mut click = |nth, how| {
        let picked = click(&mut t, nth, how);
        t.layout(301, t.viewport.h, 1, &s).unwrap();
        picked
    };
    assert_eq!(click(2, Pick::Only), picked(&[13], 13, 13));
    assert_eq!(click(4, Pick::Toggle), picked(&[13, 15], 15, 15));
    assert_eq!(click(2, Pick::Toggle), picked(&[15], 13, 13));
    // A range starts where the last click without Shift was, and takes the place of the others.
    assert_eq!(click(5, Pick::Extend), picked(&[13, 14, 15, 16], 16, 13));
    assert_eq!(click(1, Pick::Extend), picked(&[12, 13], 12, 13));
    assert_eq!(click(6, Pick::Only), picked(&[17], 17, 17));
    // Without a start it is the row alone.
    let mut t = window(Orders::new(11..=99), Picked::default(), None);
    fit(&mut t, 8, 0, &s);
    assert_eq!(t.pick(2, 14, Pick::Extend), Some(picked(&[14], 14, 14)));
    // No such row, no table, and a table that is disabled.
    assert_eq!(t.pick(2, 100, Pick::Only), None);
    assert_eq!(t.pick(1, 14, Pick::Only), None);
    assert_eq!(t.picked(2), Some(picked(&[14], 14, 14)));
    t.enable(2, false).unwrap();
    assert_eq!(t.pick(2, 11, Pick::Only), None);
    assert_eq!(t.move_lead(2, 1, Pick::Only), None);
}
#[test]
fn a_point_is_a_column_a_row_or_nothing() {
    for s in [english(), arabic()] {
        let mut t = window(Orders::new(1..=30), Picked::default(), None);
        fit(&mut t, 8, 0, &s);
        let (line, bar) = (t.nodes[&2].line_height as i32, t.nodes[&2].bar);
        // Both columns share what is beside the bar, and the first is where a line starts.
        let (first, last) = if s.locale.rtl() {
            (300, bar.w as i32)
        } else {
            (0, 300 - bar.w as i32)
        };
        let at = |t: &Tree, x, y| t.table_at(2, x, y);
        assert_eq!(at(&t, first, 0), Some(Spot::Column(NAME)));
        assert_eq!(at(&t, last, line - 1), Some(Spot::Column(TOTAL)));
        assert_eq!(at(&t, first, line), Some(Spot::Row(1)));
        assert_eq!(at(&t, last, 3 * line), Some(Spot::Row(3)));
        assert_eq!(
            (t.row_at(2, 20, 0), t.row_at(2, 20, 3 * line)),
            (None, Some(3))
        );
        // The bar, and beside the window.
        assert_eq!(at(&t, bar.x + 3, 3 * line), None);
        assert_eq!(at(&t, bar.x + 3, 1), None);
        assert_eq!(at(&t, -1, 1), None);
        // Below the last row.
        t.table(2, columns(), Orders::new(1..=3), Picked::default(), None)
            .unwrap();
        t.layout(301, 160, 1, &s).unwrap();
        assert_eq!(at(&t, first, 4 * line - 1), Some(Spot::Row(3)));
        assert_eq!(at(&t, first, 4 * line), None);
        assert_eq!(at(&t, last, 1), Some(Spot::Column(TOTAL)));
        // Nothing has a place while a layout is due.
        t.invalidate(2);
        assert_eq!(at(&t, last, 1), None);
    }
    // Of a table that is seen in part, the rest is not there, and neither is a row below the header.
    let s = english();
    let mut t = Tree::new(1, Kind::Column).unwrap();
    t.add(1, Node::new(3, Kind::Scroll).grow(1)).unwrap();
    t.add(3, Node::new(2, Kind::Table)).unwrap();
    t.table(2, columns(), Orders::new(1..=30), Picked::default(), None)
        .unwrap();
    t.layout(301, 100, 1, &s).unwrap();
    assert!(t.wheel(20, 60, 1));
    t.layout(301, 100, 1, &s).unwrap();
    let (n, line) = (&t.nodes[&2], t.nodes[&2].line_height as i32);
    assert!(n.scroll > 0 && n.clip.h < n.rect.h);
    assert_eq!(t.table_at(2, 20, 99), Some(Spot::Row(4)));
    assert_eq!(t.table_at(2, 20, 100), None);
    t.nodes.get_mut(&2).unwrap().scroll = 7;
    t.invalidate(2);
    t.layout(301, 100, 1, &s).unwrap();
    assert_eq!(
        (t.row_at(2, 20, line - 1), t.row_at(2, 20, line)),
        (None, Some(1))
    );
    // Nor is the part of the header that another element covers.
    let mut t = Tree::new(1, Kind::Column).unwrap();
    t.add(1, Node::new(4, Kind::Canvas).min(9, 30)).unwrap();
    t.add(1, Node::new(3, Kind::Scroll).grow(1)).unwrap();
    t.add(3, Node::new(2, Kind::Table)).unwrap();
    t.table(2, columns(), Orders::new(1..=30), Picked::default(), None)
        .unwrap();
    t.layout(301, 100, 1, &s).unwrap();
    t.scroll(3, 10).unwrap();
    t.layout(301, 100, 1, &s).unwrap();
    let area = t.nodes[&3].rect.y;
    assert_eq!(t.nodes[&2].rect.y, area - 10);
    assert_eq!(t.table_at(2, 20, area), Some(Spot::Column(NAME)));
    assert_eq!(t.table_at(2, 20, area - 1), None);
}
/// Where a name is cut off, a click on it can not begin or end.
#[test]
fn the_place_of_a_name_is_what_can_be_seen_of_it() {
    let s = english();
    let mut t = window(Orders::new(1..=3), Picked::default(), None);
    for high in [160, 7] {
        t.layout(301, high, 1, &s).unwrap();
        let (r, line) = (t.name_place(2, TOTAL).unwrap(), t.nodes[&2].line_height);
        assert_eq!((r.y, r.h), (0, high.min(line)));
        assert_eq!(t.table_at(2, r.x, 3), Some(Spot::Column(TOTAL)));
        assert_eq!(t.table_at(2, r.x - 1, 3), Some(Spot::Column(NAME)))
    }
    assert_eq!(t.name_place(2, 9), None);
    // A row can still be in view then.
    let line = t.nodes[&2].line_height;
    t.nodes.get_mut(&2).unwrap().clip = Rect::new(0, line as i32, 301, 9);
    assert_eq!(t.name_place(2, TOTAL), None)
}
#[test]
fn a_range_follows_the_order_on_screen() {
    let s = english();
    let mut t = window(Orders::new([5, 90, 7, 1, 40, 3]), Picked::default(), None);
    fit(&mut t, 8, 0, &s);
    click(&mut t, 1, Pick::Only);
    let range = click(&mut t, 4, Pick::Extend);
    assert_eq!(range, picked(&[90, 7, 1, 40], 40, 90));
    // Sorted, the same two ends have other rows between them.
    change(&mut t, true, [1, 3, 5, 7, 40, 90], &s);
    assert_eq!(t.picked(2), Some(range));
    let range = t.pick(2, 3, Pick::Extend);
    assert_eq!(range, Some(picked(&[3, 5, 7, 40, 90], 3, 90)));
}
#[test]
fn the_selection_stays_with_its_keys_after_sorting() {
    let s = english();
    let rows = Orders::new(1..=6);
    let chosen = picked(&[2, 5], 5, 5);
    let sort = |down| Some(Sort { column: NAME, down });
    let mut t = window(rows.clone(), chosen.clone(), sort(false));
    fit(&mut t, 8, 0, &s);
    let selected = |t: &Tree| {
        let px = picture(t, &s, 1);
        let n = &t.nodes[&2];
        let body = n.line_height;
        let at = |row: u32| px[((body * (row + 1) + 2) * 301 + 2) as usize];
        let plain = at(7);
        (0..6).filter(|row| at(*row) != plain).collect::<Vec<_>>()
    };
    assert_eq!(selected(&t), [1, 4]);
    let mut t = rebuilt(&mut t, rows.turned(), chosen.clone(), sort(true));
    t.layout(301, t.viewport.h, 1, &s).unwrap();
    assert_eq!(selected(&t), [1, 4]);
    assert_eq!(names(&t, &s)[1], "Order 5");
    change(&mut t, true, [5, 1, 2, 3, 4, 6], &s);
    assert_eq!(selected(&t), [0, 2]);
    assert_eq!(t.picked(2), Some(chosen));
}
#[test]
fn keys_that_went_away_leave_the_selection() {
    let s = english();
    let mut t = window(Orders::new(1..=6), picked(&[2, 3, 5], 3, 2), None);
    fit(&mut t, 8, 0, &s);
    change(&mut t, true, [1, 2, 4, 5, 6], &s);
    let left = Picked {
        lead: None,
        ..picked(&[2, 5], 3, 2)
    };
    assert_eq!(t.picked(2), Some(left));
    // They are gone from what a click gives, too.
    let now = t.pick(2, 6, Pick::Toggle);
    assert_eq!(now, Some(picked(&[2, 5, 6], 6, 6)));
    change(&mut t, true, [1], &s);
    assert_eq!(t.picked(2), Some(Picked::default()));
    assert_eq!(t.picked(1), None);
}
#[test]
fn keys_move_the_lead() {
    let s = english();
    let rows = Orders::new(1..=30);
    let mut t = window(rows.clone(), Picked::default(), None);
    fit(&mut t, 8, 0, &s);
    t.focus(2).unwrap();
    let mut go = |by, how| {
        let picked = t.move_lead(2, by, how).unwrap();
        t.layout(301, t.viewport.h, 1, &s).unwrap();
        // It can always be seen.
        let lead = format!("Order {}", picked.lead.unwrap());
        assert!(names(&t, &s).contains(&lead), "{lead}");
        picked
    };
    // Without a lead, down starts at the first row and up at the last.
    assert_eq!(go(1, Pick::Only), picked(&[1], 1, 1));
    assert_eq!(go(8, Pick::Only), picked(&[9], 9, 9));
    assert_eq!(go(2, Pick::Extend), picked(&[9, 10, 11], 11, 9));
    assert_eq!(go(-3, Pick::Extend), picked(&[8, 9], 8, 9));
    // With Ctrl only the lead moves.
    assert_eq!(go(3, Pick::Toggle), picked(&[8, 9], 11, 9));
    assert_eq!(go(isize::MAX, Pick::Only), picked(&[30], 30, 30));
    assert_eq!(go(1, Pick::Only), picked(&[30], 30, 30));
    assert_eq!(go(isize::MIN, Pick::Only), picked(&[1], 1, 1));
    assert_eq!(go(-1, Pick::Only), picked(&[1], 1, 1));
    let all = go(isize::MAX, Pick::Extend);
    assert_eq!((all.keys.len(), all.anchor), (30, Some(1)));
    assert_eq!(t.rows_in_view(2), Some(8));
    let mut t = window(rows, Picked::default(), None);
    assert_eq!(t.move_lead(2, -1, Pick::Only), Some(picked(&[30], 30, 30)));
    // It was not laid out yet, and still shows the row.
    fit(&mut t, 8, 0, &s);
    assert_eq!(names(&t, &s).last().unwrap(), "Order 30");
    let mut t = window(Orders::new([]), Picked::default(), None);
    assert_eq!(t.move_lead(2, 1, Pick::Only), None);
}
#[test]
fn the_lead_is_framed_whether_it_is_selected_or_not() {
    let s = english();
    let mut t = window(Orders::new(1..=9), picked(&[2], 4, 2), None);
    let outline = sumi_gfx::Color::rgb(s.theme.outline).premultiplied() & 0xffffff;
    for focused in [false, true] {
        if focused {
            t.focus(2).unwrap()
        }
        fit(&mut t, 9, 0, &s);
        let (px, line) = (picture(&t, &s, 1), t.nodes[&2].line_height);
        // In the middle of the upper edge of each row.
        let edge = |row: u32| px[(line * (row + 1) * 301 + 150) as usize] & 0xffffff;
        let framed: Vec<_> = (0..9).filter(|row| edge(*row) == outline).collect();
        assert_eq!(framed, if focused { vec![3] } else { vec![] });
    }
    // A selected row is as dark as the outline, so there it has the colour of the texts.
    t.move_lead(2, -2, Pick::Toggle).unwrap();
    fit(&mut t, 9, 0, &s);
    let (px, line) = (picture(&t, &s, 1), t.nodes[&2].line_height);
    assert_eq!(t.picked(2).unwrap(), picked(&[2], 2, 2));
    let texts = sumi_gfx::Color::rgb(s.theme.title_text).premultiplied() & 0xffffff;
    assert_eq!(px[(line * 2 * 301 + 150) as usize] & 0xffffff, texts);
}
#[test]
fn a_rebuilt_table_places_its_new_columns() {
    let s = english();
    let rows = Orders::new(1..=9);
    let mut old = window(rows.clone(), Picked::default(), None);
    fit(&mut old, 9, 0, &s);
    let mut wide = columns();
    wide[1].width = 120;
    let mut t = window(rows.clone(), Picked::default(), None);
    t.table(2, wide, rows, Picked::default(), None).unwrap();
    t.viewport = old.viewport;
    t.retain_controls(&old);
    t.adopt(&mut old);
    t.layout(301, t.viewport.h, 1, &s).unwrap();
    let places = &t.nodes[&2].table.as_ref().unwrap().places;
    assert_eq!(places[..], [(0, 181), (181, 120)]);
}
#[test]
fn columns_share_the_width() {
    let widths = |wide: u32, columns: Vec<Column>, rows, s: &Snapshot| {
        let mut t = window(Orders::new(1..=rows), Picked::default(), None);
        t.table(2, columns, Orders::new(1..=rows), Picked::default(), None)
            .unwrap();
        t.layout(wide, 200, 1, s).unwrap();
        let n = &t.nodes[&2];
        let columns = &n.table.as_ref().unwrap().places;
        // One after the other without a gap, from where a line starts.
        let mut next = if s.locale.rtl() {
            i64::from(n.rect.w)
        } else {
            0
        };
        for (x, w) in columns {
            if s.locale.rtl() {
                next -= i64::from(*w);
                assert_eq!(i64::from(*x), next);
            } else {
                assert_eq!(i64::from(*x), next);
                next += i64::from(*w);
            }
        }
        let widths: Vec<u32> = columns.iter().map(|(_, w)| *w).collect();
        (widths, n.bar.w)
    };
    let three = || {
        vec![
            column(NAME, "Name", 100, 3, false),
            column(TOTAL, "Total", 60, 0, true),
            column(3, "Town", 40, 1, false),
        ]
    };
    for s in [english(), arabic()] {
        // What is left goes by weight, and a column without one keeps its width.
        assert_eq!(widths(400, three(), 2, &s), (vec![250, 60, 90], 0));
        // The bar takes its room first.
        assert_eq!(
            widths(414, three(), 90, &s).0.iter().sum::<u32>(),
            414 - scrollbar::BAR
        );
        // With too little room, all get narrower alike.
        assert_eq!(widths(100, three(), 2, &s), (vec![50, 30, 20], 0));
        assert_eq!(widths(19, three(), 2, &s).0.iter().sum::<u32>(), 19);
        assert_eq!(widths(400, vec![], 2, &s), (vec![], 0));
        let none = (1..=16).map(|key| column(key, "", 0, 0, false)).collect();
        assert_eq!(widths(400, none, 2, &s), (vec![0; 16], 0));
    }
    let mut t = window(Orders::new(1..=2), Picked::default(), None);
    let mut set = |id, keys: &[Id]| {
        let columns = |keys: &[Id]| {
            keys.iter()
                .map(|key| column(*key, "x", 9, 0, false))
                .collect()
        };
        t.table(id, columns(keys), Orders::new([1]), Picked::default(), None)
    };
    let many: Vec<Id> = (1..=17).collect();
    assert_eq!(set(2, &many[..16]), Ok(()));
    assert_eq!(set(2, &many), Err(Error::Limit));
    assert_eq!(set(1, &many[..2]), Err(Error::Invalid));
    assert_eq!(set(9, &many[..2]), Err(Error::Identity));
    // One without a key, and two with the same one.
    assert_eq!(set(2, &[1, 0]), Err(Error::Invalid));
    assert_eq!(set(2, &[1, 2, 1]), Err(Error::Invalid));
}
/// The pixels of a column from a row on that are not paper, as the first and the last x.
fn ink(t: &Tree, px: &[u32], column: usize, row: u32) -> (i32, i32) {
    let n = &t.nodes[&2];
    let (x, w) = n.table.as_ref().unwrap().places[column];
    let top = n.line_height * (row + 1);
    let paper = px[((top + 1) * t.viewport.w + x as u32 + 2) as usize];
    let inside = (x + 1..x + w as i32 - 1).filter(|x| {
        (top + 1..top + n.line_height - 1)
            .any(|y| px[(y * t.viewport.w) as usize + *x as usize] != paper)
    });
    let inside: Vec<_> = inside.collect();
    (inside[0] - x, x + w as i32 - inside[inside.len() - 1])
}
#[test]
fn numbers_align_at_the_end_also_right_to_left() {
    for s in [english(), arabic()] {
        let rows = Orders::new([1, 1_000]);
        let mut t = window(rows, Picked::default(), None);
        t.layout(400, 200, 1, &s).unwrap();
        let px = picture(&t, &s, 1);
        let gap = i32::from(s.theme.spacing);
        for row in [0, 1] {
            // The space to the left and to the right of what is in the column.
            let (name, total) = (ink(&t, &px, 0, row), ink(&t, &px, 1, row));
            let near = |space: i32| (gap..gap + 4).contains(&space);
            if s.locale.rtl() {
                assert!(near(name.1) && !near(name.0), "{name:?}");
                assert!(near(total.0) && !near(total.1), "{total:?}");
            } else {
                assert!(near(name.0) && !near(name.1), "{name:?}");
                assert!(near(total.1) && !near(total.0), "{total:?}");
            }
        }
    }
}
#[test]
fn texts_that_do_not_fit_end_in_dots() {
    let s = english();
    for scale in [1, 2] {
        let long = "漢字 A long name with an e\u{301} and 👩‍🔬 in it ".repeat(20);
        let rows = vec![(1, vec![long.clone(), "7".into()])];
        let rows = Orders::with(rows, Version::new());
        let mut t = window(rows, Picked::default(), None);
        let mut last = usize::MAX;
        for wide in [400, 300, 200, 150, 90, 40, 20, 5, 1] {
            t.layout(wide, 100, scale, &s).unwrap();
            picture(&t, &s, scale);
            let drawn = t.drawn();
            let name = drawn.iter().find(|text| text.starts_with('漢'));
            let len = name.map_or(0, |name| {
                let start = name.strip_suffix('…').unwrap();
                // No letter is cut in two.
                let rest = long.strip_prefix(start).unwrap();
                assert!(!rest.starts_with(['\u{301}', '\u{200d}']), "{name}");
                assert!(!start.ends_with(['\u{200d}', ' ']), "{name}");
                name.len()
            });
            assert!(len < last || len == 0, "{wide}: {len}");
            last = len;
            assert!(wide < 90 || drawn.contains(&"7".to_owned()));
            // Of the long text no more is kept than could be seen.
            let known = t.texts.borrow().known_texts();
            let letters = known.iter().flatten().map(|text| text.chars().count());
            assert!(letters.max().unwrap() <= 5 + 2 * (wide * u32::from(scale)) as usize);
        }
        assert_eq!(last, 0);
    }
}
#[test]
fn odd_characters_in_a_cell_do_not_close_the_window() {
    let s = english();
    let odd = "a\nb\0\u{85}\u{202e}c\u{2066}\u{200f}\u{61c}\u{2028}";
    // Longer than a line of text may be, with letters of one to four bytes, and nothing at all.
    let long = "aé漢𝄞".repeat(100_000);
    let rows = vec![
        (1, vec![odd.into(), "\t".into()]),
        (
            2,
            vec![long.clone(), "\u{301}".repeat(5_000), "extra".into()],
        ),
        (3, vec![]),
    ];
    let rows = Orders::with(rows, Version::new());
    let mut columns = columns();
    columns[0].name = "Na\u{202e}me\n".into();
    columns[1].name = "é".repeat(100);
    let mut t = window(rows.clone(), Picked::default(), None);
    t.table(2, columns, rows, Picked::default(), None).unwrap();
    for wide in [5_000, 301, 20] {
        for scale in [1, 2] {
            t.layout(wide, 120, scale, &s).unwrap();
            picture(&t, &s, scale);
        }
    }
    t.layout(16_000, 120, 1, &s).unwrap();
    picture(&t, &s, 1);
    let drawn = t.drawn();
    let clean = "a\u{fffd}b\u{fffd}\u{fffd}\u{fffd}c\u{fffd}\u{fffd}\u{fffd}\u{fffd}";
    for text in ["Na\u{fffd}me\u{fffd}", clean, "\u{fffd}"] {
        assert!(drawn.contains(&text.to_owned()), "{text} in {drawn:?}");
    }
    let table = t.nodes[&2].table.as_ref().unwrap();
    assert_eq!(table.columns[1].name, "é".repeat(32));
    let shown = table.shown.as_ref().unwrap();
    let cells = |row: usize| &shown[row].cells;
    // At 1,024 bytes, or before a letter that would go over that.
    assert_eq!(cells(1)[0].len(), 1_023);
    assert!(long.starts_with(&cells(1)[0]));
    assert_eq!(cells(1).len(), 2);
    assert_eq!(cells(1)[1].len(), 1_024);
    assert_eq!(shown[1].more, (long.len() - 1_023 + 10_000 - 1_024) as u64);
    assert_eq!(cells(2), &["", ""]);
    // What takes the place of a character is longer, and may not go over that either.
    assert_eq!(clean_len("\0".repeat(1_024)), (1_023, 1_024 - 341));
}
fn clean_len(text: String) -> (usize, u64) {
    let rows = Orders::with(vec![(1, vec![text])], Version::new());
    let mut t = window(rows, Picked::default(), None);
    t.layout(301, 120, 1, &english()).unwrap();
    let row = &t.nodes[&2].table.as_ref().unwrap().shown.as_ref().unwrap()[0];
    (row.cells[0].len(), row.more)
}
#[test]
fn an_empty_table_draws_its_header() {
    for s in [english(), arabic()] {
        let sort = Some(Sort {
            column: TOTAL,
            down: true,
        });
        let mut t = window(Orders::new([]), Picked::default(), sort);
        t.layout(301, 160, 1, &s).unwrap();
        let sorted = picture(&t, &s, 1);
        assert_eq!(t.drawn(), ["Name", "Total"]);
        assert_eq!(t.nodes[&2].bar, EMPTY);
        // The mark of the sorted column is in the header, and another one if it is turned.
        let mut pictures = vec![sorted];
        for sort in [
            None,
            Some(Sort {
                column: TOTAL,
                down: false,
            }),
        ] {
            t.table(2, columns(), Orders::new([]), Picked::default(), sort)
                .unwrap();
            t.layout(301, 160, 1, &s).unwrap();
            pictures.push(picture(&t, &s, 1));
        }
        let header = (t.nodes[&2].line_height * 301) as usize;
        let (x, w) = t.nodes[&2].table.as_ref().unwrap().places[1];
        // It is behind the name, which is at the end of the column.
        let marked = (0..header).filter(|i| pictures[0][*i] != pictures[2][*i]);
        let mut places = marked.map(|i| (i % 301) as i32 - x);
        assert!(places.all(|at| (at > w as i32 / 2) != s.locale.rtl()));
        for (a, b) in [(0, 1), (0, 2), (1, 2)] {
            let changed = (0..pictures[a].len()).filter(|i| pictures[a][*i] != pictures[b][*i]);
            let changed: Vec<_> = changed.collect();
            assert!(!changed.is_empty());
            for i in changed {
                assert!(i < header);
                assert!((x..x + w as i32).contains(&((i % 301) as i32)));
            }
        }
        // A column that is not there is not sorted, and no reason to fall over.
        let sort = Some(Sort {
            column: 7,
            down: false,
        });
        t.table(2, columns(), Orders::new([]), Picked::default(), sort)
            .unwrap();
        t.layout(301, 160, 1, &s).unwrap();
        assert!(picture(&t, &s, 1) == pictures[1]);
    }
    // Before it was given anything.
    let mut t = Tree::new(1, Kind::Column).unwrap();
    t.add(1, Node::new(2, Kind::Table).grow(1)).unwrap();
    t.layout(301, 160, 1, &english()).unwrap();
    picture(&t, &english(), 1);
    assert_eq!(t.pick(2, 1, Pick::Only), None);
    assert!(!t.wheel(20, 60, 1));
}
#[test]
fn the_wheel_the_bar_and_the_end_work_as_in_a_scroll_area() {
    for s in [english(), arabic()] {
        let mut t = window(Orders::new(1..=100), Picked::default(), None);
        fit(&mut t, 8, 7, &s);
        let high = t.viewport.h;
        let again = |t: &mut Tree| t.layout(301, high, 1, &s).unwrap();
        let line = t.nodes[&2].line_height;
        let bar = t.nodes[&2].bar;
        // It is beside the rows and below the header.
        assert_eq!((bar.y as u32, bar.h), (line, high - line));
        assert_eq!(bar.x == 0, s.locale.rtl());
        assert!(t.wheel(20, 60, 3));
        again(&mut t);
        assert_eq!(names(&t, &s)[0], "Order 4");
        t.press(bar.x + 3, bar.y + bar.h as i32 - 2);
        again(&mut t);
        // A page, with one row of the page before.
        assert_eq!(t.nodes[&2].scroll, 3 * line + 7 * line + 7);
        let handle = t.nodes[&2].handle();
        t.press(handle.x + 3, handle.y + 3);
        assert_eq!(t.dragging(), Some(2));
        t.drag(handle.x + 3, 5_000);
        again(&mut t);
        assert_eq!(names(&t, &s).last().unwrap(), "Order 100");
        assert_eq!(t.nodes[&2].scroll, 100 * line - (8 * line + 7));
        assert!(!t.wheel(20, 60, 1));
        t.release(0, 0);
        // Keys that move only a view are not for a table.
        t.focus(2).unwrap();
        assert!(!t.step(Step::Pages(-1)));
        assert!(t.wheel(20, 60, -1_000));
        again(&mut t);
        assert_eq!(t.nodes[&2].scroll, 0);
        // The frame of the focus is there, also with a bar.
        let (with, r) = (picture(&t, &s, 1), t.nodes[&2].rect);
        let corner = ((r.h - 1) * 301 + 150) as usize;
        let outline = sumi_gfx::Color::rgb(s.theme.outline).premultiplied();
        assert_eq!(with[corner] & 0xffffff, outline & 0xffffff);
    }
}
/// A table of the orders from 100 on, whose first row on screen is the third one, and only in part.
fn scrolled(s: &Snapshot) -> Tree {
    let mut t = window(Orders::new(100..200), Picked::default(), None);
    fit(&mut t, 8, 5, s);
    let handle = t.nodes[&2].handle();
    t.press(handle.x + 3, handle.y + 3);
    t.drag(handle.x + 3, handle.y + 3 + 9);
    t.release(0, 0);
    again(&mut t, s);
    assert!(top(&t, s).1 > 0);
    t
}
/// The first row on screen, and how much of it is above the view.
fn top(t: &Tree, s: &Snapshot) -> (Id, u32) {
    names(t, s);
    let n = &t.nodes[&2];
    let row = t.row_at(2, 20, n.rect.y + n.line_height as i32).unwrap();
    (row, n.scroll % n.line_height)
}
#[test]
fn rows_that_come_or_go_beside_the_view_do_not_move_it() {
    let s = english();
    for rebuild in [false, true] {
        let mut t = scrolled(&s);
        let was = top(&t, &s);
        let first = was.0;
        for keys in [50..200, first - 1..200, first - 1..500, first..500] {
            change(&mut t, rebuild, keys.clone(), &s);
            assert_eq!(top(&t, &s), was, "{keys:?}");
        }
        // The wheel in the same moment moves it on from there.
        t.wheel(20, 60, 1);
        change(&mut t, rebuild, 20..500, &s);
        assert_eq!(top(&t, &s), (first + 1, was.1));
        // It was given other rows, the same ones again and others before a layout.
        let rows = Orders::new(10..500);
        for rows in [rows.clone(), rows, Orders::new(5..500)] {
            t.table(2, columns(), rows, Picked::default(), None)
                .unwrap();
        }
        again(&mut t, &s);
        assert_eq!(top(&t, &s), (first + 1, was.1));
    }
}
#[test]
fn at_the_top_a_new_first_row_shows() {
    let s = english();
    for rebuild in [false, true] {
        let mut t = window(Orders::new(100..200), Picked::default(), None);
        fit(&mut t, 8, 5, &s);
        assert_eq!(change(&mut t, rebuild, 90..200, &s), "Order 90");
    }
}
#[test]
fn rows_in_view_that_go_leave_the_others_where_they_are() {
    let s = english();
    for rebuild in [false, true] {
        let mut t = scrolled(&s);
        let first = top(&t, &s).0;
        let without = |gone: std::ops::Range<Id>| (20..500).filter(move |key| !gone.contains(key));
        change(&mut t, rebuild, without(first..first + 3), &s);
        assert_eq!(names(&t, &s)[3], format!("Order {}", first + 3));
        // All of them go, such as deleted files. It does not jump away from there.
        let gone = first - 3..first + 30;
        let after = format!("Order {}", gone.end);
        assert_eq!(change(&mut t, rebuild, without(gone), &s), after);
        // The one above and what was below them go too.
        change(&mut t, rebuild, 20..60, &s);
        assert_eq!(names(&t, &s).last().unwrap(), "Order 59");
    }
}
#[test]
fn another_folder_starts_at_the_top() {
    let s = english();
    for rebuild in [false, true] {
        let mut t = scrolled(&s);
        assert_eq!(change(&mut t, rebuild, 1_000..2_000, &s), "Order 1000");
        // From the end of this one to another, and to one with less in it.
        assert!(t.wheel(20, 60, 2_000));
        again(&mut t, &s);
        assert_eq!(change(&mut t, rebuild, 3_000..4_000, &s), "Order 3000");
        change(&mut t, rebuild, 1_000..2_000, &s);
        assert!(t.wheel(20, 60, 2_000));
        again(&mut t, &s);
        assert_eq!(change(&mut t, rebuild, 1_995..2_000, &s), "Order 1995");
        assert_eq!(names(&t, &s).len(), 5);
        assert_eq!(t.nodes[&2].bar, EMPTY);
    }
}
#[test]
fn after_sorting_a_lead_that_was_in_view_still_is() {
    let s = english();
    let sort = |down| Some(Sort { column: NAME, down });
    for lead in [12, 50] {
        let rows = Orders::new(1..=100);
        let mut t = window(rows.clone(), picked(&[lead], lead, lead), sort(false));
        fit(&mut t, 8, 0, &s);
        t.wheel(20, 60, 9);
        t.layout(301, t.viewport.h, 1, &s).unwrap();
        assert_eq!(names(&t, &s)[0], "Order 10");
        // Another event of the same batch comes first, and Kami lays out for it.
        t.invalidate(2);
        again(&mut t, &s);
        let chosen = picked(&[lead], lead, lead);
        let mut t = rebuilt(&mut t, rows.turned(), chosen, sort(true));
        again(&mut t, &s);
        let now = names(&t, &s);
        if lead == 12 {
            assert!(now.contains(&"Order 12".to_owned()), "{now:?}");
        } else {
            // Nor does it follow the row that was on top.
            assert_eq!(now[0], "Order 91");
        }
    }
    // A row that the app wants to show goes before the lead.
    let rows = Orders::new(1..=100);
    let mut t = window(rows.clone(), picked(&[2], 2, 2), sort(false));
    fit(&mut t, 8, 0, &s);
    let mut next = window(rows.turned(), picked(&[2], 2, 2), sort(true));
    next.viewport = t.viewport;
    assert!(next.reveal_row(2, 60));
    next.retain_controls(&t);
    next.adopt(&mut t);
    again(&mut next, &s);
    assert!(names(&next, &s).contains(&"Order 60".to_owned()));
}
#[test]
fn a_table_that_is_out_of_sight_keeps_its_place_too() {
    let s = english();
    let mut t = Tree::new(1, Kind::Column).unwrap();
    t.add(1, Node::new(3, Kind::Scroll).grow(1)).unwrap();
    t.add(3, Node::new(2, Kind::Table)).unwrap();
    t.add(3, Node::new(4, Kind::Canvas).min(9, 900)).unwrap();
    let give = |t: &mut Tree, keys| {
        t.table(2, columns(), Orders::new(keys), Picked::default(), None)
            .unwrap()
    };
    give(&mut t, 100..200);
    let again = |t: &mut Tree| t.layout(301, 300, 1, &s).unwrap();
    again(&mut t);
    assert!(t.wheel(20, 60, 20));
    again(&mut t);
    assert_eq!(names(&t, &s)[0], "Order 120");
    // The area around it scrolls it away, and it lets go of its texts.
    t.scroll(3, 800).unwrap();
    again(&mut t);
    let shown = |t: &Tree| {
        t.nodes[&2]
            .table
            .as_ref()
            .unwrap()
            .shown
            .as_ref()
            .unwrap()
            .len()
    };
    assert_eq!((shown(&t), t.nodes[&2].clip), (0, EMPTY));
    // Ten rows come above it. More layouts do not move it again.
    give(&mut t, 90..200);
    again(&mut t);
    for wide in [299, 300] {
        t.layout(wide, 300, 1, &s).unwrap()
    }
    t.scroll(3, -800).unwrap();
    again(&mut t);
    assert_eq!(names(&t, &s)[0], "Order 120");
    // The same if it is hidden for a while.
    assert!(shown(&t) > 0);
    t.show(2, false).unwrap();
    again(&mut t);
    assert_eq!(shown(&t), 0);
    give(&mut t, 80..200);
    again(&mut t);
    t.show(2, true).unwrap();
    again(&mut t);
    assert_eq!(names(&t, &s)[0], "Order 120");
    // Far from its lead, it is still the table that Tab brings into view.
    t.focus(2).unwrap();
    t.move_lead(2, isize::MAX, Pick::Only).unwrap();
    again(&mut t);
    assert!(t.wheel(20, 60, -1_000));
    again(&mut t);
    t.scroll(3, 800).unwrap();
    again(&mut t);
    t.reveal(2);
    again(&mut t);
    assert_eq!(t.nodes[&2].clip, t.nodes[&2].rect);
}
#[test]
fn a_row_is_brought_into_view() {
    let s = english();
    let rows = Orders::new(1..=500);
    // Before the first layout, as when a folder opens with something selected.
    let mut t = window(rows.clone(), picked(&[300], 300, 300), None);
    assert!(t.reveal_row(2, 300));
    assert!(!t.reveal_row(2, 501));
    assert!(!t.reveal_row(1, 300));
    let high = 200;
    t.layout(301, high, 1, &s).unwrap();
    assert!(names(&t, &s).contains(&"Order 300".to_owned()));
    // What is in view does not move.
    let before = t.nodes[&2].scroll;
    assert!(t.reveal_row(2, 299));
    t.layout(301, high, 1, &s).unwrap();
    assert_eq!(t.nodes[&2].scroll, before);
    // Up it comes to the top, whole, below the one before it.
    assert!(t.reveal_row(2, 40));
    // The app may give its rows again before the next layout.
    let mut t = rebuilt(&mut t, rows.clone(), Picked::default(), None);
    t.layout(301, high, 1, &s).unwrap();
    assert_eq!(t.nodes[&2].scroll, 38 * t.nodes[&2].line_height);
    // The next window can ask for it itself, and a later wish wins.
    let mut next = window(rows.clone(), Picked::default(), None);
    next.viewport = t.viewport;
    assert!(t.reveal_row(2, 10) && next.reveal_row(2, 200));
    next.retain_controls(&t);
    next.adopt(&mut t);
    let mut t = next;
    t.layout(301, high, 1, &s).unwrap();
    assert!(names(&t, &s).contains(&"Order 200".to_owned()));
    // Rows that are given again before the first layout do not undo it.
    let mut first = window(rows.clone(), Picked::default(), None);
    assert!(first.reveal_row(2, 300));
    first
        .table(2, columns(), rows.clone(), Picked::default(), None)
        .unwrap();
    first.layout(301, high, 1, &s).unwrap();
    assert!(names(&first, &s).contains(&"Order 300".to_owned()));
    // Also in a window that has no room for a row yet.
    assert!(t.reveal_row(2, 400));
    t.layout(301, 3, 1, &s).unwrap();
    t.layout(301, high, 1, &s).unwrap();
    assert!(names(&t, &s).contains(&"Order 400".to_owned()));
    // An area around it scrolls as well.
    let mut t = Tree::new(1, Kind::Scroll).unwrap();
    t.add(1, Node::new(3, Kind::Canvas).min(10, 900)).unwrap();
    t.add(1, Node::new(2, Kind::Table)).unwrap();
    t.table(2, columns(), rows.clone(), Picked::default(), None)
        .unwrap();
    t.layout(301, 160, 1, &s).unwrap();
    rows.asked.set(0);
    t.wheel(20, 60, 1);
    t.layout(301, 160, 1, &s).unwrap();
    // Out of sight it asks for nothing.
    assert_eq!(rows.asked.get(), 0);
    t.focus(2).unwrap();
    t.move_lead(2, 200, Pick::Only).unwrap();
    t.layout(301, 160, 1, &s).unwrap();
    assert!(names(&t, &s).contains(&"Order 200".to_owned()));
}
/// Which rows are there: the first and the last in view, by their keys.
fn ends(t: &Tree, s: &Snapshot) -> (Id, Id) {
    let names = names(t, s);
    let key = |name: Option<&String>| name.unwrap()[6..].parse().unwrap();
    (key(names.first()), key(names.last()))
}
#[test]
fn a_row_that_comes_into_view_does_not_stand_at_the_edge() {
    let s = english();
    let rows = Orders::new(1..=100);
    for (whole, more) in [(3, 0), (8, 0), (8, 7)] {
        let mut t = window(rows.clone(), Picked::default(), None);
        fit(&mut t, whole, more, &s);
        t.focus(2).unwrap();
        // By keys, one after the other and far.
        let steps = [
            vec![1; 30],
            vec![-1; 30],
            vec![50, -40, isize::MAX, isize::MIN],
        ];
        for by in steps.concat() {
            let at = t.move_lead(2, by, Pick::Only).unwrap().lead.unwrap();
            // The areas around are told the place where it will be.
            let told = t.nodes[&2].scroll;
            again(&mut t, &s);
            assert_eq!(t.nodes[&2].scroll, told, "{at}");
            let n = &t.nodes[&2];
            let (top, end) = (n.row_place(at as usize - 1).y, n.line_height as i32);
            let body = n.body();
            let above = (top - body.y) / end;
            let below = (body.y + body.h as i32 - top) / end - 1;
            assert!(above >= 1 || at == 1, "{at}: {above} above");
            assert!(below >= 1 || at == 100, "{at}: {below} below");
        }
        // At the first and the last nothing is left empty.
        assert_eq!(ends(&t, &s).0, 1);
        t.move_lead(2, isize::MAX, Pick::Only).unwrap();
        again(&mut t, &s);
        assert_eq!(
            (ends(&t, &s).1, t.nodes[&2].scroll),
            (100, t.nodes[&2].overflow)
        );
    }
    // The app shows one, and a row that was in view is followed after sorting.
    let sort = |down| Some(Sort { column: NAME, down });
    let mut t = window(rows.clone(), picked(&[3], 3, 3), sort(false));
    fit(&mut t, 8, 0, &s);
    assert!(t.reveal_row(2, 60));
    again(&mut t, &s);
    assert_eq!(ends(&t, &s), (54, 61));
    assert!(t.reveal_row(2, 1));
    again(&mut t, &s);
    let mut t = rebuilt(&mut t, rows.turned(), picked(&[3], 3, 3), sort(true));
    again(&mut t, &s);
    assert_eq!(ends(&t, &s), (9, 2));
}
/// Else the second click of two would be for another row.
#[test]
fn a_click_moves_the_view_only_as_far_as_it_must() {
    let s = english();
    let mut t = window(Orders::new(1..=100), Picked::default(), None);
    fit(&mut t, 8, 0, &s);
    t.wheel(20, 60, 9);
    again(&mut t, &s);
    assert_eq!(ends(&t, &s), (10, 17));
    for (nth, key) in [(7, 17), (0, 10)] {
        for _ in 0..2 {
            assert_eq!(click(&mut t, nth, Pick::Only), picked(&[key], key, key));
            assert_eq!(ends(&t, &s), (10, 17));
        }
    }
}
#[test]
fn a_low_view_shows_its_rows_whole() {
    let s = english();
    for lines in 1..=2 {
        let mut t = window(Orders::new(1..=50), Picked::default(), None);
        fit(&mut t, lines, 0, &s);
        for (by, leads) in [
            (1, (1..=50).collect::<Vec<_>>()),
            (-1, (1..50).rev().collect()),
        ] {
            for lead in leads {
                t.move_lead(2, by, Pick::Only).unwrap();
                again(&mut t, &s);
                assert_eq!(t.nodes[&2].scroll % t.nodes[&2].line_height, 0, "{lead}");
                assert!(names(&t, &s).contains(&format!("Order {lead}")));
            }
        }
    }
}
/// There is no room for the rows beside it, so one that is in view stays where it is.
#[test]
fn a_low_view_stays_where_it_is_for_a_row_that_it_shows() {
    let s = english();
    for more in [0, 7] {
        let mut t = window(Orders::new(1..=50), picked(&[20], 20, 20), None);
        fit(&mut t, 2, more, &s);
        assert!(t.reveal_row(2, 20));
        again(&mut t, &s);
        let scroll = t.nodes[&2].scroll;
        for by in [-1, 1] {
            t.move_lead(2, by, Pick::Only).unwrap();
            again(&mut t, &s);
            assert_eq!(t.nodes[&2].scroll, scroll, "{by} with {more}");
        }
    }
}
#[test]
fn a_low_window_still_shows_the_end_of_a_table() {
    let s = english();
    let mut t = window(Orders::new(1..=50), Picked::default(), None);
    // Room for the header and two rows, which is less than a table asks for that does not grow.
    fit(&mut t, 2, 0, &s);
    assert_eq!(t.nodes[&2].rect.h, t.viewport.h);
    t.move_lead(2, isize::MAX, Pick::Only).unwrap();
    t.layout(301, t.viewport.h, 1, &s).unwrap();
    assert_eq!(names(&t, &s), ["Order 49", "Order 50"]);
    let mut alone = Tree::new(1, Kind::Column).unwrap();
    alone.add(1, Node::new(2, Kind::Table)).unwrap();
    for (rows, lines) in [(3, 4), (50, 9)] {
        let rows = Orders::new(1..=rows);
        alone
            .table(2, columns(), rows, Picked::default(), None)
            .unwrap();
        alone.layout(301, 900, 1, &s).unwrap();
        let n = &alone.nodes[&2];
        assert_eq!(n.rect.h, lines * n.line_height);
    }
}
#[test]
fn everything_can_be_called_before_a_layout() {
    let s = english();
    let all = |t: &mut Tree| {
        assert_eq!(t.table_at(2, 20, 60), None);
        assert_eq!(t.hit(20, 60), None);
        assert!(t.rows_in_view(2).unwrap() > 0);
        t.wheel(20, 60, 3);
        assert!(t.scroll(2, 3).is_err());
        t.focus(2).unwrap();
        t.reveal(2);
        assert!(t.reveal_row(2, 40));
        assert!(t.pick(2, 31, Pick::Extend).is_some());
        assert!(t.move_lead(2, 5, Pick::Only).is_some());
    };
    let mut t = window(Orders::new(1..=50), Picked::default(), None);
    all(&mut t);
    fit(&mut t, 8, 0, &s);
    assert!(names(&t, &s).contains(&"Order 36".to_owned()));
    // The next window has other rows, so nothing of the last layout is kept but the bar.
    let mut t = rebuilt(&mut t, Orders::new(1..=51), Picked::default(), None);
    all(&mut t);
    fit(&mut t, 8, 0, &s);
    assert!(names(&t, &s).contains(&"Order 36".to_owned()));
    // Of a key and then the bar, both before a layout, the bar is the later wish.
    let handle = t.nodes[&2].handle();
    t.press(handle.x + 2, handle.y + 2);
    t.move_lead(2, isize::MIN, Pick::Only).unwrap();
    t.drag(handle.x + 2, 5_000);
    t.layout(301, t.viewport.h, 1, &s).unwrap();
    assert_eq!(names(&t, &s).last().unwrap(), "Order 51");
}
#[test]
fn another_size_of_text_keeps_the_first_row() {
    let mut a = Appearance::new(1);
    let rows = Orders::new(1..=5_000);
    let mut t = window(rows.clone(), Picked::default(), None);
    t.layout(301, 160, 1, &a.snapshot()).unwrap();
    t.wheel(20, 60, 3_000);
    t.layout(301, 160, 1, &a.snapshot()).unwrap();
    let first = names(&t, &a.snapshot())[0].clone();
    assert_eq!(first, "Order 3001");
    for (revision, change) in [(2, "font=18"), (3, "font=12\nspacing=3"), (4, "")] {
        a.update(1, revision, change).unwrap();
        t.layout(301, 160, 1, &a.snapshot()).unwrap();
        assert_eq!(names(&t, &a.snapshot())[0], first, "{change}");
    }
    // A change of the window in the same moment.
    a.update(1, 5, "font=18").unwrap();
    let mut t = rebuilt(&mut t, rows, Picked::default(), None);
    t.layout(301, 160, 1, &a.snapshot()).unwrap();
    assert_eq!(names(&t, &a.snapshot())[0], first);
}
/// It changes under the table, and says something else each time.
struct Liar {
    dice: RefCell<Dice>,
}
impl Liar {
    fn number(&self) -> usize {
        let mut dice = self.dice.borrow_mut();
        let some = dice.below(40);
        dice.one(&[0, 1, some, some, 5_000, usize::MAX])
    }
}
impl Rows for Liar {
    fn len(&self) -> usize {
        // A range over the most rows there can be takes a second, so not that many here.
        match self.number() {
            usize::MAX => 9_000,
            len => len,
        }
    }
    fn version(&self) -> Version {
        Version::new()
    }
    fn row(&self, at: usize) -> RowData {
        let cells = (0..self.number().min(20)).map(|i| "x\n漢".repeat((at + i) % 700));
        RowData {
            cells: (self.number() as Id % 5..).zip(cells).collect(),
            thing: None,
        }
    }
    fn key(&self, _: usize) -> Id {
        self.number() as Id % 5
    }
}
#[test]
fn rows_that_are_wrong_do_no_harm() {
    let dice = &mut Dice(0xbad);
    let liar: Rc<dyn Rows> = Rc::new(Liar {
        dice: RefCell::new(Dice(0x1ce)),
    });
    let build = |rows: Rc<dyn Rows>, picked: Picked, sort| {
        let mut t = Tree::new(1, Kind::Row).unwrap();
        for id in [3, 2, 4] {
            let kind = if id == 2 { Kind::Table } else { Kind::Canvas };
            t.add(1, Node::new(id, kind).min(50, 0).grow((id == 2) as u8))
                .unwrap();
        }
        t.table(2, columns(), rows, picked, sort).unwrap();
        t
    };
    let mut t = build(liar.clone(), Picked::default(), None);
    for step in 0..2_000 {
        let s = if step / 50 % 2 == 0 {
            english()
        } else {
            arabic()
        };
        let how = dice.one(&[Pick::Only, Pick::Toggle, Pick::Extend]);
        let far = dice.one(&[1, -1, 30, isize::MAX, isize::MIN]);
        match dice.below(9) {
            0 => drop(t.pick(2, dice.below(6) as Id, how)),
            1 => drop(t.move_lead(2, far, how)),
            2 => drop(t.reveal_row(2, dice.below(6) as Id)),
            3 => drop(t.wheel(100, 80, dice.below(40) as i32 - 20)),
            4 => t.press(240, dice.below(160) as i32),
            5 => t.drag(240, dice.below(160) as i32),
            6 => drop(t.picked(2)),
            7 => t.reveal(2),
            _ => {
                let picked = t.picked(2).unwrap();
                // The same one again, or one that is given anew.
                let liar = if dice.below(2) == 0 {
                    liar.clone()
                } else {
                    Rc::new(Liar {
                        dice: RefCell::new(Dice(step as u64 + 1)),
                    })
                };
                let sort = Some(Sort {
                    column: dice.below(4) as Id,
                    down: false,
                });
                let mut next = build(liar, picked, sort);
                next.retain_controls(&t);
                next.adopt(&mut t);
                t = next
            }
        }
        let high = dice.one(&[160, 160, 100, 20, 1]);
        t.layout(301, high, 1, &s).unwrap();
        let px = picture(&t, &s, 1);
        // Beside the table is what is there without it.
        let mut empty = build(Orders::new([]), Picked::default(), None);
        empty.layout(301, high, 1, &s).unwrap();
        let (r, without) = (t.nodes[&2].clip, picture(&empty, &s, 1));
        assert_eq!(empty.nodes[&2].clip, r);
        for (i, (a, b)) in px.iter().zip(&without).enumerate() {
            let (x, y) = (i as i32 % 301, i as i32 / 301);
            assert!(a == b || contains(r, x, y), "step {step}: {x} {y}");
        }
    }
}
#[test]
fn rows_that_shrank_and_are_given_again_are_not_read_past_their_end() {
    struct Shrinks(Cell<usize>, Version);
    impl Rows for Shrinks {
        fn len(&self) -> usize {
            self.0.get()
        }
        fn version(&self) -> Version {
            self.1
        }
        fn row(&self, at: usize) -> RowData {
            assert!(at < self.0.get(), "there is no row {at}");
            RowData::default()
        }
        fn key(&self, at: usize) -> Id {
            assert!(at < self.0.get(), "there is no row {at}");
            at as Id
        }
    }
    let s = english();
    let rows = Rc::new(Shrinks(Cell::new(50), Version::new()));
    let mut t = window(rows.clone(), picked(&[7, 40], 40, 40), None);
    fit(&mut t, 8, 0, &s);
    assert_eq!(t.picked(2), Some(picked(&[7, 40], 40, 40)));
    rows.0.set(10);
    let mut t = rebuilt(&mut t, rows, picked(&[7, 40], 40, 40), None);
    again(&mut t, &s);
    assert_eq!(t.picked(2).unwrap().keys, [7].into());
    assert_eq!(t.pick(2, 40, Pick::Extend), None);
    assert_eq!(t.move_lead(2, 90, Pick::Only), Some(picked(&[9], 9, 9)));
}
#[test]
fn more_rows_than_can_be_reached_are_cut_and_not_waited_for() {
    /// Says that there are as many rows as there are numbers.
    struct Endless(OnceCell<Version>);
    impl Rows for Endless {
        fn len(&self) -> usize {
            usize::MAX
        }
        fn version(&self) -> Version {
            *self.0.get_or_init(Version::new)
        }
        fn row(&self, at: usize) -> RowData {
            RowData {
                cells: vec![(NAME, format!("Order {at}"))],
                ..RowData::default()
            }
        }
        fn key(&self, at: usize) -> Id {
            at as Id
        }
    }
    let s = english();
    let mut t = window(Rc::new(Endless(OnceCell::new())), Picked::default(), None);
    fit(&mut t, 8, 0, &s);
    let last = ROWS as Id - 1;
    let end = t.move_lead(2, isize::MAX, Pick::Only);
    assert_eq!(end, Some(picked(&[last], last, last)));
    t.layout(301, t.viewport.h, 1, &s).unwrap();
    assert_eq!(names(&t, &s).last(), Some(&format!("Order {last}")));
    assert_eq!(t.pick(2, ROWS as Id, Pick::Only), None);
    // Of all of them only the keys are read.
    let all = t.move_lead(2, isize::MIN, Pick::Extend).unwrap();
    assert_eq!(all.keys.len(), ROWS);
}
/// Click where the last picture shows this order. Kami lays out before.
fn click_order(t: &mut Tree, s: &Snapshot, key: Id, how: Pick) -> Option<Picked> {
    let line = t.nodes[&2].line_height as i32;
    let mut drawn = t.drawn();
    drawn.retain(|text| text.starts_with("Order"));
    let nth = drawn.iter().position(|n| *n == format!("Order {key}"));
    let y = line * (nth.unwrap() as i32 + 1) + line / 2;
    again(t, s);
    match t.table_at(2, 20, y)? {
        Spot::Row(key) => t.pick(2, key, how),
        spot => panic!("{spot:?}"),
    }
}
#[test]
fn a_click_is_for_the_row_that_is_shown() {
    let s = english();
    let keys = |keys: &mut dyn Iterator<Item = Id>| -> Vec<Id> { keys.collect() };
    // Rows 10 and on are in view. After the change comes a layout, and then the click.
    for (what, rows, there) in [
        ("above", keys(&mut (0..=50)), true),
        ("sorted", keys(&mut (1..=50).rev()), true),
        ("gone", keys(&mut (1..=50).filter(|key| *key != 13)), false),
        ("another folder", keys(&mut (100..200)), false),
    ] {
        for rebuild in [false, true] {
            let mut t = window(Orders::new(1..=50), Picked::default(), None);
            fit(&mut t, 8, 0, &s);
            assert!(t.wheel(20, 60, 9));
            again(&mut t, &s);
            names(&t, &s);
            let new = Orders::new(rows.iter().copied());
            if rebuild {
                t = rebuilt(&mut t, new, Picked::default(), None)
            } else {
                t.table(2, columns(), new, Picked::default(), None).unwrap()
            }
            again(&mut t, &s);
            // What was painted last is not of the new rows yet.
            let line = t.nodes[&2].line_height as i32;
            let spot = t.table_at(2, 20, line * 4 + 2);
            assert_eq!(spot, there.then_some(Spot::Row(13)), "{what} {rebuild}");
            assert_eq!(t.row_at(2, 20, line * 4 + 2), there.then_some(13));
        }
    }
}
#[test]
fn a_range_goes_by_the_rows_that_were_given_last() {
    let s = english();
    let mut t = window(Orders::new(10..=50), picked(&[12], 12, 12), None);
    fit(&mut t, 8, 0, &s);
    names(&t, &s);
    // Five rows come above, and one between.
    let rows = Orders::new((5..=13).chain([99]).chain(14..=50));
    t.table(2, columns(), rows, picked(&[12], 12, 12), None)
        .unwrap();
    let range = click_order(&mut t, &s, 14, Pick::Extend);
    assert_eq!(range, Some(picked(&[12, 13, 99, 14], 14, 12)));
}
#[test]
fn a_range_without_an_anchor_starts_at_the_lead() {
    let s = english();
    for anchor in [None, Some(77)] {
        let chosen = Picked {
            anchor,
            ..picked(&[5], 5, 5)
        };
        let mut t = window(Orders::new(1..=50), chosen, None);
        fit(&mut t, 8, 0, &s);
        let range = t.move_lead(2, 1, Pick::Extend);
        assert_eq!(range, Some(picked(&[5, 6], 6, 5)), "{anchor:?}");
    }
}
#[test]
fn of_two_rows_with_one_key_the_first_counts() {
    let s = english();
    // The key 5 is there twice, and so is the last one.
    let twice = || (1..=20).chain([5]).chain(21..=60).chain([3]);
    for changes in [false, true] {
        let mut t = window(Orders::new(twice()), Picked::default(), None);
        fit(&mut t, 8, 0, &s);
        let next = |t: &mut Tree| {
            if changes {
                change(t, true, twice(), &s);
            } else {
                again(t, &s)
            }
        };
        // The wheel and the bar still get to the end.
        let (end, line) = (t.nodes[&2].overflow, t.nodes[&2].line_height);
        for step in 1..=end / line {
            assert!(t.wheel(20, 60, 1));
            next(&mut t);
            assert_eq!(t.nodes[&2].scroll, step * line, "{changes}");
        }
        let handle = t.nodes[&2].handle();
        t.press(handle.x + 2, handle.y + 2);
        for (to, scroll) in [(0, 0), (5_000, end)] {
            t.drag(handle.x + 2, to);
            next(&mut t);
            assert_eq!(t.nodes[&2].scroll, scroll, "{changes}");
        }
        t.release(0, 0);
        // Selecting the last one selects the first, and shows it below the row before it.
        let last = t.move_lead(2, isize::MAX, Pick::Only);
        assert_eq!(last, Some(picked(&[3], 3, 3)));
        next(&mut t);
        assert_eq!(names(&t, &s)[1], "Order 3");
    }
}
#[test]
fn keys_are_read_once_and_only_to_find_a_row() {
    let s = english();
    let rows = Orders::new(1..=1_000);
    let mut t = window(rows.clone(), Picked::default(), None);
    fit(&mut t, 8, 0, &s);
    names(&t, &s);
    assert!(t.wheel(20, 60, 9));
    let mut t = rebuilt(&mut t, rows.clone(), Picked::default(), None);
    again(&mut t, &s);
    // So far only those of the rows that were read to show them.
    assert_eq!(rows.keys.replace(0), rows.asked.replace(0));
    assert!(t.pick(2, 700, Pick::Only).is_some());
    assert_eq!(rows.keys.replace(0), 1_000);
    // The next window has the same ones, and need not look again.
    let mut t = rebuilt(&mut t, rows.clone(), picked(&[700], 700, 700), None);
    again(&mut t, &s);
    assert!(t.pick(2, 3, Pick::Toggle).is_some());
    assert_eq!(rows.keys.get(), rows.asked.get());
    // A sorted copy has the same version and other places.
    let turned = rows.turned();
    let mut t = rebuilt(&mut t, turned, picked(&[700], 700, 700), None);
    again(&mut t, &s);
    assert_eq!(
        t.move_lead(2, 1, Pick::Only),
        Some(picked(&[699], 699, 699))
    );
}
#[test]
fn a_row_that_is_not_the_lead_is_brought_into_view_of_the_area_around_too() {
    let s = english();
    let mut t = Tree::new(1, Kind::Column).unwrap();
    t.add(1, Node::new(3, Kind::Scroll).grow(1)).unwrap();
    t.add(3, Node::new(2, Kind::Table)).unwrap();
    t.add(3, Node::new(4, Kind::Canvas).min(9, 900)).unwrap();
    let give = |t: &mut Tree, keys: Vec<Id>| {
        t.table(2, columns(), Orders::new(keys), picked(&[2], 2, 2), None)
            .unwrap()
    };
    give(&mut t, (1..=50).collect());
    t.layout(301, 100, 1, &s).unwrap();
    // The area shows the header and three rows, and the table eight.
    let line = t.nodes[&2].line_height;
    assert_eq!(names(&t, &s).len(), 3);
    for (key, changed) in [(8, false), (40, false), (30, true), (9, true)] {
        t.scroll(3, -5_000).unwrap();
        t.layout(301, 100, 1, &s).unwrap();
        if changed {
            // Ten more above it.
            give(&mut t, (100 + key..110 + key).chain(1..=50).collect());
            t.layout(301, 100, 1, &s).unwrap();
        }
        assert!(t.reveal_row(2, key));
        t.layout(301, 100, 1, &s).unwrap();
        let n = &t.nodes[&2];
        let row = n.row_place(n.table.as_ref().unwrap().find(key).unwrap());
        assert_eq!(clip(n.clip, row), row, "{key}: {row:?} in {:?}", n.clip);
        assert_eq!(row.h, line);
    }
    // The same for a key press after a change.
    give(&mut t, (1..=50).collect());
    t.scroll(3, -5_000).unwrap();
    t.layout(301, 100, 1, &s).unwrap();
    give(&mut t, (60..=120).collect());
    t.layout(301, 100, 1, &s).unwrap();
    t.move_lead(2, 7, Pick::Only).unwrap();
    t.layout(301, 100, 1, &s).unwrap();
    assert!(names(&t, &s).contains(&"Order 66".to_owned()));
}
#[test]
fn rows_that_came_since_the_last_layout_count_already() {
    let s = english();
    let give = |t: &mut Tree, keys: Vec<Id>, picked| {
        t.table(2, columns(), Orders::new(keys), picked, None)
            .unwrap()
    };
    let mut t = window(Orders::new(1..=10), picked(&[2, 40], 2, 2), None);
    fit(&mut t, 8, 0, &s);
    names(&t, &s);
    give(&mut t, (1..=50).collect(), picked(&[2, 40], 2, 2));
    // Ctrl and a click add to what is selected further down.
    let now = click_order(&mut t, &s, 3, Pick::Toggle);
    assert_eq!(now, Some(picked(&[2, 3, 40], 3, 3)));
    let end = t.move_lead(2, isize::MAX, Pick::Only);
    assert_eq!(end, Some(picked(&[50], 50, 50)));
    // The bar is dragged to an end that is further away by then.
    t.layout(301, t.viewport.h, 1, &s).unwrap();
    t.wheel(20, 60, -20);
    t.layout(301, t.viewport.h, 1, &s).unwrap();
    let handle = t.nodes[&2].handle();
    t.press(handle.x + 2, handle.y + 2);
    give(
        &mut t,
        (101..=130).chain(1..=50).collect(),
        Picked::default(),
    );
    t.drag(handle.x + 2, 5_000);
    t.layout(301, t.viewport.h, 1, &s).unwrap();
    assert_eq!(names(&t, &s)[7], "Order 50");
    // It is still held, and at the top it stays there.
    give(
        &mut t,
        (101..=150).chain(1..=50).collect(),
        Picked::default(),
    );
    t.drag(handle.x + 2, 0);
    t.layout(301, t.viewport.h, 1, &s).unwrap();
    assert_eq!(names(&t, &s)[0], "Order 101");
}
#[test]
fn a_row_in_part_does_not_draw_over_the_header() {
    let s = english();
    let mut t = window(Orders::new(1..=50), picked(&[1, 2], 1, 1), None);
    t.focus(2).unwrap();
    fit(&mut t, 8, 0, &s);
    let line = t.nodes[&2].line_height;
    let header = |t: &Tree| picture(t, &s, 1)[..(line * 301) as usize].to_vec();
    let before = header(&t);
    let handle = t.nodes[&2].handle();
    t.press(handle.x + 2, handle.y + 2);
    t.drag(handle.x + 2, handle.y + 4);
    t.layout(301, t.viewport.h, 1, &s).unwrap();
    assert_ne!(t.nodes[&2].scroll % line, 0);
    assert!(names(&t, &s).len() > 8);
    assert!(header(&t) == before);
}
#[test]
fn selected_rows_are_paler_without_the_focus() {
    let s = english();
    let mut t = window(Orders::new(1..=9), picked(&[2], 4, 4), None);
    fit(&mut t, 9, 0, &s);
    let line = t.nodes[&2].line_height;
    for (focused, colour) in [(false, s.theme.inactive), (true, s.theme.title)] {
        if focused {
            t.focus(2).unwrap()
        }
        let colour = sumi_gfx::Color::rgb(colour).premultiplied();
        // Beside the texts of the second row.
        assert_eq!(picture(&t, &s, 1)[(line * 2 * 301 + 302) as usize], colour);
    }
}
#[test]
fn a_view_without_its_rows_stays_beside_them() {
    let s = english();
    // Of 50 rows, 10 to 17 are in view. All of these go, and many others come above.
    for (left, more, top) in [
        // Only the next one stays, and is still the next one.
        (18, 20, 113),
        // Only the last of all stays.
        (50, 80, 141),
        // Only the one before, and it is still just above the view.
        (9, 20, 301),
    ] {
        let mut t = window(Orders::new(1..=50), Picked::default(), None);
        fit(&mut t, 8, 0, &s);
        t.wheel(20, 60, 9);
        t.layout(301, t.viewport.h, 1, &s).unwrap();
        assert_eq!(names(&t, &s)[0], "Order 10");
        let others = (101..=100 + more).chain([left]).chain(301..=350);
        let mut t = rebuilt(&mut t, Orders::new(others), Picked::default(), None);
        t.layout(301, t.viewport.h, 1, &s).unwrap();
        assert_eq!(names(&t, &s)[0], format!("Order {top}"), "{left}");
    }
}
#[test]
fn a_lower_window_goes_with_the_rows_too() {
    let s = english();
    for lower in [0, 9] {
        let mut t = window(Orders::new(1..=50), Picked::default(), None);
        fit(&mut t, 8, 0, &s);
        t.wheel(20, 60, 9);
        again(&mut t, &s);
        let (high, moved) = (t.viewport.h, Orders::new((41..=50).chain(1..=40)));
        let mut t = rebuilt(&mut t, moved, Picked::default(), None);
        t.layout(301, high - lower, 1, &s).unwrap();
        assert_eq!(names(&t, &s)[0], "Order 10");
    }
}
#[test]
fn the_area_around_shows_the_lead_and_the_row_that_a_key_went_to() {
    let s = english();
    let mut t = Tree::new(1, Kind::Column).unwrap();
    t.add(1, Node::new(3, Kind::Scroll).grow(1)).unwrap();
    t.add(3, Node::new(2, Kind::Table)).unwrap();
    t.add(3, Node::new(4, Kind::Canvas).min(9, 900)).unwrap();
    // The second lead is gone, and then all of the table matters.
    for (lead, there) in [(8, true), (77, false)] {
        let rows = Orders::new(1..=50);
        t.table(2, columns(), rows, picked(&[lead], lead, lead), None)
            .unwrap();
        t.scroll(2, -5_000).ok();
        t.scroll(3, -5_000).ok();
        let show = |t: &mut Tree| {
            t.layout(301, 100, 1, &s).unwrap();
            names(t, &s)
        };
        show(&mut t);
        // As when the table gets the focus.
        t.reveal(2);
        assert_eq!(show(&mut t).contains(&"Order 8".to_owned()), there);
        t.scroll(3, -5_000).ok();
        show(&mut t);
        t.move_lead(2, isize::MAX, Pick::Only).unwrap();
        assert!(show(&mut t).contains(&"Order 50".to_owned()));
        assert!(t.wheel(20, 60, -50));
        show(&mut t);
    }
}
/// Tab goes through the names that sort, from the first to the last, and then to the rows.
#[test]
fn each_column_that_sorts_is_a_stop_before_the_rows() {
    let s = english();
    let mut t = Tree::new(1, Kind::Column).unwrap();
    for (id, kind) in [(3, Kind::Button), (2, Kind::Table), (4, Kind::Button)] {
        t.add(1, Node::new(id, kind).label("x").grow(1)).unwrap()
    }
    // Their order on screen counts, and not that of their keys.
    let mut columns = [columns(), columns()].concat();
    for (column, key) in columns.iter_mut().zip([4, 1, 9, 3]) {
        column.key = key
    }
    columns[1].sorts = false;
    let give = |t: &mut Tree, columns| {
        t.table(2, columns, Orders::new(1..=9), Picked::default(), None)
            .unwrap();
        t.layout(300, 200, 1, &s).unwrap()
    };
    give(&mut t, columns.clone());
    let stops = [
        (3, None),
        (2, Some(4)),
        (2, Some(9)),
        (2, Some(3)),
        (2, None),
        (4, None),
    ];
    for back in [false, true] {
        let mut order = stops.to_vec();
        if back {
            order.reverse()
        }
        t.focus(order[0].0).unwrap();
        // Around the whole window, and on to the first again.
        for stop in order.iter().skip(1).chain(&order[..1]) {
            assert_eq!(t.traverse(back), Some(stop.0), "{back}");
            assert_eq!((t.focused().unwrap(), t.focused_column()), *stop, "{back}");
        }
    }
    // Only a name that sorts can have it.
    for (column, can) in [(4, true), (1, false), (3, true), (5, false)] {
        t.focus(2).unwrap();
        assert_eq!(t.focus_column(2, column).is_ok(), can, "{column}");
        assert_eq!(t.focused_column(), can.then_some(column));
    }
    assert!(t.focus_column(3, 4).is_err());
    // It stays when the window is made anew, unless that column does not sort any more.
    t.focus_column(2, 3).unwrap();
    for sorts in [true, false] {
        let mut next = Tree::new(1, Kind::Column).unwrap();
        next.add(1, Node::new(2, Kind::Table).grow(1)).unwrap();
        columns[3].sorts = sorts;
        next.table(
            2,
            columns.clone(),
            Orders::new(1..=9),
            Picked::default(),
            None,
        )
        .unwrap();
        next.retain_controls(&t);
        next.adopt(&mut t);
        next.layout(300, 200, 1, &s).unwrap();
        assert_eq!(next.focused(), Some(2));
        assert_eq!(next.focused_column(), sorts.then_some(3));
        t = next;
    }
    // A click on the rows, or the app, gives it to the rows.
    t.focus_column(2, 4).unwrap();
    t.press(20, 60);
    assert_eq!((t.focused(), t.focused_column()), (Some(2), None));
}
#[test]
fn a_focused_name_has_the_frame_and_not_the_rows() {
    let s = english();
    let mut t = window(Orders::new(1..=9), picked(&[1], 1, 1), None);
    fit(&mut t, 5, 0, &s);
    let colour = |c| sumi_gfx::Color::rgb(c).premultiplied() & 0xffffff;
    let outline = colour(s.theme.outline);
    let at = |px: &[u32], x: i32, y: i32| px[(y * 301 + x) as usize] & 0xffffff;
    let corner = |t: &Tree, column: usize| {
        let n = &t.nodes[&2];
        let r = n.head_place(n.table.as_ref().unwrap().places[column]);
        (r.x + r.w as i32 / 2, r.y + r.h as i32 - 1)
    };
    // Beside the text of the selected row, inside the frame of the lead.
    let row = (2, t.nodes[&2].line_height as i32 + 2);
    t.focus(2).unwrap();
    let rows = picture(&t, &s, 1);
    assert_eq!(at(&rows, row.0, row.1), colour(s.theme.title));
    for column in [0, 1] {
        t.focus_column(2, columns()[column].key).unwrap();
        assert!(t.take_damage().is_some());
        let px = picture(&t, &s, 1);
        for other in [0, 1] {
            let (x, y) = corner(&t, other);
            assert_eq!(at(&px, x, y) == outline, other == column, "{column}");
            assert_ne!(at(&rows, x, y), outline);
        }
        // The selected row is as pale as without the focus.
        assert_eq!(at(&px, row.0, row.1), colour(s.theme.inactive));
    }
}
/// An area around the table shows the name that Tab went to, and then the lead again.
#[test]
fn the_area_around_shows_the_focused_name() {
    let s = english();
    let mut t = Tree::new(1, Kind::Scroll).unwrap();
    t.add(1, Node::new(3, Kind::Button).label("x").min(20, 300))
        .unwrap();
    t.add(1, Node::new(2, Kind::Table).min(200, 400)).unwrap();
    t.table(2, columns(), Orders::new(1..=9), picked(&[9], 9, 9), None)
        .unwrap();
    t.layout(300, 100, 1, &s).unwrap();
    t.focus(3).unwrap();
    t.traverse(false);
    t.layout(300, 100, 1, &s).unwrap();
    let n = &t.nodes[&2];
    let line = n.line_height as i32;
    assert_eq!(t.focused_column(), Some(NAME));
    assert!(n.rect.y >= 0 && n.rect.y + line <= 100, "{:?}", n.rect);
    t.traverse(false);
    t.traverse(false);
    t.layout(300, 100, 1, &s).unwrap();
    let lead = t.nodes[&2].row_place(8);
    assert!(lead.y >= 0 && lead.y + line <= 100, "{lead:?}");
}
#[test]
fn all_can_be_selected_without_moving_the_view() {
    let s = english();
    let rows = Orders::new(1..=5_000);
    let mut t = window(rows.clone(), picked(&[2, 77_777], 77_777, 2), None);
    fit(&mut t, 5, 0, &s);
    let before = names(&t, &s);
    t.take_damage();
    rows.asked.set(0);
    let all = t.pick_all(2).unwrap();
    assert!(t.take_damage().is_some());
    assert_eq!(all.keys, (1..=5_000).collect());
    assert_eq!((all.lead, all.anchor), (None, Some(2)));
    assert_eq!(t.given_picked(2), Some(&all));
    assert_eq!(names(&t, &s), before);
    assert_eq!(rows.asked.get(), 0);
    t.enable(2, false).unwrap();
    assert_eq!(t.pick_all(2), None);
    assert_eq!(window(Orders::new([]), all, None).pick_all(2), None);
    assert_eq!(t.pick_all(1), None);
}
#[test]
fn a_selection_without_a_lead_goes_on_from_its_first_row() {
    let only = |keys: &[Id], lead| Picked {
        keys: keys.iter().copied().collect(),
        lead,
        anchor: None,
    };
    // On screen the highest key comes first.
    for (given, row, down, up) in [
        (only(&[3, 7], None), Some(7), 6, 8),
        (only(&[3, 7], Some(3)), Some(3), 2, 4),
        (only(&[3, 7], Some(5)), Some(7), 4, 6),
        // This one is gone.
        (only(&[3, 7], Some(50)), Some(7), 6, 8),
        (only(&[], Some(5)), None, 4, 6),
        (only(&[], None), None, 9, 1),
    ] {
        let mut t = window(Orders::new((1..=9).rev()), given.clone(), None);
        assert_eq!(t.picked_row(2), row, "{given:?}");
        for (by, to) in [(1, down), (-1, up)] {
            t.table(
                2,
                columns(),
                Orders::new((1..=9).rev()),
                given.clone(),
                None,
            )
            .unwrap();
            let now = t.move_lead(2, by, Pick::Only).unwrap();
            assert_eq!(now.lead, Some(to), "{given:?}");
        }
    }
}
/// An app can hide columns, show others and change their places.
#[test]
fn what_belongs_to_a_column_goes_with_its_key() {
    let s = english();
    let sort = Some(Sort {
        column: TOTAL,
        down: true,
    });
    let mut t = window(Orders::new(1..=9), Picked::default(), sort);
    t.layout(301, 160, 1, &s).unwrap();
    t.focus_column(2, TOTAL).unwrap();
    let town = Column {
        width: 60,
        ..Column::new(7, "Town")
    };
    let [name, total] = <[Column; 2]>::try_from(columns()).unwrap();
    for (shown, texts) in [
        (vec![&name, &total], ["Order 1", "1.00"].as_slice()),
        (vec![&total, &town, &name], &["1.00", "", "Order 1"]),
        (vec![&total], &["1.00"]),
        (vec![&name], &["Order 1"]),
    ] {
        let columns: Vec<Column> = shown.into_iter().cloned().collect();
        // The other places of the mark are those without it.
        let plain = {
            let mut t = window(Orders::new(1..=9), Picked::default(), None);
            let rows = Orders::new(1..=9);
            t.table(2, columns.clone(), rows, Picked::default(), None)
                .unwrap();
            t.layout(301, 160, 1, &s).unwrap();
            t.focus(2).unwrap();
            if columns.contains(&total) {
                t.focus_column(2, TOTAL).unwrap()
            }
            picture(&t, &s, 1)
        };
        let rows = Orders::new(1..=9);
        t.table(2, columns.clone(), rows, Picked::default(), sort)
            .unwrap();
        t.layout(301, 160, 1, &s).unwrap();
        let there = columns.iter().position(|c| c.key == TOTAL);
        assert_eq!(t.focused(), Some(2));
        assert_eq!(t.focused_column(), there.map(|_| TOTAL));
        let marked = picture(&t, &s, 1);
        let n = &t.nodes[&2];
        let table = n.table.as_ref().unwrap();
        assert_eq!(table.shown.as_ref().unwrap()[0].cells, texts);
        for (column, (x, w)) in columns.iter().zip(&table.places) {
            assert_eq!(t.table_at(2, x + 5, 1), Some(Spot::Column(column.key)));
            if column.grow == 0 {
                assert_eq!(*w, column.width.into())
            }
        }
        let changed = (0..marked.len()).filter(|i| marked[*i] != plain[*i]);
        let changed: BTreeSet<_> = changed.map(|i| (i % 301) as i32).collect();
        let place = there.map(|at| table.places[at]);
        assert_eq!(changed.is_empty(), place.is_none());
        if let Some((x, w)) = place {
            assert!(changed.iter().all(|at| (x..x + w as i32).contains(at)))
        }
    }
}
