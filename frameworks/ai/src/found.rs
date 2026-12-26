//! What a `find` of a model asks of an app, and what came of it in words.
//!
//! The model names tables and columns as `look` showed them. An app wants numbers. [`Tables`] knows both.
//! Nothing is guessed: a title that two columns have, or a value that can be read in two ways, is refused in a
//! sentence that says what would work.

use std::collections::BTreeMap;
use std::fmt;

use sumi_exchange::find::{
    self, By, Cell, Found, FoundColumn, Query, ROWS, Refused, Test, Total, VALUE, Value,
};
use sumi_exchange::semantics::{Snapshot, Spot, Worth};
use sumi_exchange::wire::ReadError;

use crate::context::{BEGIN, END};
use crate::kept::New;
use crate::looking::{RESULT, cut};
use crate::seen::{grouped, is_private, number_of, said, said_column, tables};
use crate::tools::{self, in_quotes};
use crate::{Code, FindRequest, Kept, Names, Outcome, Target};

/// What the names of a group's numbers begin with, and what a model calls them for short.
const OF: [(By, &str, &str); 3] = [
    (By::Sum, "sum", "sum of "),
    (By::Smallest, "smallest", "smallest "),
    (By::Largest, "largest", "largest "),
];
const NOT_KEPT: &str = " They are not kept: at most 20,000 rows, 100,000 cells and 1 MiB can be.";
const NOT_LIKE_THAT: &str =
    "Sumi: This cannot be searched like that. Ask in another way, or tell the user.";

/// The tables that a model has looked at in one question, for its `find`s.
///
/// Its `Debug` tells how many there are, as titles are texts of the app.
#[derive(Default)]
pub struct Tables(BTreeMap<(usize, u64), Table>);

pub(crate) struct Table {
    title: String,
    columns: Vec<Column>,
    /// Its rows are kept ones and not those of an app.
    is_kept: bool,
}

pub(crate) struct Column {
    pub(crate) id: u64,
    title: String,
    worth: Option<Worth>,
}

/// Why a text is no amount.
#[derive(Debug, PartialEq, Eq)]
enum Wrong {
    /// It is no number, or one that can be read in two ways.
    None,
    /// It has more digits after the point than the column.
    Digits,
    /// A point can stand between thousands too. The two ways to write what it can be.
    TwoWays(String, String),
    Large,
}

impl fmt::Debug for Tables {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Tables({})", self.0.len())
    }
}

impl Tables {
    /// Takes the tables of a window, in place of those that it had. Call it with each window that you give to
    /// [`look`](crate::look). `window` is its [`Target::window`].
    pub fn seen(&mut self, window: usize, what: &Snapshot) {
        self.0.retain(|(of, _), _| *of != window);
        if what.check().is_err() {
            return;
        }
        for (id, table) in tables(what) {
            if is_private(table.node) {
                continue;
            }
            let columns = table.columns.iter().filter(|n| !is_private(n));
            let columns = columns.map(|n| Column {
                id: n.id,
                title: n.label.clone(),
                worth: n.worth.clone(),
            });
            let table = Table {
                title: table.node.label.clone(),
                columns: columns.collect(),
                is_kept: false,
            };
            self.0.insert((window, id), table);
        }
    }

    /// The question for the app, and the table that it is about. `names` are those that `look` got.
    ///
    /// # Errors
    ///
    /// The sentence for the model, for [`Outcome::Bad`].
    pub fn query(&self, asked: &FindRequest, names: &Names) -> Result<(Target, Query), String> {
        let (target, table) = self.table(asked, names)?;
        Ok((target, table.query(asked, target.spot.node)?))
    }

