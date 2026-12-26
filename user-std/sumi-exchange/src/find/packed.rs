//! Rows as they are kept: close together, as a [`Cell`] by itself takes 40 bytes and memory for its text.
use super::*;

/// How many cells are in one piece of memory. To read one, those before it are passed.
const TOGETHER: usize = 128;
/// What each piece takes beside its bytes: where it is, and what an allocator needs.
const PIECE: usize = size_of::<Vec<u8>>() + 16;
/// Stands beside the length of a text that has an amount behind it.
const AMOUNT: u16 = 1 << 15;
const _: () = assert!(CELL < AMOUNT as usize);

/// Rows with the same number of cells. They take less than on their way from an app, whatever is in them, and a few
/// bytes. `Debug` shows how many there are.
pub struct Packed {
    width: usize,
    /// How many rows are in one piece.
    each: usize,
    len: usize,
    /// Each has the same number of rows, but for the last one. Of a cell there is the length of its text, the text and
    /// the amount.
    pieces: Vec<Vec<u8>>,
}
impl Packed {
    /// For rows of so many cells.
    pub fn new(width: usize) -> Self {
        Self::with_each(width, Self::each(width))
    }
    /// With so many rows in a piece: fewer are read faster, and take more.
    pub(super) fn with_each(width: usize, each: usize) -> Self {
        Self {
            width,
            each,
            len: 0,
            pieces: Vec::new(),
        }
    }
    /// How many bytes these rows would take.
    pub fn size_of(width: usize, rows: &[Vec<Cell>]) -> usize {
        let amount = |cell: &Cell| if cell.amount.is_some() { 8 } else { 0 };
        let cells = rows.iter().flatten();
        let bytes: usize = cells.map(|cell| 2 + cell.text.len() + amount(cell)).sum();
        bytes + rows.len().div_ceil(Self::each(width)) * PIECE
    }
    fn each(width: usize) -> usize {
        (TOGETHER / width.max(1)).max(1)
    }
    /// Of a text the first [`CELL`] bytes count. A cell that the row does not have is empty.
    pub fn push(&mut self, row: &[Cell]) {
        if self.len.is_multiple_of(self.each) {
            self.pieces.last_mut().map(Vec::shrink_to_fit);
            self.pieces.push(Vec::new())
        }
        self.len += 1;
        let Some(piece) = self.pieces.last_mut() else {
            return;
        };
        let empty = Cell::default();
        for at in 0..self.width {
            let cell = row.get(at).unwrap_or(&empty);
            let text = &cell.text[..cell.text.floor_char_boundary(CELL)];
            let amount = if cell.amount.is_some() { AMOUNT } else { 0 };
            piece.extend((text.len() as u16 | amount).to_le_bytes());
            piece.extend(text.as_bytes());
            piece.extend(cell.amount.iter().flat_map(|a| a.to_le_bytes()))
        }
    }
    /// Gives back what the last rows did not need.
    pub fn shrink(&mut self) {
        self.pieces.last_mut().map(Vec::shrink_to_fit);
        self.pieces.shrink_to_fit()
    }
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    /// How many bytes they take, after [`shrink`](Self::shrink).
    pub fn size(&self) -> usize {
        self.pieces.iter().map(|piece| piece.len() + PIECE).sum()
    }
    /// An empty one if there is none.
    pub fn cell(&self, at: usize, column: usize) -> Cell {
        let (text, amount) = self.raw(at, column);
        let text = text.into();
        Cell { text, amount }
    }
    /// The same without a copy of its text.
    pub(super) fn raw(&self, at: usize, column: usize) -> (&str, Option<i64>) {
        if at >= self.len || column >= self.width {
            return ("", None);
        }
        let piece = &self.pieces[at / self.each][..];
        let mut from = 0;
        for _ in 0..at % self.each * self.width + column {
            let head = u16::from_le_bytes([piece[from], piece[from + 1]]);
            from += 2 + usize::from(head & !AMOUNT) + usize::from(head >> 15) * 8
        }
        next(&mut &piece[from..]).unwrap_or_default()
    }
    pub fn row(&self, at: usize) -> Vec<Cell> {
        (0..self.width)
            .map(|column| self.cell(at, column))
            .collect()
    }
    /// As one [`Cell`] each. The memory of a piece is free before the next one is read.
    pub fn into_rows(self) -> Vec<Vec<Cell>> {
        let mut rows = Vec::with_capacity(self.len);
        for piece in self.pieces {
            let mut piece = &piece[..];
            for _ in 0..self.each.min(self.len - rows.len()) {
                let cell = |(text, amount): (&str, _)| Cell {
                    text: text.into(),
                    amount,
                };
                let cells = (0..self.width).map(|_| next(&mut piece).unwrap_or_default());
                rows.push(cells.map(cell).collect())
            }
        }
        rows
    }
}
/// The cell that a piece begins with, and then the piece is behind it.
fn next<'a>(piece: &mut &'a [u8]) -> Option<(&'a str, Option<i64>)> {
    let (head, rest) = piece.split_first_chunk()?;
    let head = u16::from_le_bytes(*head);
    let (text, mut rest) = rest.split_at_checked((head & !AMOUNT).into())?;
    let mut amount = None;
    if head & AMOUNT != 0 {
        let (bytes, after) = rest.split_first_chunk()?;
        amount = Some(i64::from_le_bytes(*bytes));
        rest = after
    }
    *piece = rest;
    let text = str::from_utf8(text).unwrap_or_default();
    Some((text, amount))
}
impl fmt::Debug for Packed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Packed({} rows)", self.len)
    }
}
