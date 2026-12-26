//! Retained client-side controls. The application owns the tree and all
//! command state. Only clipped pixels cross the window connection.
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    marker::PhantomData,
    ops::Range,
    rc::Rc,
};
use sumi_gfx::{Rect, appearance::Snapshot, text::Face};
mod chips;
pub mod command;
mod edit;
mod flow;
mod layout;
mod paint;
mod pictures;
mod rich;
mod scrollbar;
mod selecting;
pub mod semantics;
pub mod table;
mod texts;
pub use edit::{Direction, Edit};
pub use pictures::OnScreen;
pub use rich::Style;
pub use scrollbar::Step;
pub use selecting::{Letter, Toward};
pub use texts::one_line;
#[cfg(test)]
mod tests;
pub type Id = u64;
/// How deep elements may be nested, as measuring, placing and painting call themselves for each
/// level. There is no limit on their number: they are in the app's own memory.
pub const MAX_DEPTH: usize = 64;
const MAX_SIZE: u32 = 16384;
/// What a container's content may measure. It can be far larger than a window, as it may be
/// scrolled. A place that does not fit an `i32`, as after two contents of this size, is cut to
/// the nearest that does. It is out of sight either way.
const MAX_CONTENT: u32 = 1 << 30;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Identity,
    Parent,
    Limit,
    Inactive,
    Invalid,
    Text,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Ok,
    Warn,
    Error,
}
impl Status {
    pub const fn color(self) -> sumi_gfx::appearance::Rgb {
        use sumi_style::{STATUS_ERROR, STATUS_OK, STATUS_WARN};
        match self {
            Self::Ok => STATUS_OK,
            Self::Warn => STATUS_WARN,
            Self::Error => STATUS_ERROR,
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    MenuBar,
    MenuItem,
    Checkbox,
    Radio,
    Progress,
    Status(Status),
    Row,
    Column,
    Grid(u8),
    Split(u16),
    Scroll,
    Dialog,
    Label,
    /// A text of any length, in lines as wide as its place.
    Paragraph,
    Button,
    /// One line of text to type in. In front of it can be labels, which are its [`Chip`](Self::Chip)s.
    Field,
    /// A label in a field, for something that goes along with its text. It is no stop of Tab: the field
    /// and its labels are one, and the arrows go from the text to them.
    Chip,
    /// The `×` in a [`Chip`](Self::Chip) that takes it away. Its label says so in words. It only takes
    /// presses, and the focus is on the label then.
    Remove,
    Secret,
    List,
    Menu,
    Canvas,
    Table,
    /// One line at the bottom of a window, for what is going on.
    StatusBar,
}
impl Kind {
    fn container(self) -> bool {
        matches!(
            self,
            Self::MenuBar
                | Self::Row
                | Self::Column
                | Self::Grid(_)
                | Self::Split(_)
                | Self::Scroll
                | Self::Dialog
                | Self::StatusBar
        )
    }
    fn focusable(self) -> bool {
        matches!(
            self,
            Self::MenuItem
                | Self::Checkbox
                | Self::Radio
                | Self::Button
                | Self::Field
                | Self::Chip
                | Self::Secret
                | Self::List
                | Self::Menu
                | Self::Table
        )
    }
}
/// What is painted behind the elements in a container.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Ground {
    /// That of a [`sheet`](sumi_gfx::appearance::Theme::sheet) over the desktop.
    Sheet,
    /// A sunken box on it, for what is typed.
    Well,
}
/// How much a text on one line stands out.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Tone {
    #[default]
    Plain,
    /// It is beside the matter.
    Dim,
    /// In bold letters.
    Strong,
}
#[derive(Clone, Copy, Default, Eq, PartialEq)]
struct Size {
    w: u32,
    h: u32,
}
/// How much measuring and laying out was done.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Work {
    /// Texts whose size was not known yet, and lines of a paragraph that were not known yet. Drawing
    /// the glyphs of a known text is not counted.
    pub measured: u32,
    /// Elements that were placed, and not left where they were.
    pub arranged: u32,
}
/// How much of an element's last layout still holds.
#[derive(Clone, Copy, Eq, PartialEq)]
enum State {
    /// Something in this branch changed. Then all elements around it are stale too.
    Stale,
    /// The size is right, the place is not.
    Measured,
    /// The size and all places in this branch are right.
    Placed,
    /// The size is right, and nothing in this branch has a place.
    Hidden,
}
// A field that `measure` or `arrange` reads belongs in `same`.
pub struct Node {
    id: Id,
    kind: Kind,
    label: Rc<str>,
    /// What a paragraph shows, unchanged.
    text: Option<Rc<str>>,
    /// What parts of it are, if it was told, see [`Style`].
    spans: Option<rich::Spans>,
    /// In large letters.
    large: bool,
    min: Size,
    padding: u16,
    checked: bool,
    group: u64,
    progress: u8,
    default_button: bool,
    latched: bool,
    tab: Option<bool>,
    version: Option<u64>,
    grow: u8,
    enabled: bool,
    interactive_canvas: bool,
    private: bool,
    selects: bool,
    quiet: bool,
    arrow: bool,
    beside: Option<Rc<str>>,
    hint: Rc<str>,
    ground: Option<Ground>,
    tone: Tone,
    acts: bool,
    visible: bool,
    parent: Option<Id>,
    children: Vec<Id>,
    rect: Rect,
    clip: Rect,
    /// The first to the last child that can be seen. Only those are hit or painted.
    in_view: Range<usize>,
    state: State,
    preferred: Size,
    /// How far the view is down: in rows for a list or menu, and in pixels for the others.
    scroll: u32,
    /// How far an area was down when what is in it got its places.
    placed: u32,
    /// The end of this area stays in view when more comes, as long as nobody scrolls up.
    follow_end: bool,
    /// The end of this area is in view. So it is in a new one, before anything has a place.
    at_end: bool,
    field: edit::Field,
    /// In a field with labels, the line that they leave to the text.
    text_place: Rect,
    /// In a paragraph. None if nobody has pressed there yet.
    selected: Option<selecting::Selected>,
    rows: Vec<(Id, Rc<str>)>,
    chosen: Option<Id>,
    highlighted: Option<BTreeSet<Id>>,
    line_height: u32,
    /// The scroll bar of an area or a table or the divider of a split, if there is one.
    bar: Rect,
    /// How much of the content of an area or a table does not fit, which is how far it can scroll.
    overflow: u32,
    /// The wheel moved the rows of this list, or a menu opened on one. So they stay where they are,
    /// also if the chosen one is out of view.
    loose: bool,
    table: Option<Box<table::Table>>,
    /// Its height depends on its width, as there is a paragraph in it. So `preferred` has only the
    /// least height, and `arrange` asks for the right one.
    wraps: bool,
}
const EMPTY: Rect = Rect::new(0, 0, 0, 0);
impl Node {
    pub fn new(id: Id, kind: Kind) -> Self {
        Self {
            id,
            kind,
            label: Rc::default(),
            text: None,
            spans: None,
            large: false,
            min: Size::default(),
            padding: 0,
            checked: false,
            group: 0,
            progress: 0,
            default_button: false,
            latched: false,
            tab: None,
            version: None,
            grow: 0,
            enabled: true,
            interactive_canvas: false,
            private: false,
            selects: true,
            quiet: false,
            arrow: false,
            beside: None,
            hint: "".into(),
            ground: None,
            tone: Tone::Plain,
            acts: true,
            visible: true,
            parent: None,
            children: Vec::new(),
            rect: EMPTY,
            clip: EMPTY,
            in_view: 0..0,
            state: State::Stale,
            preferred: Size::default(),
            scroll: 0,
            placed: 0,
            follow_end: false,
            at_end: true,
            field: edit::Field::default(),
            text_place: EMPTY,
            selected: None,
            rows: Vec::new(),
            chosen: None,
            highlighted: None,
            line_height: 1,
            bar: EMPTY,
            overflow: 0,
            loose: false,
            table: None,
            wraps: false,
        }
    }
    /// Opt a custom-painted input control into keyboard focus and traversal.
    pub fn interactive_canvas(mut self, enabled: bool) -> Self {
        self.interactive_canvas = enabled && self.kind == Kind::Canvas;
        self
    }
    /// Nobody outside of the app may know what is in this. A description says only that there is
    /// something, and of which kind. It looks and works as ever.
    pub fn private(mut self, yes: bool) -> Self {
        self.private = yes;
        self
    }
    /// Whether a person can select the text of a paragraph. They can, unless the app takes the presses
    /// on it.
    pub fn selects(mut self, yes: bool) -> Self {
        self.selects = yes;
        self
    }
    /// Without a box around it, on the ground of what is around it. A field has that of a
    /// [`sheet`](sumi_gfx::appearance::Theme::sheet) if nothing around it has [one](Self::ground). A button
    /// looks like a text until it is pressed. In a list the rows stand at the end of its place, the last
    /// one is in view until the person goes elsewhere, and a name that has no room ends in `…`. A scroll
    /// area has what it shows at its end, if that is less than its height.
    pub fn quiet(mut self, yes: bool) -> Self {
        self.quiet = yes;
        self
    }
    /// What a field shows as long as nothing is in it.
    pub fn hint(mut self, text: &str) -> Self {
        self.hint = one_line(text).into();
        self
    }
    /// A button that opens a menu has a small arrow behind its name.
    pub fn arrow(mut self, yes: bool) -> Self {
        self.arrow = yes;
        self
    }
    /// A button that is one of several rows below or above a field: its name at the start and this at the
    /// end. The name is cut before this is. The one that is [`pressed`](Self::pressed) is the one that
    /// Return in the field is for. The keys stay in the field, also after a click.
    pub fn beside(mut self, text: Option<&str>) -> Self {
        self.beside = text.map(|text| one_line(text).into());
        self
    }
    /// What a container has behind its elements. Give it no padding then, as that would stay outside.
    pub fn ground(mut self, ground: Option<Ground>) -> Self {
        self.ground = ground;
        self
    }
    /// For a label or a button.
    pub fn tone(mut self, tone: Tone) -> Self {
        self.tone = tone;
        self
    }
    /// The letters of its text.
    fn face(&self) -> Face {
        match self.kind {
            Kind::Field | Kind::Secret => Face::Mono,
            _ if self.tone == Tone::Strong => Face::Title,
            _ => Face::Ui,
        }
    }
    /// Whether a press on a [`Chip`](Kind::Chip) does something, or only gives it the focus.
    pub fn acts(mut self, yes: bool) -> Self {
        self.acts = yes;
        self
    }
    /// A paragraph takes the focus too, if something can be selected in it. That depends on what is
    /// around it, so ask [`Tree::takes_focus`].
    fn focusable(&self) -> bool {
        self.interactive_canvas || self.kind.focusable() || self.has_bar()
    }
    /// Only an area or a table with more than fits and a split with two parts have one.
    fn has_bar(&self) -> bool {
        self.bar.w > 0 && self.bar.h > 0
    }
    /// The text of an element on one line, see [`one_line`].
    pub fn label(mut self, text: &str) -> Self {
        self.label = one_line(text).into();
        self
    }
    /// What a [`Paragraph`](Kind::Paragraph) shows. It can come from anywhere: what cannot be drawn
    /// shows as in [`one_line`], and of more than 256 KiB the end is left out, with a line `…` in its
    /// place.
    pub fn text(mut self, text: Rc<str>) -> Self {
        self.text = Some(text);
        self
    }
    /// Which bytes of the text of a [`Paragraph`](Kind::Paragraph) are code or an item of a list. They
    /// are sorted by where they begin, and can lie in each other: if two begin at the same byte, the one
    /// that holds the other comes first. One that does not fit is left out: it goes beyond the text or
    /// cuts a character, it begins before the one in front of it, or it begins in another one and ends
    /// behind that. See also [`Style::Item`].
    pub fn spans(mut self, spans: Rc<[(Range<usize>, Style)]>) -> Self {
        self.spans = Some(spans);
        self
    }
    pub(crate) fn look(&self) -> texts::Look {
        texts::Look {
            mixed: self.spans.is_some() || self.large,
            large: self.large,
        }
    }
    /// A paragraph in the letters for reading, see
    /// [`Theme::reading_size`](sumi_gfx::appearance::Theme::reading_size).
    pub fn large(mut self, yes: bool) -> Self {
        self.large = yes;
        self
    }
    pub fn min(mut self, w: u32, h: u32) -> Self {
        self.min = Size { w, h };
        self
    }
    pub fn padding(mut self, inset: u16) -> Self {
        self.padding = inset;
        self
    }
    pub fn checked(mut self, value: bool) -> Self {
        self.checked = value;
        self
    }
    /// Which question a choice is an answer to. Only those in the same parent and with the same number
    /// here are unticked by it. Without a call it is 0.
    pub fn group(mut self, group: u64) -> Self {
        self.group = group;
        self
    }
    pub fn progress(mut self, percent: u8) -> Self {
        self.progress = percent.min(100);
        self
    }
    pub fn default_button(mut self, value: bool) -> Self {
        self.default_button = value;
        self
    }
    pub fn pressed(mut self, value: bool) -> Self {
        self.latched = value;
        self
    }
    /// This button is the tab of a page, and whether that page is the open one. An open tab looks
    /// like the page and not like a button.
    pub fn tab(mut self, open: Option<bool>) -> Self {
        self.tab = open;
        self
    }
    /// What this element stands for now, if a person has to have seen that before they use it. See
    /// [`Tree::saw`].
    pub fn version(mut self, version: Option<u64>) -> Self {
        self.version = version;
        self
    }
    /// Its part of the room that is left. A field without one shows at most 60 letters, however wide its
    /// place is.
    pub fn grow(mut self, weight: u8) -> Self {
        self.grow = weight;
        self
    }
    /// A scroll area starts at its end if not all fits, and stays there when its content or its size
    /// changes. If the person scrolls up, it stays where it is, until its end is in view again.
    pub fn follow_end(mut self, yes: bool) -> Self {
        self.follow_end = yes;
        self
    }
    /// Whether this element measures and places the same as `old`, if its children do.
    fn same(&self, old: &Self) -> bool {
        self.kind == old.kind
            && self.visible == old.visible
            && self.min == old.min
            && self.padding == old.padding
            && self.grow == old.grow
            && self.scroll == old.scroll
            && self.follow_end == old.follow_end
            && self.at_end == old.at_end
            && self.loose == old.loose
            && self.chosen == old.chosen
            && self.children == old.children
            && self.label == old.label
            && self.text == old.text
            && self.spans == old.spans
            && self.large == old.large
            && self.tone == old.tone
            && self.quiet == old.quiet
            && (!self.quiet || self.highlighted == old.highlighted)
            && self.arrow == old.arrow
            && self.beside == old.beside
            && self.rows == old.rows
            && match (&self.table, &old.table) {
                (Some(new), Some(old)) => new.same(old),
                (new, old) => new.is_none() && old.is_none(),
            }
    }
    fn check(&self) -> Result<(), Error> {
        if self.id == 0 {
            return Err(Error::Identity);
        }
        if self.min.w > MAX_SIZE || self.min.h > MAX_SIZE {
            return Err(Error::Limit);
        }
        match self.kind {
            Kind::Grid(0) | Kind::Split(1001..) => Err(Error::Invalid),
            _ => Ok(()),
        }
    }
}
/// Node IDs are unique for this root's lifetime. A worker can carry an
/// ID but cannot access the UI tree from outside its owner thread.
pub struct Tree {
    root: Id,
    nodes: BTreeMap<Id, Node>,
    used: BTreeSet<Id>,
    /// Those of the kind `Table`. Each layout reads their rows on screen.
    tables: BTreeSet<Id>,
    focus: Option<Id>,
    /// If a table has the focus, the column whose name has it. Without one the rows have it. Ask
    /// [`focused_column`](Self::focused_column), as the columns can be other ones by now.
    column: Option<Id>,
    /// The list or table and the field that last had the focus and were not private then. A paragraph
    /// counts as a field if something is selected in it. What is selected there stays "this" while the
    /// person goes to a button. If something is selected in several lists they decide, see
    /// [`selected_in`](Self::selected_in).
    last_list: Option<Id>,
    last_field: Option<Id>,
    /// Which of the two had it later.
    field_later: bool,
    pressed: Option<pictures::Press>,
    /// The paragraph in which the held button selects.
    marking: Option<selecting::Marking>,
    /// What had the focus before a paragraph took it. If that one goes, the keys go back there. It is
    /// kept until something else gets the focus than a paragraph or what has it from one that is gone.
    before_text: Option<Id>,
    /// The field that last had the focus, itself or with a label in it. It can be gone by now.
    last_typed: Option<Id>,
    drag: Option<scrollbar::Drag>,
    modal: Option<Id>,
    dirty: Option<Rect>,
    pictures: pictures::Pictures,
    viewport: Rect,
    needs_layout: bool,
    snapshot: Option<(u64, u64, u8)>,
    basis: Option<layout::Basis>,
    /// In a cell, as painting keeps texts too.
    texts: RefCell<texts::Texts>,
    arranged: u32,
    /// How many elements `visit` returned.
    #[cfg(test)]
    visited: std::cell::Cell<usize>,
    _owner: PhantomData<Rc<()>>,
}
/// Where the keys go, and where to if that is gone, see [`Tree::keys`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Keys {
    focus: Option<Id>,
    /// The one with a bar around a paragraph that has the focus, or the field with the label that has
    /// it.
    area: Option<Id>,
    before_text: Option<Id>,
    /// A dialog can have fields too, and they go with it.
    last_typed: Option<Id>,
}
impl Keys {
    pub fn focused(&self) -> Option<Id> {
        self.focus
    }
}
fn contains(r: Rect, x: i32, y: i32) -> bool {
    ((i64::from(x) - i64::from(r.x)) as u64) < u64::from(r.w)
        && ((i64::from(y) - i64::from(r.y)) as u64) < u64::from(r.h)
}
impl Tree {
    pub fn new(root: Id, kind: Kind) -> Result<Self, Error> {
        let node = Node::new(root, kind);
        node.check()?;
        if !kind.container() {
            return Err(Error::Parent);
        }
        Ok(Self {
            root,
            nodes: BTreeMap::from([(root, node)]),
            used: BTreeSet::from([root]),
            tables: BTreeSet::new(),
            focus: None,
            column: None,
            last_list: None,
            last_field: None,
            field_later: false,
            pressed: None,
            marking: None,
            before_text: None,
            last_typed: None,
            drag: None,
            modal: None,
            dirty: None,
            pictures: Default::default(),
            viewport: EMPTY,
            needs_layout: true,
            snapshot: None,
            basis: None,
            texts: RefCell::default(),
            arranged: 0,
            #[cfg(test)]
            visited: Default::default(),
            _owner: PhantomData,
        })
    }
    pub fn add(&mut self, parent: Id, mut n: Node) -> Result<(), Error> {
        n.check()?;
        if self.used.contains(&n.id) {
            return Err(Error::Identity);
        }
        let p = self.nodes.get(&parent).ok_or(Error::Parent)?;
        let fits = match n.kind {
            Kind::Chip => p.kind == Kind::Field,
            Kind::Remove => p.kind == Kind::Chip && p.children.is_empty(),
            _ => p.kind.container(),
        };
        if !fits || matches!(p.kind, Kind::Split(_)) && p.children.len() >= 2 {
            return Err(Error::Parent);
        }
        let mut depth = 1;
        let mut cursor = Some(parent);
        while let Some(i) = cursor {
            depth += 1;
            cursor = self.nodes[&i].parent
        }
        if depth > MAX_DEPTH {
            return Err(Error::Limit);
        }
        n.parent = Some(parent);
        self.nodes.get_mut(&parent).unwrap().children.push(n.id);
        self.used.insert(n.id);
        if n.kind == Kind::Table {
            self.tables.insert(n.id);
        }
        self.nodes.insert(n.id, n);
        self.invalidate(parent);
        Ok(())
    }
    /// Something changed that this element is measured or placed by.
    fn stale(&mut self, id: Id) {
        let mut cursor = Some(id);
        while let Some(i) = cursor {
            let n = self.nodes.get_mut(&i).unwrap();
            if n.state == State::Stale {
                break;
            }
            n.state = State::Stale;
            cursor = n.parent
        }
    }
    fn invalidate(&mut self, id: Id) {
        self.stale(id);
        self.needs_layout = true;
        self.mark(self.viewport);
    }
    fn mark(&mut self, r: Rect) {
        if r.w == 0 || r.h == 0 {
            return;
        }
        self.dirty = Some(self.dirty.map_or(r, |a| {
            let (x, y) = (r.x.min(a.x), r.y.min(a.y));
            let right = (a.x + a.w as i32).max(r.x + r.w as i32);
            let bottom = (a.y + a.h as i32).max(r.y + r.h as i32);
            Rect::new(x, y, (right - x) as u32, (bottom - y) as u32)
        }));
    }
    pub fn take_damage(&mut self) -> Option<Rect> {
        self.dirty.take()
    }
    pub fn bounds(&self, id: Id) -> Option<Rect> {
        self.nodes.get(&id).map(|n| n.clip)
    }
    /// Convert a point to the same origin used by custom painting, even
    /// when the view is only partly visible inside a scroll container.
    pub fn local_point(&self, id: Id, x: i32, y: i32) -> Option<(i32, i32)> {
        let r = self.nodes.get(&id)?.rect;
        Some((x.checked_sub(r.x)?, y.checked_sub(r.y)?))
    }
    /// Every element that a search or the list for painting looks at, so that tests can count.
    fn visit(&self, id: Id) -> &Node {
        #[cfg(test)]
        self.visited.set(self.visited.get() + 1);
        &self.nodes[&id]
    }
    fn order(&self, id: Id, v: &mut Vec<Id>) {
        v.push(id);
        for &child in &self.nodes[&id].children {
            self.order(child, v)
        }
    }
    pub fn remove(&mut self, id: Id) -> Result<(), Error> {
        let p = self
            .nodes
            .get(&id)
            .ok_or(Error::Identity)?
            .parent
            .ok_or(Error::Parent)?;
        self.nodes
            .get_mut(&p)
            .unwrap()
            .children
            .retain(|i| *i != id);
        let mut dead = Vec::new();
        self.order(id, &mut dead);
        for i in dead {
            self.nodes.remove(&i);
            self.tables.remove(&i);
            if self.modal == Some(i) {
                self.modal = None
            }
            if self.focus == Some(i) {
                (self.focus, self.before_text) = (None, None)
            }
            if self.dragging() == Some(i) {
                self.drag = None
            }
            self.pressed.take_if(|press| press.on == i);
            if self.marking() == Some(i) {
                self.marking = None
            }
        }
        self.invalidate(p);
        Ok(())
    }
    /// Whether input can reach an element: it is there and on, and not behind an open dialog.
    pub fn active(&self, id: Id) -> bool {
        let mut cursor = Some(id);
        let mut allowed = self.modal.is_none();
        while let Some(i) = cursor {
            let Some(n) = self.nodes.get(&i) else {
                return false;
            };
            if !n.enabled || !n.visible {
                return false;
            }
            if self.modal == Some(i) {
                allowed = true
            }
            cursor = n.parent;
        }
        allowed
    }
    fn reconcile(&mut self) {
        self.reset();
        if self.modal.is_some_and(|id| !self.active(id)) {
            self.modal = None
        }
        if self.focus.is_some_and(|id| !self.active(id)) {
            (self.focus, self.before_text) = (None, None)
        }
        if self.dragging().is_some_and(|id| !self.active(id)) {
            self.drag = None
        }
    }
    pub fn show(&mut self, id: Id, visible: bool) -> Result<(), Error> {
        self.nodes.get_mut(&id).ok_or(Error::Identity)?.visible = visible;
        self.reconcile();
        self.invalidate(id);
        Ok(())
    }
    pub fn enable(&mut self, id: Id, enabled: bool) -> Result<(), Error> {
        self.nodes.get_mut(&id).ok_or(Error::Identity)?.enabled = enabled;
        self.reconcile();
        self.mark(self.frame(id));
        Ok(())
    }
    /// Open a dialog, so that no input reaches anything outside of it, or close the open one.
    pub fn modal(&mut self, dialog: Option<Id>) -> Result<(), Error> {
        if self.modal == dialog {
            return Ok(());
        }
        // It can stand beside the open one, so behind that.
        let open = self.modal.take();
        if let Some(id) = dialog
            && (!self.active(id) || self.nodes[&id].kind != Kind::Dialog)
        {
            self.modal = open;
            return Err(Error::Inactive);
        }
        self.modal = dialog;
        self.reconcile();
        self.mark(self.viewport);
        Ok(())
    }
    pub fn focused(&self) -> Option<Id> {
        self.focus
    }
    /// The [`Field`](Kind::Field) or [`Secret`](Kind::Secret) that last had the focus. After a dialog it is
    /// the one from before that. It can be gone by now.
    pub fn last_typed(&self) -> Option<Id> {
        self.last_typed
    }
    /// What an element is in, or `None` for the root and for what is not there.
    pub fn parent(&self, id: Id) -> Option<Id> {
        self.nodes.get(&id)?.parent
    }
    pub fn focus(&mut self, id: Id) -> Result<(), Error> {
        if !self.can_have(id) {
            return Err(Error::Inactive);
        }
        if self.focus != Some(id) {
            self.reset();
        }
        let text = |id: Id| self.nodes[&id].kind == Kind::Paragraph;
        if !text(id) {
            self.before_text = None
        } else if self.before_text.is_none() && !self.focus.is_some_and(text) {
            self.before_text = self.focus
        }
        if let Some(old) = self.focus.replace(id) {
            self.mark(self.frame(old))
        }
        self.column = None;
        self.remember_focus();
        self.mark(self.frame(id));
        Ok(())
    }
    /// Where the keys go now, to [give them back](Self::give_back) in a later tree.
    pub fn keys(&self) -> Keys {
        let text = |id: &Id| self.nodes[id].kind == Kind::Paragraph;
        Keys {
            focus: self.focus,
            area: self.focus.and_then(|id| {
                let area = || self.area_around(id).filter(|_| text(&id));
                self.field_of(id).or_else(area)
            }),
            before_text: self.before_text,
            last_typed: self.last_typed,
        }
    }
    /// Give the focus to what had it then. If that was a paragraph that is gone, it goes to the area
    /// with a bar around it, or else to what had it before the paragraph. From a label that is gone it
    /// goes to its field. If nothing of these takes it,
    /// it stays where it is.
    pub fn give_back(&mut self, keys: Keys) {
        self.last_typed = keys.last_typed;
        if let Some(id) = self.first_of(keys)
            && self.focus(id).is_ok()
        {
            self.before_text = keys.before_text
        }
    }
    /// Which of these takes the focus now.
    fn first_of(&self, keys: Keys) -> Option<Id> {
        let all = [keys.focus, keys.area, keys.before_text];
        all.into_iter().flatten().find(|id| self.can_have(*id))
    }
    fn can_have(&self, id: Id) -> bool {
        self.active(id) && self.takes_focus(id)
    }
    /// As [`focus`](Self::focus), if it is the app that wants this. A press on a button or a choice
    /// goes on then, as the person has not let go of it.
    pub fn move_focus(&mut self, id: Id) -> Result<(), Error> {
        let press = self.pressed.filter(|press| press.row.is_none());
        self.focus(id)?;
        self.pressed = press;
        Ok(())
    }
    /// For what an assistant is told, a private part is nobody's business, so the last one stays there.
    fn remember_focus(&mut self) {
        let Some(id) = self.focus else { return };
        let typed = self.field_of(id).unwrap_or(id);
        let kind = self.nodes[&typed].kind;
        if matches!(kind, Kind::Field | Kind::Secret) {
            self.last_typed = Some(typed)
        }
        if self.in_private(id) {
            return;
        }
        match self.nodes[&id].kind {
            Kind::List | Kind::Table => (self.last_list, self.field_later) = (Some(id), false),
            Kind::Field => (self.last_field, self.field_later) = (Some(id), true),
            // A click on a text that selects nothing is not about that text.
            Kind::Paragraph if self.selected_range(id).is_some() => {
                (self.last_field, self.field_later) = (Some(id), true)
            }
            _ => {}
        }
    }
    /// Move the focus to the next element that takes it, and scroll that into view. In a table each
    /// column that sorts is a stop of its own, before the rows.
    pub fn traverse(&mut self, back: bool) -> Option<Id> {
        if let Some(id) = self.focus
            && let Some(column) = self.column_beside(back)
        {
            self.column = column;
            self.mark(self.frame(id));
            self.reveal(id);
            return Some(id);
        }
        let top = self.modal.unwrap_or(self.root);
        let mut next = None;
        // From a label Tab goes on as from its field.
        let mut cursor = self.focus.map(|id| self.field_of(id).unwrap_or(id));
        // A scroll area or split comes before what is in it.
        if !back && let Some(id) = cursor {
            next = self.stop(&self.nodes[&id].children, back)
        }
        // Look beside the focus, then beside each group around it.
        while next.is_none()
            && let Some(id) = cursor.filter(|id| *id != top)
            && let Some(parent) = self.nodes[&id].parent
        {
            let group = &self.nodes[&parent].children;
            let at = group.iter().position(|i| *i == id)?;
            next = if back {
                self.stop(&group[..at], back)
                    .or(self.nodes[&parent].focusable().then_some(parent))
            } else {
                self.stop(&group[at + 1..], back)
            };
            cursor = Some(parent);
        }
        let id = next.or_else(|| self.stop(&[top], back))?;
        self.focus(id).ok()?;
        if !back {
            let table = self.nodes[&id].table.as_ref();
            self.column = table.and_then(|t| t.sorting().next())
        }
        self.reveal(id);
        Some(id)
    }
    /// The first element in these branches, or the last if `back`, that takes the focus.
    fn stop(&self, ids: &[Id], back: bool) -> Option<Id> {
        let find = |&id: &Id| {
            let n = self.visit(id);
            let own = || self.is_stop(id).then_some(id);
            if !n.enabled || !n.visible {
                None
            } else if back {
                self.stop(&n.children, back).or_else(own)
            } else {
                own().or_else(|| self.stop(&n.children, back))
            }
        };
        if back {
            ids.iter().rev().find_map(find)
        } else {
            ids.iter().find_map(find)
        }
    }
    pub fn hit(&self, x: i32, y: i32) -> Option<Id> {
        self.under(x, y).filter(|id| self.active(*id))
    }
    /// The innermost element at a point, also if it is disabled.
    fn under(&self, x: i32, y: i32) -> Option<Id> {
        if self.needs_layout {
            return None;
        }
        let holds = |id: &Id| contains(self.visit(*id).clip, x, y);
        let mut id = Some(self.modal.unwrap_or(self.root)).filter(holds)?;
        // A child's clip lies within its parent's, and later children are drawn on top.
        while let Some(&child) = self.nodes[&id].shown().iter().rev().find(|i| holds(i)) {
            id = child
        }
        Some(id)
    }
    pub fn press(&mut self, x: i32, y: i32) {
        if self.press_bar(x, y) {
            return;
        }
        match self.hit(x, y) {
            Some(id) => self.press_on(id, x, y),
            None => self.reset(),
        }
    }
    /// Press the element that a person saw at a point. It can be at another place by now.
    ///
    /// Until the release the window can change and be laid out anew. The press goes on as long as
    /// this element is there and stands for the same, and with it how it looks.
    pub fn press_on(&mut self, mut id: Id, x: i32, y: i32) {
        self.reset();
        if !self.active(id) {
            return;
        }
        let mut takes = id;
        if self.nodes[&id].kind == Kind::Remove {
            takes = self.nodes[&id].parent.unwrap_or(id)
        } else if !self.takes_focus(id) {
            // A click on another text in a scroll area is for the area.
            id = self.area_around(id).unwrap_or(id);
            takes = id
        }
        // The row counts all the same, and what the person types next goes on where it went.
        let n = &self.nodes[&id];
        let keeps = n.kind == Kind::List && n.quiet || n.beside.is_some();
        let keeps = keeps && self.focus.is_some_and(|had| self.can_have(had));
        if keeps || self.focus(takes).is_ok() {
            self.pressed = Some(self.press_of(id, x, y))
        }
    }
    /// Whether a button that goes up at a point ends a click on this element, which was at `place`
    /// when it was pressed. `on` is what the person sees at the point now. That has to be the element.
    /// If it has moved, the point can also still be in `place`, but only if some of the element is in
    /// view and nothing else that could be pressed has come there.
    pub fn ends_click(&self, id: Id, on: Option<Id>, place: Rect, x: i32, y: i32) -> bool {
        let in_view = |n: &Node| n.clip != EMPTY;
        on == Some(id)
            || contains(place, x, y)
                && self.nodes.get(&id).is_some_and(in_view)
                && self.is_free(x, y)
    }
    /// Whether a press at this point would be for no element. One that is disabled counts as one.
    fn is_free(&self, x: i32, y: i32) -> bool {
        let takes = |id| {
            let n = &self.nodes[&id];
            n.interactive_canvas || n.kind.focusable() || n.kind == Kind::Remove
        };
        !self.needs_layout && self.bar_at(x, y).is_none() && !self.under(x, y).is_some_and(takes)
    }
    pub fn release(&mut self, x: i32, y: i32) -> Option<Id> {
        self.release_on(self.hit(x, y), x, y)
    }
    /// The button goes up over the element that a person saw at a point.
    pub fn release_on(&mut self, on: Option<Id>, x: i32, y: i32) -> Option<Id> {
        self.let_go();
        self.marking = None;
        let press = self.pressed?;
        self.reset();
        match press.kind {
            Kind::Button
            | Kind::MenuItem
            | Kind::Checkbox
            | Kind::Radio
            | Kind::Chip
            | Kind::Remove => {
                let ends = self.ends_click(press.on, on, press.place, x, y);
                (ends && self.holds(&press)).then(|| self.activate(press.on))?
            }
            Kind::List | Kind::Menu if on == Some(press.on) => self.release_row(press, x, y),
            _ => None,
        }
    }
    pub fn checked(&self, id: Id) -> Option<bool> {
        let n = self.nodes.get(&id)?;
        matches!(n.kind, Kind::Checkbox | Kind::Radio).then_some(n.checked)
    }
    /// Activate a button or choice from the keyboard or a completed press.
    /// Radio groups consist of siblings with the same [`group`](Node::group).
    pub fn activate(&mut self, id: Id) -> Option<Id> {
        if !self.active(id) {
            return None;
        }
        let n = self.nodes.get(&id)?;
        match n.kind {
            Kind::Button | Kind::MenuItem | Kind::Chip | Kind::Remove => return Some(id),
            Kind::Checkbox => self.nodes.get_mut(&id)?.checked = !n.checked,
            Kind::Radio => {
                let (group, beside) = (n.group, self.nodes[&n.parent?].children.clone());
                for key in beside {
                    let node = self.nodes.get_mut(&key)?;
                    if node.kind == Kind::Radio && node.group == group {
                        node.checked = key == id;
                    }
                }
            }
            _ => return None,
        }
        self.mark(self.viewport);
        Some(id)
    }
    pub fn reset(&mut self) {
        self.cancel_preedit();
        self.unpress()
    }
    /// End a press without a release, as when the element stands for something else now.
    pub fn unpress(&mut self) {
        self.marking = None;
        if let Some(press) = self.pressed.take() {
            self.mark(self.nodes[&press.on].clip)
        }
    }
}