    /// What the model hears of it. `asked` is what [`query`](Tables::query) got, and `found` the answer of the
    /// app. One that cannot be the answer to this is not told.
    ///
    /// After [`Refused::Changed`] read the window again and call [`seen`](Tables::seen) before the model asks once
    /// more. A column can count something else by now, and then the same question is refused each time.
    ///
    /// All rows found go to `kept` if the model asked for that, and those of groups always.
    ///
    /// The code has to be the one of the question. A cell can hold it, as it was read later.
    /// [`Looking`](crate::Looking) takes it out.
    #[must_use]
    pub fn found(
        &self,
        asked: &FindRequest,
        found: find::Answer,
        names: &Names,
        code: &Code,
        kept: &mut Kept,
    ) -> Outcome {
        match self.table(asked, names) {
            Ok((target, table)) => table.found(asked, target.spot.node, found, code, kept),
            Err(why) => Outcome::Bad(why),
        }
    }

    fn table(&self, asked: &FindRequest, names: &Names) -> Result<(Target, &Table), String> {
        let name = asked.table.as_str();
        let target = names.target(name);
        let table = target
            .filter(|target| target.spot.key.is_none())
            .and_then(|target| Some((target, self.0.get(&(target.window, target.spot.node))?)));
        if let Some(table) = table {
            return Ok(table);
        }
        let fit = self.0.iter().filter_map(|((window, node), table)| {
            let (window, node) = (*window, *node);
            let name = names.of(Target {
                window,
                spot: Spot { node, key: None },
            })?;
            Some([&name, " is the table ", &said(&table.title)].concat())
        });
        let fit = fit.take(12).collect::<Vec<_>>().join("; ");
        let is = if target.is_some() {
            "table"
        } else {
            "name that was given"
        };
        let hint = match fit.is_empty() {
            true => "Call look with the window first; it shows the names.".into(),
            false => format!("These fit: {fit}."),
        };
        Err(format!("Sumi: {name} is no {is}. {hint}"))
    }
}

impl Table {
    /// Kept rows with these columns. The number of each is its place from 1 on.
    pub(crate) fn of_kept(columns: &[FoundColumn]) -> Table {
        let columns = columns.iter().zip(1..).map(|(column, id)| Column {
            id,
            title: column.name.clone(),
            worth: column.worth.clone(),
        });
        Table {
            title: String::new(),
            columns: columns.collect(),
            is_kept: true,
        }
    }

    /// The question for whoever has the table, which has this number there.
    pub(crate) fn query(&self, asked: &FindRequest, node: u64) -> Result<Query, String> {
        let mut filters = Vec::new();
        for f in &asked.filters {
            filters.push(self.filter(f)?);
        }
        let group = match &asked.group {
            Some(title) => Some(self.column(title, "")?),
            None => None,
        };
        let of = match &asked.of {
            Some(title) => Some(self.column(title, "")?),
            None => None,
        };
        if let Some(of) = of.filter(|of| of.worth.is_none()) {
            return Err(no_worth(&of.title));
        }
        let sort = match &asked.sort {
            None => None,
            Some(title) => Some((self.by(title, group, of)?, asked.down)),
        };
        let query = Query {
            table: node,
            filters,
            sort,
            group: group.map(|group| (group.id, of.map(|of| of.id))),
            first: asked.first,
            skip: asked.skip,
            keep: asked.keep,
        };
        if sort.is_some() && group.is_none() && query.page().end > ROWS {
            return Err(format!(
                "Sumi: A sorted list can be read down to row {}. Use a smaller \"skip\", or a filter.",
                grouped(ROWS as u64)
            ));
        }
        query.check().map_err(|_| NOT_LIKE_THAT)?;
        Ok(query)
    }

    /// What the model hears of the answer to that.
    pub(crate) fn found(
        &self,
        asked: &FindRequest,
        node: u64,
        found: find::Answer,
        code: &Code,
        kept: &mut Kept,
    ) -> Outcome {
        let query = match self.query(asked, node) {
            Ok(query) => query,
            Err(why) => return Outcome::Bad(why),
        };
        let makes_sense = match &found {
            Ok(found) => found.check().and_then(|()| found.answers(&query)),
            Err(why) => why.answers(&query),
        };
        if makes_sense.is_err() {
            return crate::why(ReadError::Bad);
        }
        match found {
            Ok(found) => {
                let sizes = found.rows.iter().filter_map(|row| match &row[..] {
                    [value, rows, ..] => Some((value.clone(), rows.clone())),
                    _ => None,
                });
                let rest = Rest::of_page(found.page(&query)).with_groups(asked, sizes);
                let new = kept.take(&found);
                self.says(asked, &found, &rest, new, code)
            }
            Err(why) => self.refused(asked, &why),
        }
    }

