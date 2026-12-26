//! A table of the window as a search sees it, see [`find`](sumi_exchange::find).
//!
//! It has the rows that the table had when the search began, so a search that takes longer than one picture
//! never mixes two versions of them. A private column is not in it, so nobody can ask for that.
use super::*;
use crate::{
    table::{CELL, Column, Rows, Version},
    texts::clean,
};
use std::{cell::RefCell, rc::Rc, result};
use sumi_exchange::find::{self, Cell, FoundColumn, Refused};

/// Get it from [`Tree::searched`].
pub struct Searched {
    /// The number of the table in the description.
    number: u64,
    id: Id,
    /// Without the private ones.
    columns: Vec<Column>,
    version: Version,
    rows: Rc<dyn Rows>,
    /// The texts of the row that was read last, as a search takes its cells one after the other.
    last: RefCell<Option<(usize, Vec<(Id, String)>)>>,
}
impl Searched {
    /// The place in [`columns`](find::Rows::columns) of the column that had this number in the last
    /// description.
    pub fn place(&self, names: &Names, column: u64) -> Option<usize> {
        let (table, key) = names.column(column)?;
        let at = self.columns.iter().position(|c| c.key == key)?;
        (table == self.id).then_some(at)
    }
}
impl find::Rows for Searched {
    /// All that there are, also more than can be reached on the screen.
    fn len(&self) -> usize {
        self.rows.len()
    }
    fn columns(&self) -> Vec<FoundColumn> {
        let column = |c: &Column| FoundColumn {
            name: c.name.clone(),
            worth: c.worth(),
        };
        self.columns.iter().map(column).collect()
    }
    fn cell(&self, at: usize, column: usize) -> Cell {
        let c = &self.columns[column];
        let mut last = self.last.borrow_mut();
        let row = last.take().filter(|row| row.0 == at);
        let (_, cells) = last.insert(row.unwrap_or_else(|| (at, self.rows.row(at).cells)));
        let text = cells.iter().find(|(key, _)| *key == c.key);
        let text = text.map_or("", |(_, text)| text);
        Cell {
            // As on the screen.
            text: clean(text, CELL).0.into_owned(),
            amount: c.worth().and_then(|_| self.rows.amount(at, c.key)),
        }
    }
}
impl Tree {
    /// The table that had this number in the last description, if a new one would still tell of it.
    pub fn searched(&self, names: &Names, number: u64) -> result::Result<Searched, Refused> {
        let (id, t) = self.told_table(names, number)?;
        Ok(Searched {
            number,
            id,
            columns: t.told().cloned().collect(),
            version: t.version,
            rows: t.rows.clone(),
            last: RefCell::default(),
        })
    }
    /// Whether this is still what the table says. Other rows with the same version are the same ones in
    /// another order, which does not matter.
    pub fn still(&self, names: &Names, s: &Searched) -> result::Result<(), Refused> {
        let (id, t) = self.told_table(names, s.number)?;
        let what = |c: &Column| (c.key, c.name.clone(), c.amount.clone());
        let same = (id, t.version) == (s.id, s.version)
            // An app can change rows that it has given away, though it should not.
            && s.rows.version() == s.version
            && t.told().map(what).eq(s.columns.iter().map(what));
        if !same {
            return Err(Refused::Changed);
        }
        Ok(())
    }
    /// The names of the columns in this table whose amount cannot be told, for the maker of the app.
    pub fn wrong_amounts(&self, id: Id) -> impl Iterator<Item = &str> {
        let table = self.nodes.get(&id).and_then(|n| n.table.as_ref());
        let columns = table.into_iter().flat_map(|t| t.told());
        let wrong = columns.filter(|c| c.amount.is_some() && c.worth().is_none());
        wrong.map(|c| &*c.name)
    }
    fn told_table(&self, names: &Names, number: u64) -> result::Result<(Id, &Table), Refused> {
        let node = |id| Some((id, self.nodes.get(&id)?));
        let (id, n) = names
            .element(number)
            .and_then(node)
            .ok_or(Refused::NoTable)?;
        let t = n.table.as_ref().ok_or(Refused::NoTable)?;
        // It can have changed since the description.
        let mut around = std::iter::successors(Some(id), |id| self.nodes[id].parent);
        if !around.all(|id| self.nodes[&id].visible) {
            return Err(Refused::NoTable);
        }
        if self.in_private(id) {
            return Err(Refused::Private);
        }
        Ok((id, t))
    }
}
