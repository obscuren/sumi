//! A table: rows of texts below a header. The app has the rows, and is asked only for those that
//! can be seen, so a picture of 50,000 rows costs as much as one of 50.
//!
//! Give a [`Kind::Table`] its rows with [`Tree::table`]. The next layout reads the ones on screen
//! once. Painting and describing use what was read then, so both show the same.
use super::{
    layout::{beside_bar, clip, distribute, place},
    texts::clean,
    *,
};
use crate::semantics::{Thing, Worth};
use std::{
    cell::OnceCell,
    collections::HashMap,
    sync::atomic::{AtomicU64, Ordering},
};
use sumi_gfx::{
    Canvas, Color,
    text::{Face, Text},
};

/// How many columns a table has at most.
pub const COLUMNS: usize = 16;
/// How many rows of a table can be reached. Of more, only the number is told.
pub const ROWS: usize = 1 << 20;
/// How many bytes of a cell and of a column's name are used.
pub(super) const CELL: usize = 1024;
const NAME: usize = 64;
/// The width of the mark at the name of the sorted column. It is half as high.
const MARK: u32 = 7;

/// What a row shows, as the app gives it. Its key comes from [`Rows::key`] alone.
///
/// ```
/// # use sumi_ui::table::RowData;
/// const NAME: u64 = 1;
/// const SIZE: u64 = 2;
/// let row = RowData::default().cell(NAME, "Notes.txt").cell(SIZE, "2 KB");
/// ```
// Later a row can have more, such as an icon. So nobody writes all of it out.
#[non_exhaustive]
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RowData {
    /// The texts, each with the key of its column.
    pub cells: Vec<(Id, String)>,
    /// What the row stands for, such as a file or an order.
    pub thing: Option<Thing>,
}
impl RowData {
    /// Add the text for a column, in any order. A column without one is empty, and a text for a
    /// column that is not shown is not used. Control characters and marks for the direction of text
    /// show as `�`. Of more than 1,024 bytes the end is left out.
    pub fn cell(mut self, column: Id, text: impl Into<String>) -> Self {
        self.cells.push((column, text.into()));
        self
    }
    /// Say what the row stands for.
    pub fn thing(mut self, thing: Thing) -> Self {
        self.thing = Some(thing);
        self
    }
}
/// Stands for what an app has in its rows, so that nobody has to compare them.
///
/// Keep it with the rows, and take a new one for each change of what they say, and when one comes
/// or goes. Rows with the same version are the same ones with the same content, in whatever order.
/// So a copy keeps it, also a sorted one.
///
/// If you forget to take a new one, the table shows the new texts all the same. But a request of an
/// assistant that was made for the old ones is still accepted then.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Version(u64);
impl Version {
    /// One that this program never had.
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        static LAST: AtomicU64 = AtomicU64::new(0);
        Self(LAST.fetch_add(1, Ordering::Relaxed))
    }
}
/// The rows of a table, in the order in which they are shown.
///
/// **They never change after a table was given them.** Another order or another content is another
/// `Rows`, given to the table. Until then it works on with the ones it has, so that a click is for
/// the row that the person saw. The easy way is to keep them in an `Rc` and to
/// change them through [`Rc::make_mut`], which makes a copy if a table still has them.
///
/// Each change costs a copy of the list, so let changes that come soon after each other go
/// together, once for each picture, and keep what is long in an `Rc` of its own. If nothing
/// changed, give a clone of the same `Rc`. A new one is right too, but then the table looks for its
/// rows anew.
///
/// - `row` is called for the rows on screen, when the window is described for up to 64 selected
///   ones that are out of sight, and when an assistant searches the table for all of them. It should be quick, so what takes long to find out, such as the
///   size of a folder, comes later as a change.
/// - `key` is called for the rows on screen too, and once for every row when the table first has to
///   find one: if something is selected or clicked, or the rows on screen moved. It is also called
///   for each row between the two ends when a person selects with Shift, and for rows beside the
///   view when other `Rows` come. So it should only look the key up, and not make any texts.
/// - If two rows have the same key, a click on either is for the first of them.
/// - The rows in view stay where they are when others come or go above them. If none of the old rows
///   is left, as in another folder, the table starts at the top.
///
/// If rows change all the same, the table may show or select wrong ones and ask for one that is no
/// longer there, but nothing else in the window suffers.
///
/// ```
/// # use sumi_ui as kami;
/// use kami::table::*;
/// use std::rc::Rc;
///
/// const CUSTOMER: u64 = 1;
/// const TOTAL: u64 = 2;
///
/// #[derive(Clone)]
/// struct Order {
///     id: u64,
///     customer: Rc<str>,
///     total: f64,
/// }
/// /// What the app has, and what its table shows.
/// #[derive(Clone)]
/// struct Orders {
///     version: Version,
///     list: Vec<Order>,
/// }
/// impl Rows for Orders {
///     fn len(&self) -> usize {
///         self.list.len()
///     }
///     fn version(&self) -> Version {
///         self.version
///     }
///     fn key(&self, at: usize) -> u64 {
///         self.list[at].id
///     }
///     fn row(&self, at: usize) -> RowData {
///         let order = &self.list[at];
///         RowData::default()
///             .cell(CUSTOMER, &*order.customer)
///             .cell(TOTAL, format!("€ {:.2}", order.total))
///     }
/// }
/// impl Orders {
///     /// These are the same orders, so the version stays.
///     fn sort(&mut self, by: Sort) {
///         self.list.sort_by(|a, b| match by.column {
///             CUSTOMER => a.customer.cmp(&b.customer),
///             _ => a.total.total_cmp(&b.total),
///         });
///         if by.down {
///             self.list.reverse()
///         }
///     }
///     fn add(&mut self, order: Order) {
///         self.list.push(order);
///         self.version = Version::new()
///     }
/// }
/// let order = |id, customer: &str, total| Order { id, customer: customer.into(), total };
/// let mut orders = Rc::new(Orders {
///     version: Version::new(),
///     list: vec![order(1042, "Ink & Co", 80.0), order(1043, "North Paper", 120.0)],
/// });
/// // What a table has.
/// let shown = orders.clone();
///
/// // So this changes a copy of them.
/// Rc::make_mut(&mut orders).add(order(1044, "West Print", 300.0));
/// Rc::make_mut(&mut orders).sort(Sort { column: TOTAL, down: true });
/// assert_eq!((orders.len(), orders.key(0)), (3, 1044));
/// assert_eq!((shown.len(), shown.key(0)), (2, 1042));
/// assert!(orders.version() != shown.version());
/// ```
#[allow(clippy::len_without_is_empty)]
pub trait Rows {
    /// How many rows there are. The first [`ROWS`] can be reached.
    fn len(&self) -> usize;
    /// The one that was made with this content. A request that was made for the window is refused
    /// if it is another one by then.
    fn version(&self) -> Version;
    /// The key of the row at this place, counted from 0. It is below `len`.
    ///
    /// It stays the same for as long as the row stands for the same thing, wherever it is then. No
    /// other row has it.
    fn key(&self, at: usize) -> Id;
    /// What the row at this place shows.
    fn row(&self, at: usize) -> RowData;
    /// What the cell of this column is worth, for a column with an [`amount`](Column::amount). It is a whole
    /// number of the smallest unit: with two digits € 1,310.00 is 131000. None if it is not known, and that is
    /// never taken for 0.
    ///
    /// It is called only when an assistant searches the table, then for every row, as is [`row`](Self::row). So
    /// both should be quick: a search stops after two and a half seconds.
    fn amount(&self, at: usize, column: Id) -> Option<i64> {
        let _ = (at, column);
        None
    }
}
/// What the amounts of a column count, see [`Rows::amount`].
///
/// ```
/// # use sumi_ui::table::{Amount, Column};
/// let total = Column {
///     amount: Some(Amount::Number { digits: 2, unit: "EUR".into() }),
///     ..Column::new(3, "Total")
/// };
/// ```
// Later there can be others, such as a date.
#[non_exhaustive]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Amount {
    /// How many digits stand after the point, 0 to 6, and what is counted: at most 8 letters, such as "EUR"
    /// or "kg", or nothing. A sign such as "€" is no letter. With other ones it is as if there were no amount.
    Number { digits: u8, unit: String },
}
/// A column that is shown. The columns of a table can come and go and change places, and each keeps
/// what belongs to it, as that goes by its key.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Column {
    /// What it is called by in a cell, in [`Sort`] and in [`Spot`]. No other column of the table has
    /// it, and it is not 0.
    pub key: Id,
    /// As in a cell, but at most 64 bytes.
    pub name: String,
    /// In pixels. If there is no room for all, every column gets narrower in the same proportion.
    pub width: u16,
    /// Its part of what is left when each column has its width. With 0 it stays as it is.
    pub grow: u8,
    /// Its texts stand at the side where a line ends, as is usual for numbers.
    pub end: bool,
    /// Whether a click on its name is for sorting. The table itself never sorts.
    pub sorts: bool,
    /// What its amounts count, if [`Rows::amount`] gives them. An assistant can then compare, sort and add up
    /// the rows by it, also those out of view. Without it, it only has the texts, and is told that they are no
    /// numbers.
    pub amount: Option<Amount>,
    /// It stands on the screen as any other, but nobody outside of the app is told of it: not its name, not its
    /// cells. No search can ask for it. Three signs of it remain. The places of the other columns are told as
    /// they are, so a gap shows that something is there, and how wide it is. The order of rows that are sorted by it
    /// shows. And another [`Version`] says that something changed.
    pub private: bool,
}
impl Column {
    /// One that takes its part of the room there is, and does not sort. Give one with a `width` that
    /// should stay as it is a `grow` of 0.
    pub fn new(key: Id, name: impl Into<String>) -> Self {
        Self {
            key,
            name: name.into(),
            width: 0,
            grow: 1,
            end: false,
            sorts: false,
            amount: None,
            private: false,
        }
    }
    /// What its cells are worth, as a reader is told it. None if the app does not say it, or says something
    /// that cannot be.
    pub fn worth(&self) -> Option<Worth> {
        let Amount::Number { digits, unit } = self.amount.as_ref()?;
        let worth = Worth {
            digits: *digits,
            unit: unit.clone(),
        };
        worth.check().is_ok().then_some(worth)
    }
}
/// The column by which the app sorted its rows. The table marks it in the header.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Sort {
    /// The key of the column. If that is not shown, there is no mark.
    pub column: Id,
    /// The largest comes first.
    pub down: bool,
}
/// Which rows of a table are selected, by their keys. So it stays right when they are sorted.
///
/// Kami takes the keys of rows that are gone out of the one that an app keeps. Whoever shows a table
/// without Kami does that. Until then they select nothing.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Picked {
    pub keys: BTreeSet<Id>,
    /// The row that keys move from. It need not be selected.
    pub lead: Option<Id>,
    /// Where a range starts.
    pub anchor: Option<Id>,
}
/// What a click or a key does to the selection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Pick {
    /// Select this row and no other.
    Only,
    /// As with Ctrl: a click adds the row or takes it out, and a key moves without selecting.
    Toggle,
    /// As with Shift: select all from the anchor to this row, and no other.
    Extend,
}
/// What is at a point of a table.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Spot {
    /// The name of a column, by its key.
    Column(Id),
    /// A row, by its key.
    Row(Id),
}
/// A row on screen, as it is shown.
#[derive(Clone)]
pub(super) struct Shown {
    pub at: usize,
    pub key: Id,
    /// One for each column.
    pub cells: Vec<String>,
    /// How many bytes of the cells were left out, without those of private columns.
    pub more: u64,
    pub thing: Option<Thing>,
}
pub(super) struct Table {
    pub columns: Vec<Column>,
    pub rows: Rc<dyn Rows>,
    pub picked: Picked,
    pub sort: Option<Sort>,
    /// What the rows said of themselves when they were given.
    pub version: Version,
    pub count: usize,
    /// The first place of each key, made when it is first needed. The version can stay when the
    /// places change, so this belongs to these very rows.
    pub index: Rc<OnceCell<HashMap<Id, usize>>>,
    /// The rows that were last on screen, with their places in `rows`.
    pub seen: Vec<(usize, Id)>,
    /// How high a line was when the view was last placed.
    pub line: u32,
    /// The next layout brings this row into view, and with `true` also the one beside it.
    pub wanted: Option<(Id, bool)>,
    /// If the lead went with its row, the place where that was, from 0 before the first row to
    /// `len` after the last. The keys go on from there.
    pub gap: Option<usize>,
    /// The left side and the width of each column.
    pub places: Vec<(i32, u32)>,
    /// What was read of the rows on screen. A layout fills it if there is none.
    pub shown: Option<Vec<Shown>>,
}
/// The nearest place to `scroll` where all from `start` can be seen, in a view of this size.
pub(super) fn into_view(scroll: u32, start: u32, size: u32, view: u32) -> u32 {
    scroll.clamp(
        start.saturating_add(size).saturating_sub(view).min(start),
        start,
    )
}
/// The same for a row of a table that is `line` high. With `beside` it does not stand at the very edge,
/// as if it were the first or the last one there is, unless the view is too low for that.
fn row_into_view(scroll: u32, at: usize, line: u32, view: u32, beside: bool) -> u32 {
    let room = if beside && view >= 3 * line { line } else { 0 };
    let start = (at as u32 * line).saturating_sub(room);
    into_view(scroll, start, line + 2 * room, view)
}
impl Table {
    /// The columns that others may know of.
    pub fn told(&self) -> impl Iterator<Item = &Column> {
        self.columns.iter().filter(|c| !c.private)
    }
    /// The cells of a row for [`told`](Self::told).
    pub fn told_cells(&self, cells: Vec<String>) -> Vec<String> {
        let cells = self.columns.iter().zip(cells);
        cells
            .filter(|(c, _)| !c.private)
            .map(|(_, cell)| cell)
            .collect()
    }
    /// How many rows can be reached.
    pub fn len(&self) -> usize {
        self.count.min(ROWS)
    }
    /// The place of a row, or `None` if it is gone.
    pub fn find(&self, key: Id) -> Option<usize> {
        let index = self.index.get_or_init(|| {
            // The first of two with the same key comes last, and stays.
            let all = (0..self.len()).rev();
            all.map(|at| (self.rows.key(at), at)).collect()
        });
        index.get(&key).copied()
    }
    /// Where a row is now that was at `was` in the rows before. It did not move if that place has
    /// its key, also if another row has the same one.
    fn locate(&self, (was, key): (usize, Id)) -> Option<usize> {
        if was < self.len() && self.rows.key(was) == key {
            return Some(was);
        }
        self.find(key)
    }
    /// Where the keys go on if the row of the lead is gone, see [`gap`](Self::gap). The places are
    /// counted anew with each change, by the nearest row that is left.
    fn gap_after(&self, old: &Self) -> Option<usize> {
        // Whoever selected the lead had to find it, so the old table knows its place.
        let place = |key: &Id| old.index.get()?.get(key).copied();
        let from = match old.picked.lead.and_then(|key| Some((key, place(&key)?))) {
            Some((key, at)) => self.find(key).is_none().then_some(at),
            None => old.gap,
        }?;
        // An app can have made its old rows fewer, though it should not.
        let len = old.len().min(old.rows.len());
        let left = |at| self.locate((at, old.rows.key(at)));
        let after = (from..len).find_map(left);
        after.or_else(|| Some((0..from.min(len)).rev().find_map(left)? + 1))
    }
    fn read(&self, at: usize) -> Shown {
        let RowData { mut cells, thing } = self.rows.row(at);
        let mut more = 0;
        let cells = self.columns.iter().map(|column| {
            let own = cells.iter_mut().find(|(key, _)| *key == column.key);
            let text = own.map(|(_, text)| std::mem::take(text));
            let (text, cut) = clean(text.unwrap_or_default(), CELL);
            if !column.private {
                more += cut
            }
            text.into_owned()
        });
        Shown {
            at,
            key: self.rows.key(at),
            cells: cells.collect(),
            more,
            thing,
        }
    }
    /// The row at a place that `find` gave, also if it is out of sight.
    pub fn get(&self, at: usize) -> Shown {
        let mut shown = self.shown.iter().flatten();
        let known = shown.find(|row| row.at == at).cloned();
        known.unwrap_or_else(|| self.read(at))
    }
    pub fn is_picked(&self, key: Id) -> bool {
        self.picked.keys.contains(&key)
    }
    /// The keys of the selected rows that are still there.
    pub fn picked_keys(&self) -> impl Iterator<Item = Id> {
        let keys = self.picked.keys.iter().copied();
        keys.filter(|key| self.find(*key).is_some())
    }
    /// Whether a click on the name of this column is for sorting.
    pub fn sorts(&self, column: Id) -> bool {
        self.sorting().any(|key| key == column)
    }
    /// The columns whose names can be pressed, as they stand on screen.
    pub fn sorting(&self) -> impl DoubleEndedIterator<Item = Id> {
        self.columns.iter().filter(|c| c.sorts).map(|c| c.key)
    }
    /// The place of the first selected row on screen.
    fn first_picked(&self) -> Option<usize> {
        let keys = self.picked.keys.iter();
        keys.filter_map(|key| self.find(*key)).min()
    }
    /// The places of the selected rows, in the order on screen.
    pub fn picked_places(&self) -> Vec<usize> {
        let keys = self.picked.keys.iter();
        let mut places: Vec<_> = keys.filter_map(|key| self.find(*key)).collect();
        places.sort_unstable();
        places
    }
    /// Whether it is placed as `old` is. Its rows are read anew in any case.
    pub fn same(&self, old: &Self) -> bool {
        self.columns == old.columns && self.count == old.count && self.wanted.is_none()
    }
    /// Take the place of `old`, which was scrolled to `scroll`. Returns where the view goes on.
    pub fn follow(&mut self, old: &Self, scroll: u32) -> u32 {
        self.line = old.line;
        self.wanted = self.wanted.or(old.wanted);
        if Rc::ptr_eq(&self.rows, &old.rows) && self.count == old.count {
            self.index = old.index.clone();
            self.seen = old.seen.clone();
            self.gap = old.gap;
            return scroll;
        }
        self.gap = self.gap_after(old);
        let still = |&row: &(usize, Id)| Some((row.0, self.locate(row)?, row.1));
        let mut stay: Vec<_> = old.seen.iter().filter_map(still).collect();
        if stay.is_empty()
            && let (Some(&(first, _)), Some(&(last, _))) = (old.seen.first(), old.seen.last())
        {
            // None of the rows in view is left. If one beside them is, or the first or the last of
            // all, they were removed, and the view stays at that one. Else this is something else,
            // which starts at the top.
            let beside = [
                first.checked_sub(1),
                Some(last + 1),
                Some(0),
                old.len().checked_sub(1),
            ];
            let mut beside = beside.into_iter().flatten().filter(|at| *at < old.len());
            match beside.find_map(|at| still(&(at, old.rows.key(at)))) {
                Some(row) => stay.push(row),
                None => return 0,
            }
        }
        self.seen = stay.iter().map(|&(_, now, key)| (now, key)).collect();
        if self.sort != old.sort {
            // The rows go where they belong now. Only the lead is worth following.
            let lead = self.picked.lead;
            let lead = lead.filter(|lead| old.seen.iter().any(|row| row.1 == *lead));
            self.wanted = self.wanted.or(lead.map(|lead| (lead, true)));
            return scroll;
        }
        match stay.first() {
            // At the very top nothing is above it, and there a new first row shows.
            Some(&(was, now, _)) if scroll > 0 => {
                let by = (now as i64 - was as i64) * i64::from(self.line);
                (i64::from(scroll) + by).clamp(0, u32::MAX.into()) as u32
            }
            _ => scroll,
        }
    }
}
impl Node {
    /// What is below the header of a table and beside its bar.
    pub(super) fn body(&self) -> Rect {
        let r = self.rect;
        let head = self.line_height.min(r.h);
        let y = r.y.saturating_add(head as i32);
        // Only in a locale that runs to the left the bar comes first.
        let left = if self.has_bar() && self.bar.x == r.x {
            self.bar.w
        } else {
            0
        };
        let x = r.x.saturating_add(left as i32);
        // After a rebuild the bar is there before the rectangle.
        Rect::new(x, y, r.w.saturating_sub(self.bar.w), r.h - head)
    }
    /// The place of the row at `at`, which can be out of sight.
    pub(super) fn row_place(&self, at: usize) -> Rect {
        let (body, line) = (self.body(), i64::from(self.line_height));
        let down = at as i64 * line - i64::from(self.scroll);
        Rect::new(body.x, place(i64::from(body.y) + down), body.w, line as u32)
    }
    /// The place of a column's name.
    pub(super) fn head_place(&self, (x, w): (i32, u32)) -> Rect {
        Rect::new(x, self.rect.y, w, self.line_height.min(self.rect.h))
    }
    /// How much of the rows of a table does not fit.
    fn rows_over(&self) -> u32 {
        let rows = self.table.as_ref().map_or(0, |t| t.len() as u32);
        let all = rows.saturating_mul(self.line_height);
        all.saturating_sub(self.body().h)
    }
    /// Place the bar, the view and the columns of a table in its new rectangle.
    pub(super) fn arrange_table(&mut self, rtl: bool) {
        let line = self.line_height;
        let view = self.body();
        self.overflow = self.rows_over();
        let Some(t) = &mut self.table else { return };
        if self.overflow > 0 {
            self.bar = beside_bar(view, rtl).0
        }
        // The same row stays on top if a line is higher now, with as much of it cut off.
        if t.line != line && t.line != 0 {
            let scroll = u64::from(self.scroll) * u64::from(line) / u64::from(t.line);
            self.scroll = scroll.min(self.overflow.into()) as u32
        }
        t.line = line;
        if let Some((key, beside)) = t.wanted.take()
            && let Some(at) = t.find(key)
        {
            self.scroll = row_into_view(self.scroll, at, line, view.h, beside)
        }
        self.scroll = self.scroll.min(self.overflow);
        t.shown = None;
        let room = self.body();
        let widths = share(&self.table.as_ref().unwrap().columns, room.w);
        let mut dx = 0;
        let places = widths.into_iter().map(|w| {
            let from_left = if rtl { room.w - dx - w } else { dx };
            dx += w;
            (room.x.saturating_add(from_left as i32), w)
        });
        self.table.as_mut().unwrap().places = places.collect()
    }
    /// Read the rows on screen, if that was not done since they were placed.
    pub(super) fn read_rows(&mut self) {
        let body = self.body();
        let view = clip(self.clip, body);
        let line = i64::from(self.line_height);
        let Some(t) = self.table.as_mut().filter(|t| t.shown.is_none()) else {
            return;
        };
        let mut rows = 0..0;
        if view != EMPTY {
            let from = i64::from(view.y) - i64::from(body.y) + i64::from(self.scroll);
            let end = (from + i64::from(view.h) + line - 1) / line;
            rows = (from / line) as usize..t.len().min(end as usize)
        }
        let shown: Vec<_> = rows.map(|at| t.read(at)).collect();
        if !shown.is_empty() {
            t.seen = shown.iter().map(|row| (row.at, row.key)).collect()
        }
        t.shown = Some(shown)
    }
}
/// How wide the columns are in this room. Together they are never wider than that.
fn share(columns: &[Column], room: u32) -> Vec<u32> {
    let mut widths: Vec<u32> = columns.iter().map(|c| c.width.into()).collect();
    let all: u32 = widths.iter().sum();
    if all <= room {
        let grow: Vec<u32> = columns.iter().map(|c| c.grow.into()).collect();
        distribute(&mut widths, &grow, room, 0);
        return widths;
    }
    // Each ends where it would, only nearer, so that rounding leaves nothing over.
    let (mut before, mut end) = (0, 0);
    for w in &mut widths {
        before += *w;
        let next = (u64::from(before) * u64::from(room) / u64::from(all)) as u32;
        *w = next - end;
        end = next
    }
    widths
}
impl Tree {
    /// Give a table its rows, or other ones after a change, see [`Rows`]. The view and the focus stay
    /// where they are.
    ///
    /// Let the table grow, as it then takes the room there is and scrolls in it. Otherwise it is as
    /// high as its rows, but at most 8 of them, and as wide as its label.
    ///
    /// `picked` and `sort` are kept by the app too: [`pick`](Self::pick) and
    /// [`move_lead`](Self::move_lead) return what is selected next, and the app sorts. More than
    /// [`COLUMNS`] columns are refused, and so are two with the same key, or one with the key 0.
    pub fn table(
        &mut self,
        id: Id,
        columns: Vec<Column>,
        rows: Rc<dyn Rows>,
        picked: Picked,
        sort: Option<Sort>,
    ) -> Result<(), Error> {
        let n = self.nodes.get_mut(&id).ok_or(Error::Identity)?;
        if n.kind != Kind::Table {
            return Err(Error::Invalid);
        }
        if columns.len() > COLUMNS {
            return Err(Error::Limit);
        }
        let mut keys = BTreeSet::new();
        if columns.iter().any(|c| c.key == 0 || !keys.insert(c.key)) {
            return Err(Error::Invalid);
        }
        let columns = columns.into_iter().map(|c| Column {
            name: clean(c.name, NAME).0.into_owned(),
            ..c
        });
        let mut t = Table {
            columns: columns.collect(),
            version: rows.version(),
            count: rows.len(),
            index: Rc::default(),
            rows,
            picked,
            sort,
            seen: Vec::new(),
            line: 0,
            wanted: None,
            gap: None,
            places: Vec::new(),
            shown: None,
        };
        if let Some(old) = &n.table {
            n.scroll = t.follow(old, n.scroll)
        }
        n.table = Some(Box::new(t));
        // The bar can be moved again before the next layout.
        n.overflow = n.rows_over();
        self.invalidate(id);
        Ok(())
    }
    pub(super) fn read_tables(&mut self) {
        for id in &self.tables {
            self.nodes.get_mut(id).unwrap().read_rows()
        }
    }
    /// What is selected in a table, without the rows that are gone.
    pub fn picked(&self, id: Id) -> Option<Picked> {
        let t = self.nodes.get(&id)?.table.as_ref()?;
        let still = |key: Option<Id>| key.filter(|key| t.find(*key).is_some());
        Some(Picked {
            keys: t.picked_keys().collect(),
            lead: still(t.picked.lead),
            anchor: still(t.picked.anchor),
        })
    }
    /// Whether [`picked`](Self::picked) leaves out a row that is gone. With many rows selected this
    /// is quicker than to compare it with [`given_picked`](Self::given_picked).
    pub fn picked_gone(&self, id: Id) -> bool {
        let table = self.nodes.get(&id).and_then(|n| n.table.as_ref());
        table.is_some_and(|t| {
            let Picked { keys, lead, anchor } = &t.picked;
            let mut all = keys.iter().chain(lead).chain(anchor);
            all.any(|key| t.find(*key).is_none())
        })
    }
    /// What is selected in a table as it was last given or picked, also with keys of rows that are
    /// gone. If the app's own is another one, the app has changed it since.
    pub fn given_picked(&self, id: Id) -> Option<&Picked> {
        Some(&self.nodes.get(&id)?.table.as_ref()?.picked)
    }
    /// The one row that a command on a single row is for: the lead if it is selected, or else the
    /// first selected one, as they stand on screen.
    pub fn picked_row(&self, id: Id) -> Option<Id> {
        let t = self.nodes.get(&id)?.table.as_ref()?;
        let lead = t.picked.lead.filter(|key| t.is_picked(*key));
        let lead = lead.and_then(|key| t.find(key));
        lead.or_else(|| t.first_picked()).map(|at| t.rows.key(at))
    }
    /// Whether a row of a table is selected and still there.
    pub fn is_picked(&self, id: Id, row: Id) -> bool {
        let table = self.nodes.get(&id).and_then(|n| n.table.as_ref());
        table.is_some_and(|t| t.is_picked(row) && t.find(row).is_some())
    }
    /// Whether this is a table with a row that can be selected.
    pub fn has_rows(&self, id: Id) -> bool {
        let table = self.nodes.get(&id).and_then(|n| n.table.as_ref());
        table.is_some_and(|t| t.len() > 0)
    }
    /// Select all rows. The view and the lead stay. Returns what is selected now, or `None` if there
    /// is no row or the table is disabled.
    pub fn pick_all(&mut self, id: Id) -> Option<Picked> {
        let before = self.picked(id)?;
        let t = self.active_table(id).filter(|t| t.len() > 0)?;
        t.picked = Picked {
            keys: (0..t.len()).map(|at| t.rows.key(at)).collect(),
            ..before
        };
        let picked = t.picked.clone();
        self.mark(self.nodes[&id].clip);
        Some(picked)
    }
    /// The column whose name has the focus. The focus of a table is either on its rows or on the
    /// name of a column that sorts.
    pub fn focused_column(&self) -> Option<Id> {
        let t = self.nodes.get(&self.focus?)?.table.as_ref()?;
        self.column.filter(|key| t.sorts(*key))
    }
    /// Give the focus to the name of a column that sorts.
    pub fn focus_column(&mut self, id: Id, column: Id) -> Result<(), Error> {
        if !self.sorts(id, column) {
            return Err(Error::Inactive);
        }
        self.focus(id)?;
        self.column = Some(column);
        Ok(())
    }
    /// Whether a table has this column now, and a press on its name is for sorting.
    pub fn sorts(&self, id: Id, column: Id) -> bool {
        let table = self.nodes.get(&id).and_then(|n| n.table.as_ref());
        table.is_some_and(|t| t.sorts(column))
    }
    /// Where Tab goes from here within the table that has the focus: to a column, or to the rows if
    /// that is `None`. Without anything it leaves the table.
    pub(super) fn column_beside(&self, back: bool) -> Option<Option<Id>> {
        let t = self.nodes.get(&self.focus?)?.table.as_ref()?;
        let mut stops = t.sorting();
        match (self.focused_column(), back) {
            (Some(now), false) => Some(stops.skip_while(|key| *key != now).nth(1)),
            (Some(now), true) => stops.take_while(|key| *key != now).last().map(Some),
            (None, true) => stops.next_back().map(Some),
            (None, false) => None,
        }
    }
    /// The table, if a person can work with it.
    fn active_table(&mut self, id: Id) -> Option<&mut Table> {
        if !self.active(id) {
            return None;
        }
        self.nodes.get_mut(&id)?.table.as_deref_mut()
    }
    /// Select a row, as with a click, and bring it into view. Returns what is selected now, or
    /// `None` if there is no such row or the table is disabled.
    ///
    /// A range starts at the anchor, or without one at the lead, and else at the first selected row.
    pub fn pick(&mut self, id: Id, key: Id, how: Pick) -> Option<Picked> {
        // The view moves only as far as it must. Else the row would go away from under the pointer,
        // and the second click of two would open the next one.
        self.pick_row(id, key, how, false)
    }
    fn pick_row(&mut self, id: Id, key: Id, how: Pick, beside: bool) -> Option<Picked> {
        let t = self.active_table(id)?;
        let at = t.find(key)?;
        let (mut keys, mut anchor) = (BTreeSet::from([key]), key);
        match how {
            Pick::Only => {}
            Pick::Toggle => {
                let was = t.is_picked(key);
                keys = t.picked_keys().filter(|k| *k != key).collect();
                if !was {
                    keys.insert(key);
                }
            }
            Pick::Extend => {
                let mut starts = t.picked.anchor.into_iter().chain(t.picked.lead);
                // The app can have selected rows without naming either.
                let start = starts
                    .find_map(|key| t.find(key))
                    .or_else(|| t.first_picked());
                if let Some(from) = start {
                    let key = t.rows.key(from);
                    let range = from.min(at)..=from.max(at);
                    keys = range.map(|at| t.rows.key(at)).collect();
                    anchor = key
                }
            }
        }
        t.gap = None;
        t.picked = Picked {
            keys,
            lead: Some(key),
            anchor: Some(anchor),
        };
        let picked = t.picked.clone();
        self.bring(id, at, key, beside);
        Some(picked)
    }
    /// Move the lead by so many rows, as with a key, and no further than to the first or the last
    /// one: `isize::MIN` is Home, and `isize::MAX` is End. With [`Pick::Toggle`] the selection
    /// stays as it is. Without a lead it goes from the first selected row, and without that from the
    /// place where the row of the lead was. Without any of them down starts before the first row and
    /// up after the last. The rows above and below it come into view as well.
    /// Returns what is selected now, or `None` if there is no row or the table is disabled.
    pub fn move_lead(&mut self, id: Id, by: isize, how: Pick) -> Option<Picked> {
        let t = self.active_table(id)?;
        let last = t.len().checked_sub(1)? as isize;
        let lead = t.picked.lead.and_then(|key| t.find(key));
        // The app can have selected rows without naming a lead.
        let lead = lead.or_else(|| t.first_picked());
        let from = match (lead, t.gap) {
            (Some(at), _) => at as isize,
            // The gap is between two rows, and down goes to the second one.
            (None, Some(gap)) => gap as isize - isize::from(by > 0),
            (None, None) if by > 0 => -1,
            _ => last + 1,
        };
        let at = from.saturating_add(by).clamp(0, last) as usize;
        let key = t.rows.key(at);
        if how != Pick::Toggle {
            return self.pick_row(id, key, how, true);
        }
        t.picked.lead = Some(key);
        t.gap = None;
        self.bring(id, at, key, true);
        self.picked(id)
    }
    /// Bring a row into view, such as one that the app has selected, with the one above and below it if
    /// there is room. This also works before the first layout. Returns whether there is such a row.
    pub fn reveal_row(&mut self, id: Id, key: Id) -> bool {
        let table = self.nodes.get(&id).and_then(|n| n.table.as_ref());
        let at = table.and_then(|t| t.find(key));
        if let Some(at) = at {
            self.bring(id, at, key, true)
        }
        at.is_some()
    }
    fn bring(&mut self, id: Id, at: usize, key: Id, beside: bool) {
        let n = self.nodes.get_mut(&id).unwrap();
        n.table.as_mut().unwrap().wanted = Some((key, beside));
        if !self.needs_layout {
            // The areas around it move now, so they have to know where the row will be.
            let (view, line) = (n.body().h, n.line_height);
            n.scroll = row_into_view(n.scroll, at, line, view, beside).min(n.overflow);
            self.reveal(id)
        }
        self.invalidate(id)
    }
    /// What is at a point of a table. The scroll bar and the space below the last row are nothing.
    /// Ask this before [`press`](Self::press): a press on a scroll bar can move the rows, and then
    /// nothing has a place until the next layout.
    ///
    /// A row is the one that a person sees there, see [`row_at`](Self::row_at).
    pub fn table_at(&self, id: Id, x: i32, y: i32) -> Option<Spot> {
        let n = self.nodes.get(&id)?;
        let t = n.table.as_ref()?;
        if self.needs_layout || !contains(n.clip, x, y) {
            return None;
        }
        if contains(n.body(), x, y) {
            return self.row_at(id, x, y).map(Spot::Row);
        }
        let on_name = |c: &(i32, u32)| contains(n.head_place(*c), x, y);
        let at = t.places.iter().position(on_name)?;
        Some(Spot::Column(t.columns[at].key))
    }
    /// Where the name of a column can be seen, or none if it is out of view.
    pub fn name_place(&self, id: Id, column: Id) -> Option<Rect> {
        let n = self.nodes.get(&id)?;
        let t = n.table.as_ref()?;
        let at = t.columns.iter().position(|c| c.key == column)?;
        let seen = layout::clip(n.clip, n.head_place(*t.places.get(at)?));
        (seen != EMPTY).then_some(seen)
    }
    /// How many whole rows of a table can be seen at once, and at least 1. A key for a page moves
    /// by one less, so that a row of the page before stays.
    pub fn rows_in_view(&self, id: Id) -> Option<usize> {
        let n = self.nodes.get(&id).filter(|n| n.kind == Kind::Table)?;
        Some((n.body().h / n.line_height).max(1) as usize)
    }
    pub(super) fn paint_table(
        &self,
        c: &mut Canvas<'_>,
        text: &mut Text,
        n: &Node,
        s: &Snapshot,
        ink: Color,
        focused: bool,
    ) -> Result<(), Error> {
        let theme = &s.theme;
        let rgb = Color::rgb;
        c.fill(n.rect, rgb(theme.paper));
        let head = Rect::new(n.rect.x, n.rect.y, n.rect.w, n.line_height.min(n.rect.h));
        c.fill(head, rgb(theme.face));
        c.bevel(head, rgb(theme.light), rgb(theme.shadow));
        let Some(t) = &n.table else { return Ok(()) };
        // Either the name of a column has the focus, or the rows.
        let named = self.focused_column().filter(|_| focused);
        let focused = focused && named.is_none();
        let gap = u32::from(theme.spacing);
        let inner = |r: Rect| {
            let gap = gap.min(r.w / 2);
            Rect::new(r.x + gap as i32, r.y + gap as i32, r.w - 2 * gap, r.h)
        };
        for (column, &x) in t.columns.iter().zip(&t.places) {
            let cell = n.head_place(x);
            c.bevel(cell, rgb(theme.light), rgb(theme.shadow));
            let room = inner(cell);
            let sort = t.sort.filter(|sort| sort.column == column.key);
            // What is left beside the arrow. A name never moves when this comes or goes. So one at the
            // end of its column leaves the room for it always, and starts where the column does if it
            // is too long for that.
            let beside = room.w.saturating_sub(MARK + gap);
            let mut end = column.end;
            if end && (column.sorts || sort.is_some()) {
                let name = self.texts.borrow_mut().line(Face::Ui, &column.name)?;
                end = name.width().div_ceil(c.scale().into()) <= beside
            }
            let mut place = room;
            if sort.is_some() || end && column.sorts {
                place.w = beside;
                place.x += s.locale.leading(room.w, beside, 0) as i32
            }
            let w = self.draw_cell(c, text, &column.name, place, end, ink)?;
            if let Some(sort) = sort {
                let to = if end { beside } else { w } + gap;
                let x = room.x + s.locale.leading(room.w, MARK, to) as i32;
                let y = cell.y + n.line_height as i32 / 2 - 2;
                c.with_clip(room, |c| {
                    for i in 0..MARK as i32 / 2 + 1 {
                        let down = if sort.down { i } else { MARK as i32 / 2 - i };
                        let row = Rect::new(x + i, y + down, MARK - 2 * i as u32, 1);
                        c.fill(row, ink)
                    }
                })
            }
            if named == Some(column.key) {
                c.outline(cell, rgb(theme.outline))
            }
        }
        c.with_clip(n.body(), |c| -> Result<(), Error> {
            for row in t.shown.iter().flatten() {
                let place = n.row_place(row.at);
                let selected = t.is_picked(row.key);
                if selected {
                    c.fill(
                        place,
                        rgb(if focused { theme.title } else { theme.inactive }),
                    )
                }
                let ink = if selected && focused {
                    rgb(theme.title_text)
                } else {
                    ink
                };
                for ((column, cell), &(x, w)) in t.columns.iter().zip(&row.cells).zip(&t.places) {
                    let room = inner(Rect::new(x, place.y, w, place.h));
                    self.draw_cell(c, text, cell, room, column.end, ink)?;
                }
                // The keys start from it, also where it is not selected.
                if focused && t.picked.lead == Some(row.key) {
                    c.outline(place, if selected { ink } else { rgb(theme.outline) })
                }
            }
            Ok(())
        })?;
        if n.has_bar() {
            self.paint_bar(c, n, theme)
        }
        c.outline(n.rect, rgb(theme.shadow));
        Ok(())
    }
    /// Draw a text at the top of `room`, with `…` at its end if it is too long. Returns how wide it is
    /// then.
    fn draw_cell(
        &self,
        c: &mut Canvas<'_>,
        text: &mut Text,
        words: &str,
        room: Rect,
        end: bool,
        ink: Color,
    ) -> Result<u32, Error> {
        let scale = u32::from(c.scale());
        let mut texts = self.texts.borrow_mut();
        let Some(words) = texts.fitting(Face::Ui, words, room.w * scale)? else {
            return Ok(0);
        };
        let line = texts.draw(Face::Ui, &words)?;
        let width = line.width().div_ceil(scale);
        let left = if end != self.rtl() {
            room.w.saturating_sub(width)
        } else {
            0
        };
        let at = (room.x + left as i32, room.y);
        c.with_clip(room, |c| text.draw(c, at, &line, ink))
            .map_err(|_| Error::Text)?;
        Ok(width)
    }
}
impl Node {
    /// The keys of the rows on screen, each with the part of its place that is below the header.
    pub(super) fn shown_rows(&self) -> impl Iterator<Item = (Id, Rect)> {
        let shown = self.table.iter().flat_map(|t| t.shown.iter().flatten());
        let body = self.body();
        shown.map(move |row| (row.key, clip(body, self.row_place(row.at))))
    }
}
