//! Walks over the rows of a table, some at a time, so that whoever does it can take input in between.
//!
//! It reads a cell only if the question needs it. What it holds has a bound that does not grow with the table:
//! places and the values to sort by of at most [`ROWS`] rows, at most [`ROWS`] groups, a page, and [`ROOM`] bytes
//! of rows to keep.
use super::*;
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BinaryHeap},
    result,
};

/// Room for all of an answer but its rows.
const HEAD: usize = 8 * 1024;

/// What a filter asks of a cell. A text is in lower case.
enum Sieve {
    Is(String),
    Contains(String),
    Amount(Test, i64),
}
impl Sieve {
    fn new(f: Filter, worth: Option<&Worth>) -> result::Result<Self, Refused> {
        Ok(match (f.test, f.value) {
            (Test::Is, Value::Text(text)) => Self::Is(lower(&text)),
            (Test::Contains, Value::Text(text)) => Self::Contains(lower(&text)),
            (test, Value::Amount(amount, read)) if worth.is_some() => {
                if worth != Some(&read) {
                    return Err(Refused::Changed);
                }
                Self::Amount(test, amount)
            }
            _ => return Err(Refused::NoWorth(f.column)),
        })
    }
    /// None if it asks for an amount that is not known.
    fn lets(&self, cell: &Cell) -> Option<bool> {
        Some(match self {
            Self::Is(text) => lower(&cell.text) == *text,
            Self::Contains(text) => lower(&cell.text).contains(text),
            Self::Amount(test, than) => {
                let amount = cell.amount?;
                match test {
                    Test::Is => amount == *than,
                    Test::Above => amount > *than,
                    Test::AtLeast => amount >= *than,
                    Test::Below => amount < *than,
                    Test::AtMost => amount <= *than,
                    Test::Contains => false,
                }
            }
        })
    }
}
fn lower(text: &str) -> String {
    text.chars().flat_map(char::to_lowercase).collect()
}
/// Where a row or group stands in the list. The least one is first, and one with an unknown value last,
/// whichever way the list goes.
#[derive(Clone, Eq, Ord, PartialEq, PartialOrd)]
enum Rank {
    Known(i128),
    Up(String),
    Down(Reverse<String>),
    Unknown,
}
impl Rank {
    fn amount(amount: Option<i128>, down: bool) -> Self {
        // `!` turns the order round, and unlike `-` it has a result for every number.
        amount.map_or(Self::Unknown, |a| Self::Known(if down { !a } else { a }))
    }
    /// `column` is that of the question, for a refusal.
    fn cell(cell: &Cell, worth: bool, down: bool, column: u64) -> result::Result<Self, Refused> {
        if worth {
            return Ok(Self::amount(cell.amount.map(i128::from), down));
        }
        let mut letters = cell.text.chars().skip_while(|c| !c.is_alphanumeric());
        if letters.next().is_some_and(char::is_numeric) {
            return Err(Refused::Letters(column));
        }
        let text = lower(&cell.text);
        Ok(if down {
            Self::Down(Reverse(text))
        } else {
            Self::Up(text)
        })
    }
}
/// The best one so far, and how many are as good.
#[derive(Default)]
struct First(Option<(Rank, u64)>);
impl First {
    fn see(&mut self, rank: &Rank) {
        match &mut self.0 {
            Some((best, share)) if best == rank => *share += 1,
            Some((best, _)) if &*best < rank => {}
            first => *first = Some((rank.clone(), 1)),
        }
    }
    fn share(&self) -> u64 {
        match &self.0 {
            None | Some((Rank::Unknown, _)) => 0,
            Some((_, share)) => *share,
        }
    }
}
/// The amounts of one column in some rows.
#[derive(Clone, Copy, Default)]
struct Tally {
    sum: i128,
    /// The smallest and the largest one. None if none is known.
    ends: Option<(i64, i64)>,
    unknown: u64,
}
impl Tally {
    fn add(&mut self, amount: Option<i64>) {
        let Some(a) = amount else {
            self.unknown += 1;
            return;
        };
        self.sum += i128::from(a);
        let (smallest, largest) = self.ends.unwrap_or((a, a));
        self.ends = Some((smallest.min(a), largest.max(a)))
    }
    fn total(&self, column: usize) -> Total {
        let (smallest, largest) = self.ends.unwrap_or_default();
        Total {
            column: column as u16,
            sum: self.ends.map(|_| self.sum),
            smallest,
            largest,
            unknown: self.unknown,
        }
    }
    /// The sum, the smallest and the largest one. As long as one amount is not known, none of them is.
    fn numbers(&self) -> [Option<i128>; 3] {
        let ends = self.ends.filter(|_| self.unknown == 0);
        let (smallest, largest) = ends.unzip();
        let sum = ends.map(|_| self.sum);
        [sum, smallest.map(i128::from), largest.map(i128::from)]
    }
    fn cells(&self, worth: &Worth) -> [Cell; 3] {
        let Some((smallest, largest)) = self.ends else {
            let none = || Cell {
                text: "not known".into(),
                amount: None,
            };
            return [none(), none(), none()];
        };
        [self.sum, smallest.into(), largest.into()].map(|amount| {
            let mut text = worth.show(amount);
            if self.unknown > 0 {
                text.push_str(&format!(", not known in {}", self.unknown))
            }
            Cell {
                text,
                amount: i64::try_from(amount).ok().filter(|_| self.unknown == 0),
            }
        })
    }
}
/// What tells one group from the others.
#[derive(Eq, Ord, PartialEq, PartialOrd)]
enum Same {
    Amount(i64),
    Text(String),
}
struct Group {
    /// As it is written in the first row of the group.
    value: Cell,
    /// Only if they are sorted by their value.
    rank: Option<Rank>,
    rows: u64,
    tally: Tally,
}
impl Group {
    /// Call it once, as it takes the rank of the value.
    fn rank(&mut self, sort: &Sorting) -> Rank {
        let [sum, smallest, largest] = self.tally.numbers();
        let amount = match sort.by {
            By::Column(_) => return self.rank.take().unwrap_or(Rank::Unknown),
            By::Rows => Some(self.rows.into()),
            By::Sum => sum,
            By::Smallest => smallest,
            By::Largest => largest,
        };
        Rank::amount(amount, sort.down)
    }
    /// Call it once, as it takes the value.
    fn row(&mut self, worth: Option<&Worth>) -> Vec<Cell> {
        let rows = Cell {
            text: Worth::default().show(self.rows.into()),
            amount: i64::try_from(self.rows).ok(),
        };
        let numbers = worth.iter().flat_map(|w| self.tally.cells(w));
        let value = std::mem::take(&mut self.value);
        [value, rows].into_iter().chain(numbers).collect()
    }
}
struct Groups {
    column: usize,
    of: Option<usize>,
    places: BTreeMap<Same, usize>,
    /// In the order of the table.
    all: Vec<Group>,
    /// What is left for their values.
    room: usize,
    /// How many have their rank.
    ranked: usize,
}
impl Groups {
    fn titles(&self, columns: &[FoundColumn]) -> Vec<FoundColumn> {
        let rows = FoundColumn {
            name: "rows".into(),
            worth: Some(Worth::default()),
        };
        let mut titles = vec![columns[self.column].clone(), rows];
        if let Some(of) = self.of.map(|at| &columns[at]) {
            let words = ["sum of", "smallest", "largest"];
            titles.extend(words.map(|word| FoundColumn {
                name: format!("{word} {}", of.name),
                worth: of.worth.clone(),
            }))
        }
        titles
    }
}
/// The rows that are to be given, or the start of them.
struct Taken {
    page: std::ops::Range<usize>,
    given: Vec<Vec<Cell>>,
    /// All of them, as long as they are wanted and not too many.
    kept: Option<Vec<Vec<Cell>>>,
    room: usize,
}
impl Taken {
    fn wants(&self, nth: usize) -> bool {
        self.kept.is_some() || self.page.contains(&nth)
    }
    fn take(&mut self, nth: usize, row: Vec<Cell>) {
        if self.page.contains(&nth) {
            self.given.push(row.clone())
        }
        let Some(kept) = &mut self.kept else { return };
        let left = self.room.checked_sub(size(&row));
        if let Some(left) = left.filter(|_| kept.len() < ROWS) {
            self.room = left;
            kept.push(row)
        } else {
            self.kept = None
        }
    }
}
fn size(row: &[Cell]) -> usize {
    row.iter().map(Cell::size).sum()
}
/// The cells of one row, each read once and only if it is needed.
struct Line<'a> {
    rows: &'a dyn Rows,
    columns: &'a [FoundColumn],
    at: usize,
    cells: Vec<Option<Cell>>,
}
impl<'a> Line<'a> {
    fn new(rows: &'a dyn Rows, columns: &'a [FoundColumn], at: usize) -> Self {
        Self {
            rows,
            columns,
            at,
            cells: vec![None; columns.len()],
        }
    }
    fn cell(&mut self, column: usize) -> &Cell {
        self.cells[column].get_or_insert_with(|| {
            let mut cell = self.rows.cell(self.at, column);
            cell.text.truncate(cell.text.floor_char_boundary(CELL));
            // Nobody said what it counts.
            cell.amount = cell.amount.filter(|_| self.columns[column].worth.is_some());
            cell
        })
    }
    fn all(mut self) -> Vec<Cell> {
        (0..self.columns.len())
            .map(|column| self.cell(column).clone())
            .collect()
    }
}
/// How the list goes. A column has its number in the question and its place in the table.
struct Sorting {
    by: By,
    column: Option<(u64, usize)>,
    down: bool,
}
/// Answers one [`Query`]. Call [`step`](Self::step) until it says that it is over, or as long as there is time,
/// and then [`end`](Self::end).
pub struct Engine {
    all: usize,
    keep: bool,
    /// Those of the table.
    columns: Vec<FoundColumn>,
    /// Those of the answer, if there are groups.
    titles: Option<Vec<FoundColumn>>,
    filters: Vec<(usize, Sieve)>,
    sort: Option<Sorting>,
    groups: Option<Groups>,
    /// By the place in the columns of the answer, and in those of the table.
    tallies: Vec<(usize, usize, Tally)>,
    walked: usize,
    matching: usize,
    unknown: u64,
    first: First,
    /// The best rows so far, as many as can still be given. The worst one is on top.
    best: BinaryHeap<(Rank, usize)>,
    /// Their places in the table, once all rows were looked at.
    order: Option<Vec<usize>>,
    /// The last ones of them, from the end on, until all are there.
    placed: Vec<usize>,
    /// How many of those were read.
    read: usize,
    taken: Taken,
    over: bool,
    refused: Option<Refused>,
}
impl Engine {
    /// `column` gives the place of a column in [`Rows::columns`] by its number in the question.
    pub fn new(
        q: Query,
        rows: &dyn Rows,
        column: &dyn Fn(u64) -> Option<usize>,
    ) -> result::Result<Self, Refused> {
        q.check().map_err(|_| Refused::NoColumn(0))?;
        let mut columns = rows.columns();
        columns.truncate(COLUMNS);
        for c in &mut columns {
            c.name.truncate(c.name.floor_char_boundary(NAME));
            c.worth.take_if(|w| w.check().is_err());
        }
        let place = |id| {
            let at = column(id).filter(|at| *at < columns.len());
            at.ok_or(Refused::NoColumn(id))
        };
        let worth = |at: usize| columns[at].worth.is_some();
        let page = q.page();
        let mut filters = Vec::new();
        for f in q.filters {
            let at = place(f.column)?;
            filters.push((at, Sieve::new(f, columns[at].worth.as_ref())?))
        }
        let mut groups = None;
        if let Some((id, of)) = q.group {
            let column = place(id)?;
            let of = of.map(|id| Ok((id, place(id)?))).transpose()?;
            if let Some((id, _)) = of.filter(|(_, at)| !worth(*at)) {
                return Err(Refused::NoWorth(id));
            }
            groups = Some(Groups {
                column,
                of: of.map(|(_, at)| at),
                places: BTreeMap::new(),
                all: Vec::new(),
                room: ROOM - HEAD,
                ranked: 0,
            })
        }
        let mut sort = None;
        if let Some((by, down)) = q.sort {
            let column = match by {
                // The groups have no other column of the table.
                By::Column(id) if q.group.is_some_and(|(of, _)| of != id) => {
                    return Err(Refused::NoColumn(id));
                }
                By::Column(id) => Some((id, place(id)?)),
                _ => None,
            };
            sort = Some(Sorting { by, column, down })
        }
        let tallies = match &groups {
            Some(groups) => groups.of.map(|at| (2, at)).into_iter().collect(),
            None => (0..columns.len()).map(|at| (at, at)).collect::<Vec<_>>(),
        };
        let tallies = tallies.into_iter().filter(|(_, at)| worth(*at));
        Ok(Self {
            all: rows.len(),
            keep: q.keep,
            tallies: tallies.map(|(to, at)| (to, at, Tally::default())).collect(),
            titles: groups.as_ref().map(|g| g.titles(&columns)),
            columns,
            filters,
            taken: Taken {
                // Of groups all are kept.
                page: if groups.is_some() { 0..0 } else { page },
                given: Vec::new(),
                kept: (q.keep || groups.is_some()).then(Vec::new),
                room: ROOM - HEAD,
            },
            sort,
            groups,
            walked: 0,
            matching: 0,
            unknown: 0,
            first: First::default(),
            best: BinaryHeap::new(),
            order: None,
            placed: Vec::new(),
            read: 0,
            over: false,
            refused: None,
        })
    }
    /// Does `count` small pieces of work at most: it looks at a row of the table, puts one in its place, or reads
    /// one that is to be given. Returns whether that was the last. A refusal is final: each later call gives
    /// it again.
    pub fn step(&mut self, rows: &dyn Rows, count: usize) -> result::Result<bool, Refused> {
        if let Some(why) = self.refused {
            return Err(why);
        }
        // Another table than that which it began with. What was found so far is all that it can say.
        if rows.len() != self.all {
            return Ok(true);
        }
        for _ in 0..count {
            if self.over {
                break;
            }
            let done = match &self.order {
                _ if self.walked < self.all => self.look(rows),
                None => {
                    self.place();
                    Ok(())
                }
                Some(_) => self.read(rows),
            };
            if let Err(why) = done {
                self.refused = Some(why);
                return Err(why);
            }
        }
        Ok(self.over)
    }
    /// The next row of the table.
    fn look(&mut self, rows: &dyn Rows) -> result::Result<(), Refused> {
        let at = self.walked;
        let mut line = Line::new(rows, &self.columns, at);
        self.walked += 1;
        let mut known = true;
        for (column, filter) in &self.filters {
            match filter.lets(line.cell(*column)) {
                Some(true) => {}
                Some(false) => return Ok(()),
                // A later one can still leave the row out.
                None => known = false,
            }
        }
        if !known {
            self.unknown += 1;
            return Ok(());
        }
        let nth = self.matching;
        self.matching += 1;
        for (_, column, tally) in &mut self.tallies {
            tally.add(line.cell(*column).amount)
        }
        let by_column = self.sort.as_ref().and_then(|s| Some((s.column?, s.down)));
        let rank = |cell: &Cell| {
            let rank = by_column.map(|((id, at), down)| {
                let worth = self.columns[at].worth.is_some();
                Rank::cell(cell, worth, down, id)
            });
            rank.transpose()
        };
        if let Some(groups) = &mut self.groups {
            let value = line.cell(groups.column);
            let same = match value.amount {
                Some(amount) => Same::Amount(amount),
                None => Same::Text(value.text.clone()),
            };
            let new = groups.all.len();
            let place = *groups.places.entry(same).or_insert(new);
            if place == new {
                let left = groups.room.checked_sub(value.size());
                groups.room = left.filter(|_| new < ROWS).ok_or(Refused::TooManyGroups)?;
                groups.all.push(Group {
                    rank: rank(value)?,
                    value: value.clone(),
                    rows: 0,
                    tally: Tally::default(),
                })
            }
            let group = &mut groups.all[place];
            group.rows += 1;
            if let Some(of) = groups.of {
                group.tally.add(line.cell(of).amount)
            }
        } else if let Some(((_, column), _)) = by_column {
            if let Some(rank) = rank(line.cell(column))? {
                self.first.see(&rank);
                self.best.push((rank, at));
                let most = if self.keep { ROWS } else { self.taken.page.end };
                if self.best.len() > most {
                    self.best.pop();
                }
            }
        } else if self.taken.wants(nth) {
            self.taken.take(nth, line.all())
        }
        Ok(())
    }
    /// All rows were looked at, so the best ones, or the groups, can get their places: one with each call.
    fn place(&mut self) {
        let Some(sort) = &self.sort else {
            match &self.groups {
                Some(groups) => self.order = Some((0..groups.all.len()).collect()),
                None => self.over = true,
            }
            return;
        };
        if let Some(groups) = &mut self.groups
            && let Some(group) = groups.all.get_mut(groups.ranked)
        {
            let rank = group.rank(sort);
            self.first.see(&rank);
            self.best.push((rank, groups.ranked));
            groups.ranked += 1;
            return;
        }
        // The worst one comes first.
        if let Some((_, at)) = self.best.pop() {
            return self.placed.push(at);
        }
        let mut order = std::mem::take(&mut self.placed);
        order.reverse();
        self.order = Some(order)
    }
    /// The next one of the best rows, or the next group.
    fn read(&mut self, rows: &dyn Rows) -> result::Result<(), Refused> {
        let order = self.order.as_deref().unwrap_or_default();
        if self.groups.is_none() && self.matching > ROWS {
            self.taken.kept = None
        }
        let end = if self.taken.kept.is_some() {
            order.len()
        } else {
            self.read = self.read.max(self.taken.page.start);
            self.taken.page.end.min(order.len())
        };
        if self.read >= end {
            self.over = true;
            return Ok(());
        }
        let at = order[self.read];
        let row = match &mut self.groups {
            Some(groups) => {
                let worth = groups.of.and_then(|of| self.columns[of].worth.as_ref());
                groups.all[at].row(worth)
            }
            None => Line::new(rows, &self.columns, at).all(),
        };
        self.taken.take(self.read, row);
        if self.groups.is_some() && self.taken.kept.is_none() {
            return Err(Refused::TooManyGroups);
        }
        self.read += 1;
        Ok(())
    }
    /// What is known now. If [`step`](Self::step) was not over, that is less: see [`Found::complete`].
    pub fn end(self) -> Found {
        // A page that was read is right, also if there was no time for the rest that was to be kept.
        let paged = |order: &Vec<usize>| self.read >= self.taken.page.end.min(order.len());
        let paged = self.groups.is_none() && self.order.as_ref().is_some_and(paged);
        let complete = self.over || paged;
        let kept = self.taken.kept.filter(|_| self.over);
        let (is_kept, rows) = match kept {
            Some(kept) => (true, kept),
            // Half of a walk has no best rows.
            None if !complete && self.sort.is_some() => (false, Vec::new()),
            None => (false, self.taken.given),
        };
        let totals = self.tallies.iter().filter(|_| complete);
        Found {
            all: self.all as u64,
            matching: self.matching as u64,
            unknown: self.unknown,
            shares_first: if complete { self.first.share() } else { 0 },
            walked: self.walked as u64,
            complete,
            totals: totals.map(|(to, _, tally)| tally.total(*to)).collect(),
            columns: self.titles.unwrap_or(self.columns),
            rows,
            kept: is_kept,
        }
    }
}
