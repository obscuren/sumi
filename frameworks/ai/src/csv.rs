//! Kept rows as a new file.
//!
//! The model names the rows, the columns and the file, and gives no contents. So no number of its own gets in.

use std::fmt;

use sumi_exchange::find::{Cell, FoundColumn, Rows};
use sumi_exchange::semantics::Worth;
use sumi_proto::app::consent::picker::label;
use sumi_proto::dir::publish::LIMIT;

use crate::seen::said;
use crate::{Kept, Outcome, SaveRequest};

const ENDING: &str = ".csv";
/// The most bytes of a name with its ending. A name can have 56, and one that is taken gets a number, up to ` 99`.
const NAME: usize = 52;
/// So many rows a person sees before the file is written.
const SEEN: usize = 5;
/// Tells a program that the text is UTF-8. Excel takes it for something else without this.
const MARK: &str = "\u{feff}";
/// The words that were tried.
const SAVING: &str = "Sumi: The user now sees the file's name and rows, with a button to save. Nothing is written yet. \
                      No more steps are left. Write the whole answer now, also what you found, and say that the file \
                      waits for that button.";

/// Goes with the next question of a person who did not save the file, before their own words. These words were tried.
pub const SAID_NO: &str =
    "Sumi: The user said no. It was not done. Do not try another way. Ask what they want instead.";

/// A new file for a person to look at. Nothing is written yet, and what is written has to be these bytes.
///
/// Its `Debug` shows nothing of its name or contents.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Offer {
    /// With `.csv`. If it is taken, the file gets another one.
    pub name: String,
    /// All of the file.
    pub bytes: Vec<u8>,
    /// The titles as they are in the file, with the unit of an amount, but without quotes around them. Show them as
    /// the rows in `first`.
    pub titles: Vec<String>,
    /// How many rows it has, without the titles.
    pub rows: usize,
    /// The first 5 rows. Each cell is as it is in the file, but without quotes around it. These are texts of an app:
    /// show them with [`visible`](crate::visible).
    pub first: Vec<Vec<String>>,
}

impl fmt::Debug for Offer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Offer({} rows, {} bytes)", self.rows, self.bytes.len())
    }
}

impl Offer {
    /// What the model hears when the person sees it. The next request is the last one then.
    #[must_use]
    pub fn told(&self) -> Outcome {
        Outcome::Offered(SAVING.into())
    }
}

/// Makes the file that the model asks for.
///
/// # Errors
///
/// The sentence for the model, for [`Outcome::Bad`]. Nothing is offered then.
pub fn offer(asked: &SaveRequest, kept: &Kept) -> Result<Offer, String> {
    let rows = kept.named(&asked.rows)?;
    let table = rows.table();
    let all = rows.columns();
    let mut places = Vec::new();
    for title in &asked.columns {
        // The number of a column is its place from 1 on.
        places.push(table.column(title, "")?.id as usize - 1);
    }
    if places.is_empty() {
        let titles: Vec<_> = all.iter().map(|column| said(&column.name)).collect();
        let titles = titles.join(", ");
        return Err(format!("Sumi: It needs a column. There are: {titles}."));
    }
    let name = name(&asked.name)?;
    let columns: Vec<_> = places.iter().map(|at| all[*at].clone()).collect();
    let row = |at: usize| places.iter().map(|column| rows.cell(at, *column)).collect();
    let Some(bytes) = write(&columns, (0..rows.len()).map(row), LIMIT) else {
        return Err(format!(
            "Sumi: This is too large, a file can have at most {} KiB. Nothing is offered. Take fewer columns, or keep \
             fewer rows, or tell the user.",
            LIMIT / 1024
        ));
    };
    let first = (0..rows.len().min(SEEN)).map(|at| fields(&columns, row(at)));
    Ok(Offer {
        name,
        bytes,
        titles: columns.iter().map(title).collect(),
        rows: rows.len(),
        first: first.collect(),
    })
}

/// The name with its ending, or why it can be none.
fn name(asked: &str) -> Result<String, String> {
    let asked = asked.trim();
    let end = asked.len().saturating_sub(ENDING.len());
    let has_ending = asked
        .get(end..)
        .is_some_and(|end| end.eq_ignore_ascii_case(ENDING));
    let stem = if has_ending { &asked[..end] } else { asked }.trim_end();
    let name = [stem, ENDING].concat();
    let why = if stem.is_empty() {
        "is missing".into()
    } else if stem.contains(['/', '\\']) {
        "cannot have a / or \\. The file always goes into documents".into()
    } else if stem.starts_with('.') {
        "cannot start with a dot".into()
    } else if name.len() > NAME {
        format!("is too long. It can have {} letters", NAME - ENDING.len())
    } else if !label(&name) {
        "can only have the letters a to z, digits, spaces and plain signs".into()
    } else {
        return Ok(name);
    };
    Err(format!("Sumi: The file's name {why}."))
}