    /// The result for the model, with the name of the rows if they are kept.
    pub(crate) fn says(
        &self,
        asked: &FindRequest,
        found: &Found,
        rest: &Rest<'_>,
        new: Option<New>,
        code: &Code,
    ) -> Outcome {
        let text = self.told(asked, found, rest, new.as_ref());
        let text = [&code.write(BEGIN), &text, code.write(END).trim_end()].concat();
        let text = cut(&text, RESULT);
        match new {
            Some(New { name, gone }) => Outcome::Kept { text, name, gone },
            None => Outcome::Good(text),
        }
    }

    /// The column with this title. `what_for` ends the sentence if there is none.
    pub(crate) fn column(&self, title: &str, what_for: &str) -> Result<&Column, String> {
        let title = plain(title);
        let mut all = self.columns.iter().filter(|c| is_called(&c.title, &title));
        let Some(column) = all.next() else {
            let real = self.columns.iter().map(|c| said(&c.title));
            return Err(no_column(&title, what_for, real));
        };
        if all.next().is_none() {
            return Ok(column);
        }
        let all = self.columns.iter().filter(|c| is_called(&c.title, &title));
        Err(two_columns(all.map(|c| said(&c.title))))
    }

    /// By what the rows are sorted, or the groups.
    fn by(&self, title: &str, group: Option<&Column>, of: Option<&Column>) -> Result<By, String> {
        const TO_SORT: &str = " to sort by";
        let Some(group) = group else {
            let column = self.column(title, TO_SORT)?;
            return Ok(By::Column(column.id));
        };
        let title = plain(title);
        // What each column of the groups is called, and its short name.
        let mut all = vec![
            (By::Column(group.id), group.title.clone(), &*group.title),
            (By::Rows, "rows".into(), "rows"),
        ];
        if let Some(of) = of {
            let of = |(by, short, words)| (by, [words, &*of.title].concat(), short);
            all.extend(OF.map(of));
        }
        let is_meant = |(_, whole, short): &&(By, String, &str)| {
            is_called(whole, &title) || is_called(short, &title)
        };
        let meant: Vec<_> = all.iter().filter(is_meant).collect();
        let titles = |all: &[&(By, String, &str)]| -> Vec<_> {
            all.iter().map(|(_, whole, _)| said(whole)).collect()
        };
        match meant[..] {
            [(by, ..)] => Ok(*by),
            [] => {
                let real = titles(&all.iter().collect::<Vec<_>>());
                Err(no_column(&title, TO_SORT, real.into_iter()))
            }
            _ => Err(two_columns(titles(&meant).into_iter())),
        }
    }

    fn filter(&self, asked: &tools::Filter) -> Result<find::Filter, String> {
        let column = self.column(&asked.column, "")?;
        let test = match asked.test {
            "is" => Test::Is,
            "contains" => Test::Contains,
            "above" => Test::Above,
            "at_least" => Test::AtLeast,
            "below" => Test::Below,
            _ => Test::AtMost,
        };
        let value = match (&column.worth, test) {
            (_, Test::Contains) | (None, Test::Is) => {
                if asked.value.len() > VALUE {
                    return Err(format!(
                        "Sumi: \"value\" is too long. It can have at most {VALUE} bytes."
                    ));
                }
                Value::Text(asked.value.clone())
            }
            (None, _) => return Err(no_worth(&column.title)),
            (Some(worth), _) => {
                let value = amount(&asked.value, worth);
                let value = value.map_err(|why| no_amount(&asked.value, why, column, worth))?;
                Value::Amount(value, worth.clone())
            }
        };
        Ok(find::Filter {
            column: column.id,
            test,
            value,
        })
    }

