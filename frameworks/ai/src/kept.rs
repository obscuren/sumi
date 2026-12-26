//! Rows that a `find` has kept, for another `find` or for a file.
//!
//! They go from the app to the program and not through the model, which gets their name, how many there are and the
//! first ones.

use std::collections::VecDeque;
use std::fmt;

use sumi_exchange::find::{self, Cell, Engine, Found, FoundColumn, Packed, ROWS};

use crate::found::{Rest, Table};
use crate::tools::{KEEP_FIRST, Name};
use crate::{Code, FindRequest, Outcome};

/// How many bytes of memory all kept rows take together at most. All that an [`Engine`] keeps fits: it takes less here
/// than on its way from an app.
///
/// A `find` in them needs up to 2.5 MiB more while it runs, as `tests/memory.rs` measures: for the new rows, and for
/// what each group comes to or each row is sorted by.
const BYTES: usize = 1024 * 1024;
/// What their names begin with. [`Names`](crate::Names) never draws these letters.
const SIGN: &str = "@rows";

/// All rows that are kept in one conversation. Together there are at most 20,000 rows and 1 MiB, and the oldest
/// ones go first.
///
/// Its `Debug` tells how many there are, as they are texts of apps.
#[derive(Default)]
pub struct Kept {
    /// The oldest first.
    all: VecDeque<KeptRows>,
    /// How many got a name. No name is given twice.
    named: usize,
}

/// Rows with a name. It answers a `find` as the table of an app does.
pub struct KeptRows {
    name: String,
    columns: Vec<FoundColumn>,
    rows: Packed,
    bytes: usize,
}

/// What came of keeping rows.
pub(crate) struct New {
    pub(crate) name: String,
    /// The sets that had to go for it.
    pub(crate) gone: Vec<String>,
}

impl fmt::Debug for Kept {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Kept({})", self.all.len())
    }
}

impl fmt::Debug for KeptRows {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "KeptRows({})", self.rows.len())
    }
}

impl Kept {
    /// Keeps what was found, and gives the name for it. `None` if it is not all that was found
    /// ([`Found::kept`]), if there is no row, or if it is too much.
    pub fn keep(&mut self, found: &Found) -> Option<String> {
        self.take(found).map(|new| new.name)
    }

    /// The same, and it says which other ones had to go. They go before the new one is made, so there is never more than
    /// the limit.
    pub(crate) fn take(&mut self, found: &Found) -> Option<New> {
        if !found.kept || found.check().is_err() {
            return None;
        }
        let width = found.columns.len();
        let bytes = bytes(&found.columns, Packed::size_of(width, &found.rows));
        let gone = self.make_room(found.rows.len(), bytes)?;
        let mut rows = Packed::new(width);
        found.rows.iter().for_each(|row| rows.push(row));
        rows.shrink();
        let name = self.add(found.columns.clone(), rows, bytes);
        Some(New { name, gone })
    }

    /// Drops the oldest ones until there is room for so much more. `None`, and nothing goes, if there is no row or
    /// never enough room.
    fn make_room(&mut self, mut rows: usize, mut bytes: usize) -> Option<Vec<String>> {
        if rows == 0 || rows > ROWS || bytes > BYTES {
            return None;
        }
        let fits = self.all.iter().rev().take_while(|kept| {
            rows += kept.rows.len();
            bytes += kept.bytes;
            rows <= ROWS && bytes <= BYTES
        });
        let old = self.all.len() - fits.count();
        Some(self.all.drain(..old).map(|kept| kept.name).collect())
    }

    fn add(&mut self, columns: Vec<FoundColumn>, rows: Packed, bytes: usize) -> String {
        self.named += 1;
        let name = format!("{SIGN}{}", self.named);
        self.all.push_back(KeptRows {
            name: name.clone(),
            columns,
            rows,
            bytes,
        });
        name
    }

