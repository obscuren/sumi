//! What is in a window, as the result of a look.
//!
//! Tables, what is selected in them and the commands have a form of their own here, which was tried with a
//! real model. All else is what `sumi_exchange::semantics` writes. Every text of the app is in quotes and on
//! one line, so none can look like a line of ours.

use std::collections::{BTreeMap, BTreeSet};

use sumi_exchange::semantics::{
    self, Item, Node, Role, Snapshot, Subject, Thing, Worth, quoted, state,
};
use sumi_exchange::wire::ReadError;
use sumi_proto::llm::seen;

use crate::context::{BEGIN, END, short};
use crate::looking::{RESULT, cut};
use crate::{Code, Names, Outcome, Target};

/// So many rows of a table are told.
const ROWS: usize = 20;
const PRIVATE: &str = "(private part)";
const COMMANDS: &str = "This app has commands. You cannot use them yet.\n";

/// What is in a window, as the result of [`Request::Look`](crate::Request::Look). Each table gets a name, or
/// keeps the one that it has. `window` is its [`Target::window`]. The names are those of
/// [`Names::begin`].
///
/// It has at most 16 KiB. What is out of sight goes first, then the last lines. A window that was read after
/// the code was drawn can hold it. [`Looking`](crate::Looking) takes it out of the result.
///
/// ```
/// use sumi_ai::{Code, Names, look};
/// use sumi_exchange::semantics::{Node, Role, Snapshot, Surface};
///
/// let mut window = Snapshot::new(Surface { session: 1, generation: 1, window: 1 }, 1);
/// window.nodes = vec![Node { label: "Save".into(), ..Node::new(1, None, Role::Button) }];
/// let code = Code::kept("K7QD").unwrap();
/// // In a program these three bytes are random.
/// let mut names = Names::begin(&["What is in it?"], &mut || [7, 8, 9]).unwrap();
/// assert_eq!(
///     look("Edit", "notes.txt", 0, &window, &mut names, &code),
///     "From outside K7QD:\nwindow \"notes.txt\" of app \"Edit\"\nselected: nothing\n\
///      button \"Save\", out of sight\nEnd of this part K7QD."
/// );
/// ```
#[must_use]
pub fn look(
    app: &str,
    title: &str,
    window: usize,
    what: &Snapshot,
    names: &mut Names,
    code: &Code,
) -> String {
    let (app, title) = (short(app).0, short(title).0);
    let mut write = |what: &Snapshot| {
        let text = inside(&app, &title, window, what, names);
        [&code.write(BEGIN), &text, code.write(END).trim_end()].concat()
    };
    let mut text = write(what);
    if text.len() > RESULT && what.check().is_ok() {
        text = write(&in_view(what));
    }
    cut(&text, RESULT)
}

/// Why there is nothing to tell of a window, as the outcome of a look. None of it is the model's mistake: it
/// asked for a window that it was told of.
#[must_use]
pub fn why(error: ReadError) -> Outcome {
    let silent = |says: &str| Outcome::Silent(says.into());
    let says = match error {
        ReadError::NoAnswer => {
            return silent(
                "Sumi: The app did not answer in time. You may try the same call once more. Do not look into \
                 other windows for it. If it cannot be read, tell the user that.",
            );
        }
        ReadError::Busy => {
            return silent(
                "Sumi: Another window is being read, or too many were read in the last seconds. You may try the \
                 same call once more. If it cannot be read, tell the user that.",
            );
        }
        ReadError::NotNow => {
            return silent(
                "Sumi: This window cannot be read just now. You may try the same call once more. If it cannot be \
                 read, tell the user that.",
            );
        }
        // An app writes a new description each time, so a later one can be right.
        ReadError::Bad => {
            return silent(
                "Sumi: What the app said about its window makes no sense. Tell the user that.",
            );
        }
        ReadError::Gone => {
            "Sumi: That window has been closed, so it cannot be read. Tell the user that. Do not look into other \
             windows for it."
        }
        ReadError::NotDescribed => "Sumi: This app does not tell what is in its window.",
        ReadError::Denied => "Sumi: Windows may not be read.",
    };
    Outcome::Good(says.into())
}

