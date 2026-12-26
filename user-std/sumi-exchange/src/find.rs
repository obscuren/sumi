//! A question about all rows of a table, also those that are out of view, and its answer.
//!
//! The app that has the table answers with [`Engine`], in its own process, and nothing in its window moves.
//! Kokoro uses the same engine on rows that it has kept. The question goes from there to `appd` and to the
//! app, and the answer back, in [`parts`]. None of them trusts the others, so [`Query::check`] and
//! [`Found::check`] run on both sides, before writing and after reading.
//!
//! **Nothing here is a guess.** What a cell is worth only the app can say. A value that it does not name is
//! unknown: it is counted as that, never as 0, and no text is read as a number. Of a walk that ended early
//! there is no first row by a sort, no group and no sum, as the rest could change each of them.
//!
//! The texts, the names of columns and the units are the app's: print them with
//! [`quoted`](crate::semantics::quoted) only. `Debug` shows how much there is, and not what.
use super::*;
use crate::semantics::Worth;
use std::fmt;
mod engine;
mod packed;
mod parts;
#[cfg(test)]
mod tests;
pub use engine::Engine;
pub use packed::Packed;
pub use parts::{Assembler, PARTS, ROOM, parts};
/// How many rows can be kept, how many groups there can be, and how far down a sorted list a page can end.
pub const ROWS: usize = 20_000;
/// How many cells all rows of an answer have at most. A [`Cell`] takes some 70 bytes of memory with its text, and an
/// app has 22 MiB for all it does. All groups that there can be fit.
pub const CELLS: usize = 5 * ROWS;
/// How many rows a page has at most.
pub const PAGE: u16 = 50;
/// How many columns count, as in a table on the screen.
pub const COLUMNS: usize = 16;
pub const FILTERS: usize = 4;
/// How long the text of a filter is at most, in bytes.
pub const VALUE: usize = 256;
/// How much of a cell counts, in bytes. A window shows and tells no more of it.
pub const CELL: usize = 1024;
/// How much of a column's name is given, in bytes.
pub const NAME: usize = 256;
/// The words that [`Engine`] puts before a name.
const WORDS: usize = "smallest ".len();