    fn told(
        &self,
        asked: &FindRequest,
        found: &Found,
        rest: &Rest<'_>,
        new: Option<&New>,
    ) -> String {
        let mut out = number_of(found.all, "row");
        // Of groups all are there, and else the page.
        let listed = if asked.group.is_some() {
            rest.groups
        } else {
            found.matching
        };
        let match_ = |of: u64| match found.matching == of {
            true => "all".into(),
            false => grouped(found.matching),
        };
        if found.complete {
            out.extend([", ", &match_(found.all), " match"]);
            if asked.group.is_some() {
                out.extend([", in ", &number_of(listed, "group")]);
            }
            out.extend([", ", &self.order(asked, found), "."]);
        } else {
            out.extend([
                ", but the app searched only the first ",
                &grouped(found.walked),
                ", and ",
                &match_(found.walked),
                " of those match. Asking again, or for less, does not reach the others. So nothing is sorted or \
                 added up, and rows can be missing. Tell the user that.",
            ]);
        }
        if let Some(new) = new {
            out.extend([" Kept as ", &new.name, ": ", &number_of(listed, "row"), "."]);
            if !new.gone.is_empty() {
                let are = if new.gone.len() == 1 { "is" } else { "are" };
                out.extend([" ", &new.gone.join(", "), " ", are, " not kept any more."]);
            }
        } else if asked.keep && !found.complete {
            out.push_str(" Nothing is kept.");
        } else if asked.keep && found.matching > 0 {
            out.push_str(NOT_KEPT);
        }
        let skip = u64::from(asked.skip);
        out.push_str(&match rest.page.len() as u64 {
            0 => " No rows to show.\n".into(),
            n => {
                let [first, last] = [skip + 1, skip + n].map(grouped);
                format!(" Rows {first} to {last} of {}:\n", grouped(listed))
            }
        });
        if found.unknown > 0 {
            let (have, were) = if found.unknown == 1 {
                ("has", "was")
            } else {
                ("have", "were")
            };
            out.extend([&number_of(found.unknown, "row"), " ", have, " no known "]);
            out.extend([
                &self.filtered(asked).join(" or "),
                " and ",
                were,
                " left out.\n",
            ]);
        }
        for total in &found.totals {
            out.push_str(&self.total(asked, found, total).unwrap_or_default());
        }
        out.push_str(&rest.group_unknown(found).unwrap_or_default());
        let columns = found.columns.iter();
        let columns = columns.map(|c| said_column(&c.name, c.worth.as_ref(), None));
        out.extend(["columns: ", &columns.collect::<Vec<_>>().join(", "), "\n"]);
        for row in rest.page {
            // The end of it is cut away in any case.
            if out.len() > RESULT {
                break;
            }
            let cells: Vec<_> = row.iter().map(|cell| said(&cell.text)).collect();
            out.extend(["  ", &cells.join(" "), "\n"]);
        }
        out
    }

    /// The order of the rows, and how many share the first place.
    fn order(&self, asked: &FindRequest, found: &Found) -> String {
        let Some(title) = &asked.sort else {
            let order = if self.is_kept {
                "as they were kept"
            } else {
                "as in the app"
            };
            return order.into();
        };
        let title_of = |title: &Option<String>| self.column(title.as_deref()?, "").ok();
        let (group, of) = (title_of(&asked.group), title_of(&asked.of));
        let (title, has_worth) = match self.by(title, group, of) {
            Ok(By::Column(id)) => {
                let column = self.columns.iter().find(|c| c.id == id);
                let title = column.map(|c| c.title.clone()).unwrap_or_default();
                (title, column.is_some_and(|c| c.worth.is_some()))
            }
            Ok(by) => {
                let words = OF.iter().find(|(this, ..)| *this == by);
                let title = words
                    .zip(of)
                    .map(|((.., words), of)| [words, &*of.title].concat());
                (title.unwrap_or("rows".into()), true)
            }
            Err(_) => (title.clone(), true),
        };
        let order = if has_worth {
            let first = if asked.down { "largest" } else { "smallest" };
            ["by ", &said(&title), ", ", first, " first"].concat()
        } else {
            let down = if asked.down { ", backwards" } else { "" };
            ["by the letters of ", &said(&title), down].concat()
        };
        let place = match found.shares_first {
            0 => String::new(),
            1 => ". 1 row has the first place".into(),
            n => format!(". {} rows share the first place", grouped(n)),
        };
        order + &place
    }