fn inside(app: &str, title: &str, window: usize, what: &Snapshot, names: &mut Names) -> String {
    if what.check().is_err() {
        return semantics::text(app, title, what).to_string();
    }
    // Without names nothing would tell where a table stands, so its rows stay as they are.
    let tables = match names.can_give() {
        true => tables(what),
        false => BTreeMap::new(),
    };
    let mut rest = what.clone();
    let has_commands = !rest.commands.is_empty() || rest.more_commands > 0;
    rest.commands.clear();
    rest.more_commands = 0;
    let parts = tables
        .values()
        .flat_map(|t| t.columns.iter().chain(&t.rows));
    let parts: BTreeSet<_> = parts.map(|n| n.id).collect();
    rest.nodes.retain(|n| !parts.contains(&n.id));
    let picked = match &what.subject {
        Subject::Items { node, total, items } if tables.contains_key(node) => {
            rest.subject = Subject::Nothing;
            Some(Picked {
                table: *node,
                total: *total,
                items,
            })
        }
        _ => None,
    };
    if let Subject::Items { node, .. } | Subject::Text { node, .. } = &mut rest.subject
        && parts.contains(node)
        && let Some(root) = rest.nodes.first()
    {
        // The text of what is selected does not say where it is, and its place is gone here.
        *node = root.id;
    }

    // Only tables have a name, so the end of a line tells whether it is that of a table.
    let mut named = BTreeMap::new();
    let text = semantics::named_text(app, title, &rest, &mut |spot, labels| {
        let table = tables.get(&spot.node).filter(|_| spot.key.is_none());
        let Some(table) = table else {
            return String::new();
        };
        let name = names.called(Target { window, spot }, labels);
        named.insert(name.clone(), table);
        name
    });
    let mut out = text.head.replace("commands: none\n", "");
    if let Some(picked) = &picked {
        out.truncate(out.len() - "selected: nothing\n".len());
        // With one table the short words are enough.
        let name = named
            .iter()
            .find(|(_, table)| table.node.id == picked.table);
        let name = name.map(|(name, _)| name.as_str());
        picked.write(
            &mut out,
            &tables[&picked.table],
            name.filter(|_| tables.len() > 1),
        );
    }
    if has_commands {
        out.push_str(COMMANDS);
    }
    for line in text.contents.lines().skip(1) {
        // The first level needs no spaces, as nothing stands over it.
        let line = line.strip_prefix("  ").unwrap_or(line);
        let last = line.rsplit(' ').next().unwrap_or_default();
        match named.get(last) {
            Some(table) => {
                let spaces = &line[..line.len() - line.trim_start_matches(' ').len()];
                let above = picked.as_ref().filter(|p| p.table == table.node.id);
                table.write(&mut out, spaces, last, above);
            }
            None => out.extend([line, "\n"]),
        }
    }
    out
}

/// A table, with what stands directly in it.
pub(crate) struct Table<'a> {
    pub(crate) node: &'a Node,
    /// In the order of the cells.
    pub(crate) columns: Vec<&'a Node>,
    rows: Vec<&'a Node>,
    /// There are others in view: those with something in them, those in a part of the table, and private ones.
    has_more_rows: bool,
    /// Of the row in view that has the most.
    cells: usize,
    /// Of the window. In one that is whole the app gives no more columns than these.
    is_cut_short: bool,
}

/// The tables by their numbers. A row that has other things in it stays where it is, and so does a private one.
pub(crate) fn tables(what: &Snapshot) -> BTreeMap<u64, Table<'_>> {
    let parents: BTreeSet<_> = what.nodes.iter().filter_map(|n| n.parent).collect();
    let mut tables = BTreeMap::new();
    // The table that each node belongs to. A parent comes before what is in it.
    let mut owners = BTreeMap::new();
    for node in &what.nodes {
        if node.role == Role::Table {
            let table = Table {
                node,
                columns: Vec::new(),
                rows: Vec::new(),
                has_more_rows: false,
                cells: 0,
                is_cut_short: what.cut_short,
            };
            tables.insert(node.id, table);
        }
        let owner = node.parent.and_then(|parent| owners.get(&parent)).copied();
        match node.role {
            Role::Table => owners.insert(node.id, node.id),
            _ => owner.and_then(|owner| owners.insert(node.id, owner)),
        };
        let Some(table) = owner.and_then(|owner| tables.get_mut(&owner)) else {
            continue;
        };
        let is_direct = node.parent == Some(table.node.id);
        if is_direct && node.bounds.is_some() {
            table.cells = table.cells.max(node.cells.len());
        }
        let is_simple = is_direct && !parents.contains(&node.id);
        match node.role {
            Role::Header if is_simple => table.columns.push(node),
            Role::Row if is_simple && !is_private(node) => table.rows.push(node),
            Role::Row => table.has_more_rows |= node.bounds.is_some() || is_private(node),
            _ => {}
        }
    }
    for table in tables.values_mut() {
        semantics::columns_first(&mut table.columns);
    }
    tables
}

pub(crate) fn is_private(n: &Node) -> bool {
    n.states & state::PRIVATE != 0
}