/// Rows as a `.csv` file: the titles and then each row on a line, with `,` between the cells. The title of an
/// amount names its unit, as in `Total (EUR)`.
///
/// An amount is written as `1310.00`, without its unit and as the column counts it. Any other cell is a text, and
/// gets a `'` wherever a program could take it, or a part of it, for a formula.
#[must_use]
pub fn csv(columns: &[FoundColumn], rows: impl Iterator<Item = Vec<Cell>>) -> Vec<u8> {
    write(columns, rows, usize::MAX).unwrap_or_default()
}

/// `None` as soon as it is longer than `limit`.
fn write(
    columns: &[FoundColumn],
    rows: impl Iterator<Item = Vec<Cell>>,
    limit: usize,
) -> Option<Vec<u8>> {
    let titles = columns.iter().map(title).collect();
    let mut out = String::from(MARK);
    let mut lines = [titles]
        .into_iter()
        .chain(rows.map(|row| fields(columns, row)));
    lines.try_for_each(|line: Vec<String>| {
        for (at, field) in line.iter().enumerate() {
            if at > 0 {
                out.push(',');
            }
            push(&mut out, field);
        }
        // Some programs leave an empty line out.
        if line.len() == 1 && line[0].is_empty() {
            out.push_str("\"\"");
        }
        out.push_str("\r\n");
        (out.len() <= limit).then_some(())
    })?;
    Some(out.into_bytes())
}

/// The cells of a row as they are in the file, without the quotes.
fn fields(columns: &[FoundColumn], row: Vec<Cell>) -> Vec<String> {
    let field = |(column, cell): (&FoundColumn, Cell)| match (&column.worth, cell.amount) {
        (Some(worth), Some(amount)) => {
            let plain = Worth {
                digits: worth.digits,
                unit: String::new(),
            };
            plain.show(amount.into()).replace(',', "")
        }
        _ => text(&cell.text),
    };
    let has_amount =
        |(column, cell): (&FoundColumn, &Cell)| column.worth.is_some() && cell.amount.is_some();
    let amounts = columns
        .iter()
        .zip(&row)
        .take_while(|both| has_amount(*both))
        .count();
    let mut all: Vec<_> = columns.iter().zip(row).map(field).collect();
    // To a program that takes `,` for the point, `-5,1+A1` is one cell that begins with a sign.
    if all.first().is_some_and(|first| first.starts_with('-'))
        && amounts > 0
        && let Some(text) = all.get_mut(amounts)
        && goes_on(text)
    {
        text.insert(0, '\'');
    }
    all
}

/// Whether a formula can go on with this text behind `5,`. It cannot with a name, but `E5` is a part of the number.
fn goes_on(text: &str) -> bool {
    let mut signs = text.chars();
    let first = signs.next();
    let is_power = matches!(first, Some('e' | 'E'))
        && signs
            .next()
            .is_some_and(|c| c.is_ascii_digit() || matches!(c, '+' | '-'));
    first.is_some_and(|c| !c.is_alphabetic() && c != '\'') || is_power
}

/// The title with the unit of its amounts, if it does not end with that already.
fn title(column: &FoundColumn) -> String {
    let unit = column.worth.as_ref().map_or("", |worth| &worth.unit);
    let in_brackets = format!("({unit})").to_lowercase();
    if unit.is_empty()
        || column
            .name
            .to_lowercase()
            .trim_end()
            .ends_with(&in_brackets)
    {
        return text(&column.name);
    }
    text(&format!("{} ({unit})", column.name))
}

/// What a formula begins with. In East Asia Excel takes the wide ones for the others.
const SIGNS: [char; 8] = [
    '=', '+', '-', '@', '\u{ff1d}', '\u{ff0b}', '\u{ff0d}', '\u{ff20}',
];

/// A text that no program takes for a formula. Whoever wrote it in an app could have meant it as one.
///
/// A program with another region parts the file by `;` or a tab, and does not see that a quote is open. So a cell can
/// begin inside of the text too. Some leave out the spaces before it.
fn text(text: &str) -> String {
    let is_break = |c: char| matches!(c, ';' | '\t' | '\r' | '\n');
    let mut out = String::with_capacity(text.len());
    if text.starts_with(['\t', '\r', '\n']) {
        out.push('\'');
    }
    let mut is_start = true;
    for c in text.chars() {
        if is_start && SIGNS.contains(&c) {
            out.push('\'');
        }
        is_start = is_break(c) || is_start && (c.is_whitespace() || c.is_control() || c == '"');
        out.push(c);
    }
    out
}

/// With quotes around it if it would not stay one cell.
fn push(out: &mut String, field: &str) {
    if field.contains([',', ';', '\t', '"', '\r', '\n']) || field.trim() != field {
        out.extend(["\"", &field.replace('"', "\"\""), "\""]);
    } else {
        out.push_str(field);
    }
}

#[cfg(test)]
mod tests;