    /// The titles of the columns whose amounts a filter asks for.
    fn filtered(&self, asked: &FindRequest) -> Vec<String> {
        let mut titles = Vec::new();
        for f in &asked.filters {
            if let Ok(find::Filter { column, value, .. }) = self.filter(f)
                && matches!(value, Value::Amount(..))
                && let Some(column) = self.columns.iter().find(|c| c.id == column)
                && !titles.contains(&said(&column.title))
            {
                titles.push(said(&column.title));
            }
        }
        titles
    }

    /// The line of a sum. Plain numbers have none if nobody asked for it, as a sum of the numbers of orders says
    /// nothing. But if the rows are sorted by them, it is told how many are not known.
    fn total(&self, asked: &FindRequest, found: &Found, total: &Total) -> Option<String> {
        let column = found.columns.get(usize::from(total.column))?;
        let worth = column.worth.as_ref()?;
        let of = asked.of.as_deref().and_then(|of| self.column(of, "").ok());
        let title = match (&asked.group, of) {
            (Some(_), Some(of)) => &of.title,
            _ => &column.name,
        };
        // Those that a group has beside its sum. Added up they mean nothing.
        let is_end = |(_, _, words): &(By, &str, &str)| title.starts_with(words);
        let is_end = self.is_kept && OF[1..].iter().any(is_end);
        if (worth.unit.is_empty() || is_end) && of.is_none_or(|of| !is_name(&of.title, title)) {
            let sort = asked.sort.as_deref()?;
            let is_sorted = self
                .column(sort, "")
                .is_ok_and(|c| is_name(&c.title, title));
            return is_sorted
                .then(|| not_known(title, total.unknown, found.matching))
                .flatten();
        }
        let show = |amount: i128| said(&worth.show(amount));
        let says = match total.sum {
            Some(sum) => {
                let [least, most] = [total.smallest, total.largest].map(|n| show(n.into()));
                format!("sum {}, smallest {least}, largest {most}", show(sum))
            }
            None if found.matching == 0 => "no row".into(),
            None => "not known".into(),
        };
        let unknown = match (total.sum, total.unknown) {
            (Some(_), 1..) => format!(". In {} it is not known", grouped(total.unknown)),
            _ => String::new(),
        };
        let rows = number_of(found.matching, "row");
        Some(format!(
            "{} over all {rows}: {says}{unknown}\n",
            said(title)
        ))
    }

    pub(crate) fn refused(&self, asked: &FindRequest, why: &Refused) -> Outcome {
        let title = |id: u64| Some(&self.columns.iter().find(|c| c.id == id)?.title);
        let good = |says: &str| Outcome::Good(says.into());
        match why {
            Refused::NoTable => good(
                "Sumi: This table is not in its window any more, so it cannot be searched. Tell the user that.",
            ),
            Refused::Private => {
                good("Sumi: This table is private, so it cannot be searched. Tell the user that.")
            }
            // Not one that the model has had already: the same call can go through the next time.
            Refused::Changed => Outcome::Silent(
                "Sumi: The table changed while it was searched. Make the same call once more."
                    .into(),
            ),
            Refused::TooManyGroups => {
                let group = asked
                    .group
                    .as_deref()
                    .and_then(|of| self.column(of, "").ok());
                let group = group.map_or_else(|| "This".into(), |c| said(&c.title));
                Outcome::Bad(format!(
                    "Sumi: {group} has too many different values for groups. Use a filter too, or another \
                     column."
                ))
            }
            Refused::NoColumn(id) => match title(*id) {
                Some(title) => good(&format!(
                    "Sumi: The table has no column {} any more. Tell the user that.",
                    said(title)
                )),
                None => Outcome::Bad(NOT_LIKE_THAT.into()),
            },
            Refused::NoWorth(id) | Refused::Letters(id) => Outcome::Bad(match title(*id) {
                Some(title) => no_worth(title),
                None => NOT_LIKE_THAT.into(),
            }),
        }
    }
}

