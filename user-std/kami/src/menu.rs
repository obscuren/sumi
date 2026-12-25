use super::{seen::InTable, *};
#[cfg(test)]
mod tests;
use std::result::Result as StdResult;
use sumi_proto::screen::mods;
use sumi_ui::command::{
    self as cmd, Argument, Context, Handler, Origin, Outcome, Selection, Target, Window,
};

pub(crate) fn defaults() -> cmd::Commands {
    use Command::*;
    let mut commands = cmd::Commands::default();
    for (command, label, key) in [
        (Undo, "Undo", 29),
        (Redo, "Redo", 28),
        (Cut, "Cut", 27),
        (Copy, "Copy", 6),
        (Paste, "Paste", 25),
        (SelectAll, "Select All", 4),
        (Find, "Find", 9),
        (Open, "Open", 18),
        (Close, "Close", 26),
        (Save, "Save", 22),
        (Custom("kami.copy-path".into()), "Copy Path", 0),
        (Custom("kami.close-others".into()), "Close Others", 0),
    ] {
        let mut spec = Spec::new(command, label, Schema::None).unwrap();
        if key != 0 {
            spec = spec.shortcut(Shortcut {
                key,
                modifiers: mods::CTRL,
            })
        }
        commands.add(spec).unwrap();
    }
    commands
}
#[derive(Default)]
pub struct Menu(Vec<Entry>);
enum Entry {
    Item(Command, bool),
    Separator,
    Group(String, Menu),
}
impl Menu {
    /// Save, Close and Close Others, for the [`Tab`] of a document. Each stays grey until the tab
    /// takes the command with [`on_command`](View::on_command).
    pub fn standard_document(self) -> Self {
        self.command(Command::Save)
            .command(Command::Close)
            .command(Command::Custom("kami.close-others".into()))
    }
    pub fn standard_editing(self) -> Self {
        use Command::*;
        self.command(Undo)
            .command(Redo)
            .separator()
            .command(Cut)
            .command(Copy)
            .command(Paste)
            .separator()
            .command(SelectAll)
    }
    /// For a text that nobody can change.
    pub(crate) fn reading(self) -> Self {
        self.command(Command::Copy).command(Command::SelectAll)
    }
    pub fn command(self, c: Command) -> Self {
        self.checked(c, false)
    }
    pub fn checked(mut self, c: Command, checked: bool) -> Self {
        self.0.push(Entry::Item(c, checked));
        self
    }
    pub fn separator(mut self) -> Self {
        self.0.push(Entry::Separator);
        self
    }
    pub fn submenu(mut self, label: impl Into<String>, build: impl FnOnce(Self) -> Self) -> Self {
        self.0
            .push(Entry::Group(label.into(), build(Self::default())));
        self
    }
}
/// Ordered accessibility data for the current menu level.
#[derive(Clone, Debug)]
pub struct MenuRow {
    pub label: String,
    pub shortcut: Option<Shortcut>,
    pub enabled: bool,
    pub checked: bool,
    pub submenu: bool,
    pub separator_before: bool,
    pub focused: bool,
}
struct Item {
    row: MenuRow,
    action: Option<Selection>,
    children: Vec<Item>,
}
struct Level {
    items: Vec<Item>,
    cursor: usize,
    prefix: String,
    first: usize,
}
impl Level {
    fn new(items: Vec<Item>) -> Self {
        let cursor = items.iter().position(|i| i.row.enabled).unwrap_or(0);
        Self {
            items,
            cursor,
            prefix: String::new(),
            first: 0,
        }
    }
    fn step(&mut self, back: bool) {
        let len = self.items.len();
        for _ in 0..len {
            self.cursor = (self.cursor + if back { len - 1 } else { 1 }) % len;
            if self.items[self.cursor].row.enabled {
                break;
            }
        }
    }
}
pub enum MenuKey {
    Up,
    Down,
    Home,
    End,
    Left,
    Right,
    Enter,
    Escape,
    Type(char),
}
/// A place in an open menu: how deep it is in it, what is there, and the text of that.
#[derive(PartialEq)]
pub(crate) struct Spot(usize, Hit, String);
pub(crate) struct Popup {
    levels: Vec<Level>,
    item: Option<Id>,
    pub(crate) anchor: (i32, i32),
    viewport: (u32, u32),
    pressed: Option<(Hit, bool)>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hit {
    Row(usize),
    Back,
    Earlier,
    Later,
}
const ROW: u32 = 24;
const RAIL: u32 = 20;
impl Popup {
    fn level(&self) -> &Level {
        self.levels.last().unwrap()
    }
    fn capacity(&self) -> usize {
        (self.viewport.1 / ROW).max(1) as usize
    }
    fn reveal(&mut self) {
        let capacity = self.capacity();
        let l = self.levels.last_mut().unwrap();
        l.first = l
            .first
            .clamp((l.cursor + 1).saturating_sub(capacity), l.cursor);
    }
    pub(crate) fn geometry(&self) -> Rect {
        let (w, h) = self.viewport;
        let width = w.min(220);
        let height = h.min(self.level().items.len() as u32 * ROW);
        Rect::new(
            self.anchor.0.clamp(0, (w - width) as i32),
            self.anchor.1.clamp(0, (h - height) as i32),
            width,
            height,
        )
    }
    fn spot(&self, x: i32, y: i32) -> Option<Spot> {
        let hit = self.hit(x, y)?;
        let text = match hit {
            Hit::Row(i) => self.level().items[i].row.label.clone(),
            _ => String::new(),
        };
        Some(Spot(self.levels.len(), hit, text))
    }
    // Keep navigation separate from the item column, even in a one-row dialog.
    fn rail(&self) -> Vec<(Rect, Hit, &'static str)> {
        let r = self.geometry();
        let mut buttons = vec![];
        if self.levels.len() > 1 {
            buttons.push((Hit::Back, "<"));
        }
        if self.level().items.len() > self.capacity() {
            buttons.extend([(Hit::Earlier, "^"), (Hit::Later, "v")]);
        }
        let count = buttons.len() as u32;
        let w = RAIL.min(r.w / 2);
        buttons
            .into_iter()
            .enumerate()
            .map(|(i, (hit, label))| {
                let y = r.h * i as u32 / count;
                let end = r.h * (i as u32 + 1) / count;
                (
                    Rect::new(r.x + (r.w - w) as i32, r.y + y as i32, w, end - y),
                    hit,
                    label,
                )
            })
            .collect()
    }
    fn hit(&self, x: i32, y: i32) -> Option<Hit> {
        let r = self.geometry();
        let inside = |r: Rect| x >= r.x && y >= r.y && x < r.x + r.w as i32 && y < r.y + r.h as i32;
        if !inside(r) {
            return None;
        }
        for (area, hit, _) in self.rail() {
            if inside(area) {
                return Some(hit);
            }
        }
        let offset = (y - r.y) as usize / ROW as usize;
        let index = self.level().first + offset;
        (offset < self.capacity() && index < self.level().items.len()).then_some(Hit::Row(index))
    }
    pub(crate) fn paint(
        &self,
        c: &mut Canvas<'_>,
        fonts: &mut Fonts,
        env: &Environment,
    ) -> Result<()> {
        let t = &env.theme;
        let r = self.geometry();
        let start = self.level().first;
        let rail = self.rail();
        let available =
            r.w.saturating_sub(10 + rail.first().map_or(0, |b| b.0.w)) * u32::from(c.scale());
        let scale = c.scale();
        let layout = |label: &str| {
            sumi_gfx::text::layout(label, sumi_gfx::text::Face::Ui, t.ui_size, scale)
                .map_err(|_| sumi_ui::Error::Text)
        };
        c.with_clip(r, |c| -> Result<()> {
            c.fill(r, Color::rgb(t.face));
            let l = self.level();
            for (i, item) in l.items.iter().enumerate().skip(start).take(self.capacity()) {
                let y = r.y + ((i - start) as u32 * ROW) as i32;
                if y >= r.y + r.h as i32 {
                    break;
                }
                let row = &item.row;
                let selected = i == l.cursor && row.enabled;
                if selected {
                    c.fill(Rect::new(r.x, y, r.w, ROW), Color::rgb(t.title))
                }
                if row.separator_before {
                    c.fill(Rect::new(r.x, y, r.w, 1), Color::rgb(t.shadow))
                }
                let mut label = format!("{}{}", if row.checked { "* " } else { "  " }, row.label);
                if row.submenu {
                    label.push_str("  >")
                }
                if let Some(k) = row.shortcut
                    && k.modifiers == mods::CTRL
                    && (4..=29).contains(&k.key)
                {
                    label.push_str(&format!("   Ctrl+{}", (b'A' + k.key as u8 - 4) as char))
                }
                let mut line = layout(&label)?;
                if line.width() > available {
                    let suffix = if row.submenu { "...  >" } else { "..." };
                    label.truncate(line.prefix(available.saturating_sub(layout(suffix)?.width())));
                    label.push_str(suffix);
                    line = layout(&label)?;
                }
                fonts
                    .draw(
                        c,
                        (r.x + 5, y + 4),
                        &line,
                        Color::rgb(if !row.enabled {
                            t.inactive_text
                        } else if selected {
                            t.title_text
                        } else {
                            t.ink
                        }),
                    )
                    .map_err(|_| sumi_ui::Error::Text)?;
            }
            for (area, _, label) in rail {
                c.with_clip(area, |c| -> Result<()> {
                    c.fill(area, Color::rgb(t.face));
                    c.outline(area, Color::rgb(t.shadow));
                    let line = layout(label)?;
                    let y = area.h.saturating_sub(line.height().div_ceil(scale.into())) / 2;
                    fonts
                        .draw(c, (area.x + 4, area.y + y as i32), &line, Color::rgb(t.ink))
                        .map_err(|_| sumi_ui::Error::Text)?;
                    Ok(())
                })?;
            }
            c.outline(r, Color::rgb(t.shadow));
            Ok(())
        })
    }
}
struct Router<'a> {
    scene: &'a Scene,
    item: Option<Id>,
    chosen: Option<(Id, Command)>,
}
impl Router<'_> {
    /// Whether a text takes this command itself. If it cannot, or if the app selects all in what is
    /// around it, the command goes on to that.
    fn reads(&self, id: Id, command: &Command) -> bool {
        let tree = &self.scene.tree;
        let views = &self.scene.controls.views;
        if views[&id].kind != Kind::Paragraph {
            return false;
        }
        let takes = |id: Id| {
            let view = views.get(&id);
            view.is_some_and(|v| v.actions.iter().any(|a| &a.command == command))
        };
        match command {
            Command::Copy => tree.selection(id).is_some(),
            Command::SelectAll => {
                let mut around = std::iter::successors(tree.parent(id), |id| tree.parent(*id));
                tree.is_selectable(id) && !around.any(takes)
            }
            _ => false,
        }
    }
}
impl Handler for Router<'_> {
    fn validate(&self, target: Target, command: &Command, _: &Argument) -> cmd::State {
        use Command::*;
        use cmd::State::*;
        let Target::Widget(_, id) = target else {
            return Unsupported;
        };
        let s = self.scene;
        let Some(v) = s.controls.views.get(&id) else {
            return Unsupported;
        };
        let own = v.actions.iter().find(|a| &a.command == command);
        let enabled = if v.table.is_some() && *command == SelectAll && own.is_none() {
            s.tree.has_rows(id)
        } else if v.field.is_some()
            && matches!(command, Undo | Redo | Copy | Cut | Paste | SelectAll)
        {
            match command {
                Copy => s.selection(id).is_some(),
                Cut => s.may_cut(id),
                Paste => !v.readonly && !s.clipboard.is_empty(),
                SelectAll => s.tree.value(id).is_some_and(|t| !t.is_empty()),
                Undo | Redo => {
                    !v.readonly
                        && s.history.get(&id).is_some_and(|h| {
                            if *command == Undo {
                                !h.undo.is_empty()
                            } else {
                                !h.redo.is_empty()
                            }
                        })
                }
                _ => false,
            }
        } else if own.is_none() && self.reads(id, command) {
            true
        } else if let Some(a) = own {
            // The one asked before can have taken the item away.
            (self.item.is_none() || !s.dirty.get()) && (a.enabled)(self.item)
        } else {
            return Unsupported;
        };
        if enabled { Enabled } else { Disabled }
    }
    fn perform(&mut self, target: Target, command: &Command, _: &Argument) -> Outcome {
        let Target::Widget(_, id) = target else {
            return Outcome::Failed;
        };
        self.chosen = Some((id, command.clone()));
        Outcome::Handled
    }
}
/// Stands for the `×` of any label in [`Scene::pressed_text`]. No element has this id.
const CROSS: Id = 0;