/// What a cell is compared with. An amount counts as that of a [`Cell`].
#[derive(Clone, Eq, PartialEq)]
pub enum Value {
    /// At most [`VALUE`] bytes.
    Text(String),
    /// With what the column counted when the number was read. If that has changed, [`Refused::Changed`] is the
    /// answer: 200 euros are not 200 cents.
    Amount(i64, Worth),
}
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Test {
    /// The same text, or with a [`Value::Amount`] the same amount. Upper and lower case are the same.
    Is,
    Contains,
    Above,
    AtLeast,
    Below,
    AtMost,
}
impl Test {
    const ALL: [Self; 6] = [
        Self::Is,
        Self::Contains,
        Self::Above,
        Self::AtLeast,
        Self::Below,
        Self::AtMost,
    ];
}
/// A column goes by the number that its header has in the description of the window.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Filter {
    pub column: u64,
    pub test: Test,
    pub value: Value,
}
/// What the rows, or the groups if there are any, are sorted by.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum By {
    /// Of groups only the column that they are of.
    Column(u64),
    /// How many rows a group has.
    Rows,
    /// Of the second column of [`Query::group`], as the next two.
    Sum,
    Smallest,
    Largest,
}
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Query {
    /// The number of the table in the description of the window.
    pub table: u64,
    /// All of them must hold. At most [`FILTERS`].
    pub filters: Vec<Filter>,
    /// By what, and whether the largest comes first.
    pub sort: Option<(By, bool)>,
    /// One row for each different value of the first column, with sums of the second one. The same amount is
    /// one value, however it is written. Where none is known the text counts, letter by letter.
    pub group: Option<(u64, Option<u64>)>,
    /// The page: how many rows, at most [`PAGE`], and how many before them are left out.
    pub first: u16,
    pub skip: u32,
    /// Give all rows found, and not only the page. See [`Found::kept`].
    pub keep: bool,
}
impl Query {
    /// Whether it keeps every rule. Which columns there are and what they are worth only the engine knows.
    pub fn check(&self) -> Result<()> {
        if self.filters.len() > FILTERS || self.first > PAGE {
            return Err(Error::TooLarge);
        }
        for f in &self.filters {
            match &f.value {
                Value::Text(text) if text.len() > VALUE => return Err(Error::TooLarge),
                Value::Amount(..) if f.test == Test::Contains => return Err(Error::Invalid),
                Value::Amount(_, worth) => worth.check()?,
                _ => {}
            }
        }
        let of = self.group.and_then(|(_, of)| of);
        let by = match self.sort {
            Some((By::Column(column), _)) => Some(column),
            Some((By::Rows, _)) if self.group.is_none() => return Err(Error::Invalid),
            Some((By::Sum | By::Smallest | By::Largest, _)) if of.is_none() => {
                return Err(Error::Invalid);
            }
            _ => None,
        };
        let filtered = self.filters.iter().map(|f| f.column);
        let mut named = filtered.chain(self.group.map(|g| g.0)).chain(of).chain(by);
        if self.table == 0 || named.any(|column| column == 0) {
            return Err(Error::Invalid);
        }
        // All rows up to the end of the page are held while the rest is looked at.
        if self.sort.is_some() && self.group.is_none() && self.page().end > ROWS {
            return Err(Error::TooLarge);
        }
        Ok(())
    }
    /// The places of the page among the rows found.
    pub fn page(&self) -> std::ops::Range<usize> {
        let skip = self.skip as usize;
        skip..skip.saturating_add(self.first.into())
    }
}
#[derive(Clone, Default, Eq, PartialEq)]
pub struct Cell {
    /// As the app writes it, at most [`CELL`] bytes.
    pub text: String,
    /// In the smallest unit of the column's [`Worth`]: with two digits 1310.00 is 131000. None if the app
    /// does not say it.
    pub amount: Option<i64>,
}
#[derive(Clone, Default, Eq, PartialEq)]
pub struct FoundColumn {
    pub name: String,
    pub worth: Option<Worth>,
}
/// What a column of amounts comes to over all rows that match, not only those that are given.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct Total {
    /// Its place in [`Found::columns`]. Of groups there is only that of their sums, at 2, and the numbers are of
    /// the rows in all groups, not of the groups.
    pub column: u16,
    /// Of the amounts that are known. None if there is none, and then the next two are 0 and say nothing.
    pub sum: Option<i128>,
    pub smallest: i64,
    pub largest: i64,
    /// In how many of the rows that match the amount is not known.
    pub unknown: u64,
}
#[derive(Clone, Default, Eq, PartialEq)]
pub struct Found {
    /// How many rows the table has.
    pub all: u64,
    /// How many of those that were looked at match, also if there are groups.
    pub matching: u64,
    /// How many rows or groups are as good as the first one. 0 without a sort, and if no value to sort by is
    /// known.
    pub shares_first: u64,
    /// How many rows are not in `matching` only because a filter asks for an amount that the app does not name.
    /// They pass every other filter, and could match or not. So tell this number, whenever it is not 0.
    pub unknown: u64,
    /// How many rows were looked at.
    pub walked: u64,
    /// All rows were looked at. If not, there are no totals, and also no rows if they were to be sorted or in
    /// groups.
    pub complete: bool,
    /// Those of the table. Of groups: the value, "rows", and if sums were asked for "sum of", "smallest" and
    /// "largest" with the name of that column.
    pub columns: Vec<FoundColumn>,
    pub totals: Vec<Total>,
    /// Each with one cell for each column. All of them if `kept`, else the page.
    pub rows: Vec<Vec<Cell>>,
    /// `rows` are all that were found, in their order, and [`page`](Self::page) has those of the page.
    /// It is so for groups, and with [`Query::keep`] if there are at most [`ROWS`] rows and [`CELLS`] cells, and they fit in [`ROOM`].
    pub kept: bool,
}
impl Found {
    /// Whether it makes sense in itself.
    pub fn check(&self) -> Result<()> {
        let cells = self.rows.len().saturating_mul(self.columns.len());
        if self.columns.len() > COLUMNS || self.rows.len() > ROWS || cells > CELLS {
            return Err(Error::TooLarge);
        }
        for column in &self.columns {
            if column.name.len() > NAME + WORDS {
                return Err(Error::TooLarge);
            }
            column.worth.as_ref().map_or(Ok(()), Worth::check)?
        }
        let half = self.shares_first > 0 || !self.totals.is_empty() || self.kept;
        if self.walked > self.all
            || self
                .matching
                .checked_add(self.unknown)
                .is_none_or(|n| n > self.walked)
            || self.shares_first > self.matching
            || self.rows.len() as u64 > self.matching
            || self.complete && self.walked != self.all
            || !self.complete && half
            || !self.totals.is_sorted_by(|a, b| a.column < b.column)
        {
            return Err(Error::Invalid);
        }
        self.totals.iter().try_for_each(|t| self.check_total(t))?;
        for row in &self.rows {
            if row.len() != self.columns.len() || row.is_empty() {
                return Err(Error::Invalid);
            }
            for (cell, column) in row.iter().zip(&self.columns) {
                if cell.text.len() > CELL {
                    return Err(Error::TooLarge);
                }
                if cell.amount.is_some() && column.worth.is_none() {
                    return Err(Error::Invalid);
                }
            }
        }
        Ok(())
    }
    /// How many rows the page has to have, if there are no groups.
    fn on_page(&self, q: &Query) -> u64 {
        if !self.complete && q.sort.is_some() {
            return 0;
        }
        let left = self.matching.saturating_sub(q.skip.into());
        left.min(q.first.into())
    }
    /// The rows of the page that was asked for. Of kept rows that is a part of them.
    pub fn page(&self, q: &Query) -> &[Vec<Cell>] {
        if !self.kept {
            return &self.rows;
        }
        let len = self.rows.len();
        let page = q.page();
        &self.rows[page.start.min(len)..page.end.min(len)]
    }
    fn check_total(&self, t: &Total) -> Result<()> {
        let column = self.columns.get(usize::from(t.column));
        let known = self.matching.checked_sub(t.unknown);
        let (Some(known), true) = (known, column.is_some_and(|c| c.worth.is_some())) else {
            return Err(Error::Invalid);
        };
        let right = match t.sum {
            None => known == 0 && (t.smallest, t.largest) == (0, 0),
            Some(sum) => {
                let times = |amount: i64| i128::from(known) * i128::from(amount);
                known > 0 && (times(t.smallest)..=times(t.largest)).contains(&sum)
            }
        };
        if !right {
            return Err(Error::Invalid);
        }
        Ok(())
    }
    /// Whether each amount in the rows can be one of those that the totals are of. In groups a sum can be more than
    /// the largest one.
    fn agrees(&self, q: &Query) -> bool {
        let within = |t: &Total, column: usize| {
            let amounts = self.rows.iter().filter_map(|row| row.get(column)?.amount);
            let known = t.sum.map(|_| t.smallest..=t.largest);
            let mut wrong = amounts.filter(|a| known.as_ref().is_none_or(|k| !k.contains(a)));
            wrong.next().is_none()
        };
        let its = |t: &Total| match q.group {
            None => within(t, t.column.into()),
            Some(_) => within(t, 3) && within(t, 4),
        };
        self.totals.iter().all(its)
    }
    /// Whether it can be the answer to this question, also with all the rows that it has to have, so that nobody
    /// can pass a part off as the whole. For whoever asked, after [`check`](Self::check).
    pub fn answers(&self, q: &Query) -> Result<()> {
        let wrong = match q.group {
            None => {
                let worth = self.columns.iter().filter(|c| c.worth.is_some());
                let totals = if self.complete { worth.count() } else { 0 };
                self.kept && !q.keep
                    || self.page(q).len() as u64 != self.on_page(q)
                    || self.totals.len() != totals
            }
            Some((_, of)) => {
                // Each row found is in one group.
                let rows = |row: &Vec<Cell>| u64::try_from(row.get(1)?.amount?).ok();
                let rows = |sum: u64, row| sum.checked_add(rows(row).filter(|n| *n > 0)?);
                let rows = self.rows.iter().try_fold(0, rows);
                let all = if self.complete { self.matching } else { 0 };
                self.columns.len() != if of.is_some() { 5 } else { 2 }
                    || self.complete != self.kept
                    || rows != Some(all)
                    || self.shares_first > self.rows.len() as u64
                    || self.totals.len() != usize::from(of.is_some() && self.complete)
                    || self.totals.iter().any(|t| t.column != 2)
            }
        };
        let ordered = q.sort.is_some() || q.group.is_some();
        let amounts = |f: &Filter| matches!(f.value, Value::Amount(..));
        if wrong
            || !self.agrees(q)
            || q.group.is_none() && self.kept && self.rows.len() as u64 != self.matching
            || !self.kept && self.rows.len() > usize::from(q.first)
            || self.shares_first > 0 && q.sort.is_none()
            || self.unknown > 0 && !q.filters.iter().any(amounts)
            || !self.complete && ordered && !self.rows.is_empty()
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }
}
/// Why a question has no answer. A number is that of a column in the question.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refused {
    NoTable,
    /// The table has no such column, or the groups have none to sort by. 0 if [`Query::check`] refuses the
    /// question.
    NoColumn(u64),
    /// The app does not say what the cells of this column are worth, or it says so and the filter is no amount.
    NoWorth(u64),
    /// By the letters this column would be in another order than by its numbers.
    Letters(u64),
    /// More than [`ROWS`], or they do not fit in [`ROOM`].
    TooManyGroups,
    /// It is in a private part.
    Private,
    /// The app changed the table while it was searched, or since the question was made: a column of a filter counts
    /// something else than the filter says. With a new description of the window it can have an answer.
    Changed,
}
impl Refused {
    /// Whether it can be the answer to this question. For whoever asked.
    pub fn answers(self, q: &Query) -> Result<()> {
        let column = match self {
            Self::NoColumn(c) | Self::NoWorth(c) | Self::Letters(c) => c,
            Self::TooManyGroups if q.group.is_none() => return Err(Error::Invalid),
            _ => return Ok(()),
        };
        let sorted = match q.sort {
            Some((By::Column(column), _)) => Some(column),
            _ => None,
        };
        let (group, of) = q.group.unzip();
        let mut named = q.filters.iter().map(|f| f.column);
        if named.any(|c| c == column) || [sorted, group, of.flatten()].contains(&Some(column)) {
            return Ok(());
        }
        Err(Error::Invalid)
    }
}
pub type Answer = std::result::Result<Found, Refused>;
/// The rows that are searched. They must stay the same as long as an [`Engine`] looks at them.
pub trait Rows {
    fn len(&self) -> usize;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// The first [`COLUMNS`] count.
    fn columns(&self) -> Vec<FoundColumn>;
    /// Both places are less than what the two above say.
    fn cell(&self, at: usize, column: usize) -> Cell;
}
impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Text(_) => "Text",
            Self::Amount(..) => "Amount",
        })
    }
}
impl fmt::Debug for Cell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Cell of {} bytes", self.text.len())
    }
}
impl fmt::Debug for FoundColumn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FoundColumn of {} bytes", self.name.len())
    }
}
impl fmt::Debug for Total {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Total of column {}", self.column)
    }
}
impl fmt::Debug for Found {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Found")
            .field("all", &self.all)
            .field("matching", &self.matching)
            .field("unknown", &self.unknown)
            .field("walked", &self.walked)
            .field("complete", &self.complete)
            .field("columns", &self.columns.len())
            .field("rows", &self.rows.len())
            .field("kept", &self.kept)
            .finish_non_exhaustive()
    }
}