/// What is told of the rows of an answer.
pub(crate) struct Rest<'a> {
    page: &'a [Vec<Cell>],
    /// How many groups there are, all of them.
    groups: u64,
    /// How many rows are in those of which the value has no amount.
    unknown: u64,
}

impl<'a> Rest<'a> {
    pub(crate) fn of_page(page: &'a [Vec<Cell>]) -> Rest<'a> {
        Rest {
            page,
            groups: 0,
            unknown: 0,
        }
    }

    /// Counts the groups, of which these are the first two cells: the value and the number of rows.
    pub(crate) fn with_groups(
        mut self,
        asked: &FindRequest,
        all: impl Iterator<Item = (Cell, Cell)>,
    ) -> Rest<'a> {
        if asked.group.is_some() {
            for (value, rows) in all {
                self.groups += 1;
                let rows = rows.amount.filter(|_| value.amount.is_none());
                self.unknown += rows.map_or(0, |rows| rows.try_into().unwrap_or(0));
            }
        }
        self
    }

    /// The rows in which the value to group by is not known have a text and no amount.
    fn group_unknown(&self, found: &Found) -> Option<String> {
        let column = found.columns.first().filter(|c| c.worth.is_some())?;
        not_known(&column.name, self.unknown, found.matching)
    }
}

/// None if all are known.
fn not_known(title: &str, unknown: u64, all: u64) -> Option<String> {
    let rows = number_of(all, "row");
    let says = || {
        format!(
            "{} is not known in {} of {rows}.\n",
            said(title),
            grouped(unknown)
        )
    };
    (unknown > 0).then(says)
}

/// Whether the app gives a column with this title this name. A long one is cut in the answer.
fn is_name(title: &str, name: &str) -> bool {
    title[..title.floor_char_boundary(find::NAME)] == *name
}

fn two_columns(titles: impl Iterator<Item = String>) -> String {
    let titles = titles.collect::<Vec<_>>().join(", ");
    format!(
        "Sumi: More than one column has this title: {titles}. So it cannot be used. Read the rows with look, or \
         tell the user."
    )
}

/// A model can otherwise group the labels and try to work out amounts from their spelling.
fn no_worth(title: &str) -> String {
    format!(
        "Sumi: The app does not say what {} is worth, only how it is written. \
         Tell the user you cannot determine the answer because the app gives text, not numeric values. \
         Do not infer amounts from the text, even by grouping or reading more rows. Stop searching and answer now.",
        said(title)
    )
}

fn no_column(title: &str, what_for: &str, real: impl Iterator<Item = String>) -> String {
    let real = real.collect::<Vec<_>>().join(", ");
    let title = in_quotes(title);
    format!("Sumi: There is no column {title}{what_for}. There are: {real}.")
}

fn no_amount(text: &str, why: Wrong, column: &Column, worth: &Worth) -> String {
    let text = in_quotes(text);
    match why {
        Wrong::None if worth.digits == 0 => {
            format!("Sumi: {text} is not a number. Write it like 200.")
        }
        Wrong::None => format!("Sumi: {text} is not a number. Write it like 200 or 1310.50."),
        Wrong::Digits => format!(
            "Sumi: {text} has too many digits after the point. {} has {}.",
            said(&column.title),
            worth.digits
        ),
        Wrong::TwoWays(one, other) => {
            format!("Sumi: {text} can be read in two ways. Write \"{one}\" or \"{other}\".")
        }
        Wrong::Large => format!("Sumi: {text} is too large."),
    }
}

