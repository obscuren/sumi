//! A question in one message, and an answer in parts, each small enough for one.
use super::*;
use crate::{
    semantics::{PART, TOTAL},
    wire::{get, number, read_text, write_bytes},
};
const MAGIC: &[u8; 4] = b"SFA1";
const HEADER: usize = 8;
/// How many parts an answer has at most.
pub const PARTS: usize = TOTAL.div_ceil(PART);
/// How long an answer is at most, without what each part says of itself.
pub const ROOM: usize = TOTAL - PARTS * HEADER;

fn flag(b: &mut &[u8]) -> Result<bool> {
    match get(b)? {
        [0] => Ok(false),
        [1] => Ok(true),
        _ => Err(Error::Invalid),
    }
}
fn text(b: &mut &[u8], limit: usize) -> Result<String> {
    let text = read_text(b)?;
    if text.len() > limit {
        return Err(Error::TooLarge);
    }
    Ok(text)
}
fn u64(b: &mut &[u8]) -> Result<u64> {
    Ok(u64::from_le_bytes(get(b)?))
}
fn i64(b: &mut &[u8]) -> Result<i64> {
    Ok(i64::from_le_bytes(get(b)?))
}
/// How many of something follow.
fn count(b: &mut &[u8], limit: usize) -> Result<usize> {
    let [count] = get(b)?;
    if usize::from(count) > limit {
        return Err(Error::TooLarge);
    }
    Ok(count.into())
}
impl Worth {
    pub(crate) fn write(&self, b: &mut Vec<u8>) -> Result<()> {
        b.push(self.digits);
        write_bytes(b, self.unit.as_bytes())
    }
    pub(crate) fn read(b: &mut &[u8]) -> Result<Self> {
        let [digits] = get(b)?;
        let worth = Self {
            digits,
            unit: read_text(b)?,
        };
        worth.check()?;
        Ok(worth)
    }
}
impl Query {
    /// Fails if [`check`](Self::check) does.
    pub(crate) fn write(&self, b: &mut Vec<u8>) -> Result<()> {
        self.check()?;
        b.extend(self.table.to_le_bytes());
        b.push(self.filters.len() as u8);
        for f in &self.filters {
            b.extend(f.column.to_le_bytes());
            b.push(f.test as u8);
            match &f.value {
                Value::Text(text) => {
                    b.push(0);
                    write_bytes(b, text.as_bytes())?
                }
                Value::Amount(amount, worth) => {
                    b.push(1);
                    b.extend(amount.to_le_bytes());
                    worth.write(b)?
                }
            }
        }
        // 0 where there is none, as no column has that number.
        let (by, column, down) = match self.sort {
            None => (0, 0, false),
            Some((By::Column(column), down)) => (1, column, down),
            Some((By::Rows, down)) => (2, 0, down),
            Some((By::Sum, down)) => (3, 0, down),
            Some((By::Smallest, down)) => (4, 0, down),
            Some((By::Largest, down)) => (5, 0, down),
        };
        b.extend([by, down as u8]);
        let (group, of) = self.group.unwrap_or_default();
        for column in [column, group, of.unwrap_or(0)] {
            b.extend(column.to_le_bytes())
        }
        b.extend(self.first.to_le_bytes());
        b.extend(self.skip.to_le_bytes());
        b.push(self.keep as u8);
        Ok(())
    }
    pub(crate) fn read(b: &mut &[u8]) -> Result<Self> {
        let table = number(b)?;
        let filters = count(b, FILTERS)?;
        let filter = |_| {
            let column = number(b)?;
            let [test] = get(b)?;
            let test = Test::ALL.into_iter().find(|t| *t as u8 == test);
            Ok(Filter {
                column,
                test: test.ok_or(Error::Invalid)?,
                value: if flag(b)? {
                    Value::Amount(i64(b)?, Worth::read(b)?)
                } else {
                    Value::Text(text(b, VALUE)?)
                },
            })
        };
        let filters = (0..filters).map(filter).collect::<Result<_>>()?;
        let [by] = get(b)?;
        let down = flag(b)?;
        let (column, group, of) = (u64(b)?, u64(b)?, u64(b)?);
        let by = match by {
            0 if !down => None,
            1 => Some(By::Column(column)),
            2 => Some(By::Rows),
            3 => Some(By::Sum),
            4 => Some(By::Smallest),
            5 => Some(By::Largest),
            _ => return Err(Error::Invalid),
        };
        let sorts = matches!(by, Some(By::Column(_)));
        if column != 0 && !sorts || of != 0 && group == 0 {
            return Err(Error::Invalid);
        }
        let q = Self {
            table,
            filters,
            sort: by.map(|by| (by, down)),
            group: (group != 0).then_some((group, (of != 0).then_some(of))),
            first: u16::from_le_bytes(get(b)?),
            skip: u32::from_le_bytes(get(b)?),
            keep: flag(b)?,
        };
        q.check()?;
        Ok(q)
    }
}
impl Cell {
    /// How long it is on its way.
    pub(super) fn size(&self) -> usize {
        2 + self.text.len() + 1 + if self.amount.is_some() { 8 } else { 0 }
    }
    fn write(&self, b: &mut Vec<u8>) -> Result<()> {
        write_bytes(b, self.text.as_bytes())?;
        b.push(self.amount.is_some() as u8);
        b.extend(self.amount.iter().flat_map(|a| a.to_le_bytes()));
        Ok(())
    }
    fn read(b: &mut &[u8]) -> Result<Self> {
        Ok(Self {
            text: text(b, CELL)?,
            amount: if flag(b)? { Some(i64(b)?) } else { None },
        })
    }
}
impl Total {
    fn write(&self, b: &mut Vec<u8>) {
        b.extend(self.column.to_le_bytes());
        b.push(self.sum.is_some() as u8);
        b.extend(self.sum.unwrap_or(0).to_le_bytes());
        b.extend(self.smallest.to_le_bytes());
        b.extend(self.largest.to_le_bytes());
        b.extend(self.unknown.to_le_bytes())
    }
    fn read(b: &mut &[u8]) -> Result<Self> {
        let column = u16::from_le_bytes(get(b)?);
        let (known, sum) = (flag(b)?, i128::from_le_bytes(get(b)?));
        if !known && sum != 0 {
            return Err(Error::Invalid);
        }
        Ok(Self {
            column,
            sum: known.then_some(sum),
            smallest: i64(b)?,
            largest: i64(b)?,
            unknown: u64(b)?,
        })
    }
}
impl Found {
    fn write(&self, b: &mut Vec<u8>) -> Result<()> {
        self.check()?;
        let (first, unknown) = (self.shares_first, self.unknown);
        for n in [self.all, self.matching, first, unknown, self.walked] {
            b.extend(n.to_le_bytes())
        }
        b.extend([self.complete as u8, self.kept as u8]);
        b.push(self.columns.len() as u8);
        for column in &self.columns {
            write_bytes(b, column.name.as_bytes())?;
            b.push(column.worth.is_some() as u8);
            if let Some(worth) = &column.worth {
                worth.write(b)?
            }
        }
        b.push(self.totals.len() as u8);
        self.totals.iter().for_each(|t| t.write(b));
        b.extend((self.rows.len() as u32).to_le_bytes());
        for cell in self.rows.iter().flatten() {
            cell.write(b)?;
            if b.len() > ROOM {
                return Err(Error::TooLarge);
            }
        }
        Ok(())
    }
    fn read(b: &mut &[u8]) -> Result<Self> {
        let (all, matching) = (u64(b)?, u64(b)?);
        let (shares_first, unknown, walked) = (u64(b)?, u64(b)?, u64(b)?);
        let (complete, kept) = (flag(b)?, flag(b)?);
        let width = count(b, COLUMNS)?;
        let column = |_| {
            Ok(FoundColumn {
                name: text(b, NAME + WORDS)?,
                worth: if flag(b)? {
                    Some(Worth::read(b)?)
                } else {
                    None
                },
            })
        };
        let columns: Vec<_> = (0..width).map(column).collect::<Result<_>>()?;
        let totals = count(b, COLUMNS)?;
        let totals = (0..totals).map(|_| Total::read(b)).collect::<Result<_>>()?;
        let rows = u32::from_le_bytes(get(b)?) as usize;
        // A row without a cell takes no bytes, so their number would be all that a sender needs.
        if rows > ROWS || rows * columns.len() > CELLS || rows > 0 && columns.is_empty() {
            return Err(Error::TooLarge);
        }
        // A list that grows takes twice as much as it needs, and there are many of them.
        let mut given = Vec::with_capacity(rows);
        for _ in 0..rows {
            let mut row = Vec::with_capacity(columns.len());
            for _ in 0..columns.len() {
                row.push(Cell::read(b)?)
            }
            given.push(row)
        }
        let found = Self {
            all,
            matching,
            shares_first,
            unknown,
            walked,
            complete,
            columns,
            totals,
            rows: given,
            kept,
        };
        found.check()?;
        Ok(found)
    }
}
fn write(answer: &Answer) -> Result<Vec<u8>> {
    let refused = match answer {
        Ok(found) => {
            let mut b = vec![0];
            found.write(&mut b)?;
            return Ok(b);
        }
        Err(why) => *why,
    };
    let (kind, column) = match refused {
        Refused::NoTable => (1, None),
        Refused::NoColumn(column) => (2, Some(column)),
        Refused::NoWorth(column) => (3, Some(column)),
        Refused::Letters(column) => (4, Some(column)),
        Refused::TooManyGroups => (5, None),
        Refused::Private => (6, None),
        Refused::Changed => (7, None),
    };
    let mut b = vec![kind];
    b.extend(column.iter().flat_map(|c: &u64| c.to_le_bytes()));
    Ok(b)
}
fn read(mut b: &[u8]) -> Result<Answer> {
    let b = &mut b;
    let answer = match get(b)? {
        [0] => Ok(Found::read(b)?),
        [1] => Err(Refused::NoTable),
        [2] => Err(Refused::NoColumn(u64(b)?)),
        [3] => Err(Refused::NoWorth(u64(b)?)),
        [4] => Err(Refused::Letters(u64(b)?)),
        [5] => Err(Refused::TooManyGroups),
        [6] => Err(Refused::Private),
        [7] => Err(Refused::Changed),
        _ => return Err(Error::Invalid),
    };
    if !b.is_empty() {
        return Err(Error::Invalid);
    }
    Ok(answer)
}
/// The messages that carry an answer, in their order. Fails if [`Found::check`] does, or if it is over [`ROOM`].
pub fn parts(answer: &Answer) -> Result<Vec<Vec<u8>>> {
    let all = write(answer)?;
    if all.len() > ROOM {
        return Err(Error::TooLarge);
    }
    let bodies = all.chunks(PART - HEADER);
    let of = bodies.len() as u16;
    let part = |(at, body): (u16, &[u8])| {
        let mut b = Vec::with_capacity(HEADER + body.len());
        b.extend(MAGIC);
        b.extend(at.to_le_bytes());
        b.extend(of.to_le_bytes());
        b.extend(body);
        b
    };
    Ok((0..).zip(bodies).map(part).collect())
}
/// Puts the parts of one answer together again. Make a new one for each question.
///
/// They must come in order and without a gap, and whatever is wrong drops all that came before. It holds no
/// more than one answer, of at most [`ROOM`] bytes, and reads it only when it is whole. It has no clock:
/// whoever waits for the next part drops it when that takes too long.
#[derive(Default)]
pub struct Assembler {
    /// How many parts there are.
    of: u16,
    /// How many have come.
    at: u16,
    bytes: Vec<u8>,
}
impl Assembler {
    pub fn new() -> Self {
        Self::default()
    }
    /// Take the next part. Returns the answer with the last one, checked, and is then empty.
    pub fn push(&mut self, part: &[u8]) -> Result<Option<Answer>> {
        // Taken out, so that every return below but the one for a good part drops the set.
        let mut set = std::mem::take(self);
        if part.len() > PART {
            return Err(Error::TooLarge);
        }
        let mut b = part;
        let magic: [u8; 4] = get(&mut b)?;
        let (at, of) = (
            u16::from_le_bytes(get(&mut b)?),
            u16::from_le_bytes(get(&mut b)?),
        );
        if set.at == 0 {
            set.of = of
        }
        if usize::from(of) > PARTS || set.bytes.len() + b.len() > ROOM {
            return Err(Error::TooLarge);
        }
        if &magic != MAGIC || (at, of) != (set.at, set.of) || at >= of || b.is_empty() {
            return Err(Error::Invalid);
        }
        set.bytes.extend(b);
        set.at += 1;
        if set.at == set.of {
            return read(&set.bytes).map(Some);
        }
        *self = set;
        Ok(None)
    }
}