    /// The rows with this name. The oldest ones can be gone.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&KeptRows> {
        self.all.iter().find(|rows| rows.name == name)
    }

    /// Forgets the rows with this name, as when the person takes away the window that they came from.
    pub fn forget(&mut self, name: &str) {
        self.all.retain(|rows| rows.name != name);
    }

    /// Forgets all of them. For a new conversation.
    pub fn clear(&mut self) {
        *self = Kept::default();
    }

    /// The answer to a `find` in kept rows. `None` if it asks for something else, such as the table of an app: then
    /// go to [`Tables`](crate::Tables).
    #[must_use]
    pub fn find(&mut self, asked: &FindRequest, code: &Code) -> Option<Outcome> {
        if !asked.table.as_str().starts_with(SIGN) {
            return None;
        }
        let rows = match self.named(&asked.table) {
            Ok(rows) => rows,
            Err(why) => return Some(Outcome::Bad(why)),
        };
        let table = rows.table();
        // Any number does, as the engine has only this table.
        const NODE: u64 = 1;
        let query = match table.query(asked, NODE) {
            Ok(query) => query,
            Err(why) => return Some(Outcome::Bad(why)),
        };
        let place = |id: u64| usize::try_from(id).ok()?.checked_sub(1);
        let found = Engine::new(query, rows, &place).and_then(|mut engine| {
            engine.step(rows, usize::MAX)?;
            Ok(engine.end_packed())
        });
        let (found, all) = match found {
            Ok(found) => found,
            Err(why) => return Some(table.refused(asked, &why)),
        };
        let mut rest = Rest::of_page(&found.rows);
        let mut new = None;
        if let Some(all) = all {
            let sizes = (0..all.len()).map(|at| (all.cell(at, 0), all.cell(at, 1)));
            rest = rest.with_groups(asked, sizes);
            let bytes = bytes(&found.columns, all.size());
            // The rows that were searched can go for those that were found in them.
            new = self.make_room(all.len(), bytes).map(|gone| New {
                name: self.add(found.columns.clone(), all, bytes),
                gone,
            });
        }
        Some(table.says(asked, &found, &rest, new, code))
    }

    /// The rows with this name, or the sentence for the model.
    pub(crate) fn named(&self, name: &Name) -> Result<&KeptRows, String> {
        let name = name.as_str();
        if let Some(rows) = self.get(name) {
            return Ok(rows);
        }
        // `@rows01` was never one.
        let number = name.strip_prefix(SIGN).and_then(|n| n.parse().ok());
        let number = number.filter(|n: &usize| name[SIGN.len()..] == n.to_string());
        if number.is_some_and(|n| (1..=self.named).contains(&n)) {
            return Err(format!(
                "Sumi: {name} is not kept any more. Make the find again."
            ));
        }
        let fit: Vec<_> = self.all.iter().map(|rows| rows.name.as_str()).collect();
        let hint = match fit.is_empty() {
            true => KEEP_FIRST.into(),
            false => format!("There are: {}.", fit.join(", ")),
        };
        Err(format!("Sumi: {name} is no name of kept rows. {hint}"))
    }
}

/// What a set takes, with all that is beside its rows: a table can have few rows and long titles.
fn bytes(columns: &[FoundColumn], rows: usize) -> usize {
    let unit = |column: &FoundColumn| column.worth.as_ref().map_or(0, |worth| worth.unit.len());
    let column = |column: &FoundColumn| size_of::<FoundColumn>() + column.name.len() + unit(column);
    size_of::<KeptRows>() + columns.iter().map(column).sum::<usize>() + rows
}

impl KeptRows {
    pub(crate) fn table(&self) -> Table {
        Table::of_kept(&self.columns)
    }
}

impl find::Rows for KeptRows {
    fn len(&self) -> usize {
        self.rows.len()
    }

    fn columns(&self) -> Vec<FoundColumn> {
        self.columns.clone()
    }

    fn cell(&self, at: usize, column: usize) -> Cell {
        self.rows.cell(at, column)
    }
}

#[cfg(test)]
mod tests;