/// A title as the model wrote it, without what it can have taken along from the text.
fn plain(title: &str) -> String {
    let title = title.trim();
    let inside = title.strip_prefix('"').and_then(|t| t.strip_suffix('"'));
    inside.unwrap_or(title).into()
}

/// Whether `asked` is this title, as the app wrote it or as `look` showed it. Upper and lower case are the same.
fn is_called(title: &str, asked: &str) -> bool {
    let lower = |text: &str| text.trim().to_lowercase();
    let shown = |text: &str| lower(said(text).trim_matches('"'));
    // Signs that nobody sees are not shown, and the model can have written them all the same.
    shown(title) == shown(asked) || shown(title) == lower(asked) || lower(title) == lower(asked)
}

/// An amount as a person or a model writes it, in the smallest unit of the column: `200`, `1310.50`, `1,310.50`,
/// `€ 200` and `200 EUR`. A `,` only stands between thousands. The unit has to be that of the column. In one with 3
/// digits or more, `1.310` can be 1310 or 1.31, so it is refused.
fn amount(text: &str, worth: &Worth) -> Result<i64, Wrong> {
    let (is_less, text) = sign(text.trim());
    let (inner, text) = sign(without_unit(text, &worth.unit));
    if is_less && inner {
        return Err(Wrong::None);
    }
    let (whole, rest) = match text.split_once('.') {
        Some((whole, rest)) if !rest.is_empty() => (whole, rest),
        Some(_) => return Err(Wrong::None),
        None => (text, ""),
    };
    let is_number = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let mut groups = whole.split(',');
    let first = groups.next().unwrap_or_default();
    let has_groups = whole.contains(',');
    let is_whole = is_number(first)
        && (!has_groups || first.len() <= 3)
        && groups.all(|group| group.len() == 3 && is_number(group));
    if !is_whole || !rest.is_empty() && !is_number(rest) {
        return Err(Wrong::None);
    }
    let digits = usize::from(worth.digits);
    if rest.len() > digits {
        return Err(Wrong::Digits);
    }
    let less = if is_less || inner { "-" } else { "" };
    // No thousands begin with 0.
    if rest.len() == 3 && !has_groups && first.len() <= 3 && !first.starts_with('0') {
        // With a 0 at the end or at the start only one is left.
        let shorter = rest.trim_end_matches('0');
        let other = match shorter.len() {
            0 => whole.to_owned(),
            3 => format!("0{whole}.{rest}"),
            _ => format!("{whole}.{shorter}"),
        };
        let ways = [format!("{whole}{rest}"), other].map(|way| [less, &way].concat());
        let [one, other] = ways;
        return Err(Wrong::TwoWays(one, other));
    }
    let all = [
        less,
        &whole.replace(',', ""),
        rest,
        &"0".repeat(digits - rest.len()),
    ]
    .concat();
    all.parse().map_err(|_| Wrong::Large)
}

/// Whether it begins with `-`, and the rest.
fn sign(text: &str) -> (bool, &str) {
    match text.strip_prefix('-') {
        Some(rest) => (true, rest.trim_start()),
        None => (false, text),
    }
}

/// The text without this unit before or after it.
fn without_unit<'a>(text: &'a str, unit: &str) -> &'a str {
    let signs = [("EUR", '€'), ("USD", '$'), ("GBP", '£'), ("JPY", '¥')];
    let sign = signs.iter().find(|(name, _)| *name == unit);
    if let Some(rest) = sign.and_then(|(_, sign)| text.strip_prefix(*sign)) {
        return rest.trim_start();
    }
    let is_unit = |part: Option<&str>| {
        !unit.is_empty() && part.is_some_and(|part| part.eq_ignore_ascii_case(unit))
    };
    if is_unit(text.get(..unit.len())) {
        return text[unit.len()..].trim_start();
    }
    let end = text.len().saturating_sub(unit.len());
    if is_unit(text.get(end..)) {
        return text[..end].trim_end();
    }
    text
}

#[cfg(test)]
pub(crate) mod tests;
