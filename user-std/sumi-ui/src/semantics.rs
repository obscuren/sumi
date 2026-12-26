//! Publication is explicit and occurs after layout. Invocations are checked
//! against both the last publication and the tree as it exists on delivery.
//!
//! Of a private part and a password field nothing is collected beyond what
//! `sumi_exchange::semantics` lets them say. It checks that once more.
use super::{
    Id, Kind, Status, Tree,
    layout::clip,
    table::{COLUMNS, Table},
};
use std::{
    collections::BTreeMap,
    hash::{BuildHasher, Hash, RandomState},
    ops::Range,
};
mod search;
pub use search::Searched;
pub use sumi_exchange::Error;
use sumi_exchange::Result;
pub use sumi_exchange::semantics::{
    ArgumentKind, Assembler, Bounds, COMMANDS, CommandNote, Effect, FOCUS, Item, NODES, Node, PART,
    PARTS, PRESS, Position, Request, Role, SELECT, SUBJECT, Snapshot, Subject, Surface, Synthetic,
    TOTAL, Thing, Worth, quoted, state, text,
};

/// One part of what an app draws itself, such as a bar of a chart.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Drawn {
    /// Means something only to the app. It should stay the same as long as the part does.
    pub key: Id,
    pub label: String,
    pub value: Option<String>,
    pub selected: bool,
    /// What it stands for, if that has a kind and a name.
    pub thing: Option<Thing>,
}
/// What an app says of an element, beside what the element knows itself.
#[derive(Default, PartialEq)]
pub struct About {
    /// One short sentence, at most 256 bytes.
    pub description: String,
    pub thing: Option<Thing>,
    pub required: bool,
    pub busy: bool,
    pub read_only: bool,
    /// What a drawing shows.
    pub parts: Vec<Drawn>,
}
/// What an app says of its window as a whole.
#[derive(Default)]
pub struct Whole {
    /// The open document or folder.
    pub open: Option<Thing>,
    /// What is selected. Its node is a number of [`Names`]. Without it the window's own list or
    /// field decides, as [`Tree::selected_in`] says.
    pub subject: Option<Subject>,
    pub commands: Vec<CommandNote>,
    /// What the framework says over the window, such as that a paste did not work, and where. It is a
    /// warning and no element. It is told as long as the root of the tree is not private.
    pub over: Option<(String, sumi_gfx::Rect)>,
}
const WARNING: &str = "warning";
/// How many parts of one drawing are given, so that it leaves room for the rest of the window.
const DRAWN: usize = 256;
/// How many selected rows are given, which is as many as a description takes.
const PICKED: usize = 64;
/// The numbers of the elements in the descriptions of one window. The ids would not do: they count
/// up over all elements, so they would tell how much there is in a private part.
///
/// Only what is told has a number. It keeps it as long as each description lists it, and no number
/// is given twice. The root always has 1. A private part is numbered by its place among those of
/// its parent, so not even that shows whether it is still the same one.
pub struct Names {
    /// The last one that was given.
    last: u32,
    /// What the last description listed.
    told: BTreeMap<Id, u64>,
    /// Counts the descriptions with another content than the one before.
    revision: u64,
    /// The columns of each table that the last description listed.
    columns: BTreeMap<Id, Vec<Id>>,
    /// The sum of the last content, and what it is made with.
    content: u64,
    keys: RandomState,
}
impl Default for Names {
    fn default() -> Self {
        Self {
            last: 1,
            told: BTreeMap::new(),
            revision: 0,
            columns: BTreeMap::new(),
            content: 0,
            keys: RandomState::new(),
        }
    }
}
impl Names {
    /// The element that has this number. A private part, a row and a part of a drawing are none, as
    /// nothing can be done with them. For a column see [`column`](Self::column).
    ///
    /// It also knows elements that the last description had no room for. Before anything is done
    /// for a reader, ask the snapshot whether it lists the number, as [`Snapshot::validate`] does.
    pub fn element(&self, number: u64) -> Option<Id> {
        let mut told = self.told.iter();
        told.find_map(|(&id, &n)| (n == number).then_some(id))
    }
    /// The number of this element. One in a private part has none, and neither has a private part
    /// itself.
    pub fn number(&self, element: Id) -> Option<u64> {
        self.told.get(&element).copied()
    }
    /// The column that has this number: its table, and its key in that.
    pub fn column(&self, number: u64) -> Option<(Id, Id)> {
        let table = self.element(number >> 32)?;
        let at = (number as u32 as usize).checked_sub(1)?;
        Some((table, *self.columns.get(&table)?.get(at)?))
    }
    fn revise(&mut self, content: Content) -> Result<u64> {
        if self.revision == 0 || content.sum != self.content {
            self.revision = self.revision.checked_add(1).ok_or(Error::TooLarge)?;
            self.content = content.sum
        }
        Ok(self.revision)
    }
}
/// What counts for the revision, as one number that is another one if any of it changes. It holds
/// all that a window may tell, also what is out of sight and what a description has no room for, so
/// that scrolling and another size change nothing. Its parts are added in no order, so neither
/// does sorting. Where an order means something, the places are part of what is added. Nothing of a
/// private part or a password gets into it.
///
/// Who chooses the texts, such as the names of files, must not find others with the same sum. So
/// it is made with random keys, which are other ones for each window.
struct Content {
    sum: u64,
    keys: RandomState,
}
impl Content {
    fn new(keys: RandomState) -> Self {
        Self { sum: 0, keys }
    }
    fn add(&mut self, what: impl Hash) {
        self.sum = self.sum.wrapping_add(self.keys.hash_one(what))
    }
    /// A node with its whole texts, which it does not have itself if it is out of sight. Its place
    /// and size, its focus and how rows are sorted do not count.
    fn node(&mut self, n: &Node, label: &str, value: Option<&str>) {
        let states = n.states & !(state::SORTED_UP | state::SORTED_DOWN);
        let thing = words(&n.thing);
        let said = (&n.description, thing, states, n.enabled, n.rows);
        self.add(("node", n.id, n.role as u8, label, value, said))
    }
    fn rows(&mut self, n: &super::Node, number: u64) {
        for (key, label) in &n.rows {
            self.add(("row", number, key, label, n.is_selected(*key)))
        }
    }
    /// The version stands for all rows, as only the app can read those that are out of sight.
    fn table(&mut self, t: &Table, number: u64) {
        self.add(("table", number, t.version));
        // Two columns can have the same name.
        for column in t.told() {
            let worth = column.worth().map(|w| (w.digits, w.unit));
            self.add(("column", number, column.key, worth))
        }
        for key in t.picked_keys() {
            self.add(("picked", number, key))
        }
    }
    /// They have an order, like elements.
    fn parts(&mut self, parts: &[Drawn], number: u64) {
        for (at, p) in parts.iter().enumerate() {
            let what = (&p.label, &p.value, p.selected, words(&p.thing));
            self.add(("part", number, at, p.key, what))
        }
    }
    /// What is in an element, in order, also the private parts. A button means something else
    /// beside another text.
    fn order(&mut self, of: u64, numbers: &[u64]) {
        self.add(("order", of, numbers))
    }
    /// Of a private part only what is told: that it is there, and its role. Its place counts with
    /// the order of the others.
    fn private(&mut self, number: u64, role: Role) {
        self.add(("private", number, role as u8))
    }
    /// With `own` it is from a list, a table or a field of the window. The selected rows count
    /// already. Their order does not, as for all rows, though they are given in it and of many only
    /// the first ones. What the order of an app's own items means, only the app knows, so there it
    /// counts. `place` is where in a field the selection is, as the same word can be there twice.
    fn subject(&mut self, subject: &Subject, own: bool, place: Option<Range<usize>>) {
        match subject {
            Subject::Nothing => {}
            Subject::Items { node, total, items } => {
                self.add(("items", node, total));
                for (at, i) in items.iter().enumerate().filter(|_| !own) {
                    self.add(("item", at, i.key, words(&i.thing), &i.cells))
                }
            }
            Subject::Text { node, text, total } => self.add(("text", node, total, text, place)),
        }
    }
    fn over(&mut self, says: &str) {
        self.add(("over", says))
    }
    fn open_and_commands(&mut self, open: &Option<Thing>, commands: &[CommandNote]) {
        self.add(("open", words(open)));
        for (at, c) in commands.iter().enumerate() {
            let arguments = c.arguments.iter().map(|(name, kind)| (name, *kind as u8));
            let does = (&c.what, c.effect as u8, c.undo, c.enabled);
            let how = (arguments.collect::<Vec<_>>(), does);
            self.add(("command", at, &c.id, &c.label, how))
        }
    }
}
fn words(thing: &Option<Thing>) -> Option<[&str; 3]> {
    let t = thing.as_ref()?;
    Some([&t.kind, &t.media, &t.name])
}
/// What is in node `of` without being an element with a number.
fn within(of: u64, at: usize) -> u64 {
    of << 32 | (at as u64 + 1)
}
/// What is to be pressed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Pressed {
    Element(Id),
    /// The name of a column of this table, which means sorting by it.
    Column(Id, Id),
}
pub struct Publisher {
    names: Names,
    surface: Surface,
    last: Option<Snapshot>,
}
impl Publisher {
    /// It belongs to one window, as the numbers and the revisions go on from one description to
    /// the next.
    pub fn new(surface: Surface) -> Self {
        Self {
            names: Names::default(),
            surface,
            last: None,
        }
    }
    pub fn publish(&mut self, tree: &Tree) -> Result<&Snapshot> {
        let (about, whole) = (|_| About::default(), |_: &Names| Whole::default());
        let next = tree.describe(&mut self.names, self.surface, about, whole)?;
        Ok(self.last.insert(next))
    }
    /// Give the focus, or return what is to be pressed, for the application's ordinary command path.
    /// It cannot serve as physical input or a fresh consent gesture.
    pub fn receive(&mut self, tree: &mut Tree, action: Synthetic) -> Result<Option<Pressed>> {
        let last = self.last.as_ref().ok_or(Error::Stale)?;
        if !action.caller.valid() || action.caller.session != self.surface.session {
            return Err(Error::Denied);
        }
        last.validate(action.request)?;
        let (about, whole) = (|_| About::default(), |_: &Names| Whole::default());
        let current = tree.describe(&mut self.names, self.surface, about, whole)?;
        // The window may have changed since. Where things are now does not matter.
        current.validate(action.request).map_err(|_| Error::Stale)?;
        let number = action.request.node;
        let element = self.names.element(number).map(Pressed::Element);
        let column = || {
            let (table, column) = self.names.column(number)?;
            Some(Pressed::Column(table, column))
        };
        let target = element.or_else(column).ok_or(Error::Stale)?;
        match action.request.action {
            FOCUS => {
                match target {
                    Pressed::Element(id) => tree.focus(id),
                    Pressed::Column(table, column) => tree.focus_column(table, column),
                }
                .map_err(|_| Error::Stale)?;
                Ok(None)
            }
            PRESS => Ok(Some(target)),
            _ => Err(Error::Invalid),
        }
    }
}
/// What is told of a text on one line, and how many bytes are missing. A sign says that some are
/// missing before it, which their number cannot say.
fn on_a_line(text: &str, seen: Option<Range<usize>>) -> (Option<String>, u64) {
    let more = text.len() - seen.as_ref().map_or(0, Range::len);
    let sign = |seen: &Range<usize>| if seen.start > 0 { "…" } else { "" };
    let told = seen.map(|seen| sign(&seen).to_owned() + &text[seen]);
    (told, more as u64)
}
/// Every kind says here what it is, so none can be added without.
fn role(kind: Kind) -> Role {
    match kind {
        Kind::MenuBar | Kind::Row | Kind::Column | Kind::Grid(_) => Role::Group,
        Kind::Split(_) => Role::Split,
        Kind::Scroll => Role::Scroll,
        Kind::Dialog => Role::Dialog,
        Kind::Label | Kind::Status(_) | Kind::Paragraph => Role::Text,
        Kind::Button | Kind::MenuItem | Kind::Chip | Kind::Remove => Role::Button,
        Kind::Checkbox => Role::Checkbox,
        Kind::Radio => Role::Choice,
        Kind::Progress => Role::Progress,
        Kind::Field => Role::Field,
        Kind::Secret => Role::Secret,
        Kind::List => Role::List,
        Kind::Menu => Role::Menu,
        Kind::Canvas => Role::Canvas,
        Kind::Table => Role::Table,
        Kind::StatusBar => Role::Status,
    }
}
/// The states that an app can give to an element. The others would say something wrong, such as a
/// text that is required, and are left out.
fn given_states(kind: Kind) -> u16 {
    match kind {
        Kind::Secret => state::REQUIRED,
        Kind::Field | Kind::Canvas => state::REQUIRED | state::READ_ONLY | state::BUSY,
        Kind::Checkbox | Kind::Radio | Kind::List | Kind::Table => state::REQUIRED | state::BUSY,
        Kind::MenuBar
        | Kind::MenuItem
        | Kind::Progress
        | Kind::Status(_)
        | Kind::Row
        | Kind::Column
        | Kind::Grid(_)
        | Kind::Split(_)
        | Kind::Scroll
        | Kind::Dialog
        | Kind::Label
        | Kind::Paragraph
        | Kind::Button
        | Kind::Chip
        | Kind::Remove
        | Kind::Menu
        | Kind::StatusBar => state::BUSY,
    }
}
/// These bits if it is so.
fn when(yes: bool, bits: u16) -> u16 {
    if yes { bits } else { 0 }
}
fn bounds(r: sumi_gfx::Rect) -> Option<Bounds> {
    (r.w > 0 && r.h > 0).then_some(Bounds {
        x: r.x as u32,
        y: r.y as u32,
        w: r.w,
        h: r.h,
    })
}
/// The nodes of a window, each element before what is in it.
struct Collector<'a, F> {
    tree: &'a Tree,
    about: F,
    names: &'a mut Names,
    /// The numbers of the description before.
    before: BTreeMap<Id, u64>,
    nodes: Vec<Node>,
    content: Content,
    /// Less is given than there is, and the nodes do not show it.
    cut: bool,
}
impl<F: Fn(Id) -> About> Collector<'_, F> {
    /// The number of an element that is told. After four billion of them there is none left, and
    /// the window has no description any more. It works as ever.
    fn number(&mut self, id: Id) -> Result<u64> {
        let number = match self.before.get(&id) {
            _ if id == self.tree.root => 1,
            Some(&number) => number,
            None => {
                self.names.last = self.names.last.checked_add(1).ok_or(Error::TooLarge)?;
                self.names.last.into()
            }
        };
        self.names.told.insert(id, number);
        Ok(number)
    }
    fn window(&mut self) -> Result<()> {
        let root = &self.tree.nodes[&self.tree.root];
        if root.visible && root.private {
            let role = role(root.kind);
            self.content.private(1, role);
            self.nodes.push(Node::private(1, None, role))
        } else if root.visible {
            self.element(root.id, None)?
        }
        Ok(())
    }
    /// Of a private part nobody looks further, so nothing of it can get into the description.
    fn children(&mut self, of: &super::Node, number: u64) -> Result<()> {
        let mut private = 0;
        let mut order = Vec::new();
        for id in &of.children {
            let child = &self.tree.nodes[id];
            if child.visible && child.private {
                let (id, role) = (within(number, private), role(child.kind));
                private += 1;
                order.push(id);
                self.content.private(id, role);
                self.nodes.push(Node::private(id, Some(number), role))
            } else if child.visible {
                self.element(*id, Some(number))?;
                order.extend(self.names.number(*id))
            }
        }
        self.content.order(number, &order);
        Ok(())
    }
    /// One that is on, and not private.
    fn element(&mut self, id: Id, parent: Option<u64>) -> Result<()> {
        let tree = self.tree;
        let n = &tree.nodes[&id];
        let role = role(n.kind);
        let about = (self.about)(id);
        let text = n.text.as_deref().unwrap_or_default();
        // An app often keeps an empty text for a message that may come.
        if matches!(n.kind, Kind::Label | Kind::Status(_) | Kind::Paragraph)
            && n.label.is_empty()
            && text.is_empty()
            && about == About::default()
        {
            return Ok(());
        }
        // Nobody can operate a group. What is in it says itself if it is disabled.
        let enabled = matches!(role, Role::Group | Role::Status) || tree.active(id);
        let states = when(about.required, state::REQUIRED)
            | when(about.busy, state::BUSY)
            | when(about.read_only, state::READ_ONLY);
        // No more than a password field may say.
        let mut node = Node {
            bounds: bounds(n.clip),
            label: n.label.to_string(),
            states: states & given_states(n.kind),
            enabled,
            focused: tree.focus == Some(id) && tree.focused_column().is_none(),
            actions: match role {
                _ if !enabled => 0,
                Role::Canvas if n.label.is_empty() => 0,
                // Without anything to scroll or to divide they do not take the focus.
                Role::Scroll | Role::Split if !n.has_bar() => 0,
                _ if n.kind == Kind::Remove => PRESS,
                _ if n.kind == Kind::Chip && !n.acts => FOCUS,
                _ => role.actions(),
            },
            ..Node::new(self.number(id)?, parent, role)
        };
        let mut inside = Vec::new();
        match n.kind {
            Kind::Secret => {
                self.content.node(&node, &n.label, None);
                self.nodes.push(node);
                return Ok(());
            }
            Kind::Label | Kind::Status(_) => {
                let (given, more) = on_a_line(&n.label, tree.label_in_view(id));
                node.label = given.unwrap_or_default();
                node.more = more;
                // On screen this is a colour.
                if let Kind::Status(status) = n.kind {
                    let word = match status {
                        Status::Ok => "ok",
                        Status::Warn => WARNING,
                        Status::Error => "error",
                    };
                    node.value = Some(word.into())
                }
            }
            Kind::Field => {
                let whole = tree.value(id).unwrap_or_default();
                // An empty one that is out of sight is not called empty.
                let given = tree.value_in_view(id).filter(|_| node.bounds.is_some());
                (node.value, node.more) = on_a_line(whole, given)
            }
            Kind::Progress => node.value = Some(format!("{}%", n.progress)),
            Kind::Checkbox | Kind::Radio => node.states |= when(n.checked, state::CHECKED),
            Kind::Button | Kind::MenuItem => {
                if let Some(selected) = n.tab {
                    node.role = Role::Tab;
                    node.states |= when(selected, state::SELECTED)
                } else {
                    node.states |= when(n.latched, state::CHECKED)
                }
                node.value = n.beside.as_ref().map(|text| text.to_string())
            }
            Kind::List | Kind::Menu => {
                node.rows = Some(n.rows.len() as u64);
                self.content.rows(n, node.id);
                inside = rows(n, &node)
            }
            Kind::Canvas => {
                self.cut |= about.parts.len() > DRAWN;
                self.content.parts(&about.parts, node.id);
                inside = parts(about.parts, &node)
            }
            Kind::Scroll => {
                node.position = Some(Position {
                    at: u64::from(n.scroll.min(n.overflow)) + 1,
                    of: u64::from(n.overflow) + 1,
                })
            }
            Kind::Table => {
                node.rows = Some(n.table.as_ref().map_or(0, |t| t.count as u64));
                if let Some(t) = &n.table {
                    self.content.table(t, node.id);
                    let columns = t.told().map(|c| c.key);
                    self.names.columns.insert(id, columns.collect());
                    let focused = tree.focused_column().filter(|_| tree.focus == Some(id));
                    inside = headers(n, t, &node, focused);
                    for column in &inside {
                        self.content.node(column, &column.label, None)
                    }
                    inside.extend(table_rows(n, t, &node))
                }
            }
            Kind::Paragraph => {
                let (given, len) = tree.paragraph_in_view(id).unzip();
                node.more = (text.len() - len.unwrap_or(0)) as u64;
                node.value = given
            }
            Kind::MenuBar
            | Kind::Row
            | Kind::Column
            | Kind::Grid(_)
            | Kind::Split(_)
            | Kind::Dialog
            | Kind::Chip
            | Kind::Remove
            | Kind::StatusBar => {}
        }
        node.description = about.description;
        node.thing = about.thing;
        let value = tree.value(id).or(n.text.as_deref());
        let value = value.or(node.value.as_deref());
        self.content.node(&node, &n.label, value);
        let number = node.id;
        self.nodes.push(node);
        self.nodes.append(&mut inside);
        self.children(n, number)
    }
}
/// A text of `n`, and how many bytes of it are not given. What is not on screen is only counted.
/// That is for texts: a name is given all the same.
fn shown(n: &Node, text: &str) -> (Option<String>, u64) {
    match n.bounds {
        Some(_) => (Some(text.to_owned()), 0),
        None => (None, text.len() as u64),
    }
}
/// The rows that are on screen. That there are others follows from the number of rows.
fn rows(n: &super::Node, list: &Node) -> Vec<Node> {
    let all = n.rows_in_place().map(|(at, (key, label), place)| Node {
        bounds: bounds(clip(n.clip, place)),
        label: label.to_string(),
        states: when(n.is_selected(*key), state::SELECTED),
        position: Some(Position {
            at: at as u64 + 1,
            of: n.rows.len() as u64,
        }),
        key: Some(*key),
        ..part(list, at)
    });
    all.filter(|row| row.bounds.is_some()).collect()
}
/// The columns of a table, also those that are out of sight, as the cells need their names.
fn headers(n: &super::Node, t: &Table, table: &Node, focused: Option<Id>) -> Vec<Node> {
    let places = t.columns.iter().zip(&t.places);
    // A private one leaves no gap in the numbers.
    let places = places.filter(|(column, _)| !column.private);
    let all = places.enumerate().map(|(at, (column, &place))| {
        let sort = t.sort.filter(|sort| sort.column == column.key);
        let sorted = |down| sort.is_some_and(|sort| sort.down == down);
        Node {
            role: Role::Header,
            bounds: bounds(clip(n.clip, n.head_place(place))),
            label: column.name.clone(),
            worth: column.worth(),
            states: when(sorted(false), state::SORTED_UP) | when(sorted(true), state::SORTED_DOWN),
            focused: focused == Some(column.key),
            actions: if table.enabled && column.sorts {
                Role::Header.actions()
            } else {
                0
            },
            ..part(table, at)
        }
    });
    all.collect()
}
/// The rows of a table that are on screen, as they were read for the last picture.
fn table_rows(n: &super::Node, t: &Table, table: &Node) -> Vec<Node> {
    let view = clip(n.clip, n.body());
    let all = t.shown.iter().flatten().map(|row| Node {
        role: Role::Row,
        bounds: bounds(clip(view, n.row_place(row.at))),
        states: when(t.is_picked(row.key), state::SELECTED),
        position: Some(Position {
            at: row.at as u64 + 1,
            of: t.count as u64,
        }),
        key: Some(row.key),
        thing: row.thing.clone(),
        cells: t.told_cells(row.cells.clone()),
        more: row.more,
        // The columns come before the rows.
        ..part(table, COLUMNS + row.at)
    });
    all.filter(|row| row.bounds.is_some()).collect()
}
fn parts(drawn: Vec<Drawn>, drawing: &Node) -> Vec<Node> {
    let all = drawn.into_iter().take(DRAWN).enumerate().map(|(at, p)| {
        let (value, more) = p.value.map_or((None, 0), |value| shown(drawing, &value));
        Node {
            // Where in the drawing it is, only the app knows.
            bounds: drawing.bounds,
            label: p.label,
            value,
            more,
            states: when(p.selected, state::SELECTED),
            key: Some(p.key),
            thing: p.thing,
            ..part(drawing, at)
        }
    });
    all.collect()
}
/// A row or column of a table, a row of a list or a part of a drawing. It is no element. Only with a
/// column that sorts something can be done.
fn part(of: &Node, at: usize) -> Node {
    Node {
        enabled: of.enabled,
        ..Node::new(within(of.id, at), Some(of.id), Role::Item)
    }
}
impl Tree {
    /// What this window says of itself now, after a layout. `names` belongs to this window alone.
    /// `about` gives what the app adds to an element. It is not called for a private part or what
    /// is in one, and of a password field it can only say that it is required. `whole` gives what
    /// it says of the window, when all elements have their numbers. What it selected in a private
    /// part, in a password field or in nothing that is told is no subject.
    ///
    /// The revision goes up if the content differs from the last description that `names` was used
    /// for: texts, states, things, rows, the order of elements, of the parts of a drawing and of the
    /// items that the app selected, the open thing, the subject or the commands. The rows of a table
    /// count by their [`Version`](super::table::Version). Of a selected text in a field or a
    /// paragraph it also counts where that is. It stays for places on the screen, sizes, scrolling and
    /// the order of rows, also of the selected ones, and for all that is in a private part. That
    /// such a part comes, goes or moves among the others counts. A focus move counts only if it
    /// changes the subject. There is one exception: the first time that a list or table with a
    /// selection is shown in a picture, it can become the subject, or be one too many for that, see
    /// [`selected_in`](Self::selected_in).
    ///
    /// What is out of sight comes after what is on screen, and its texts are only counted. Of a field,
    /// a paragraph and a label of more than 256 bytes that is on screen, the letters or lines out of
    /// view are only counted too. A sign, `…`, stands for those that are missing before the first
    /// letter that is given, or on either side in a line of a paragraph. It is not counted.
    pub fn describe(
        &self,
        names: &mut Names,
        surface: Surface,
        about: impl Fn(Id) -> About,
        whole: impl FnOnce(&Names) -> Whole,
    ) -> Result<Snapshot> {
        if self.needs_layout {
            return Err(Error::Stale);
        }
        let (mut nodes, mut content, cut) = self.nodes(names, about)?;
        // If all of it is private, so is what the app says of it.
        let private = self.nodes[&self.root].private;
        let Whole {
            open,
            subject,
            commands,
            over,
        } = if private {
            Whole::default()
        } else {
            whole(names)
        };
        let own = subject.is_none();
        let mut cut = cut;
        let subject = match subject {
            None => {
                let (subject, less) = self.selected(names);
                cut |= less;
                subject
            }
            // Dropped before it counts, as a revision that goes up would tell of it too.
            Some(Subject::Items { node, .. } | Subject::Text { node, .. })
                if !names.element(node).is_some_and(|id| self.tells(names, id)) =>
            {
                Subject::Nothing
            }
            Some(subject) => subject,
        };
        let place = match &subject {
            Subject::Text { node, .. } => names.element(*node),
            _ => None,
        };
        let place = place.and_then(|id| self.selected_range(id));
        content.subject(&subject, own, place);
        content.open_and_commands(&open, &commands);
        if let Some((says, place)) = over {
            content.over(&says);
            let mut node = Node::new(within(1, u32::MAX as usize - 1), Some(1), Role::Text);
            node.bounds = bounds(place);
            node.label = says;
            node.value = Some(WARNING.into());
            // Right behind the window itself, so that it stays if there is too much.
            nodes.insert(nodes.len().min(1), node)
        }
        let mut snapshot = Snapshot {
            nodes,
            open,
            subject,
            commands,
            ..Snapshot::new(surface, names.revise(content)?)
        };
        // `fit` must not hear yet that something is missing: it would take a node that is not
        // listed for one that was cut away.
        snapshot.fit();
        snapshot.cut_short |= cut;
        snapshot.check()?;
        Ok(snapshot)
    }
    /// Whether a description tells more of this element than that it is there: it is no password
    /// field, and neither private nor in a private part.
    pub fn tells(&self, names: &Names, id: Id) -> bool {
        let secret = |n: &super::Node| n.kind == Kind::Secret;
        names.number(id).is_some() && !self.nodes.get(&id).is_none_or(secret)
    }
    /// The element whose selection "this" is, if the app does not say so itself. Of the list or
    /// table and the field that last had the focus it is the later one, or if nothing is selected
    /// in that, the other one.
    ///
    /// If that is no list or table, the only one with something selected takes its place, of those
    /// that were shown in a picture since they are in the window. If there are several, only the
    /// focus can tell which one a person means. One that was never shown is not what they mean.
    /// Whether it is in view now does not count, or "this" would change by scrolling.
    pub fn selected_in(&self, names: &Names) -> Option<Id> {
        let selects = |(id, n): &(&Id, &super::Node)| {
            // Of a private table nothing may be asked, so this comes first.
            matches!(n.kind, Kind::List | Kind::Table)
                && self.tells(names, **id)
                && match &n.table {
                    Some(table) => table.picked_keys().next().is_some(),
                    None => n.rows.iter().any(|(key, _)| n.is_selected(*key)),
                }
        };
        let last = self.last_list.and_then(|id| self.nodes.get_key_value(&id));
        let last = last.filter(selects).map(|(id, _)| *id);
        let list = last.or_else(|| {
            let shown = |(id, _): &(&Id, &super::Node)| self.was_shown(**id);
            let mut lists = self.nodes.iter().filter(shown).filter(selects);
            let (only, _) = lists.next()?;
            lists.next().is_none().then_some(*only)
        });
        let field = self.last_field.filter(|id| self.tells(names, *id));
        let field = field.filter(|id| self.selection(*id).is_some());
        // The person was in the field, and in the only list perhaps never.
        if self.field_later || last.is_none() {
            field.or(list)
        } else {
            list.or(field)
        }
    }
    /// What is selected there, and whether a text in it was cut. Nothing can be in a list, a table
    /// or a field, so what this gives cannot repeat a private part.
    fn selected(&self, names: &Names) -> (Subject, bool) {
        let Some((id, node)) = self.selected_in(names).and_then(|id| {
            let number = names.number(id)?;
            Some((id, number))
        }) else {
            return (Subject::Nothing, false);
        };
        if let Some(text) = self.selection(id) {
            // No more than this can be told. The revision counts all of the field.
            let told = &text[..text.floor_char_boundary(SUBJECT)];
            let subject = Subject::Text {
                node,
                total: text.len() as u64,
                text: told.to_owned(),
            };
            return (subject, false);
        }
        let n = &self.nodes[&id];
        if let Some(t) = &n.table {
            let picked = t.picked_places();
            let rows: Vec<_> = picked.iter().take(PICKED).map(|at| t.get(*at)).collect();
            let cut = rows.iter().any(|row| row.more > 0);
            let names = || t.told().map(|column| column.name.clone());
            let item = |row: super::table::Shown| Item {
                key: row.key,
                thing: row.thing,
                cells: names().zip(t.told_cells(row.cells)).collect(),
            };
            let subject = Subject::Items {
                node,
                total: picked.len() as u64,
                items: rows.into_iter().map(item).collect(),
            };
            return (subject, cut);
        }
        let picked = || n.rows.iter().filter(|(key, _)| n.is_selected(*key));
        // A row is one cell, and the list is its column.
        let item = |(key, label): &(Id, std::rc::Rc<str>)| Item {
            key: *key,
            thing: None,
            cells: vec![(n.label.to_string(), label.to_string())],
        };
        let subject = Subject::Items {
            node,
            total: picked().count() as u64,
            items: picked().take(PICKED).map(item).collect(),
        };
        (subject, false)
    }
    /// Also what counts of them, and whether less is given than there is.
    fn nodes(
        &self,
        names: &mut Names,
        about: impl Fn(Id) -> About,
    ) -> Result<(Vec<Node>, Content, bool)> {
        let content = Content::new(names.keys.clone());
        names.columns.clear();
        let mut all = Collector {
            tree: self,
            about,
            before: std::mem::take(&mut names.told),
            names,
            nodes: Vec::new(),
            content,
            cut: false,
        };
        all.window()?;
        Ok((all.nodes, all.content, all.cut))
    }
}
impl Tree {
    /// An application may give a custom canvas an accessible name and
    /// implement its press handler, or leave it unnamed and passive. The label is changed as in
    /// [`one_line`](super::one_line).
    pub fn set_label(&mut self, id: Id, label: &str) -> Result<()> {
        let label = super::one_line(label);
        let n = self.nodes.get_mut(&id).ok_or(Error::Stale)?;
        if *n.label != *label {
            n.label = label.into();
            self.invalidate(id)
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    mod field;
    mod flow;
    mod table;
    use crate::Node as Widget;
    use sumi_exchange::Peer;
    use sumi_gfx::appearance::Appearance;
    fn setup() -> (Tree, Publisher) {
        let mut tree = Tree::new(1, Kind::Column).unwrap();
        tree.add(1, Widget::new(2, Kind::Secret).label("Password"))
            .unwrap();
        tree.add(1, Widget::new(3, Kind::Button).label("Save"))
            .unwrap();
        tree.add(1, Widget::new(4, Kind::Button).label("Private"))
            .unwrap();
        tree.show(4, false).unwrap();
        tree.layout(200, 150, 1, &Appearance::new(1).snapshot())
            .unwrap();
        (
            tree,
            Publisher::new(Surface {
                session: 1,
                generation: 2,
                window: 3,
            }),
        )
    }
    #[test]
    fn protected_edits_do_not_even_change_revision() {
        let (mut t, mut p) = setup();
        t.focus(2).unwrap();
        let first = p.publish(&t).unwrap().parts().unwrap();
        t.edit(crate::Edit::Insert("never publish")).unwrap();
        let after = p.publish(&t).unwrap();
        assert_eq!(after.nodes.len(), 3);
        assert_eq!(after.parts().unwrap(), first);
        assert_eq!(after.nodes[1].value, None);
        assert_eq!(after.nodes[1].role, Role::Secret);
    }
    #[test]
    fn rtl_secret_focus_exposes_only_the_translated_label_during_composition() {
        use crate::Edit;

        let (mut tree, mut publisher) = setup();
        let mut appearance = Appearance::new(1);
        appearance.update(1, 2, "locale=ar-EG").unwrap();
        let env = appearance.snapshot();
        let label = env
            .locale
            .text("password", &[("ar", "password", "كلمة المرور")]);
        tree.set_label(2, label).unwrap();
        tree.layout(200, 150, 2, &env).unwrap();
        let snapshot = publisher.publish(&tree).unwrap();
        assert!(snapshot.request(2, PRESS).is_err());
        let focus = Synthetic {
            caller: Peer {
                session: 1,
                uid: 0,
                app: 2,
                pid: 3,
            },
            request: snapshot.request(2, FOCUS).unwrap(),
        };
        assert_eq!(publisher.receive(&mut tree, focus), Ok(None));
        let focused = publisher.publish(&tree).unwrap();
        let field = focused.nodes.iter().find(|n| n.id == 2).unwrap();
        assert!(field.focused);
        assert_eq!(field.label, "كلمة المرور");
        assert_eq!(field.role, Role::Secret);
        assert_eq!(field.value, None);
        let before = focused.parts().unwrap();
        for edit in [Edit::Preedit("س"), Edit::Insert("سر خاص"), Edit::SelectAll] {
            tree.edit(edit).unwrap();
            assert_eq!(publisher.publish(&tree).unwrap().parts().unwrap(), before);
        }
        assert_eq!(tree.selection(2), None);
        assert_eq!(tree.take_secret(2).unwrap(), "سر خاص");
    }
    #[test]
    fn five_thousand_elements_are_described_and_cut() {
        let (_, mut publisher) = setup();
        let mut tree = Tree::new(1, Kind::Column).unwrap();
        for id in 2..5_002 {
            let label = format!("Order {id}");
            tree.add(1, Widget::new(id, Kind::Button).label(&label))
                .unwrap();
        }
        let env = Appearance::new(1).snapshot();
        tree.layout(300, 16_000, 1, &env).unwrap();
        // What is on screen comes first, and then as much of the rest as fits.
        let some = publisher.publish(&tree).unwrap();
        assert!(some.cut_short);
        assert_eq!(some.nodes.len(), NODES);
        let on_screen = some.nodes.iter().filter(|n| n.bounds.is_some()).count();
        assert!(on_screen > 256 && on_screen < NODES);
        assert!(some.nodes[..on_screen].iter().all(|n| n.bounds.is_some()));
        // In a wide window with 70 columns all of them are on screen.
        let mut tree = Tree::new(1, Kind::Grid(70)).unwrap();
        for id in 2..5_002 {
            let label = format!("Order {id}");
            tree.add(1, Widget::new(id, Kind::Button).label(&label))
                .unwrap();
        }
        tree.layout(16_000, 16_000, 1, &env).unwrap();
        let all = publisher.publish(&tree).unwrap();
        assert!(all.cut_short);
        assert_eq!(all.nodes.len(), NODES);
        let mut assembler = Assembler::new(all.surface);
        let parts = all.parts().unwrap();
        let mut read = None;
        for part in &parts {
            read = assembler.push(part).unwrap();
        }
        assert!(parts.len() > 1);
        assert_eq!(read.as_ref(), Some(all));
        // What was given can still be used.
        assert!(all.request(4_000, PRESS).is_ok());
    }
    #[test]
    fn the_deepest_window_is_described_whole() {
        let (_, mut publisher) = setup();
        let mut tree = Tree::new(1, Kind::Column).unwrap();
        for id in 2..=64 {
            tree.add(id - 1, Widget::new(id, Kind::Column).grow(1).min(20, 20))
                .unwrap()
        }
        // The tree itself refuses the next level, so nothing deeper can come from a window.
        assert!(tree.add(64, Widget::new(65, Kind::Label)).is_err());
        tree.layout(300, 160, 1, &Appearance::new(1).snapshot())
            .unwrap();
        let snapshot = publisher.publish(&tree).unwrap();
        assert_eq!(snapshot.nodes.len(), 64);
        assert!(!snapshot.cut_short);
    }
    #[test]
    fn a_scroll_area_says_how_far_down_it_is() {
        let (_, mut publisher) = setup();
        let env = Appearance::new(1).snapshot();
        let mut tree = Tree::new(1, Kind::Column).unwrap();
        tree.add(1, Widget::new(2, Kind::Scroll).label("Orders").grow(1))
            .unwrap();
        tree.add(2, Widget::new(3, Kind::Label).label("short"))
            .unwrap();
        tree.layout(300, 160, 1, &env).unwrap();
        let area = &publisher.publish(&tree).unwrap().nodes[1];
        assert_eq!(area.role, Role::Scroll);
        assert_eq!(area.position, Some(Position { at: 1, of: 1 }));
        assert_eq!(area.actions, 0);
        tree.add(2, Widget::new(4, Kind::Canvas).min(20, 1_000))
            .unwrap();
        tree.layout(300, 160, 1, &env).unwrap();
        tree.focus(2).unwrap();
        let mut at = |tree: &Tree| {
            let area = &publisher.publish(tree).unwrap().nodes[1];
            assert!(area.focused);
            assert_eq!(area.actions, FOCUS);
            area.position.unwrap()
        };
        let top = at(&tree);
        assert!(top.at == 1 && top.of > 800);
        assert!(tree.step(crate::Step::Lines(1)));
        tree.layout(300, 160, 1, &env).unwrap();
        let next = at(&tree);
        assert!(next.at > 1 && next.at < next.of);
        assert!(tree.step(crate::Step::End));
        tree.layout(300, 160, 1, &env).unwrap();
        let end = at(&tree);
        assert_eq!((end.at, end.of), (top.of, top.of));
    }
    const SURFACE: Surface = Surface {
        session: 1,
        generation: 2,
        window: 3,
    };
    fn tree(size: (u32, u32), nodes: impl IntoIterator<Item = (Id, Widget)>) -> Tree {
        let mut tree = Tree::new(1, Kind::Column).unwrap();
        for (parent, n) in nodes {
            tree.add(parent, n).unwrap()
        }
        lay_out(&mut tree, size);
        tree
    }
    fn lay_out(tree: &mut Tree, (w, h): (u32, u32)) {
        tree.layout(w, h, 1, &Appearance::new(1).snapshot())
            .unwrap()
    }
    fn picture(t: &Tree, s: &sumi_gfx::appearance::Snapshot, scale: u8) -> Vec<u32> {
        use sumi_gfx::{Canvas, Format, text::Text};
        let points = t.viewport;
        let (w, h) = (points.w * u32::from(scale), points.h * u32::from(scale));
        let mut px = vec![0; (w * h) as usize];
        let mut c = Canvas::new(&mut px, w, h, w as usize, scale, Format::Opaque).unwrap();
        t.paint(&mut c, &mut Text::default(), s, true, |_, _, _| {})
            .unwrap();
        px
    }
    /// As when the app draws something that cannot be drawn, after the list.
    #[test]
    fn a_list_in_a_picture_that_was_not_finished_is_not_this() {
        let s = Appearance::new(1).snapshot();
        let mut t = two_of_each();
        t.highlight(10, &[7]).unwrap();
        let name = std::mem::replace(&mut t.nodes.get_mut(&12).unwrap().label, "\n".into());
        let mut px = vec![0; 300 * 400];
        let mut c =
            sumi_gfx::Canvas::new(&mut px, 300, 400, 300, 1, sumi_gfx::Format::Opaque).unwrap();
        let mut text = sumi_gfx::text::Text::default();
        let painted = t.paint(&mut c, &mut text, &s, true, |_, _, _| {});
        assert_eq!(painted, Err(crate::Error::Text));
        assert_eq!(described(&t).subject, Subject::Nothing);
        t.nodes.get_mut(&12).unwrap().label = name;
        picture(&t, &s, 1);
        assert!(matches!(described(&t).subject, Subject::Items { .. }));
    }
    /// Once a list was on screen, no other picture takes that back.
    #[test]
    fn what_becomes_of_a_picture_decides_whether_its_lists_were_seen() {
        let s = Appearance::new(1).snapshot();
        for (sent, ended, known) in [
            (false, None, false),
            (true, None, false),
            (true, Some(false), false),
            (true, Some(true), true),
        ] {
            let mut t = two_of_each();
            t.highlight(10, &[7]).unwrap();
            t.show(10, false).unwrap();
            let paint = |t: &mut Tree, sent, ended: Option<bool>| {
                lay_out(t, (300, 400));
                picture(t, &s, 1);
                if sent {
                    t.picture_sent()
                } else {
                    t.picture_refused()
                }
                if let Some(shown) = ended {
                    t.picture_ended(shown)
                }
                described(t).subject != Subject::Nothing
            };
            assert!(!paint(&mut t, true, Some(true)));
            t.show(10, true).unwrap();
            assert_eq!(paint(&mut t, sent, ended), known);
            t.picture_ended(true);
            for (sent, ended) in [(true, Some(true)), (true, Some(false)), (false, None)] {
                assert!(paint(&mut t, sent, ended))
            }
        }
    }
    /// An app that says nothing of the window as a whole.
    fn nothing(_: &Names) -> Whole {
        Whole::default()
    }
    fn described(tree: &Tree) -> Snapshot {
        tree.describe(
            &mut Names::default(),
            SURFACE,
            |_| About::default(),
            nothing,
        )
        .unwrap()
    }
    fn contents(s: &Snapshot) -> String {
        s.check().unwrap();
        text("A", "W", s).contents
    }
    fn node(s: &Snapshot, id: Id) -> &Node {
        s.nodes.iter().find(|n| n.id == id).unwrap()
    }
    /// Before `fit`, which would take away what must not be there in the first place.
    #[test]
    fn hidden_content_is_not_even_collected() {
        let mut t = tree(
            (300, 300),
            [
                (1, Widget::new(2, Kind::Secret).label("Password")),
                (
                    1,
                    Widget::new(3, Kind::Column).label("Margins").private(true),
                ),
                (3, Widget::new(4, Kind::Field).label("Margin")),
                (3, Widget::new(5, Kind::Secret).label("Key")),
                (3, Widget::new(6, Kind::List).private(true)),
                (1, Widget::new(7, Kind::List).label("Prices").private(true)),
                (1, Widget::new(8, Kind::Canvas).label("Sums").private(true)),
                (1, Widget::new(9, Kind::Secret).private(true).label("Pin")),
                (1, Widget::new(10, Kind::List).label("Costs").private(true)),
                (1, Widget::new(11, Kind::Label).label("Loss").private(true)),
            ],
        );
        // One that is off is not told at all, and takes no place among the others.
        t.show(10, false).unwrap();
        t.items(7, &[(1, "41 percent")]).unwrap();
        t.set_value(4, "41").unwrap();
        t.focus(2).unwrap();
        t.edit(crate::Edit::Insert("tulip")).unwrap();
        lay_out(&mut t, (300, 300));
        // The app is not asked for a private part, and for a password only this counts.
        let about = |id| {
            assert!([1, 2].contains(&id), "{id}");
            About {
                description: "five letters".into(),
                thing: Some(Thing::default()),
                required: id == 2,
                busy: true,
                read_only: true,
                parts: vec![Drawn::default()],
            }
        };
        let mut names = Names::default();
        let (nodes, _, cut) = t.nodes(&mut names, about).unwrap();
        assert!(!cut);
        let r = t.bounds(2).unwrap();
        assert_eq!(names.element(1 << 32 | 1), None);
        let password = Node {
            bounds: Some(Bounds {
                x: r.x as u32,
                y: r.y as u32,
                w: r.w,
                h: r.h,
            }),
            label: "Password".into(),
            states: state::REQUIRED,
            focused: true,
            actions: FOCUS,
            ..Node::new(2, Some(1), Role::Secret)
        };
        let private = |nth: u64, role| Node::private(1 << 32 | nth, Some(1), role);
        assert_eq!(
            nodes[1..],
            [
                password,
                private(1, Role::Group),
                private(2, Role::List),
                private(3, Role::Canvas),
                private(4, Role::Secret),
                private(5, Role::Text),
            ]
        );
        assert_eq!(names.told, BTreeMap::from([(1, 1), (2, 2)]));
        assert_eq!(names.last, 2);
    }
    #[test]
    fn what_is_in_a_private_part_changes_nothing() {
        let window = |inside: Vec<Widget>| {
            let mut all = vec![
                (1, Widget::new(2, Kind::Button).label("Save")),
                (1, Widget::new(3, Kind::Scroll).private(true).min(0, 60)),
                (1, Widget::new(4, Kind::Button).label("Print")),
            ];
            all.extend(inside.into_iter().map(|n| (3, n)));
            tree((300, 200), all)
        };
        let empty = described(&window(vec![]));
        let mut full = window(vec![
            Widget::new(10, Kind::Button).label("One"),
            Widget::new(11, Kind::Canvas).min(200, 5_000),
        ]);
        full.focus(10).unwrap();
        assert_eq!(described(&full), empty);
        assert_eq!(
            contents(&empty),
            "contents:\n  button \"Save\"\n  (private part)\n  button \"Print\"\n"
        );
        // More in it than a description can hold.
        let many = (10..5_010).map(|id| Widget::new(id, Kind::Label).label("x"));
        assert_eq!(described(&window(many.collect())), empty);
    }
    #[test]
    fn a_group_is_never_disabled() {
        let mut t = tree(
            (300, 300),
            [
                (1, Widget::new(2, Kind::Row)),
                (2, Widget::new(3, Kind::Label).label("Name")),
                (2, Widget::new(4, Kind::Button).label("Save")),
                (1, Widget::new(5, Kind::Dialog)),
                (5, Widget::new(6, Kind::Row)),
                (6, Widget::new(7, Kind::Button).label("Yes")),
            ],
        );
        t.modal(Some(5)).unwrap();
        assert_eq!(
            contents(&described(&t)),
            "contents:\n  text \"Name\", disabled\n  button \"Save\", disabled\n  \
             dialog\n    button \"Yes\"\n"
        );
        t.modal(None).unwrap();
        t.enable(2, false).unwrap();
        let s = described(&t);
        assert!(node(&s, 2).enabled && !node(&s, 4).enabled);
    }
    #[test]
    fn what_is_scrolled_out_of_sight_is_named_and_its_text_counted() {
        let mut t = tree(
            (300, 100),
            [
                (1, Widget::new(2, Kind::Scroll).grow(1)),
                (2, Widget::new(3, Kind::Label).label("Orders")),
                (2, Widget::new(4, Kind::Canvas).min(10, 1_000)),
                (2, Widget::new(5, Kind::Label).label("Total")),
                (2, Widget::new(6, Kind::Field).label("Name")),
                (2, Widget::new(7, Kind::Field).label("Town")),
                (
                    2,
                    Widget::new(8, Kind::Checkbox).label("Paid").checked(true),
                ),
                (2, Widget::new(9, Kind::List).label("Lines")),
                (2, Widget::new(10, Kind::Secret).label("Password")),
                (2, Widget::new(11, Kind::Button).label("Hidden by the app")),
            ],
        );
        t.set_value(6, "North Paper").unwrap();
        t.items(9, &[(1, "Ink"), (2, "Paper")]).unwrap();
        t.show(11, false).unwrap();
        lay_out(&mut t, (300, 100));
        let s = described(&t);
        assert_eq!(node(&s, 3).label, "Orders");
        assert_eq!(node(&s, 2).position.unwrap().at, 1);
        for id in 5..=11 {
            let found = s.nodes.iter().find(|n| n.id == id);
            assert_eq!(found.is_some(), id != 11);
            assert!(found.is_none_or(|n| n.bounds.is_none()), "{id}");
        }
        let of = |id| {
            let n = node(&s, id);
            (n.label.as_str(), n.value.as_deref(), n.more, n.rows)
        };
        assert_eq!(of(5), ("", None, 5, None));
        assert_eq!(of(6), ("Name", None, 11, None));
        assert_eq!(of(7), ("Town", None, 0, None));
        assert_eq!(of(8), ("Paid", None, 0, None));
        assert_eq!(node(&s, 8).states, state::CHECKED);
        assert_eq!(of(9), ("Lines", None, 0, Some(2)));
        assert_eq!(of(10), ("Password", None, 0, None));
        assert!(s.cut_short);
        assert!(s.nodes.iter().all(|n| n.role != Role::Item));
        // On screen the text is there.
        t.scroll(2, 5_000).unwrap();
        lay_out(&mut t, (300, 1_000));
        let s = described(&t);
        assert_eq!(node(&s, 6).value.as_deref(), Some("North Paper"));
        assert_eq!(node(&s, 6).more, 0);
    }
    #[test]
    fn a_selection_out_of_sight_stays_the_subject() {
        let t = tree(
            (300, 100),
            [
                (1, Widget::new(2, Kind::Scroll).grow(1)),
                (2, Widget::new(3, Kind::Canvas).min(10, 1_000)),
                (2, Widget::new(4, Kind::Field)),
            ],
        );
        let mut s = described(&t);
        assert_eq!(node(&s, 4).bounds, None);
        let subject = Subject::Text {
            node: 4,
            text: "two".into(),
            total: 3,
        };
        s.subject = subject.clone();
        s.fit();
        assert_eq!(s.check(), Ok(()));
        assert_eq!(s.subject, subject);
    }
    #[test]
    fn the_rows_in_view_are_described() {
        let mut t = tree(
            (300, 100),
            [(1, Widget::new(2, Kind::List).label("Orders").grow(1))],
        );
        assert_eq!(node(&described(&t), 2).rows, Some(0));
        let rows: Vec<_> = (0..500)
            .map(|i| (1_000 + i, format!("Order {i}")))
            .collect();
        let rows: Vec<_> = rows.iter().map(|(id, s)| (*id, s.as_str())).collect();
        t.items(2, &rows).unwrap();
        t.highlight(2, &[1_003, 1_005, 1_400]).unwrap();
        lay_out(&mut t, (300, 100));
        assert!(t.wheel(10, 10, 2));
        let s = described(&t);
        assert!(!s.cut_short);
        let shown: Vec<_> = s.nodes.iter().filter(|n| n.role == Role::Item).collect();
        assert!(shown.len() > 2 && shown.len() < 10);
        for (i, n) in shown.iter().enumerate() {
            let at = i as u64 + 2;
            assert_eq!(n.id, 2 << 32 | (at + 1));
            assert_eq!((n.parent, n.key), (Some(2), Some(1_000 + at)));
            assert_eq!(n.label, format!("Order {at}"));
            assert_eq!(
                n.position,
                Some(Position {
                    at: at + 1,
                    of: 500
                })
            );
            assert_eq!(n.states & state::SELECTED != 0, at == 3 || at == 5);
            assert_eq!(n.actions, 0);
        }
        // Each row is where it is drawn, and the last is cut off at the end of the list.
        let list = node(&s, 2).bounds.unwrap();
        let (first, last) = (
            shown[0].bounds.unwrap(),
            shown.last().unwrap().bounds.unwrap(),
        );
        assert_eq!((first.y, last.y + last.h), (list.y, list.y + list.h));
        assert_eq!(
            t.row_at(2, last.x as i32, last.y as i32),
            shown.last().unwrap().key
        );
        assert_eq!(s.request(shown[0].id, SELECT), Err(Error::Denied));
    }
    #[test]
    fn a_number_never_names_two_nodes() {
        // The ids of the elements may be any.
        let lists = [5 << 32 | 1, 1 << 32, Id::MAX];
        let mut t = tree((300, 300), []);
        for id in lists {
            t.add(1, Widget::new(id, Kind::List)).unwrap();
            t.items(id, &[(1, "a"), (2, "b")]).unwrap();
        }
        for id in [7, 8] {
            t.add(1, Widget::new(id, Kind::List).private(true)).unwrap();
        }
        // The root's id cannot come back in a private part either.
        t.add(1, Widget::new(9, Kind::Column).private(true))
            .unwrap();
        assert!(t.add(9, Widget::new(1, Kind::Label)).is_err());
        lay_out(&mut t, (300, 300));
        let s = described(&t);
        let numbers: std::collections::BTreeSet<_> = s.nodes.iter().map(|n| n.id).collect();
        assert_eq!((numbers.len(), s.nodes.len()), (13, 13));
        assert!(!s.cut_short);
    }
    #[test]
    fn a_number_stays_with_its_element_and_is_never_given_again() {
        let mut names = Names::default();
        let mut t = tree(
            (300, 300),
            [
                (1, Widget::new(20, Kind::Button).label("Save")),
                (1, Widget::new(30, Kind::Button).label("Print")),
                (1, Widget::new(40, Kind::Row).private(true)),
                (40, Widget::new(50, Kind::Button)),
            ],
        );
        let mut numbers = |t: &mut Tree| {
            lay_out(t, (300, 300));
            let s = t.describe(&mut names, SURFACE, |_| About::default(), nothing);
            let numbers: Vec<_> = s.unwrap().nodes.iter().map(|n| n.id).collect();
            let elements = numbers
                .iter()
                .map(|n| names.element(*n))
                .collect::<Vec<_>>();
            (numbers, elements)
        };
        let private = 1 << 32 | 1;
        assert_eq!(
            numbers(&mut t),
            (
                vec![1, 2, 3, private],
                vec![Some(1), Some(20), Some(30), None]
            )
        );
        t.show(20, false).unwrap();
        assert_eq!(numbers(&mut t).0, [1, 3, private]);
        t.show(20, true).unwrap();
        t.add(1, Widget::new(60, Kind::Button)).unwrap();
        assert_eq!(
            numbers(&mut t),
            (
                vec![1, 4, 3, private, 5],
                vec![Some(1), Some(20), Some(30), None, Some(60)]
            )
        );
        assert_eq!(names.element(2), None);
        // Without a number left there is no description, rather than a wrong one.
        names.last = u32::MAX - 1;
        t.add(1, Widget::new(70, Kind::Button)).unwrap();
        lay_out(&mut t, (300, 300));
        let s = t.describe(&mut names, SURFACE, |_| About::default(), nothing);
        assert_eq!(s.unwrap().nodes.last().unwrap().id, u32::MAX.into());
        t.add(1, Widget::new(80, Kind::Button)).unwrap();
        lay_out(&mut t, (300, 300));
        for _ in 0..2 {
            let s = t.describe(&mut names, SURFACE, |_| About::default(), nothing);
            assert_eq!(s, Err(Error::TooLarge));
        }
    }
    /// Today no app can make the root private. If one can some day, nothing gets out.
    #[test]
    fn a_private_root_is_all_there_is() {
        let mut t = tree(
            (300, 100),
            [(1, Widget::new(2, Kind::Button).label("Save"))],
        );
        t.nodes.get_mut(&1).unwrap().private = true;
        let mut names = Names::default();
        let mut told = |name: &str| {
            let whole = |_: &Names| Whole {
                open: Some(Thing {
                    kind: "folder".into(),
                    name: name.into(),
                    ..Thing::default()
                }),
                ..Whole::default()
            };
            t.describe(&mut names, SURFACE, |_| About::default(), whole)
                .unwrap()
        };
        let s = told("Margins");
        assert_eq!(s.nodes, [Node::private(1, None, Role::Group)]);
        assert_eq!(s.open, None);
        assert_eq!(told("Sums"), s);
    }
    #[test]
    fn a_request_reaches_the_element_behind_the_number() {
        let mut t = tree(
            (300, 100),
            [
                (1, Widget::new(9, Kind::Button).label("Save")),
                (1, Widget::new(2, Kind::Button).label("Delete")),
            ],
        );
        let mut p = Publisher::new(SURFACE);
        let s = p.publish(&t).unwrap();
        let save = node(s, 2);
        assert_eq!(save.label, "Save");
        let call = |action| Synthetic {
            caller: Peer {
                session: 1,
                uid: 0,
                app: 2,
                pid: 3,
            },
            request: s.request(2, action).unwrap(),
        };
        let (press, focus) = (call(PRESS), call(FOCUS));
        assert_eq!(p.receive(&mut t, press), Ok(Some(Pressed::Element(9))));
        assert_eq!(p.receive(&mut t, focus), Ok(None));
        assert_eq!(t.focused(), Some(9));
        // The focus, another size of the window and scrolling do not make it stale.
        lay_out(&mut t, (200, 90));
        assert_eq!(p.receive(&mut t, press), Ok(Some(Pressed::Element(9))));
        // Another text does, also before it was published.
        t.set_label(2, "Delete all").unwrap();
        lay_out(&mut t, (200, 90));
        for _ in 0..2 {
            assert_eq!(p.receive(&mut t, press), Err(Error::Stale));
        }
        assert_eq!(p.publish(&t).unwrap().revision, 2);
    }
    #[test]
    fn a_state_that_an_element_cannot_have_is_not_said() {
        let t = tree(
            (300, 300),
            [
                (1, Widget::new(2, Kind::Label).label("Text")),
                (1, Widget::new(3, Kind::Field).label("Field")),
                (1, Widget::new(4, Kind::Button).label("Button")),
                (1, Widget::new(5, Kind::Checkbox).label("Checkbox")),
            ],
        );
        let about = |_| About {
            required: true,
            busy: true,
            read_only: true,
            parts: vec![Drawn::default()],
            ..About::default()
        };
        assert_eq!(
            contents(
                &t.describe(&mut Names::default(), SURFACE, about, nothing)
                    .unwrap()
            ),
            "contents:\n  group, busy\n    text \"Text\", busy\n    \
             field \"Field\", busy, required, read only, empty\n    \
             button \"Button\", busy\n    checkbox \"Checkbox\", off, busy, required\n"
        );
    }
    #[test]
    fn only_a_split_with_a_divider_takes_the_focus() {
        for parts in [1, 2] {
            let mut t = tree((300, 100), [(1, Widget::new(2, Kind::Split(500)))]);
            for i in 0..parts {
                t.add(2, Widget::new(3 + i, Kind::Button).label("Part"))
                    .unwrap();
            }
            lay_out(&mut t, (300, 100));
            let actions = node(&described(&t), 2).actions;
            assert_eq!(actions, if parts == 2 { FOCUS } else { 0 });
            assert_eq!(t.focus(2).is_ok(), parts == 2);
        }
    }
    #[test]
    fn an_empty_text_is_listed_only_if_something_is_said_of_it() {
        let t = tree((300, 100), [(1, Widget::new(2, Kind::Label))]);
        assert_eq!(described(&t).nodes.len(), 1);
        let about = |id| About {
            busy: id == 2,
            ..About::default()
        };
        assert_eq!(
            t.describe(&mut Names::default(), SURFACE, about, nothing)
                .unwrap()
                .nodes
                .len(),
            2
        );
        // One that is not listed uses up no number.
        let t = tree(
            (300, 100),
            [
                (1, Widget::new(2, Kind::Label)),
                (1, Widget::new(3, Kind::Button).label("Save")),
            ],
        );
        assert_eq!(node(&described(&t), 2).label, "Save");
    }
    #[test]
    fn a_part_of_a_drawing_out_of_sight_has_its_value_counted() {
        let t = tree(
            (300, 100),
            [
                (1, Widget::new(2, Kind::Scroll).grow(1)),
                (2, Widget::new(3, Kind::Canvas).min(10, 1_000)),
                (2, Widget::new(4, Kind::Canvas).label("Weeks")),
            ],
        );
        let about = |id| About {
            parts: vec![Drawn {
                label: "Week 1".into(),
                value: Some("120 euro".into()),
                ..Drawn::default()
            }]
            .into_iter()
            .filter(|_| id == 4)
            .collect(),
            ..About::default()
        };
        let s = t.describe(&mut Names::default(), SURFACE, about, nothing);
        let s = s.unwrap();
        let part = s.nodes.iter().find(|n| n.label == "Week 1").unwrap();
        assert_eq!((part.bounds, &part.value, part.more), (None, &None, 8));
        assert!(s.cut_short);
    }
    /// A list and a field that are open to all, and the same in a private part.
    fn two_of_each() -> Tree {
        let mut t = tree(
            (300, 400),
            [
                (1, Widget::new(10, Kind::List).label("Orders")),
                (1, Widget::new(11, Kind::Field).label("Name")),
                (1, Widget::new(12, Kind::Button).label("Save")),
                (1, Widget::new(13, Kind::Secret).label("Pin")),
                (1, Widget::new(14, Kind::Column).private(true)),
                (14, Widget::new(15, Kind::List).label("Costs")),
                (14, Widget::new(16, Kind::Field).label("Margin")),
            ],
        );
        for id in [10, 15] {
            t.items(id, &[(7, "Ink"), (8, "Paper"), (9, "Glue")])
                .unwrap();
        }
        for id in [11, 16] {
            t.set_value(id, "North Paper").unwrap();
        }
        lay_out(&mut t, (300, 400));
        t
    }
    fn item(key: u64, text: &str) -> Item {
        Item {
            key,
            thing: None,
            cells: vec![("Orders".into(), text.into())],
        }
    }
    #[test]
    fn the_subject_is_in_the_list_or_field_that_last_had_the_focus() {
        let mut t = two_of_each();
        let mut names = Names::default();
        let mut subject = |t: &Tree| {
            let s = t
                .describe(&mut names, SURFACE, |_| About::default(), nothing)
                .unwrap();
            assert_eq!(s.check(), Ok(()));
            s.subject
        };
        // In the order of the rows, without the one that is gone.
        let items = Subject::Items {
            node: 2,
            total: 2,
            items: vec![item(7, "Ink"), item(9, "Glue")],
        };
        // The only list counts before the person was there, but not before they could see it.
        t.highlight(10, &[9, 7, 44]).unwrap();
        assert_eq!(subject(&t), Subject::Nothing);
        picture(&t, &Appearance::new(1).snapshot(), 1);
        assert_eq!(subject(&t), items);
        t.focus(11).unwrap();
        assert_eq!(subject(&t), items);
        t.edit(crate::Edit::SelectAll).unwrap();
        let text = Subject::Text {
            node: 3,
            text: "North Paper".into(),
            total: 11,
        };
        assert_eq!(subject(&t), text);
        t.focus(10).unwrap();
        assert_eq!(subject(&t), items);
        // The later one counts. If nothing is selected there, as in a field for searching, the
        // other one does.
        t.focus(11).unwrap();
        assert_eq!(subject(&t), text);
        t.edit(crate::Edit::Move(crate::Direction::End, false))
            .unwrap();
        assert_eq!(subject(&t), items);
        t.edit(crate::Edit::SelectAll).unwrap();
        assert_eq!(subject(&t), text);
        t.focus(10).unwrap();
        t.highlight(10, &[]).unwrap();
        assert_eq!(subject(&t), text);
        t.remove(11).unwrap();
        lay_out(&mut t, (300, 400));
        assert_eq!(subject(&t), Subject::Nothing);
    }
    #[test]
    fn a_later_focus_on_a_button_or_what_is_hidden_does_not_count() {
        for last in [10, 11] {
            let mut t = two_of_each();
            t.highlight(10, &[7]).unwrap();
            t.focus(11).unwrap();
            t.edit(crate::Edit::SelectAll).unwrap();
            t.focus(10).unwrap();
            t.focus(last).unwrap();
            let mut names = Names::default();
            let mut told = |t: &Tree| {
                let s = t.describe(&mut names, SURFACE, |_| About::default(), nothing);
                let s = s.unwrap();
                (s.revision, s.subject)
            };
            let before = told(&t);
            assert_eq!(matches!(before.1, Subject::Text { .. }), last == 11);
            // A button, the password, and a list and a field in the private part.
            for id in [12, 13, 15, 16, 15] {
                t.focus(id).unwrap();
                if id == 13 {
                    t.edit(crate::Edit::Insert("7731")).unwrap();
                }
                if [13, 16].contains(&id) {
                    t.edit(crate::Edit::SelectAll).unwrap();
                }
                if id == 15 {
                    t.highlight(15, &[8]).unwrap();
                }
                assert_eq!(told(&t), before, "{last} {id}");
            }
        }
    }
    #[test]
    fn a_selection_that_became_private_is_no_subject_and_hides_no_other() {
        let mut t = two_of_each();
        t.focus(11).unwrap();
        t.edit(crate::Edit::SelectAll).unwrap();
        t.highlight(10, &[7]).unwrap();
        t.focus(10).unwrap();
        assert!(matches!(described(&t).subject, Subject::Items { .. }));
        t.nodes.get_mut(&10).unwrap().private = true;
        assert!(matches!(described(&t).subject, Subject::Text { .. }));
        t.nodes.get_mut(&11).unwrap().private = true;
        assert_eq!(described(&t).subject, Subject::Nothing);
    }
    #[test]
    fn many_selected_rows_are_counted_and_the_first_given() {
        let mut t = two_of_each();
        let rows: Vec<_> = (1..=5_000).map(|i| (i, "Order")).collect();
        t.items(10, &rows).unwrap();
        let keys: Vec<_> = (1..=5_000).collect();
        t.highlight(10, &keys).unwrap();
        lay_out(&mut t, (300, 400));
        t.focus(10).unwrap();
        let s = described(&t);
        assert_eq!(s.check(), Ok(()));
        let Subject::Items { total, items, .. } = s.subject else {
            panic!("no items")
        };
        assert_eq!((total, items.len()), (5_000, 64));
        assert!(items.iter().zip(1..).all(|(item, key)| item.key == key));
        assert!(s.cut_short);
    }
    /// The app may be wrong. That less is given than there is must not let such a node through.
    #[test]
    fn a_subject_without_an_open_element_is_dropped() {
        let t = two_of_each();
        let private = 1 << 32 | 1;
        for many in [1, DRAWN + 1] {
            let about = |id| About {
                parts: vec![Drawn::default(); if id == 12 { many } else { 0 }],
                ..About::default()
            };
            // The password, the private part, a row, the app's own id of an element, and none.
            for node in [5, private, 2 << 32 | 1, 11, 99, 0, u64::MAX] {
                let mut names = Names::default();
                let mut told = |text: &str| {
                    let text = text.to_owned();
                    let whole = |_: &Names| Whole {
                        subject: Some(Subject::Text {
                            node,
                            total: 4,
                            text,
                        }),
                        ..Whole::default()
                    };
                    t.describe(&mut names, SURFACE, about, whole).unwrap()
                };
                let s = told("7731");
                assert_eq!(s.subject, Subject::Nothing, "{node}");
                // Nor does it show in the revision.
                assert_eq!(told("41"), s, "{node}");
            }
        }
    }
    /// Each description of `t`, and by how much its revision went up.
    fn risen(names: &mut Names, t: &Tree) -> u64 {
        let before = names.revision;
        let s = t.describe(names, SURFACE, |_| About::default(), nothing);
        s.unwrap().revision - before
    }
    #[test]
    fn a_first_description_has_revision_1() {
        assert_eq!(risen(&mut Names::default(), &two_of_each()), 1);
        assert_eq!(described(&two_of_each()).revision, 1);
    }
    #[test]
    fn what_is_out_of_sight_counts_and_where_it_is_does_not() {
        let mut t = tree(
            (300, 100),
            [
                (1, Widget::new(2, Kind::Scroll).grow(1)),
                (2, Widget::new(3, Kind::Label).label("Orders")),
                (2, Widget::new(4, Kind::Canvas).min(10, 1_000)),
                (2, Widget::new(5, Kind::Label).label("Total")),
                (2, Widget::new(6, Kind::Field).label("Name")),
                (2, Widget::new(7, Kind::List).label("Lines")),
            ],
        );
        t.set_value(6, "a").unwrap();
        let rows: Vec<_> = (1..=40).map(|i| (i, "Ink")).collect();
        t.items(7, &rows).unwrap();
        lay_out(&mut t, (300, 100));
        let mut names = Names::default();
        assert_eq!(risen(&mut names, &t), 1);
        for (scroll, size) in [(400, (300, 100)), (5_000, (300, 100)), (0, (500, 4_000))] {
            t.scroll(2, scroll).unwrap();
            lay_out(&mut t, size);
            assert_eq!(risen(&mut names, &t), 0, "{scroll}");
        }
        t.scroll(2, 0).unwrap();
        lay_out(&mut t, (300, 100));
        t.focus(6).unwrap();
        assert_eq!(risen(&mut names, &t), 0);
        // The rows in another order, as after sorting.
        let mut turned = rows.clone();
        turned.reverse();
        t.items(7, &turned).unwrap();
        lay_out(&mut t, (300, 100));
        assert_eq!(risen(&mut names, &t), 0);
        // Now what counts, all of it out of sight.
        t.set_value(6, "b").unwrap();
        assert_eq!(risen(&mut names, &t), 1);
        t.set_label(5, "Sum").unwrap();
        lay_out(&mut t, (300, 100));
        assert_eq!(risen(&mut names, &t), 1);
        t.highlight(7, &[39]).unwrap();
        assert_eq!(risen(&mut names, &t), 1);
        turned[0].1 = "Glue";
        t.items(7, &turned).unwrap();
        lay_out(&mut t, (300, 100));
        assert_eq!(risen(&mut names, &t), 1);
        t.items(7, &turned[1..]).unwrap();
        lay_out(&mut t, (300, 100));
        assert_eq!(risen(&mut names, &t), 1);
        t.enable(6, false).unwrap();
        assert_eq!(risen(&mut names, &t), 1);
        assert_eq!(risen(&mut names, &t), 0);
    }
    #[test]
    fn all_that_an_app_says_of_an_element_counts() {
        let thing = |name: &str| Thing {
            kind: "order".into(),
            media: String::new(),
            name: name.into(),
        };
        let part = |key, label: &str| Drawn {
            key,
            label: label.into(),
            ..Drawn::default()
        };
        let t = tree(
            (300, 300),
            [(1, Widget::new(2, Kind::Canvas).label("Weeks"))],
        );
        let with = |parts| About {
            parts,
            ..About::default()
        };
        let stands_for = |name| About {
            thing: Some(thing(name)),
            ..About::default()
        };
        let first = |change: fn(&mut Drawn)| {
            let mut one = part(1, "one");
            change(&mut one);
            with(vec![one, part(2, "two")])
        };
        let said = |description: &str, busy| About {
            description: description.into(),
            busy,
            ..About::default()
        };
        let mut names = Names::default();
        let mut told = |said: &About| {
            let about = |id| match id {
                2 => About {
                    description: said.description.clone(),
                    thing: said.thing.clone(),
                    busy: said.busy,
                    parts: said.parts.clone(),
                    ..About::default()
                },
                _ => About::default(),
            };
            let s = t.describe(&mut names, SURFACE, about, nothing).unwrap();
            s.revision
        };
        // Each of these differs from the first of its line in one thing.
        let lines = [
            vec![
                About::default(),
                said("a", false),
                said("", true),
                stands_for("1042"),
            ],
            vec![stands_for("1042"), stands_for("1043")],
            vec![
                first(|_| {}),
                // The same parts in another order, as two weeks that were swapped.
                with(vec![part(2, "two"), part(1, "one")]),
                first(|one| one.label = "1".into()),
                first(|one| one.value = Some("41".into())),
                first(|one| one.selected = true),
                first(|one| one.thing = Some(Thing::default())),
                first(|one| one.key = 3),
            ],
            // Two that are equal do not cancel each other out.
            vec![
                with(vec![part(1, "one"), part(1, "one")]),
                with(vec![part(3, "three"), part(3, "three")]),
                with(vec![]),
            ],
        ];
        for (line, abouts) in lines.iter().enumerate() {
            for (i, about) in abouts.iter().enumerate().skip(1) {
                let before = told(&abouts[0]);
                assert_eq!(told(&abouts[0]), before, "{line} {i}");
                assert_eq!(told(about), before + 1, "{line} {i}");
            }
        }
    }
    #[test]
    fn the_open_thing_the_subject_and_the_commands_count() {
        let t = two_of_each();
        let mut names = Names::default();
        let command = |id: &str, enabled| CommandNote {
            id: id.into(),
            label: "Print".into(),
            what: "Prints the order.".into(),
            arguments: vec![],
            effect: Effect::Shows,
            undo: false,
            enabled,
        };
        use sumi_exchange::semantics::ArgumentKind::{self, Number, Text};
        let asks = |arguments: &[(&str, ArgumentKind)]| CommandNote {
            arguments: arguments.iter().map(|(n, k)| ((*n).into(), *k)).collect(),
            ..command("print", true)
        };
        let (mail, pages) = (|| command("mail", false), ("pages", Text));
        let items = |keys: &[u64], total| {
            let items = keys.iter().map(|key| item(*key, "Ink")).collect();
            Some(Subject::Items {
                node: 2,
                total,
                items,
            })
        };
        let folder = Thing {
            kind: "folder".into(),
            ..Thing::default()
        };
        let open = |subject, commands| Whole {
            open: Some(folder.clone()),
            subject,
            commands,
            over: None,
        };
        let steps = [
            (1, Whole::default()),
            (1, open(None, vec![])),
            (0, open(None, vec![])),
            (1, open(items(&[1, 2], 2), vec![])),
            // Only the app knows what the order of its items means.
            (1, open(items(&[2, 1], 2), vec![])),
            (0, open(items(&[2, 1], 2), vec![])),
            (1, open(items(&[1, 3], 2), vec![])),
            (1, open(items(&[1, 3], 3), vec![])),
            // Two that are equal do not cancel each other out.
            (1, open(items(&[1, 1], 3), vec![])),
            (1, open(items(&[3, 3], 3), vec![])),
            (1, open(None, vec![command("print", true)])),
            (1, open(None, vec![command("print", false)])),
            (1, open(None, vec![command("mail", false)])),
            // The place of a command among the others.
            (1, open(None, vec![mail(), command("print", true)])),
            (1, open(None, vec![command("print", true), mail()])),
            // What it is called with: a name, a kind and an order.
            (1, open(None, vec![asks(&[("copies", Number)])])),
            (0, open(None, vec![asks(&[("copies", Number)])])),
            (1, open(None, vec![asks(&[("pages", Number)])])),
            (1, open(None, vec![asks(&[("pages", Text)])])),
            (1, open(None, vec![asks(&[pages, ("copies", Number)])])),
            (1, open(None, vec![asks(&[("copies", Number), pages])])),
        ];
        let mut last = 0;
        for (i, (by, whole)) in steps.into_iter().enumerate() {
            let s = t.describe(&mut names, SURFACE, |_| About::default(), |_| whole);
            let s = s.unwrap();
            assert_eq!(s.revision - last, by, "{i}");
            last = s.revision;
        }
    }
    /// The word that was asked about is not the one that would be changed now.
    #[test]
    fn the_same_text_at_another_place_counts() {
        let mut t = two_of_each();
        t.set_value(11, "ink and ink").unwrap();
        t.focus(11).unwrap();
        let mut names = Names::default();
        for own in [true, false] {
            let mut told = |t: &Tree| {
                // The app may say what it is, but the field knows where.
                let subject = Subject::Text {
                    node: 3,
                    total: 3,
                    text: "ink".into(),
                };
                let whole = |_: &Names| Whole {
                    subject: (!own).then_some(subject.clone()),
                    ..Whole::default()
                };
                let s = t.describe(&mut names, SURFACE, |_| About::default(), whole);
                let s = s.unwrap();
                assert_eq!(s.subject, subject, "{own}");
                s.revision
            };
            let select = |t: &mut Tree, first: bool| {
                use crate::Direction::{End, Home, Left, Right};
                let from = if first { Home } else { End };
                t.edit(crate::Edit::Move(from, false)).unwrap();
                for _ in 0..3 {
                    let to = if first { Right } else { Left };
                    t.edit(crate::Edit::Move(to, true)).unwrap()
                }
            };
            select(&mut t, true);
            let first = told(&t);
            assert_eq!(told(&t), first);
            select(&mut t, false);
            assert_eq!(told(&t), first + 1, "{own}");
            select(&mut t, true);
            assert_eq!(told(&t), first + 2, "{own}");
        }
        // Where the caret is without a selection does not count.
        t.edit(crate::Edit::Move(crate::Direction::End, false))
            .unwrap();
        risen(&mut names, &t);
        t.edit(crate::Edit::Move(crate::Direction::Home, false))
            .unwrap();
        assert_eq!(risen(&mut names, &t), 0);
    }
    #[test]
    fn another_selected_text_of_the_same_length_counts() {
        let mut t = two_of_each();
        t.focus(11).unwrap();
        t.edit(crate::Edit::SelectAll).unwrap();
        // Only the app knows what of a drawing is selected, so there is no place to compare.
        let mut names = Names::default();
        let mut told = |text: &str| {
            let subject = Subject::Text {
                node: names_first(&t, 12),
                total: 5,
                text: text.into(),
            };
            let whole = |_: &Names| Whole {
                subject: Some(subject.clone()),
                ..Whole::default()
            };
            let s = t.describe(&mut names, SURFACE, |_| About::default(), whole);
            let s = s.unwrap();
            assert_eq!(s.subject, subject);
            s.revision
        };
        assert_eq!([told("North"), told("South"), told("South")], [1, 2, 2]);
    }
    /// The number of an element in a first description.
    fn names_first(t: &Tree, id: Id) -> u64 {
        let mut names = Names::default();
        risen(&mut names, t);
        names.number(id).unwrap()
    }
    #[test]
    fn a_private_part_that_comes_or_goes_counts_and_so_does_its_role() {
        let window = |parts: &[Kind]| {
            let mut t = tree((300, 300), []);
            for (id, kind) in (10..).zip(parts) {
                t.add(1, Widget::new(id, *kind).private(true)).unwrap()
            }
            lay_out(&mut t, (300, 300));
            t
        };
        let mut names = Names::default();
        for (by, parts) in [
            (1, &[][..]),
            (1, &[Kind::Label]),
            (0, &[Kind::Label]),
            (1, &[Kind::List]),
            (1, &[Kind::List, Kind::List]),
            (1, &[Kind::List]),
            (1, &[]),
        ] {
            assert_eq!(risen(&mut names, &window(parts)), by, "{parts:?}");
        }
        // The same if all of the window is private.
        let mut root = |kind| {
            let mut t = Tree::new(1, kind).unwrap();
            t.nodes.get_mut(&1).unwrap().private = true;
            lay_out(&mut t, (300, 300));
            risen(&mut names, &t)
        };
        assert_eq!([root(Kind::Column), root(Kind::Scroll)], [1, 1]);
    }
    /// The next window of the same app says that it may be told after all.
    #[test]
    fn a_focus_in_what_is_no_longer_private_counts_after_a_rebuild() {
        let mut old = two_of_each();
        old.focus(15).unwrap();
        old.highlight(15, &[8]).unwrap();
        assert_eq!(described(&old).subject, Subject::Nothing);
        let mut t = two_of_each();
        t.nodes.get_mut(&14).unwrap().private = false;
        t.highlight(15, &[8]).unwrap();
        t.retain_controls(&old);
        t.adopt(&mut old);
        lay_out(&mut t, (300, 400));
        let subject = described(&t).subject;
        assert!(matches!(subject, Subject::Items { total: 1, .. }));
    }
    /// Whoever chooses the names in a list could look for others with the same sum.
    #[test]
    fn the_sum_of_the_same_content_is_another_one_in_another_window() {
        let t = two_of_each();
        let sum = || {
            let mut names = Names::default();
            risen(&mut names, &t);
            names.content
        };
        assert!(sum() != sum());
    }
    #[test]
    fn the_order_of_elements_counts_and_so_does_where_a_private_part_is() {
        let mut t = tree((300, 300), []);
        for (id, text) in [(2, "To delete"), (3, "A"), (4, "To keep"), (5, "B")] {
            t.add(1, Widget::new(id, Kind::Label).label(text)).unwrap();
        }
        t.add(1, Widget::new(6, Kind::Label).private(true)).unwrap();
        t.add(1, Widget::new(7, Kind::Label)).unwrap();
        let mut names = Names::default();
        let mut order = |children: [Id; 6]| {
            t.nodes.get_mut(&1).unwrap().children = children.into();
            lay_out(&mut t, (300, 300));
            risen(&mut names, &t)
        };
        assert_eq!(order([2, 3, 4, 5, 6, 7]), 1);
        assert_eq!(order([2, 5, 4, 3, 6, 7]), 1);
        // One that is not listed stands somewhere else, and then the private part does.
        assert_eq!(order([2, 5, 7, 4, 3, 6]), 0);
        assert_eq!(order([6, 2, 5, 7, 4, 3]), 1);
        assert_eq!(order([2, 6, 5, 7, 4, 3]), 1);
        assert_eq!(order([2, 6, 7, 5, 4, 3]), 0);
    }
    /// Nobody can tell from outside which of two private parts is which.
    #[test]
    fn two_private_parts_that_look_the_same_can_change_places() {
        let mut t = tree((300, 300), []);
        for (id, kind) in [(2, Kind::Row), (3, Kind::Row), (4, Kind::List)] {
            t.add(1, Widget::new(id, kind).private(true)).unwrap()
        }
        t.add(2, Widget::new(5, Kind::Label).label("Pin")).unwrap();
        t.add(1, Widget::new(6, Kind::Label).label("A")).unwrap();
        let mut names = Names::default();
        let mut order = |children: [Id; 4]| {
            t.nodes.get_mut(&1).unwrap().children = children.into();
            lay_out(&mut t, (300, 300));
            risen(&mut names, &t)
        };
        assert_eq!(order([2, 6, 3, 4]), 1);
        assert_eq!(order([3, 6, 2, 4]), 0);
        assert_eq!(order([4, 6, 2, 3]), 1);
    }
    /// The order of rows does not count, so neither does the mark for it at a column.
    #[test]
    fn a_mark_for_sorting_does_not_count() {
        let keys = RandomState::new();
        let count = |states| {
            let node = Node {
                states,
                ..Node::new(1, None, Role::Header)
            };
            let mut content = Content::new(keys.clone());
            content.node(&node, "Name", None);
            content.sum
        };
        assert_eq!(count(state::SORTED_UP), count(state::SORTED_DOWN));
        assert_eq!(count(state::SORTED_UP), count(0));
        assert_ne!(count(state::BUSY), count(0));
    }
    #[test]
    fn stale_synthetic_input_is_not_dispatched() {
        let (mut t, mut p) = setup();
        let request = p.publish(&t).unwrap().request(3, PRESS).unwrap();
        let call = Synthetic {
            caller: Peer {
                session: 1,
                uid: 0,
                app: 2,
                pid: 3,
            },
            request,
        };
        assert_eq!(p.receive(&mut t, call), Ok(Some(Pressed::Element(3))));
        t.enable(3, false).unwrap();
        assert_eq!(p.receive(&mut t, call), Err(Error::Stale));
        assert_eq!(p.publish(&t).unwrap().revision, 2);
        t.enable(3, true).unwrap();
        assert_eq!(p.publish(&t).unwrap().revision, 3);
        assert_eq!(p.receive(&mut t, call), Err(Error::Stale));
        t.remove(3).unwrap();
        assert!(p.publish(&t).is_err());
    }
}