impl Table<'_> {
    /// `above` is what the lines above tell of its selected rows.
    fn write(&self, out: &mut String, spaces: &str, name: &str, above: Option<&Picked<'_>>) {
        out.extend([spaces, "table ", name]);
        let n = self.node;
        if !n.label.is_empty() {
            out.extend([" ", &said(&n.label)]);
        }
        let mut says = Vec::new();
        let value = n.value.iter().filter(|value| !value.is_empty());
        says.extend(value.map(|value| said(value)));
        says.extend(n.thing.as_ref().map(thing));
        // Before the count: a table that still loads has no rows yet.
        says.extend(states(n));
        says.extend(n.rows.map(|rows| number_of(rows, "row")));
        if !self.columns.is_empty() {
            let columns: Vec<_> = self.columns.iter().map(|n| column(n)).collect();
            says.push(["columns ", &columns.join(", ")].concat());
        }
        if !says.is_empty() {
            out.extend([": ", &says.join(", ")]);
        }
        if !n.description.is_empty() {
            out.extend([". ", &said(&n.description)]);
        }
        let rows: Vec<_> = self.rows.iter().filter(|n| n.bounds.is_some()).collect();
        if self.lacks_columns() {
            out.push_str(". Not all columns are given, so nobody knows which cell is in which");
        }
        out.push_str(match (rows.is_empty(), self.has_more_rows) {
            (false, _) => ". In view:\n",
            (true, false) => ". No row is in view.\n",
            (true, true) => ".\n",
        });
        // The selected ones are told in any case, all in the order of the table.
        let is_selected = |n: &Node| n.states & state::SELECTED != 0;
        let selected = rows.iter().filter(|n| is_selected(n)).count();
        let mut others = ROWS.saturating_sub(selected);
        let mut given = 0;
        for n in &rows {
            if given == ROWS {
                break;
            }
            if !is_selected(n) {
                if others == 0 {
                    continue;
                }
                others -= 1;
            }
            given += 1;
            let name = n.thing.as_ref().map(|thing| thing.name.as_str());
            out.extend([
                spaces,
                "  ",
                &self.row(n.cells.iter(), name.unwrap_or(&n.label)),
            ]);
            for says in states(n) {
                out.extend([", ", &says]);
            }
            if is_selected(n) && above.is_none_or(|above| !above.tells(n)) {
                out.push_str(", selected");
            }
            out.push('\n');
        }
        not_given(out, spaces, (rows.len() - given) as u64);
    }

    /// Whether there are more cells than columns. Then a cell can be of another column than the one at its place.
    /// The end of a very long window is cut, and there stand the columns that are out of sight.
    fn lacks_columns(&self) -> bool {
        self.is_cut_short && !self.columns.is_empty() && self.cells > self.columns.len()
    }

    /// The cells, in the order of the columns. `name` is for a row without any.
    fn row<'a>(&self, cells: impl Iterator<Item = &'a String>, name: &str) -> String {
        let is_known = !self.lacks_columns();
        let columns = self.columns.iter().map(|n| is_known && is_private(n));
        let columns = columns.chain(std::iter::repeat(false));
        let cell = |(cell, is_private): (&String, bool)| match is_private {
            true => PRIVATE.into(),
            false => said(cell),
        };
        let cells: Vec<_> = cells.zip(columns).map(cell).collect();
        if cells.is_empty() {
            return said(name);
        }
        cells.join(" ")
    }
}

/// The rows of a table that are selected.
struct Picked<'a> {
    /// Its number.
    table: u64,
    total: u64,
    items: &'a [Item],
}

impl Picked<'_> {
    /// One that says nothing counts as not given.
    fn given(&self) -> impl Iterator<Item = &Item> {
        let says = |item: &&Item| item.thing.is_some() || !item.cells.is_empty();
        self.items.iter().filter(says)
    }

    /// Whether these lines leave no doubt that this row is selected.
    fn tells(&self, row: &Node) -> bool {
        self.given().count() as u64 == self.total
            || self.given().any(|item| Some(item.key) == row.key)
    }

    /// `name` is that of the table, if there is more than one.
    fn write(&self, out: &mut String, table: &Table<'_>, name: Option<&str>) {
        out.extend(["selected: ", &number_of(self.total, "row"), " of the table"]);
        if let Some(name) = name {
            out.extend([" ", name]);
        }
        out.push('\n');
        for item in self.given() {
            out.extend(["  ", &table.item(item), "\n"]);
        }
        not_given(out, "", self.total - self.given().count() as u64);
    }
}