impl Scene {
    /// Only [`App::command`] takes a command that is [`exported`](Spec::exported), as a window
    /// alone does not know the methods of its app.
    pub fn register(&mut self, spec: Spec) -> StdResult<(), Reject> {
        if spec.action().is_some() {
            return Err(Reject::Invalid);
        }
        self.commands.add(spec)
    }
    /// `kinds` are those of the arguments of its action.
    pub(crate) fn register_exported(
        &mut self,
        spec: Spec,
        kinds: Vec<semantics::ArgumentKind>,
    ) -> StdResult<(), Reject> {
        let known = |(c, _): &(Command, _)| self.commands.get(c).and_then(Spec::action);
        // With other arguments than its action it cannot be described.
        if spec.note(&kinds, true).is_none()
            || self.exported.iter().any(|e| known(e) == spec.action())
        {
            return Err(Reject::Invalid);
        }
        let command = spec.command().clone();
        self.commands.add(spec)?;
        self.exported.push((command, kinds));
        Ok(())
    }
    /// The exported commands, for a description. What the person selected is in `subject`.
    pub(crate) fn notes(
        &self,
        names: &semantics::Names,
        subject: Option<Id>,
    ) -> Vec<semantics::CommandNote> {
        let possible = self.possible(names, subject);
        let notes = self.exported.iter().filter_map(|(command, kinds)| {
            let spec = self.commands.get(command)?;
            spec.note(
                kinds,
                possible.get(command).copied().flatten().unwrap_or(true),
            )
        });
        notes.collect()
    }
    /// Whether each exported command would do something now: for what is selected, or else for any
    /// view that takes it. None if no view takes it, as it is the app's own then. The focus has no
    /// say, as it may be in a private part, and neither has such a part or a password field.
    fn possible(
        &self,
        names: &semantics::Names,
        subject: Option<Id>,
    ) -> BTreeMap<&Command, Option<bool>> {
        let state = |command: &Command, id| {
            let spec = self.commands.get(command)?;
            let item = self.current_item(id);
            let router = Router {
                scene: self,
                item,
                chosen: None,
            };
            Some(self.context().state(spec, Origin::Context(id), &router))
        };
        // What is selected behind an open dialog is still told, but no command is for that now.
        let subject = subject.filter(|id| self.tree.active(*id));
        let mut all = BTreeMap::new();
        // Those that what is selected does not decide on.
        let mut open = BTreeSet::new();
        for (command, _) in &self.exported {
            let decided = match subject.and_then(|id| state(command, id)) {
                Some(cmd::State::Enabled) => Some(true),
                Some(cmd::State::Disabled) => Some(false),
                Some(cmd::State::Unsupported) | None => {
                    open.insert(command);
                    None
                }
            };
            all.insert(command, decided);
        }
        // Once over the views for all commands, as there can be many of both.
        for (&id, v) in &self.controls.views {
            if open.is_empty() {
                break;
            }
            if v.actions.is_empty() || !self.tree.tells(names, id) {
                continue;
            }
            for a in &v.actions {
                let Some(&command) = open.get(&a.command) else {
                    continue;
                };
                let yes = state(command, id) == Some(cmd::State::Enabled);
                all.insert(command, Some(yes));
                if yes {
                    open.remove(command);
                }
            }
        }
        all
    }
    fn context(&self) -> Context<'_> {
        Context {
            key: Some(Window {
                tree: &self.tree,
                id: 1,
                document: None,
                associated: None,
            }),
        }
    }
    fn resolve(&self, c: &Command, id: Id, item: Option<Id>) -> StdResult<Selection, Reject> {
        let spec = self.commands.get(c).ok_or(Reject::Unsupported)?;
        self.context().resolve(
            spec,
            Origin::Context(id),
            Argument::None,
            &Router {
                scene: self,
                item,
                chosen: None,
            },
        )
    }
    /// The same, but a paste on a text or a label is for the field to which letters go from there.
    fn resolve_from(&self, c: &Command, id: Id, item: Option<Id>) -> StdResult<Selection, Reject> {
        let own = self.resolve(c, id, item);
        let goes = *c == Command::Paste
            && self.focused() == Some(id)
            && own.as_ref().is_err_and(|e| *e == Reject::Unsupported)
            && !self.is_astray();
        // A password takes no paste, so the focus stays then.
        let field = self.field_to_type().filter(|id| {
            let view = &self.controls.views[id];
            goes && view.field.is_some()
        });
        field.map_or(own, |field| self.resolve(c, field, None))
    }
    fn execute(&mut self, selection: Selection, item: Option<Id>) -> StdResult<(), Reject> {
        use Command::*;
        if self.closed || self.dirty.get() {
            return Err(Reject::Stale);
        }
        let mut router = Router {
            scene: self,
            item,
            chosen: None,
        };
        selection.execute(&self.context(), &mut router)?;
        // Validation callbacks may invalidate a bound selection themselves.
        if self.dirty.get() {
            return Err(Reject::Stale);
        }
        let (id, command) = router.chosen.ok_or(Reject::Unsupported)?;
        if command == Paste && self.field_to_type() == Some(id) {
            self.go_to_type();
        }
        let v = &self.controls.views[&id];
        if let Some(b) = &v.field {
            match command {
                Copy | Cut => {
                    let copy = self.selection(id).ok_or(Reject::Disabled)?.to_owned();
                    if command == Cut {
                        self.edit(Edit::Delete).map_err(|_| Reject::Invalid)?;
                    }
                    self.clipboard = copy;
                    return Ok(());
                }
                SelectAll => return self.edit(Edit::SelectAll).map_err(|_| Reject::Invalid),
                Paste => {
                    let text = v.pasted(&self.clipboard).into_owned();
                    return self.edit(Edit::Insert(&text)).map_err(|_| Reject::Invalid);
                }
                Undo | Redo => {
                    let h = self.history.get_mut(&id).ok_or(Reject::Disabled)?;
                    let (from, to) = if command == Undo {
                        (&mut h.undo, &mut h.redo)
                    } else {
                        (&mut h.redo, &mut h.undo)
                    };
                    let value = from.pop().ok_or(Reject::Disabled)?;
                    self.tree
                        .set_value(id, &value)
                        .map_err(|_| Reject::Invalid)?;
                    to.push(b.get());
                    b.set(value);
                    return Ok(());
                }
                _ => (),
            }
        }
        let Some(a) = v.actions.iter().find(|a| a.command == command) else {
            if v.kind == Kind::Paragraph && command == Copy {
                self.clipboard = self.selection(id).ok_or(Reject::Disabled)?.to_owned();
                return Ok(());
            }
            // A table selects its rows itself, if the app does not, and so does a text.
            let done = command == SelectAll && (self.tree.select_text(id) || self.select_all(id));
            return done.then_some(()).ok_or(Reject::Unsupported);
        };
        (a.invoke)(item);
        Ok(())
    }
    fn current_item(&self, id: Id) -> Option<Id> {
        let v = self.controls.views.get(&id)?;
        if v.table.is_some() {
            return self.tree.picked_row(id);
        }
        v.tab.or_else(|| {
            v.selected
                .as_ref()?
                .get()
                .into_iter()
                .find(|key| v.rows.iter().any(|r| r.0 == *key))
        })
    }
    /// Whether a menu can be for this item: a selected row that is there now, or a tab. What the app
    /// did since the row was taken can have hidden it or selected others, and a command can also be
    /// for all that is selected.
    fn has_item(&self, id: Id, item: Id) -> bool {
        let Some(v) = self.controls.views.get(&id) else {
            return false;
        };
        let selected = |rows: &Binding<Vec<Id>>| rows.get().contains(&item);
        v.tab == Some(item)
            || self.tree.is_picked(id, item)
            || v.selected.as_ref().is_some_and(selected) && v.rows.iter().any(|r| r.0 == item)
    }
    /// Whether the selected text of a field can be cut. A line break could not be pasted into it
    /// again, so a text that has one can only be copied or deleted.
    pub(crate) fn may_cut(&self, id: Id) -> bool {
        !self.controls.views[&id].readonly
            && self
                .selection(id)
                .is_some_and(|text| !text.chars().any(char::is_control))
    }
    /// Shared entry point for shortcuts, the tool bar and the app's own code. The command works on
    /// the window as the input before it left it, so this makes the one that is due.
    pub fn invoke(&mut self, command: Command) -> StdResult<(), Reject> {
        // The next update gives the same error to the one who can act on it.
        self.renew().map_err(|_| Reject::Stale)?;
        use Command::*;
        // Without a time this is the app itself, and nobody types.
        if command == Paste && self.pressed.or(self.time).is_some() && self.is_astray() {
            return Err(Reject::Disabled);
        }
        // The menu of a field is about its text, and not about a label in it.
        if matches!(command, Undo | Redo | Cut | Copy | Paste | SelectAll) && self.is_label() {
            self.go_to_type();
        }
        // In a dialog that has only a text nothing can have the focus.
        let responder = self.focused().or(self.controls.dialog);
        let id = responder.ok_or(Reject::Unsupported)?;
        let item = self.current_item(id);
        let selection = self.resolve_from(&command, id, item)?;
        self.execute(selection, item)
    }
    pub fn shortcut(&mut self, k: Shortcut) -> StdResult<(), Reject> {
        let spec = self.commands.lookup(k).ok_or(Reject::Unsupported)?;
        self.invoke(spec.command().clone())
    }
    fn entries(
        &self,
        menu: &Menu,
        id: Id,
        item: Option<Id>,
        depth: usize,
        left: &mut usize,
    ) -> Vec<Item> {
        let mut rows = vec![];
        let mut separator = false;
        for entry in &menu.0 {
            if *left == 0 || depth > 4 {
                break;
            }
            *left -= 1;
            let (label, shortcut, checked, action, children) = match entry {
                Entry::Separator => {
                    separator = !rows.is_empty();
                    continue;
                }
                Entry::Item(c, checked) => {
                    let Some(spec) = self.commands.get(c) else {
                        continue;
                    };
                    (
                        spec.label().to_owned(),
                        spec.binding(),
                        *checked,
                        self.resolve_from(c, id, item).ok(),
                        vec![],
                    )
                }
                Entry::Group(label, sub) => {
                    if label.trim().is_empty() {
                        continue;
                    }
                    let children = self.entries(sub, id, item, depth + 1, left);
                    if children.is_empty() {
                        continue;
                    }
                    let label = sumi_ui::one_line(label).into_owned();
                    (label, None, false, None, children)
                }
            };
            rows.push(Item {
                row: MenuRow {
                    label,
                    shortcut,
                    checked,
                    enabled: action.is_some() || !children.is_empty(),
                    submenu: !children.is_empty(),
                    separator_before: separator,
                    focused: false,
                },
                action,
                children,
            });
            separator = false;
        }
        rows
    }
    /// Make the window that is due, if input just before in the same batch changed something. Input
    /// works on what the input before it left, and handlers and menus hold what the app had when
    /// their window was made.
    pub(crate) fn renew(&mut self) -> Result<()> {
        let (w, h, scale) = self.size;
        // Before the first update there is no size, and nothing to open.
        if w != 0 {
            // The next update still has to say that there is something to paint.
            self.redraw = self.update(w, h, scale)?
        }
        Ok(())
    }
    fn open(&mut self, id: Id, item: Option<Id>, anchor: (i32, i32)) -> bool {
        self.present(id, id, item, anchor)
    }
    fn present(&mut self, source: Id, id: Id, item: Option<Id>, anchor: (i32, i32)) -> bool {
        if self.closed || self.dirty.get() || item.is_some_and(|item| !self.has_item(id, item)) {
            return false;
        }
        let Some(menu) = self
            .controls
            .views
            .get(&source)
            .and_then(|v| v.menu.as_ref())
        else {
            return false;
        };
        let items = self.entries(menu, id, item, 1, &mut 128);
        if items.is_empty() || self.dirty.get() || self.size.0 == 0 || self.size.1 == 0 {
            return false;
        }
        self.tree.reset();
        self.tree.let_go();
        self.held = None;
        self.held_second = None;
        self.popup = Some(Popup {
            levels: vec![Level::new(items)],
            item,
            anchor,
            viewport: (self.size.0, self.size.1),
            pressed: None,
        });
        self.popup.as_mut().unwrap().reveal();
        self.redraw = true;
        true
    }
    pub fn keyboard_menu(&mut self) -> bool {
        if self.renew().is_err() {
            return false;
        }
        if self.is_label() {
            self.go_to_type();
        }
        let Some(id) = self.taker(|v| v.menu.is_some()) else {
            return false;
        };
        let Some(r) = self.tree.bounds(id) else {
            return false;
        };
        let x = if self.tree.value(id).is_some() {
            self.tree.caret_x(id, &self.env).unwrap_or(r.x)
        } else {
            r.x
        };
        self.open(id, self.current_item(id), (x, r.y + r.h as i32))
    }
    /// Submenu labels from the root to the parent of the current rows.
    pub fn menu_path(&self) -> Vec<&str> {
        let Some(p) = &self.popup else { return vec![] };
        p.levels[..p.levels.len() - 1]
            .iter()
            .map(|l| l.items[l.cursor].row.label.as_str())
            .collect()
    }
    pub fn menu_rows(&self) -> Vec<MenuRow> {
        let Some(p) = &self.popup else { return vec![] };
        let l = p.level();
        l.items
            .iter()
            .enumerate()
            .map(|(i, r)| MenuRow {
                focused: l.cursor == i,
                ..r.row.clone()
            })
            .collect()
    }
    pub fn dismiss(&mut self) {
        self.redraw |= self.popup.take().is_some()
    }
    pub fn menu_key(&mut self, key: MenuKey) -> StdResult<(), Reject> {
        use MenuKey::*;
        if self.dirty.get() {
            self.lose_menu();
            return Err(Reject::Stale);
        }
        let p = self.popup.as_mut().ok_or(Reject::Stale)?;
        self.redraw = true;
        p.pressed = None;
        let l = p.levels.last_mut().unwrap();
        if !matches!(key, Type(_)) {
            l.prefix.clear()
        }
        match key {
            Up => l.step(true),
            Down => l.step(false),
            Home => {
                l.cursor = l.items.len() - 1;
                l.step(false)
            }
            End => {
                l.cursor = 0;
                l.step(true)
            }
            Type(c) => {
                let matches = |i: &Item, prefix: &str| {
                    i.row.enabled && i.row.label.to_lowercase().starts_with(prefix)
                };
                if l.prefix.len() >= 64 {
                    l.prefix.clear();
                }
                l.prefix.extend(c.to_lowercase());
                if let Some(index) = l.items.iter().position(|i| matches(i, &l.prefix)) {
                    l.cursor = index;
                } else {
                    // Start a new search on a mismatch. Repeating an initial
                    // cycles matching rows when no longer prefix matches.
                    l.prefix.clear();
                    l.prefix.extend(c.to_lowercase());
                    if let Some(index) = (1..=l.items.len())
                        .map(|n| (l.cursor + n) % l.items.len())
                        .find(|&i| matches(&l.items[i], &l.prefix))
                    {
                        l.cursor = index;
                    } else {
                        l.prefix.clear();
                    }
                }
            }
            Left | Escape => {
                if p.levels.len() > 1 {
                    let child = p.levels.pop().unwrap();
                    let parent = p.levels.last_mut().unwrap();
                    parent.items[parent.cursor].children = child.items;
                } else if matches!(key, Escape) {
                    self.dismiss()
                }
            }
            Enter | Right => {
                let i = &mut l.items[l.cursor];
                if !i.row.enabled {
                    return Err(Reject::Disabled);
                }
                if i.row.submenu {
                    let children = std::mem::take(&mut i.children);
                    p.levels.push(Level::new(children));
                } else if matches!(key, Enter) {
                    let action = i.action.take().ok_or(Reject::Stale)?;
                    let item = p.item;
                    self.dismiss();
                    self.execute(action, item)?;
                }
            }
        }
        if let Some(p) = &mut self.popup {
            p.reveal()
        }
        Ok(())
    }
}
impl Scene {
    pub(crate) fn spot(&self, x: i32, y: i32) -> Option<Spot> {
        self.popup.as_ref()?.spot(x, y)
    }
    pub fn motion(&mut self, x: i32, y: i32) {
        if self.tree.dragging().is_some() {
            if self.renew().is_err() {
                return;
            }
            // What is in an area can change while its bar is held, and that goes on.
            let held = self.held.as_ref().filter(|held| self.there(&held.on));
            if held.is_some()
                && let Some(id) = self.tree.dragging()
            {
                self.tree.drag(x, y);
                self.store_share(id)
            } else {
                self.tree.let_go();
                self.held = None
            }
            return;
        }
        if let Some(id) = self.tree.marking() {
            if self.renew().is_err() {
                return;
            }
            let held = self.held.as_ref().filter(|held| self.there(&held.on));
            if held.is_some_and(|held| held.on.id == id) {
                self.tree.drag_text(x, y)
            } else {
                self.tree.unpress()
            }
        }
        let far = |held: &mut seen::Down| held.at.0.abs_diff(x) > 4 || held.at.1.abs_diff(y) > 4;
        self.held_second.take_if(far);
        if let Some(held) = &mut self.held
            && far(held)
        {
            held.one = false;
            self.pressed_text = None
        }
    }
    /// Whether this press on a text follows one at the same place so soon that it is for the word there.
    /// A third one is a first one again. Without a time each is one of its own.
    fn is_double_click(&mut self, id: Id, at: (i32, i32)) -> bool {
        const SOON: u64 = 500_000_000;
        let now = self.pressed.or(self.time);
        let last = self.pressed_text.take().zip(now);
        let twice = last.is_some_and(|((on, (x, y), time), now)| {
            let near = x.abs_diff(at.0) <= 4 && y.abs_diff(at.1) <= 4;
            on == id && near && now.checked_sub(time).is_some_and(|since| since <= SOON)
        });
        self.pressed_text = now.filter(|_| !twice).map(|now| (id, at, now));
        twice
    }
    /// Tell the app how its split is divided now.
    pub(super) fn store_share(&self, id: Id) {
        if let Some(share) = self.controls.views.get(&id).and_then(|v| v.share.as_ref())
            && let Some(now) = self.tree.share(id)
        {
            share.set(now)
        }
    }
    /// Turn the wheel at a point, down for positive lines. The innermost element there that can
    /// still move takes it. In an area with a `Paragraph` no line passes that is never whole in view, so
    /// it can go less far than that.
    pub fn wheel(&mut self, x: i32, y: i32, lines: i32) -> Result<()> {
        // An open menu has the pointer.
        if self.closed || self.popup.is_some() {
            return Ok(());
        }
        self.renew()?;
        self.tree.wheel(x, y, lines);
        Ok(())
    }
    pub fn pointer(&mut self, x: i32, y: i32, secondary: bool, down: bool) -> Result<()> {
        self.pointer_with(x, y, secondary, down, 0)
    }
    /// A button went down or up. `mods` are the modifier keys held meanwhile. In a table a click with
    /// one of them means something else.
    pub fn pointer_with(
        &mut self,
        x: i32,
        y: i32,
        secondary: bool,
        down: bool,
        mods: u16,
    ) -> Result<()> {
        self.place()?;
        let seen = self.look(x, y);
        self.button(&seen, secondary, down, mods)
    }
    /// Click an element, a row or the name of a column that [`describe`](Self::describe) gave, as the
    /// first mouse button does it: in the middle of what is in view of it. So it is for what is there
    /// now, and if the window has changed since, describe it again first. `mods` are the modifier
    /// keys held, see [`keys`]. Something out of sight cannot be clicked, which is an error.
    ///
    /// As with a real click, `Ok` does not mean that the element got it. A dialog in front or an open
    /// menu takes it, and in a closed window nothing does.
    ///
    /// ```
    /// use kami::{prelude::*, semantics::{Role, Surface}};
    ///
    /// let sent = State::new(false);
    /// let on = sent.clone();
    /// let mut scene = Scene::new(move |_| {
    ///     let on = on.clone();
    ///     Column::new((Text::new("Order 1042"), Button::new("Send", move || on.set(true))))
    /// });
    /// scene.update(300, 200, 1)?;
    /// let window = scene.describe(Surface { session: 1, generation: 1, window: 1 })?;
    /// let mut nodes = window.nodes.iter();
    /// let send = nodes.find(|n| n.role == Role::Button && n.label == "Send").unwrap();
    /// scene.click(send, 0)?;
    /// assert!(sent.get());
    /// # Ok::<(), kami::Error>(())
    /// ```
    pub fn click(&mut self, node: &semantics::Node, mods: u16) -> Result<()> {
        let r = node.bounds.ok_or(sumi_ui::Error::Inactive)?;
        let middle = |start: u32, size: u32| i32::try_from(start.saturating_add(size / 2));
        let (Ok(x), Ok(y)) = (middle(r.x, r.w), middle(r.y, r.h)) else {
            return Err(sumi_ui::Error::Invalid.into());
        };
        self.pointer_with(x, y, false, true, mods)?;
        self.pointer_with(x, y, false, false, mods)
    }
    /// A button went down or up at a point of the window that the person saw.
    pub(crate) fn button(
        &mut self,
        seen: &seen::Seen,
        secondary: bool,
        down: bool,
        mods: u16,
    ) -> Result<()> {
        if self.closed {
            return Ok(());
        }
        let (x, y) = seen.at;
        if down && !secondary {
            // If a bar is still held, its release was lost, and so if a text still is.
            self.tree.let_go();
            self.tree.unpress();
        }
        self.motion(x, y);
        if self.tree.dragging().is_some() {
            if !secondary {
                self.tree.release(x, y);
            }
            return Ok(());
        }
        self.renew()?;
        // A menu can have opened, closed or changed since. Then the release is for nothing too.
        if down && self.spot(x, y) != seen.menu {
            return Ok(());
        }
        if let Some(p) = &mut self.popup {
            let hit = p.hit(x, y);
            if down && hit.is_none() {
                self.dismiss();
                return Ok(());
            }
            if down {
                p.pressed = hit.map(|h| (h, secondary))
            } else if let Some((pressed, button)) = p.pressed.take()
                && button == secondary
                && hit == Some(pressed)
            {
                match pressed {
                    Hit::Row(i) => {
                        if p.level().items[i].row.enabled {
                            p.levels.last_mut().unwrap().cursor = i;
                            let _ = self.menu_key(MenuKey::Enter);
                        }
                    }
                    Hit::Back => {
                        let _ = self.menu_key(MenuKey::Left);
                    }
                    Hit::Earlier | Hit::Later => {
                        let capacity = p.capacity();
                        let l = p.levels.last_mut().unwrap();
                        let last = l.items.len().saturating_sub(capacity);
                        l.first = if pressed == Hit::Earlier {
                            l.first.saturating_sub(1)
                        } else {
                            (l.first + 1).min(last)
                        };
                        let end = (l.first + capacity).min(l.items.len());
                        let nearest = l.cursor.clamp(l.first, end - 1);
                        l.cursor = (l.first..end)
                            .filter(|&i| l.items[i].row.enabled)
                            .min_by_key(|&i| i.abs_diff(nearest))
                            .unwrap_or(nearest);
                        l.prefix.clear();
                        self.redraw = true;
                    }
                }
            }
            return Ok(());
        }
        if down
            && !secondary
            && let Some(on) = seen.on.as_ref().filter(|on| self.there(on))
        {
            self.chose(on.id)
        }
        if secondary {
            if down {
                self.held = None;
                self.tree.reset();
                // As with the first button: what is behind a dialog now, or gone, takes no press, even
                // if it is there again at the release.
                let on = seen.on.clone().filter(|on| self.there(on));
                self.held_second = self.hold(&on, seen);
                return Ok(());
            }
            let Some(held) = self.held_second.take() else {
                return Ok(());
            };
            if !seen.is_on(&held.on) || !self.there(&held.on) {
                return Ok(());
            }
            let on = &held.on.unnamed();
            let id = on.id;
            let v = &self.controls.views[&id];
            if v.menu.is_none() {
                return Ok(());
            }
            let mut item = v.tab;
            if v.field.is_some() {
                seen.caret(&mut self.tree, id, true, &self.env)?
            }
            if let Some(on) = seen.letter.as_ref().filter(|_| self.tree.is_selectable(id)) {
                self.tree.menu_on_text(id, on)?
            }
            if let Some(b) = &v.selected {
                // Keys go on from this row too.
                let Some(row) = held.row.filter(|row| self.tree.choose_row(id, *row)) else {
                    return Ok(());
                };
                item = Some(row);
                if !b.get().contains(&row) {
                    b.set(vec![row]);
                    self.renew()?;
                    if !self.there(on) {
                        return Ok(());
                    }
                }
            }
            if self.controls.views[&id].table.is_some() {
                // None on the name of a column or below the last row.
                let Some(InTable::Row(row)) = held.spot else {
                    return Ok(());
                };
                if !self.select_for_menu(id, row) {
                    return Ok(());
                }
                item = Some(row);
                self.renew()?;
                if !self.there(on) {
                    return Ok(());
                }
            }
            if let Some(handler) = &self.controls.views[&id].context_point {
                handler(seen.within.0, seen.within.1);
                // What a drawing shows need not be in a `State`.
                self.redraw = true;
                self.renew()?;
                if !self.there(on) {
                    return Ok(());
                }
            }
            // Most elements only open a menu.
            if self.focused() == Some(id) {
                self.chose(id)
            }
            self.open(id, item, (x, y));
        } else if down {
            self.held_second = None;
            self.held = None;
            // If something still looks pressed, its release was lost.
            self.tree.unpress();
            if let Some(bar) = &seen.bar {
                if self.there(bar) && self.tree.bar_at(x, y) == Some(bar.id) {
                    self.tree.press_bar(x, y);
                    self.held = self.hold(&seen.bar, seen)
                }
                return Ok(());
            }
            let Some(on) = seen.on.as_ref().filter(|on| self.there(on)) else {
                self.tree.reset();
                return Ok(());
            };
            let id = on.id;
            // A click on the menu bar can come before anything has the focus. Otherwise its
            // commands, like those of a tool bar, are for what has it.
            if self.controls.views[&id].kind == Kind::MenuItem && self.focused().is_none() {
                self.tree.focus(id)?
            }
            // After a click on the `×` of a label something else is under the pointer, such as the next
            // label. The second press of a double click is not for that.
            let was_cross = self.pressed_text.is_some_and(|(on, ..)| on == CROSS);
            if was_cross && self.is_double_click(CROSS, seen.at) {
                self.tree.reset();
                return Ok(());
            }
            if was_cross {
                self.pressed_text = None
            }
            if self.controls.views[&id].kind == Kind::Remove {
                self.is_double_click(CROSS, seen.at);
            }
            self.held = self.hold(&seen.on, seen);
            let view = &self.controls.views[&id];
            if view.bar || view.toolbar.is_some() {
                return Ok(());
            }
            let (before, from) = (self.focused(), self.focused_key());
            self.tree.press_on(id, x, y);
            if let Some(handler) = &view.point_handler {
                handler(seen.within.0, seen.within.1);
                self.redraw = true;
            }
            if self.focused() == Some(id) || self.focused() != before {
                self.focus_unseen(from)
            }
            if matches!(view.kind, Kind::Field | Kind::Secret) {
                seen.caret(&mut self.tree, id, false, &self.env)?
            }
            if let Some(on) = &seen.letter {
                let twice = self.is_double_click(id, seen.at);
                self.tree.press_text(id, on, mods & keys::SHIFT != 0, twice)
            }
            if let Some(held) = &self.held
                && let Some(InTable::Row(row)) = held.spot
            {
                // The handler above can have changed the rows.
                if self.dirty.get() {
                    self.renew()?;
                    if !self.there(&on.clone().unnamed()) {
                        return Ok(());
                    }
                }
                let one = self.press_row(id, row, mods);
                self.held.as_mut().unwrap().one = one
            }
        } else if let Some(held) = self.held.take() {
            let id = held.on.id;
            if !self.ends(&held, seen) || !self.holds(&held) {
                self.tree.reset();
                return Ok(());
            }
            let v = &self.controls.views[&id];
            if v.bar || v.toolbar.is_some() {
                let Some(responder) = held.responder else {
                    return Ok(());
                };
                if let Some(command) = v.toolbar.clone() {
                    let _ = self.invoke(command);
                } else if let Some(r) = self.tree.bounds(id) {
                    let item = self.current_item(responder);
                    self.present(id, responder, item, (r.x, r.y + r.h as i32));
                }
            } else {
                if self.tree.release_on(Some(id), x, y).is_some() {
                    // The label goes, and the person goes back to the text by that.
                    if v.kind == Kind::Remove
                        && let Some(field) = self.tree.field_of(id)
                    {
                        self.tree.focus(field)?
                    }
                    if let Some(action) = &v.click {
                        action();
                        self.clicked = self.dirty.get()
                    }
                    if let (Some(b), Some(row)) = (&v.selected, self.tree.chosen(id)) {
                        b.set(vec![row])
                    }
                }
                match held.spot {
                    Some(InTable::Column(column)) => self.sort(id, column),
                    Some(InTable::Row(row)) if held.one => self.select_one(id, row),
                    _ => {}
                }
            }
        }
        Ok(())
    }
}
