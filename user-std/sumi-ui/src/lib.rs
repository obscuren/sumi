//! Retained client-side controls. The application owns the tree and all
//! command state. Only clipped pixels cross the window connection.
use std::{
    collections::{BTreeMap, BTreeSet},
    marker::PhantomData,
    rc::Rc,
};
use sumi_gfx::{Rect, appearance::Snapshot};
pub mod command;
mod edit;
mod layout;
mod paint;
pub mod semantics;
pub use edit::{Direction, Edit};
#[cfg(test)]
mod tests;
pub type Id = u64;
/// How deep elements may be nested, as measuring, placing and painting call themselves for each
/// level. There is no limit on their number: they are in the app's own memory.
pub const MAX_DEPTH: usize = 64;
const MAX_SIZE: u32 = 16384;
/// What a container's content may measure. It can be far larger than a window, as it may be
/// scrolled, but any place in it must fit an `i32`.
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
    Button,
    Field,
    Secret,
    List,
    Menu,
    Canvas,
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
                | Self::Secret
                | Self::List
                | Self::Menu
        )
    }
}
#[derive(Clone, Copy, Default)]
struct Size {
    w: u32,
    h: u32,
}
pub struct Node {
    id: Id,
    kind: Kind,
    label: String,
    min: Size,
    padding: u16,
    checked: bool,
    progress: u8,
    default_button: bool,
    latched: bool,
    grow: u8,
    enabled: bool,
    interactive_canvas: bool,
    visible: bool,
    parent: Option<Id>,
    children: Vec<Id>,
    rect: Rect,
    clip: Rect,
    preferred: Size,
    scroll: u32,
    field: edit::Field,
    rows: Vec<(Id, String)>,
    chosen: Option<Id>,
    highlighted: Option<BTreeSet<Id>>,
    line_height: u32,
}
const EMPTY: Rect = Rect::new(0, 0, 0, 0);
impl Node {
    pub fn new(id: Id, kind: Kind) -> Self {
        Self {
            id,
            kind,
            label: String::new(),
            min: Size::default(),
            padding: 0,
            checked: false,
            progress: 0,
            default_button: false,
            latched: false,
            grow: 0,
            enabled: true,
            interactive_canvas: false,
            visible: true,
            parent: None,
            children: Vec::new(),
            rect: EMPTY,
            clip: EMPTY,
            preferred: Size::default(),
            scroll: 0,
            field: edit::Field::default(),
            rows: Vec::new(),
            chosen: None,
            highlighted: None,
            line_height: 1,
        }
    }
    /// Opt a custom-painted input control into keyboard focus and traversal.
    pub fn interactive_canvas(mut self, enabled: bool) -> Self {
        self.interactive_canvas = enabled && self.kind == Kind::Canvas;
        self
    }
    fn focusable(&self) -> bool {
        self.interactive_canvas || self.kind.focusable()
    }
    pub fn label(mut self, text: &str) -> Self {
        self.label = text.to_owned();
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
    pub fn grow(mut self, weight: u8) -> Self {
        self.grow = weight;
        self
    }
    fn check(&self) -> Result<(), Error> {
        if self.id == 0 {
            return Err(Error::Identity);
        }
        if self.label.len() > 1024
            || self.label.chars().any(char::is_control)
            || self.min.w > MAX_SIZE
            || self.min.h > MAX_SIZE
        {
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
    focus: Option<Id>,
    pressed: Option<Id>,
    modal: Option<Id>,
    dirty: Option<Rect>,
    viewport: Rect,
    needs_layout: bool,
    snapshot: Option<(u64, u64, u8)>,
    /// How many elements `visit` returned.
    #[cfg(test)]
    visited: std::cell::Cell<usize>,
    _owner: PhantomData<Rc<()>>,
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
            focus: None,
            pressed: None,
            modal: None,
            dirty: None,
            viewport: EMPTY,
            needs_layout: true,
            snapshot: None,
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
        if !p.kind.container() || matches!(p.kind, Kind::Split(_)) && p.children.len() >= 2 {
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
        self.nodes.insert(n.id, n);
        self.invalidate();
        Ok(())
    }
    fn invalidate(&mut self) {
        self.needs_layout = true;
        self.pressed = None;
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
    /// Every look at an element while finding or drawing goes through here, so tests can count.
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
            if self.modal == Some(i) {
                self.modal = None
            }
            if self.focus == Some(i) {
                self.focus = None
            }
        }
        self.invalidate();
        Ok(())
    }
    fn active(&self, id: Id) -> bool {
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
            self.focus = None
        }
        self.pressed = None;
    }
    pub fn show(&mut self, id: Id, visible: bool) -> Result<(), Error> {
        self.nodes.get_mut(&id).ok_or(Error::Identity)?.visible = visible;
        self.reconcile();
        self.invalidate();
        Ok(())
    }
    pub fn enable(&mut self, id: Id, enabled: bool) -> Result<(), Error> {
        self.nodes.get_mut(&id).ok_or(Error::Identity)?.enabled = enabled;
        self.reconcile();
        self.mark(self.nodes[&id].clip);
        Ok(())
    }
    pub fn modal(&mut self, dialog: Option<Id>) -> Result<(), Error> {
        if let Some(id) = dialog
            && (!self.active(id) || self.nodes[&id].kind != Kind::Dialog)
        {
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
    pub fn focus(&mut self, id: Id) -> Result<(), Error> {
        if !self.active(id) || !self.nodes[&id].focusable() {
            return Err(Error::Inactive);
        }
        if self.focus != Some(id) {
            self.reset();
        }
        if let Some(old) = self.focus.replace(id) {
            self.mark(self.nodes[&old].clip)
        }
        self.mark(self.nodes[&id].clip);
        Ok(())
    }
    pub fn traverse(&mut self, back: bool) -> Option<Id> {
        let top = self.modal.unwrap_or(self.root);
        let mut next = None;
        let mut cursor = self.focus;
        // Look beside the focus, then beside each group around it.
        while next.is_none()
            && let Some(id) = cursor.filter(|id| *id != top)
            && let Some(parent) = self.nodes[&id].parent
        {
            let group = &self.nodes[&parent].children;
            let at = group.iter().position(|i| *i == id)?;
            next = if back {
                self.stop(&group[..at], back)
            } else {
                self.stop(&group[at + 1..], back)
            };
            cursor = Some(parent);
        }
        let id = next.or_else(|| self.stop(&[top], back))?;
        self.focus(id).ok()?;
        Some(id)
    }
    /// The first element in these branches, or the last if `back`, that takes the focus.
    fn stop(&self, ids: &[Id], back: bool) -> Option<Id> {
        let find = |&id: &Id| {
            let n = self.visit(id);
            if !n.enabled || !n.visible {
                None
            } else if n.focusable() {
                Some(id)
            } else {
                self.stop(&n.children, back)
            }
        };
        if back {
            ids.iter().rev().find_map(find)
        } else {
            ids.iter().find_map(find)
        }
    }
    pub fn hit(&self, x: i32, y: i32) -> Option<Id> {
        if self.needs_layout {
            return None;
        }
        let holds = |id: &Id| contains(self.visit(*id).clip, x, y);
        let mut id = Some(self.modal.unwrap_or(self.root)).filter(holds)?;
        // A child's clip lies within its parent's, and later children are drawn on top.
        while let Some(&child) = self.nodes[&id].children.iter().rev().find(|i| holds(i)) {
            id = child
        }
        self.active(id).then_some(id)
    }
    pub fn press(&mut self, x: i32, y: i32) {
        self.reset();
        if let Some(id) = self.hit(x, y)
            && self.focus(id).is_ok()
        {
            self.pressed = Some(id);
            let n = self.nodes.get_mut(&id).unwrap();
            if matches!(n.kind, Kind::Menu | Kind::List) {
                let row = (y - n.rect.y) as usize / n.line_height as usize + n.first_row();
                n.chosen = n.rows.get(row).map(|p| p.0);
            }
        }
    }
    pub fn release(&mut self, x: i32, y: i32) -> Option<Id> {
        let old = self.pressed?;
        self.reset();
        if self.hit(x, y) != Some(old) {
            return None;
        }
        let n = &self.nodes[&old];
        match n.kind {
            Kind::Button | Kind::MenuItem | Kind::Checkbox | Kind::Radio => self.activate(old),
            Kind::List | Kind::Menu => {
                let row = (y - n.rect.y) as usize / n.line_height as usize + n.first_row();
                (n.chosen.is_some() && n.chosen == n.rows.get(row).map(|p| p.0)).then_some(old)
            }
            _ => None,
        }
    }
    pub fn checked(&self, id: Id) -> Option<bool> {
        let n = self.nodes.get(&id)?;
        matches!(n.kind, Kind::Checkbox | Kind::Radio).then_some(n.checked)
    }
    /// Activate a button or choice from the keyboard or a completed press.
    /// Radio groups consist of siblings sharing an immediate parent.
    pub fn activate(&mut self, id: Id) -> Option<Id> {
        if !self.active(id) {
            return None;
        }
        let n = self.nodes.get(&id)?;
        match n.kind {
            Kind::Button | Kind::MenuItem => return Some(id),
            Kind::Checkbox => self.nodes.get_mut(&id)?.checked = !n.checked,
            Kind::Radio => {
                let group = self.nodes[&n.parent?].children.clone();
                for key in group {
                    let node = self.nodes.get_mut(&key)?;
                    if node.kind == Kind::Radio {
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
        if let Some(old) = self.pressed.take() {
            self.mark(self.nodes[&old].clip)
        }
    }
}