impl Table<'_> {
    /// A selected row. The app says for itself what is in it, so the short form of the other rows is only for
    /// one with just the columns of the table.
    fn item(&self, item: &Item) -> String {
        let titles = self.columns.iter().map(|n| &n.label);
        if !item.cells.is_empty() && item.cells.iter().map(|(title, _)| title).eq(titles) {
            return self.row(item.cells.iter().map(|(_, cell)| cell), "");
        }
        let mut says: Vec<_> = item.thing.iter().map(thing).collect();
        let cell = |(title, cell): &(String, String)| [&said(title), " ", &said(cell)].concat();
        let cells: Vec<_> = item.cells.iter().map(cell).collect();
        if !cells.is_empty() {
            says.push(["cells ", &cells.join(", ")].concat());
        }
        says.join(", ")
    }
}

/// What a thing is, as `sumi_exchange::semantics` writes it.
fn thing(thing: &Thing) -> String {
    let says = [&said(&thing.kind), " ", &said(&thing.name)].concat();
    match thing.media.is_empty() {
        true => says,
        false => [&says, ", type ", &said(&thing.media)].concat(),
    }
}

/// The states of a table or a row in the words of `sumi_exchange::semantics`, but `selected` and the order.
fn states(n: &Node) -> Vec<String> {
    let has = |state| n.states & state != 0;
    let words = [
        (has(state::CHECKED), "on"),
        (has(state::EXPANDED) && !has(state::COLLAPSED), "expanded"),
        (has(state::COLLAPSED) && !has(state::EXPANDED), "collapsed"),
        (has(state::BUSY), "busy"),
        (has(state::REQUIRED), "required"),
        (has(state::READ_ONLY), "read only"),
        (!n.enabled, "disabled"),
        (n.focused, "focused"),
    ];
    let words = words.into_iter().filter(|(applies, _)| *applies);
    let mut says: Vec<_> = words.map(|(_, word)| word.to_owned()).collect();
    if n.more > 0 {
        says.push(number_of(n.more, "byte") + " more");
    }
    says
}

fn column(n: &Node) -> String {
    if is_private(n) {
        return PRIVATE.into();
    }
    let sorted = match n.states & (state::SORTED_UP | state::SORTED_DOWN) {
        state::SORTED_UP => Some("sorted up"),
        state::SORTED_DOWN => Some("sorted down"),
        _ => None,
    };
    said_column(&n.label, n.worth.as_ref(), sorted)
}

/// A column with what its cells are worth, such as `"Total" (amount in EUR)`. `more` stands behind that.
pub(crate) fn said_column(title: &str, worth: Option<&Worth>, more: Option<&str>) -> String {
    let what = match worth {
        None => "text".into(),
        Some(worth) if worth.unit.is_empty() => "number".into(),
        Some(worth) => {
            // Letters of other scripts can look like a space, or like nothing.
            let is_plain = worth.unit.bytes().all(|b| b.is_ascii_alphabetic());
            let unit = if is_plain {
                worth.unit.clone()
            } else {
                said(&worth.unit)
            };
            ["amount in ", &unit].concat()
        }
    };
    let more = more.map(|more| [", ", more].concat()).unwrap_or_default();
    [&said(title), " (", &what, &more, ")"].concat()
}

fn not_given(out: &mut String, spaces: &str, n: u64) {
    if n > 0 {
        out.extend([spaces, "  (", &grouped(n), " more not given)\n"]);
    }
}

/// The window without what is out of sight.
fn in_view(what: &Snapshot) -> Snapshot {
    let mut seen = what.clone();
    seen.cut_short = true;
    // All columns of a table in view too, as the cells need their names.
    let tables = tables(what);
    let columns: BTreeSet<_> = tables
        .values()
        .filter(|t| t.node.bounds.is_some())
        .flat_map(|t| &t.columns)
        .map(|n| n.id)
        .collect();
    let stays = |n: &Node| n.bounds.is_some() || is_private(n) || columns.contains(&n.id);
    seen.nodes.retain(stays);
    // Takes away the private parts that are now in nothing.
    seen.fit();
    seen
}

/// A text from an app. What a person cannot see is left out.
pub(crate) fn said(text: &str) -> String {
    quoted(&seen(text).collect::<String>())
}

/// Such as `1 row` and `5,000 rows`.
pub(crate) fn number_of(n: u64, what: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    [&grouped(n), " ", what, s].concat()
}

/// With a comma for each thousand.
pub(crate) fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let parts = digits.as_bytes().rchunks(3).rev();
    let parts: Vec<_> = parts.map(String::from_utf8_lossy).collect();
    parts.join(",")
}

#[cfg(test)]
pub(crate) mod tests;
