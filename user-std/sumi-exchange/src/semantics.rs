//! What a window says of itself: its elements, what is selected and what can be done.
//!
//! The app that describes itself and the program that reads it do not trust each other. So
//! [`Snapshot::check`] runs on both sides, before writing and after reading. Everything in a
//! description that is not a role, a state or a number is a text from the app: print it with
//! [`quoted`] only.
//!
//! Full snapshots replace prior revisions. Each is complete in itself, so a gap needs no replay
//! of stale actions.
use super::*;
use std::collections::{BTreeMap, BTreeSet};
mod parts;
#[cfg(test)]
mod tests;
mod text;
use parts::Packing;
pub use parts::{Assembler, PART, PARTS, TOTAL};
pub use text::{COLUMNS_MISSING, NameOf, Text, named_text, text};
/// How many nodes a snapshot has at most.
pub const NODES: usize = 4096;
/// How long the open thing and the subject may be together, counted as they are printed.
pub const SUBJECT: usize = 14 * 1024;
/// How long all commands may be together, counted as they are printed.
pub const COMMANDS: usize = 8 * 1024;
const DEPTH: usize = 64;
const LABEL: usize = 1024;
/// How long the value of a node is at most, in bytes.
pub const VALUE: usize = 4096;
const DESCRIPTION: usize = 256;
const CELLS: usize = 16;
const CELL: usize = 1024;
const COLUMN: usize = 64;
const KIND: usize = 32;
const MEDIA: usize = 128;
const NAME: usize = 256;
const ITEMS: usize = 64;
const COMMAND_COUNT: usize = 64;
const COMMAND_ID: usize = 63;
const COMMAND_TEXT: usize = 256;
const ARGUMENTS: usize = 8;
const ARGUMENT: usize = 32;
const DIGITS: u8 = 6;
const UNIT: usize = 8;
pub const FOCUS: u8 = 1;
pub const PRESS: u8 = 2;
pub const SELECT: u8 = 4;
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Role {
    Group,
    Dialog,
    Text,
    Button,
    Field,
    Secret,
    List,
    Menu,
    Canvas,
    Item,
    Checkbox,
    Choice,
    Table,
    Row,
    Header,
    Tree,
    TreeRow,
    Image,
    Progress,
    Status,
    Scroll,
    Split,
    Tab,
    Code,
}
impl Role {
    fn read(i: u8) -> Result<Self> {
        use Role::*;
        [
            Group, Dialog, Text, Button, Field, Secret, List, Menu, Canvas, Item, Checkbox, Choice,
            Table, Row, Header, Tree, TreeRow, Image, Progress, Status, Scroll, Split, Tab, Code,
        ]
        .get(i as usize)
        .copied()
        .ok_or(Error::Invalid)
    }
    pub fn actions(self) -> u8 {
        use Role::*;
        match self {
            Button | Checkbox | Choice | Header | Tab => FOCUS | PRESS,
            Field | Secret | List | Menu | Table | Tree | Scroll | Split => FOCUS,
            Canvas => PRESS,
            Item => SELECT,
            Group | Dialog | Text | Row | TreeRow | Image | Progress | Status | Code => 0,
        }
    }
}
/// What can be true of a node, as bits of [`Node::states`].
pub mod state {
    pub const SELECTED: u16 = 1;
    pub const CHECKED: u16 = 2;
    pub const EXPANDED: u16 = 4;
    pub const COLLAPSED: u16 = 8;
    pub const BUSY: u16 = 16;
    pub const SORTED_UP: u16 = 32;
    pub const SORTED_DOWN: u16 = 64;
    pub const REQUIRED: u16 = 128;
    pub const READ_ONLY: u16 = 256;
    /// The app marked this part of the window private. Only its role is given.
    pub const PRIVATE: u16 = 512;
    pub(super) const ALL: u16 = 1023;
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Surface {
    pub session: u64,
    pub generation: u64,
    pub window: u64,
}
impl Surface {
    fn valid(self) -> bool {
        self.session != 0 && self.generation != 0 && self.window != 0
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Bounds {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}
impl Bounds {
    /// The largest window.
    const ALL: Self = Self {
        x: 0,
        y: 0,
        w: 16384,
        h: 16384,
    };
    fn inside(self, parent: Self) -> bool {
        self.w != 0
            && self.h != 0
            && self.x >= parent.x
            && self.y >= parent.y
            && self
                .x
                .checked_add(self.w)
                .is_some_and(|x| x <= parent.x + parent.w)
            && self
                .y
                .checked_add(self.h)
                .is_some_and(|y| y <= parent.y + parent.h)
    }
}
/// What an element or item stands for, such as a file or an order.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Thing {
    /// One word of the app's own: at most 32 bytes of `[a-z0-9._-]`.
    pub kind: String,
    /// The type of its content as in [`open::media_type`], or empty.
    pub media: String,
    /// At most 256 bytes.
    pub name: String,
}
impl Thing {
    fn check(&self) -> Result<()> {
        word(&self.kind, KIND)?;
        if !self.media.is_empty() && !open::media_type(&self.media) {
            return Err(Error::Invalid);
        }
        short(&self.name, NAME)
    }
    fn counted(&self) -> usize {
        counted(&self.kind) + counted(&self.media) + counted(&self.name)
    }
}
/// What a reader can point at in a window: an element, or a row, an item or a part in it. It does not
/// name a row by its place, since that changes when the rows are sorted.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Spot {
    /// The number of the element.
    pub node: u64,
    /// The key that the app gave to the row, item or part. None for the element itself.
    pub key: Option<u64>,
}
/// The place of a row among all rows, or how far a view is scrolled. It counts from 1.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Position {
    pub at: u64,
    pub of: u64,
}
impl Position {
    fn valid(self) -> bool {
        (1..=self.of).contains(&self.at)
    }
}
/// What the numbers of a column count. The app writes each cell as it likes, such as "€ 1.310,00", and says
/// beside it what it is worth: a whole number in the smallest unit, here 131000 with two digits and "EUR".
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Worth {
    /// How many digits stand after the point, 0 to 6.
    pub digits: u8,
    /// At most 8 letters, or none for a plain number.
    pub unit: String,
}
impl Worth {
    pub fn check(&self) -> Result<()> {
        let letters = self.unit.chars().take(UNIT + 1);
        if self.digits > DIGITS || !self.unit.chars().all(char::is_alphabetic) {
            return Err(Error::Invalid);
        }
        if letters.count() > UNIT {
            return Err(Error::TooLarge);
        }
        Ok(())
    }
    /// An amount as Sumi writes it, where the app has no text for it: "1,310.00 EUR".
    ///
    /// ```
    /// use sumi_exchange::semantics::Worth;
    /// let worth = Worth { digits: 2, unit: "EUR".into() };
    /// assert_eq!(worth.show(-131_000), "-1,310.00 EUR");
    /// ```
    pub fn show(&self, amount: i128) -> String {
        let digits = usize::from(self.digits.min(DIGITS));
        let all = format!("{:0width$}", amount.unsigned_abs(), width = digits + 1);
        let (whole, rest) = all.split_at(all.len() - digits);
        let mut out = String::new();
        if amount < 0 {
            out.push('-')
        }
        for (i, digit) in whole.chars().enumerate() {
            if i > 0 && (whole.len() - i) % 3 == 0 {
                out.push(',')
            }
            out.push(digit)
        }
        if !rest.is_empty() {
            out.push('.');
            out.push_str(rest)
        }
        if !self.unit.is_empty() {
            out.push(' ');
            out.push_str(&self.unit)
        }
        out
    }
}
/// One element, or one row or part of it. Start from [`Node::new`] or [`Node::private`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Node {
    /// Those of the columns of a table rise in the order of the cells of its rows.
    pub id: u64,
    /// Comes before this node. Only the first node has none.
    pub parent: Option<u64>,
    pub role: Role,
    /// None if it is not on screen. Nodes on screen come first.
    pub bounds: Option<Bounds>,
    pub label: String,
    pub value: Option<String>,
    /// How many bytes of its texts are not given.
    pub more: u64,
    pub description: String,
    /// Bits of [`state`].
    pub states: u16,
    pub position: Option<Position>,
    /// All rows of a table, list or tree, also when it is empty.
    pub rows: Option<u64>,
    /// Means something only to the app. It is no path and gives no access.
    pub key: Option<u64>,
    pub thing: Option<Thing>,
    pub cells: Vec<String>,
    /// Only of a [`Role::Header`]: what the cells of its column are worth. None if the app does not say it.
    pub worth: Option<Worth>,
    pub enabled: bool,
    pub focused: bool,
    pub actions: u8,
}
impl Node {
    /// A node that says nothing yet but its role.
    pub fn new(id: u64, parent: Option<u64>, role: Role) -> Self {
        Self {
            id,
            parent,
            role,
            bounds: None,
            label: String::new(),
            value: None,
            more: 0,
            description: String::new(),
            states: 0,
            position: None,
            rows: None,
            key: None,
            thing: None,
            cells: Vec::new(),
            worth: None,
            enabled: true,
            focused: false,
            actions: 0,
        }
    }
    /// A part of the window that the app marked private. Nothing else may be said of it, and
    /// nothing that is in it.
    pub fn private(id: u64, parent: Option<u64>, role: Role) -> Self {
        Self {
            states: state::PRIVATE,
            ..Self::new(id, parent, role)
        }
    }
    fn is_private(&self) -> bool {
        self.states & state::PRIVATE != 0
    }
    fn is_hidden(&self) -> bool {
        self.is_private() || self.role == Role::Secret
    }
    /// If this is a private part or a password field, all that may be said of it. This names what
    /// is allowed, so whatever a node gets later is forbidden here until somebody adds it.
    fn bare(&self) -> Option<Self> {
        if self.is_private() {
            Some(Self::private(self.id, self.parent, self.role))
        } else if self.is_hidden() {
            Some(Self {
                bounds: self.bounds,
                label: self.label.clone(),
                states: self.states & state::REQUIRED,
                enabled: self.enabled,
                focused: self.focused,
                actions: self.actions & FOCUS,
                ..Self::new(self.id, self.parent, self.role)
            })
        } else {
            None
        }
    }
    /// What holds for a node alone.
    fn check(&self) -> Result<()> {
        if self.id == 0
            || self.states & !state::ALL != 0
            || self.actions & !self.role.actions() != 0
            || !self.enabled && (self.focused || self.actions != 0)
            || self.position.is_some_and(|p| !p.valid())
            || self.bare().is_some_and(|bare| bare != *self)
            || self.worth.is_some() && self.role != Role::Header
        {
            return Err(Error::Invalid);
        }
        short(&self.label, LABEL)?;
        short(self.value.as_deref().unwrap_or_default(), VALUE)?;
        short(&self.description, DESCRIPTION)?;
        few(&self.cells, CELLS)?;
        self.cells.iter().try_for_each(|cell| short(cell, CELL))?;
        self.worth.as_ref().map_or(Ok(()), Worth::check)?;
        self.thing.as_ref().map_or(Ok(()), Thing::check)
    }
    /// Make it pass `check`, in a node with these bounds. Returns whether something is missing now.
    fn fit(&mut self, around: Option<Bounds>) -> bool {
        // First, and without a word: that something was taken away would be a sign of it.
        if let Some(bare) = self.bare() {
            *self = bare
        }
        let mut cut = Cut::default();
        cut.text(&mut self.label, LABEL);
        if let Some(value) = &mut self.value {
            cut.text(value, VALUE)
        }
        cut.text(&mut self.description, DESCRIPTION);
        for cell in self.cells.drain(CELLS.min(self.cells.len())..) {
            cut.any = true;
            cut.bytes += cell.len() as u64
        }
        self.cells.iter_mut().for_each(|cell| cut.text(cell, CELL));
        cut.thing(&mut self.thing);
        // A column of which nothing is said is one of texts, and nobody adds it up.
        let fits = |w: &Worth| self.role == Role::Header && w.check().is_ok();
        if self.worth.as_ref().is_some_and(|w| !fits(w)) {
            cut.any = true;
            self.worth = None
        }
        if self.position.is_some_and(|p| !p.valid()) {
            cut.any = true;
            self.position = None
        }
        if !holds(around, self.bounds) {
            cut.any = true;
            self.bounds = None
        }
        self.states &= state::ALL;
        self.focused &= self.enabled;
        self.actions &= if self.enabled { self.role.actions() } else { 0 };
        if !self.is_hidden() {
            self.more = self.more.saturating_add(cut.bytes)
        }
        cut.any
    }
}
/// One of the selected things, with the cells of its row.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Item {
    pub key: u64,
    pub thing: Option<Thing>,
    /// The name of the column, and the text.
    pub cells: Vec<(String, String)>,
}
impl Item {
    fn check(&self) -> Result<()> {
        self.thing.as_ref().map_or(Ok(()), Thing::check)?;
        few(&self.cells, CELLS)?;
        self.cells.iter().try_for_each(|(column, text)| {
            short(column, COLUMN)?;
            short(text, CELL)
        })
    }
    fn counted(&self) -> usize {
        let cells = self.cells.iter().map(|(a, b)| counted(a) + counted(b));
        64 + self.thing.as_ref().map_or(0, Thing::counted) + cells.sum::<usize>()
    }
}
/// What "this" means in the window now.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum Subject {
    #[default]
    Nothing,
    /// `total` counts all selected items, also those that are not given.
    Items {
        node: u64,
        total: u64,
        items: Vec<Item>,
    },
    /// `total` counts all bytes of the selected text.
    Text { node: u64, text: String, total: u64 },
}
impl Subject {
    /// The node it is in. That may be missing from a snapshot that is cut short, and only there.
    fn node(&self) -> Option<u64> {
        match self {
            Self::Nothing => None,
            Self::Items { node, .. } | Self::Text { node, .. } => Some(*node),
        }
    }
    /// How many items or bytes there are, and how many of them are given.
    fn numbers(&self) -> (u64, u64) {
        match self {
            Self::Nothing => (0, 0),
            Self::Items { total, items, .. } => (*total, items.len() as u64),
            Self::Text { total, text, .. } => (*total, text.len() as u64),
        }
    }
    fn check(&self) -> Result<()> {
        if let Self::Items { items, .. } = self {
            few(items, ITEMS)?;
            items.iter().try_for_each(Item::check)?
        }
        let (total, given) = self.numbers();
        if total < given {
            return Err(Error::Invalid);
        }
        Ok(())
    }
    fn counted(&self) -> usize {
        match self {
            Self::Nothing => 0,
            Self::Items { items, .. } => items.iter().map(Item::counted).sum(),
            Self::Text { text, .. } => 64 + counted(text),
        }
    }
    /// Make it no longer than `room`. There is always room for one item without cells.
    fn fit(&mut self, mut room: usize, cut: &mut Cut) {
        match self {
            Self::Nothing => {}
            Self::Items { total, items, .. } => {
                *total = (*total).max(items.len() as u64);
                let given = items.len();
                items.truncate(ITEMS);
                for item in items.iter_mut() {
                    cut.thing(&mut item.thing);
                    cut.any |= item.cells.len() > CELLS;
                    item.cells.truncate(CELLS);
                    for (column, text) in &mut item.cells {
                        cut.text(column, COLUMN);
                        cut.text(text, CELL)
                    }
                }
                if let Some(first) = items.first_mut() {
                    while first.counted() > room && first.cells.pop().is_some() {
                        cut.any = true
                    }
                }
                let fits = |item: &&Item| take(&mut room, item.counted());
                let count = items.iter().take_while(fits).count();
                cut.any |= count < given;
                items.truncate(count);
            }
            Self::Text { total, text, .. } => {
                *total = (*total).max(text.len() as u64);
                let mut room = room.saturating_sub(64 + counted(""));
                let mut letters = text.char_indices();
                if let Some((end, _)) = letters.find(|(_, c)| !take(&mut room, printed(*c))) {
                    cut.text(text, end)
                }
            }
        }
    }
}
/// What a command does, as the app claims. Nobody may decide on a permission by it.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Effect {
    Shows,
    Changes,
    Deletes,
    SendsOut,
}
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArgumentKind {
    Text,
    Number,
    Flag,
}
/// Says what a command does. It gives nobody the right to run it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommandNote {
    /// At most 63 bytes of `[a-z0-9._-]`.
    pub id: String,
    pub label: String,
    /// One sentence.
    pub what: String,
    pub arguments: Vec<(String, ArgumentKind)>,
    pub effect: Effect,
    pub undo: bool,
    pub enabled: bool,
}
impl CommandNote {
    /// What it is called by. Without a part of this it would be another command.
    fn check_call(&self) -> Result<()> {
        word(&self.id, COMMAND_ID)?;
        few(&self.arguments, ARGUMENTS)?;
        let mut names = self.arguments.iter();
        names.try_for_each(|(name, _)| short(name, ARGUMENT))
    }
    fn check(&self) -> Result<()> {
        self.check_call()?;
        short(&self.label, COMMAND_TEXT)?;
        short(&self.what, COMMAND_TEXT)
    }
    fn counted(&self) -> usize {
        let names = self.arguments.iter().map(|(name, _)| counted(name));
        64 + counted(&self.id) + counted(&self.label) + counted(&self.what) + names.sum::<usize>()
    }
}
/// A window at one moment. Start from [`Snapshot::new`], and call [`Snapshot::fit`] at the end.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Snapshot {
    pub surface: Surface,
    pub revision: u64,
    /// Something is missing: a node, a part of a text, an item or a command. That something is
    /// hidden does not count, and is not told.
    pub cut_short: bool,
    /// The open document or folder.
    pub open: Option<Thing>,
    pub subject: Subject,
    pub commands: Vec<CommandNote>,
    /// How many commands are not given.
    pub more_commands: u16,
    pub nodes: Vec<Node>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Request {
    pub surface: Surface,
    pub revision: u64,
    pub node: u64,
    pub action: u8,
}
impl Snapshot {
    /// A window that says nothing yet.
    pub fn new(surface: Surface, revision: u64) -> Self {
        Self {
            surface,
            revision,
            cut_short: false,
            open: None,
            subject: Subject::Nothing,
            commands: Vec::new(),
            more_commands: 0,
            nodes: Vec::new(),
        }
    }
    /// Whether it keeps every rule: the limits, one tree with its parts in order, and nothing of
    /// what is hidden.
    pub fn check(&self) -> Result<()> {
        if !self.surface.valid() || self.revision == 0 {
            return Err(Error::Invalid);
        }
        few(&self.nodes, NODES)?;
        let mut places = Places::default();
        let mut focus = false;
        let mut out_of_sight = false;
        for n in &self.nodes {
            n.check()?;
            let Some(Place::Seen { depth, bounds }) = places.around(n) else {
                return Err(Error::Invalid);
            };
            if depth >= DEPTH {
                return Err(Error::TooLarge);
            }
            if !holds(bounds, n.bounds)
                || places.by_id.contains_key(&n.id)
                || n.focused && focus
                || n.bounds.is_some() && out_of_sight
            {
                return Err(Error::Invalid);
            }
            focus |= n.focused;
            out_of_sight |= n.bounds.is_none() && !n.is_private();
            places.add(n, depth);
        }
        self.open.as_ref().map_or(Ok(()), Thing::check)?;
        self.subject.check()?;
        if let Some(node) = self.subject.node() {
            // Without a cut, a node that is not here can only be a hidden one or a mistake.
            let right = match places.by_id.get(&node) {
                Some(Place::Seen { .. }) => true,
                Some(Place::Hidden) => false,
                None => self.cut_short && node != 0,
            };
            if !right {
                return Err(Error::Invalid);
            }
        }
        few(&self.commands, COMMAND_COUNT)?;
        self.commands.iter().try_for_each(CommandNote::check)?;
        let commands: usize = self.commands.iter().map(CommandNote::counted).sum();
        if self.open_counted() + self.subject.counted() > SUBJECT || commands > COMMANDS {
            return Err(Error::TooLarge);
        }
        let ids: BTreeSet<_> = self.commands.iter().map(|c| &c.id).collect();
        if ids.len() < self.commands.len() || self.gives_less() && !self.cut_short {
            return Err(Error::Invalid);
        }
        let mut packing = Packing::default();
        self.records()
            .try_for_each(|r| packing.add(r.size()).map(drop))
    }
    /// Whether its own numbers say that something is missing.
    fn gives_less(&self) -> bool {
        let (total, given) = self.subject.numbers();
        total > given || self.more_commands > 0 || self.nodes.iter().any(|n| n.more > 0)
    }
    fn open_counted(&self) -> usize {
        self.open.as_ref().map_or(0, |thing| 64 + thing.counted())
    }
    /// Make any snapshot of a real window and revision pass `check`. What does not fit goes from the
    /// end, `total` and `more_commands` keep the true numbers, and `cut_short` says so. Nothing
    /// tells of what is hidden, and what `check` accepts stays as it is.
    pub fn fit(&mut self) {
        let mut cut = Cut::default();
        // What is hidden goes first, so that it cannot have an influence on what is cut. That is
        // judged by the nodes as the app gave them, in whatever order, since a node that is hidden
        // or dropped below no longer tells what was in it.
        let family = Family::new(&self.nodes);
        let hidden = family.below(self.nodes.iter().filter(|n| n.is_hidden()));
        if let Some(node) = self.subject.node() {
            let whole = family.below(self.nodes.iter().filter(|n| n.parent.is_none()));
            let listed = whole.contains(&node) || self.nodes.iter().any(|n| n.id == node);
            let right = if listed {
                // If something it is in is missing, that may be a private part.
                whole.contains(&node) && !hidden.contains(&node)
            } else {
                self.cut_short
            };
            if node == 0 || !right {
                self.subject = Subject::Nothing
            }
        }
        self.fit_tree(&hidden, &mut cut);
        cut.thing(&mut self.open);
        self.subject.fit(SUBJECT - self.open_counted(), &mut cut);
        self.fit_commands(&mut cut);
        self.fit_parts(&mut cut);
        self.cut_short |= cut.any || self.gives_less()
    }
    /// `hidden` has the ids of all nodes that are hidden or in one that is.
    fn fit_tree(&mut self, hidden: &BTreeSet<u64>, cut: &mut Cut) {
        let mut places = Places::default();
        let mut focus = false;
        // Whether each node that stays is on screen.
        let mut seen = Vec::new();
        let mut out_of_sight = false;
        let mut mixed = false;
        self.nodes.retain_mut(|n| {
            // A node that can be seen but has the id of a hidden one goes too, as nobody can tell
            // which of them the others mean. If that is the root's, nothing is left, and
            // `cut_short` does not say so. Kami never gives one id twice.
            if n.parent.is_some_and(|id| hidden.contains(&id))
                || hidden.contains(&n.id) && !n.is_hidden()
            {
                return false;
            }
            let known = places.by_id.contains_key(&n.id);
            let around = places.around(n);
            let Some(Place::Seen { depth, bounds }) = around else {
                cut.any = true;
                return false;
            };
            if known || n.id == 0 || depth >= DEPTH {
                cut.any = true;
                return false;
            }
            cut.any |= n.fit(bounds);
            n.focused &= !focus;
            focus |= n.focused;
            places.add(n, depth);
            // A private part does not say where it is, so it goes with the part around it.
            let on_screen = if n.is_private() { bounds } else { n.bounds }.is_some();
            mixed |= n.bounds.is_some() && out_of_sight;
            out_of_sight |= !on_screen;
            seen.push(on_screen);
            true
        });
        if mixed {
            // A parent of what is on screen is on screen too, so it still comes before.
            let nodes = std::mem::take(&mut self.nodes).into_iter().zip(seen);
            let (on, off): (Vec<_>, Vec<_>) = nodes.partition(|(_, seen)| *seen);
            self.nodes = on.into_iter().chain(off).map(|(n, _)| n).collect()
        }
    }
    fn fit_commands(&mut self, cut: &mut Cut) {
        let given = self.commands.len();
        // Of two with one id nobody could tell which is meant.
        let mut ids = BTreeSet::new();
        self.commands
            .retain(|c| c.check_call().is_ok() && ids.insert(c.id.clone()));
        self.commands.truncate(COMMAND_COUNT);
        for c in &mut self.commands {
            cut.text(&mut c.label, COMMAND_TEXT);
            cut.text(&mut c.what, COMMAND_TEXT)
        }
        let mut room = COMMANDS;
        let fits = |c: &&CommandNote| take(&mut room, c.counted());
        let count = self.commands.iter().take_while(fits).count();
        self.commands.truncate(count);
        cut.any |= count < given;
        let gone = u16::try_from(given - count).unwrap_or(u16::MAX);
        self.more_commands = self.more_commands.saturating_add(gone)
    }
    fn fit_parts(&mut self, cut: &mut Cut) {
        let mut packing = Packing::default();
        for r in self.head() {
            // The limits of the subject and the commands are far below one of these.
            let _ = packing.add(r.size());
        }
        let fits = |n: &&Node| n.records().all(|r| packing.add(r.size()).is_ok());
        let count = self.nodes.iter().take(NODES).take_while(fits).count();
        cut.any |= count < self.nodes.len();
        self.nodes.truncate(count)
    }
    pub fn request(&self, node: u64, action: u8) -> Result<Request> {
        self.check()?;
        if !action.is_power_of_two()
            || !self
                .nodes
                .iter()
                .any(|n| n.id == node && n.actions & action != 0)
        {
            return Err(Error::Denied);
        }
        Ok(Request {
            surface: self.surface,
            revision: self.revision,
            node,
            action,
        })
    }
    pub fn validate(&self, q: Request) -> Result<()> {
        if q.surface != self.surface || q.revision != self.revision {
            return Err(Error::Stale);
        }
        self.request(q.node, q.action).map(drop)
    }
}
/// Puts the columns first among what is directly in a table, in the order of the cells of its rows.
///
/// A snapshot has what is out of sight last, so without this the names can stand over the wrong cells. The
/// numbers of the columns tell the order: they rise from the first one to the last.
pub fn columns_first(inside: &mut [&Node]) {
    // The others all have the same key, and equal ones stay as they are.
    inside.sort_by_key(|n| match n.role {
        Role::Header => (false, n.id),
        _ => (true, 0),
    })
}
/// What a node is to the nodes in it.
#[derive(Clone, Copy)]
enum Place {
    /// It is private or a password field, or in one. Nothing may be in it.
    Hidden,
    Seen {
        depth: usize,
        bounds: Option<Bounds>,
    },
}
/// The nodes so far, by their id.
#[derive(Default)]
struct Places {
    by_id: BTreeMap<u64, Place>,
}
impl Places {
    /// What `n` is in: its parent, or the window for the first node.
    fn around(&self, n: &Node) -> Option<Place> {
        match n.parent {
            Some(id) => self.by_id.get(&id).copied(),
            None => self.by_id.is_empty().then_some(Place::Seen {
                depth: 0,
                bounds: Some(Bounds::ALL),
            }),
        }
    }
    fn add(&mut self, n: &Node, depth: usize) {
        let place = if n.is_hidden() {
            Place::Hidden
        } else {
            Place::Seen {
                depth: depth + 1,
                bounds: n.bounds,
            }
        };
        self.by_id.insert(n.id, place);
    }
}
/// What is in what, for nodes in any order and also with mistakes.
struct Family {
    /// Each parent with one node in it, sorted.
    links: Vec<(u64, u64)>,
}
impl Family {
    fn new(nodes: &[Node]) -> Self {
        let mut links: Vec<_> = nodes
            .iter()
            .filter_map(|n| Some((n.parent?, n.id)))
            .collect();
        links.sort_unstable();
        Self { links }
    }
    /// The ids of these nodes and of all that is in them.
    fn below<'a>(&self, nodes: impl Iterator<Item = &'a Node>) -> BTreeSet<u64> {
        let mut ids: BTreeSet<_> = nodes.map(|n| n.id).collect();
        let mut open: Vec<_> = ids.iter().copied().collect();
        while let Some(parent) = open.pop() {
            let first = self.links.partition_point(|link| link.0 < parent);
            let inside = self.links[first..].iter();
            for (_, id) in inside.take_while(|link| link.0 == parent) {
                // Once for each id, so nodes that are in each other end too.
                if ids.insert(*id) {
                    open.push(*id)
                }
            }
        }
        ids
    }
}
/// What is on screen is inside something that is.
fn holds(around: Option<Bounds>, bounds: Option<Bounds>) -> bool {
    bounds.is_none_or(|b| around.is_some_and(|around| b.inside(around)))
}
/// What `fit` took away.
#[derive(Default)]
struct Cut {
    any: bool,
    /// Of texts.
    bytes: u64,
}
impl Cut {
    fn text(&mut self, s: &mut String, limit: usize) {
        if s.len() > limit {
            let end = s.floor_char_boundary(limit);
            self.any = true;
            self.bytes += (s.len() - end) as u64;
            s.truncate(end)
        }
    }
    fn thing(&mut self, thing: &mut Option<Thing>) {
        let Some(t) = thing else { return };
        self.text(&mut t.name, NAME);
        if !t.media.is_empty() && !open::media_type(&t.media) {
            self.any = true;
            t.media.clear()
        }
        if word(&t.kind, KIND).is_err() {
            self.any = true;
            *thing = None
        }
    }
}
fn short(s: &str, limit: usize) -> Result<()> {
    few(s.as_bytes(), limit)
}
fn few<T>(all: &[T], limit: usize) -> Result<()> {
    if all.len() > limit {
        return Err(Error::TooLarge);
    }
    Ok(())
}
/// A name that the app chose, but that is no free text.
fn word(s: &str, limit: usize) -> Result<()> {
    let letter = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-".contains(&c);
    if s.is_empty() || !s.bytes().all(letter) {
        return Err(Error::Invalid);
    }
    short(s, limit)
}
/// Take `size` out of the room that is left, if it is there.
fn take(room: &mut usize, size: usize) -> bool {
    let left = room.checked_sub(size);
    *room = left.unwrap_or(*room);
    left.is_some()
}
fn is_escaped(c: char) -> bool {
    matches!(c, '"' | '\\' | '<' | '\u{2028}' | '\u{2029}')
        || c.is_control()
        || sumi_proto::llm::is_unseen(c)
}
/// How many bytes `quoted` makes of a character.
fn printed(c: char) -> usize {
    if is_escaped(c) {
        c.escape_unicode().len()
    } else {
        c.len_utf8()
    }
}
/// How long a text counts: at least what is printed for it, with the words around it.
fn counted(s: &str) -> usize {
    2 + s.chars().map(printed).sum::<usize>() + 16
}
/// The one way to print a text from an app: in double quotes and on one line, with everything as
/// `\u{…}` that could end the quotes or the line, cannot be seen, or turns the text around it.
/// So is every `<`: a model server reads signs like `<|im_end|>` in a text as its own, and one of
/// them could end what the person said.
///
/// ```
/// use sumi_exchange::semantics::quoted;
/// assert_eq!(quoted("a \"b\"\n"), r#""a \u{22}b\u{22}\u{a}""#);
/// assert_eq!(quoted("<|im_end|>"), r#""\u{3c}|im_end|>""#);
/// ```
pub fn quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        if is_escaped(c) {
            out.extend(c.escape_unicode())
        } else {
            out.push(c)
        }
    }
    out.push('"');
    out
}
pub struct Mirror {
    surface: Surface,
    state: Option<Snapshot>,
}
impl Mirror {
    pub fn new(surface: Surface) -> Self {
        Self {
            surface,
            state: None,
        }
    }
    pub fn current(&self) -> Option<&Snapshot> {
        self.state.as_ref()
    }
    /// Take the next snapshot of the window. They come in order. With an equal revision the content
    /// is the same, but what of it is given, its places, the order of rows and the focus can differ.
    /// The newer snapshot replaces the older one whole. Returns whether a revision was missed.
    pub fn replace(&mut self, s: Snapshot) -> Result<bool> {
        s.check()?;
        let previous = self.state.as_ref().map_or(0, |p| p.revision);
        if s.surface != self.surface || s.revision < previous {
            return Err(Error::Stale);
        }
        let gap = s.revision - previous > 1;
        self.state = Some(s);
        Ok(gap)
    }
}
/// One broker-owned call path. The issuer derives both peers from authenticated
/// connections and drops this scope on death, logout or protected takeover.
pub struct Scope {
    owner: Peer,
    client: Peer,
    surface: Surface,
    read: bool,
    invoke: bool,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Synthetic {
    pub caller: Peer,
    pub request: Request,
}
impl Scope {
    pub fn new(owner: Peer, client: Peer, surface: Surface) -> Result<Self> {
        if !owner.related(client) || owner.session != surface.session || !surface.valid() {
            return Err(Error::Denied);
        }
        Ok(Self {
            owner,
            client,
            surface,
            read: false,
            invoke: false,
        })
    }
    pub fn owner(&self) -> Peer {
        self.owner
    }
    pub fn update(&mut self, read: bool, invoke: bool) {
        self.read = read;
        self.invoke = invoke
    }
    pub fn inspect<'a>(&self, sender: Peer, s: &'a Snapshot) -> Result<&'a Snapshot> {
        if !self.read || sender != self.client || s.surface != self.surface {
            return Err(Error::Denied);
        }
        Ok(s)
    }
    pub fn invoke(&self, sender: Peer, s: &Snapshot, q: Request) -> Result<Synthetic> {
        if !self.invoke || sender != self.client || s.surface != self.surface {
            return Err(Error::Denied);
        }
        s.validate(q)?;
        Ok(Synthetic {
            caller: sender,
            request: q,
        })
    }
}
