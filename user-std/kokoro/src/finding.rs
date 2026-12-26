//! What a search in a table is called for the person: `all orders by Total, largest first`, and `3 of 5,000`
//! beside it. It comes from the search that the app got, and never from the words of the model.

use std::collections::BTreeMap;

use kami::find::{By, Filter, Found, Query, Refused, Test, Value};
use kami::semantics::{Role, Snapshot, Worth};

use crate::text::name;

/// What the tables and columns are called in the windows that were looked into. A search has only their numbers.
#[derive(Default)]
pub(crate) struct Titles(BTreeMap<(usize, u64), Title>);

struct Title {
    text: String,
    /// The app says what the cells of this column are worth, so one can be larger than another.
    counts: bool,
}

/// What [`Total`](kami::find::Total)s are written with. Without a unit it is a plain number.
fn grouped(n: u64) -> String {
    let plain = Worth {
        digits: 0,
        unit: String::new(),
    };
    plain.show(n.into())
}

impl Titles {
    /// Takes those of this window, in place of the ones that it had.
    pub fn seen(&mut self, window: usize, inside: &Snapshot) {
        self.0.retain(|(of, _), _| *of != window);
        let has_title = |role| matches!(role, Role::Table | Role::Header);
        for node in inside.nodes.iter().filter(|node| has_title(node.role)) {
            let title = Title {
                text: name(&node.label),
                counts: node.worth.is_some(),
            };
            self.0.insert((window, node.id), title);
        }
    }

    pub fn has(&self, window: usize, table: u64) -> bool {
        self.0.contains_key(&(window, table))
    }

    fn column(&self, window: usize, id: u64) -> &str {
        let title = self.0.get(&(window, id)).map(|title| title.text.trim());
        title.filter(|text| !text.is_empty()).unwrap_or("a column")
    }

    /// `all orders by Total, largest first`
    pub fn search(&self, window: usize, query: &Query) -> String {
        let column = |id| self.column(window, id);
        let is_all = query.filters.is_empty() && query.group.is_none();
        let mut says = [if is_all { "all " } else { "" }, &self.part(window, query)].concat();
        if !query.filters.is_empty() {
            says.push(',');
        }
        let by = query.sort.map(|(by, _)| by);
        match (query.group, by) {
            (Some((group, of)), by) => {
                says.extend([" by ", column(group)]);
                let what = match by {
                    Some(By::Smallest) => "smallest",
                    Some(By::Largest) => "largest",
                    _ => "sum of",
                };
                if let Some(of) = of {
                    says.extend([", with the ", what, " ", column(of)]);
                }
            }
            (None, Some(By::Column(id))) => says.extend([" by ", column(id)]),
            _ => {}
        }
        if let Some((by, down)) = query.sort {
            let counts = |id| self.0.get(&(window, id)).is_some_and(|its| its.counts);
            says.push_str(match (by, down) {
                (By::Rows, true) => ", most rows first",
                (By::Rows, false) => ", fewest rows first",
                (By::Column(id), false) if !counts(id) => "",
                (By::Column(id), true) if !counts(id) => ", backwards",
                (_, true) => ", largest first",
                (_, false) => ", smallest first",
            });
        }
        // Without anything after it.
        says.truncate(says.trim_end_matches(',').len());
        says
    }

    /// `orders where Total is above 200.00 EUR`. A search that did not get to the end has sorted and added up nothing,
    /// so this is all that can be said of it.
    pub fn part(&self, window: usize, query: &Query) -> String {
        let table = self.0.get(&(window, query.table));
        let rows = table.map_or(String::new(), |title| in_a_sentence(title.text.trim()));
        let rows = if rows.is_empty() { "rows".into() } else { rows };
        if query.filters.is_empty() {
            return rows;
        }
        let all = query.filters.iter();
        let all = all.map(|f| filter(self.column(window, f.column), f));
        [&rows, " where ", &all.collect::<Vec<_>>().join(" and ")].concat()
    }

    /// Why the app did not search.
    pub fn refused(&self, window: usize, why: Refused, query: &Query) -> String {
        let column = |id| self.column(window, id);
        match why {
            Refused::NoTable => "the table is not there any more".into(),
            Refused::Private => "the table is private".into(),
            Refused::Changed => "the table changed during the search".into(),
            Refused::TooManyGroups => {
                let group = query.group.map_or("a column", |(id, _)| column(id));
                format!("there are too many groups by {group}")
            }
            Refused::NoColumn(id) => format!("the table has no column “{}” any more", column(id)),
            Refused::NoWorth(id) | Refused::Letters(id) => {
                format!("it does not say what “{}” is worth", column(id))
            }
        }
    }
}

/// Keep only the counts until the next request is assembled. Several results can share the
/// remaining space, so even a page that fit on its own can lose rows.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Page {
    skipped: u64,
    total: u64,
    groups: bool,
}

impl Page {
    pub fn count(self, sent: &str) -> String {
        // Only a row begins like this.
        let got = sent.lines().filter(|line| line.starts_with("  ")).count() as u64;
        let of = grouped(self.total);
        let what = match (self.groups, self.total) {
            (false, _) => "",
            (true, 1) => " group",
            (true, _) => " groups",
        };
        match (self.skipped, got) {
            (0, _) if self.groups && got == self.total => format!("{of}{what}"),
            (0, _) | (_, 0) => format!("{} of {of}{what}", grouped(got)),
            (skip, _) => format!(
                "{} to {} of {of}{what}",
                grouped(skip + 1),
                grouped(skip + got)
            ),
        }
    }
}

/// A partial or empty result has no page to count.
pub(crate) fn how_much(query: &Query, found: &Found) -> (String, Option<Page>) {
    if !found.complete {
        let (walked, all) = (grouped(found.walked), grouped(found.all));
        return (
            format!("only the first {walked} of {all} were searched"),
            None,
        );
    }
    if found.matching == 0 {
        return ("none found".into(), None);
    }
    let skipped = u64::from(query.skip);
    if found.page(query).is_empty() {
        return (format!("none from row {} on", grouped(skipped + 1)), None);
    }
    let groups = query.group.is_some();
    let total = if groups {
        found.rows.len() as u64
    } else {
        found.matching
    };
    (
        String::new(),
        Some(Page {
            skipped,
            total,
            groups,
        }),
    )
}

/// `Customer is “West Print”`
fn filter(column: &str, filter: &Filter) -> String {
    let test = match filter.test {
        Test::Is => "is",
        Test::Contains => "contains",
        Test::Above => "is above",
        Test::AtLeast => "is at least",
        Test::Below => "is below",
        Test::AtMost => "is at most",
    };
    let value = match &filter.value {
        // A quote of the model would look like the end of the value, and what follows like words of Sumi.
        Value::Text(text) => format!("“{}”", name(text).replace(['“', '”'], "\"")),
        Value::Amount(amount, worth) => name(&worth.show((*amount).into())),
    };
    format!("{column} {test} {value}")
}

/// `Orders` as `orders`, and `VAT` as it is.
fn in_a_sentence(title: &str) -> String {
    let mut letters = title.chars();
    let first = letters.next();
    match letters.clone().next() {
        Some(second) if second.is_uppercase() => title.into(),
        _ => {
            let first = first.into_iter().flat_map(char::to_lowercase);
            first.chain(letters).collect()
        }
    }
}
