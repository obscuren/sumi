#![cfg_attr(target_os = "sumi", feature(sumi_ext))]
//! Declarative, UI-thread owned windows for Sumi.
mod chips;
pub use chips::Chip;
pub mod document;
pub use document::DocumentApp;
mod describe;
pub use describe::Selected;
pub mod keys;
mod menu;
mod runtime;
mod secrets;
mod seen;
mod state;
mod tables;
mod view;
pub use menu::{Menu, MenuKey, MenuRow};
pub use runtime::line::Line;
pub use runtime::sheet::{At, Sheet};
pub use runtime::{
    App, Background, CloseReply, Export, ExportRequest, Pieces, Reader, WindowRequest,
};
pub use state::{Binding, State};
use std::{
    borrow::Cow,
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    rc::Rc,
    sync::Arc,
    time::Duration,
};
pub use sumi_exchange::wire::{ReadError, WindowRow};
pub use sumi_gfx::{Canvas, Color, Format, Rect, appearance::Snapshot as Environment};
use sumi_gfx::{appearance::Appearance, text::Text as Fonts};
use sumi_ui::Tone;
pub use sumi_ui::table::Column as TableColumn;
pub use sumi_ui::{
    Direction, Edit, Ground, Id, Status, Style,
    command::{Command, Reject, Schema, Shortcut, Spec},
    semantics,
    semantics::{Drawn, Effect, Item, Thing},
};
use sumi_ui::{Keys, Kind, Node, Tree};
pub use view::*;
/// What an app gives a [`Table`], and what it gets back.
pub mod table {
    pub use sumi_ui::table::{Amount, COLUMNS, Picked, RowData, Rows, Sort, Version};
}
/// What is asked with [`Reader::find`], and what comes back.
pub mod find {
    pub use sumi_exchange::find::{
        By, COLUMNS, Cell, FILTERS, Filter, Found, FoundColumn, PAGE, Query, ROWS, Refused, Test,
        Total, VALUE, Value,
    };
}
use table::{Picked, Rows, Sort};
pub mod prelude {
    pub use crate::{
        App, At, Binding, Button, Checkbox, Chip, Column, Command, Dialog, Direction, DocumentApp,
        Drawing, Edit, FileTree, Ground, Match, Menu, MenuBar, MenuKey, Paragraph, Password,
        Progress, Radio, Rich, Row, Scene, Scroll, Split, State, Status, StatusBar, Style, Tab,
        Table, TableColumn, Text, TextEditor, View,
    };
}
#[derive(Debug)]
pub enum Error {
    Control(sumi_ui::Error),
    Platform(i32),
    NoWindow,
    Host,
}
impl From<sumi_ui::Error> for Error {
    fn from(e: sumi_ui::Error) -> Self {
        Self::Control(e)
    }
}
impl From<i32> for Error {
    fn from(e: i32) -> Self {
        Self::Platform(e)
    }
}
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Default)]
struct History {
    undo: Vec<String>,
    redo: Vec<String>,
}
#[derive(Default)]
struct Controls {
    views: BTreeMap<Id, View>,
    paths: BTreeMap<(Id, bool, u64), Id>,
    /// The last dialog in the window. All input is for that one.
    dialog: Option<Id>,
}
impl Controls {
    fn add(
        &mut self,
        commands: &sumi_ui::command::Commands,
        old: &Controls,
        tree: &mut Tree,
        next: &mut Id,
        (parent, index): (Id, usize),
        mut v: View,
    ) -> Result<()> {
        // No element has the id 0.
        let around = if v.once { 0 } else { parent };
        let path = (around, v.key.is_some(), v.key.unwrap_or(index as u64));
        if self.paths.contains_key(&path) {
            return Err(sumi_ui::Error::Identity.into());
        }
        let id = if let Some(&id) = old
            .paths
            .get(&path)
            .filter(|id| v.compatible(&old.views[id]))
        {
            id
        } else {
            *next = next.checked_add(1).ok_or(sumi_ui::Error::Limit)?;
            *next
        };
        self.paths.insert(path, id);
        if let Some(command) = &v.toolbar {
            v.label = commands
                .get(command)
                .ok_or(sumi_ui::Error::Invalid)?
                .label()
                .to_owned();
        }
        if v.kind == Kind::Dialog {
            self.dialog = Some(id)
        }
        let kind = match &v.share {
            Some(share) => Kind::Split(share.get().min(1000)),
            None => v.kind,
        };
        let mut node = Node::new(id, kind);
        if let Some(text) = &v.text {
            node = node.text(text.clone()).large(v.large)
        }
        if let Some(spans) = &v.spans {
            node = node.spans(spans.clone())
        }
        tree.add(
            parent,
            node.interactive_canvas(v.interactive_canvas())
                .private(v.private)
                // The app takes the presses on it.
                .selects(v.point_handler.is_none())
                .quiet(v.quiet)
                .arrow(v.quiet && v.bar)
                .beside(v.beside.as_deref())
                .hint(&v.hint)
                .ground(v.ground)
                .tone(v.tone)
                .min(v.least.0, v.least.1)
                .acts(v.click.is_some())
                .checked(v.checked)
                .group(v.group)
                .default_button(v.default_button)
                .pressed(v.latched)
                .tab(v.tab.map(|_| v.checked))
                .progress(v.progress)
                .version(v.version)
                .label(&v.label)
                .grow(v.grow)
                .follow_end(v.follow_end)
                .padding(v.padding),
        )?;
        if let Some(b) = &v.field {
            tree.set_value(id, &b.get())?;
            // Else the app would get back only what is shown of it.
            v.readonly |= tree.is_cut(id)
        }
        if let Some(selection) = &v.selected {
            tree.items(
                id,
                &v.rows
                    .iter()
                    .map(|(i, l)| (*i, l.as_str()))
                    .collect::<Vec<_>>(),
            )?;
            tree.highlight(id, &selection.get())?;
        }
        if let Some(t) = &v.table {
            let (mut columns, rows) = (t.columns.clone(), t.rows.clone());
            for column in &mut columns {
                // Else the name could be pressed, and nobody would hear of it.
                column.sorts &= t.by.is_some() || t.on_sort.is_some()
            }
            tree.table(id, columns, rows, t.picked.get(), t.sort)?;
        }
        for (i, child) in std::mem::take(&mut v.children).into_iter().enumerate() {
            self.add(commands, old, tree, next, (id, i), child)?;
        }
        self.views.insert(id, v);
        Ok(())
    }
    /// A text that can be selected has a menu to copy it. If the app has a menu around it, that one
    /// stays the only one.
    fn give_menus(&mut self, tree: &Tree) {
        let around = |id: &Id| std::iter::successors(tree.parent(*id), |id| tree.parent(*id));
        let has_menu = |id: Id| self.views.get(&id).is_some_and(|v| v.menu.is_some());
        let without = |(id, v): &(&Id, &View)| {
            v.kind == Kind::Paragraph
                && v.menu.is_none()
                && v.context_point.is_none()
                && tree.is_selectable(**id)
                && !around(id).any(has_menu)
        };
        let texts: Vec<Id> = self
            .views
            .iter()
            .filter(without)
            .map(|(id, _)| *id)
            .collect();
        for id in texts {
            self.views.get_mut(&id).unwrap().menu = Some(Menu::default().reading())
        }
    }
    /// The first element with [`autofocus`](View::autofocus) that is one of `these`.
    fn wants_focus(&self, tree: &Tree, these: impl Fn(Id) -> bool) -> Option<Id> {
        let wants = |(id, v): &(&Id, &View)| v.autofocus && tree.active(**id) && these(**id);
        self.views.iter().find(wants).map(|(id, _)| *id)
    }
    /// The element that gets the focus if the app has not asked for it, and what `had` it cannot have it
    /// any more. None if something else has it that is as good.
    fn next_focus(&self, tree: &Tree, hands: &secrets::Hands, had: Option<Id>) -> Option<Id> {
        let now = tree.focused();
        let password = hands.password(tree).filter(|_| now.is_none() || now != had);
        let any = || self.wants_focus(tree, |_| now.is_none());
        password.or_else(any).filter(|id| now != Some(*id))
    }
    /// Returns whether it took the focus.
    fn give_focus(&self, tree: &mut Tree, id: Id) -> Result<bool> {
        match tree.move_focus(id) {
            // It has nothing to scroll or to divide yet. It asks again at each rebuild, so the view
            // must not follow.
            Err(_) if matches!(self.views[&id].kind, Kind::Scroll | Kind::Split(_)) => Ok(false),
            focused => {
                focused?;
                tree.reveal(id);
                Ok(true)
            }
        }
    }
}
/// Move this ticket to a worker and deliver it with the result on the UI thread.
pub struct Work(Arc<()>);
/// Each dialog that is open, and where the keys went before it.
type Behind = Vec<(Id, Keys)>;
pub struct Scene {
    title: Option<String>,
    title_changed: bool,
    build: Box<dyn Fn(&Environment) -> View>,
    env: Rc<Environment>,
    dirty: Rc<Cell<bool>>,
    controls: Controls,
    tree: Tree,
    next: Id,
    names: semantics::Names,
    size: (u32, u32, u8),
    fonts: Fonts,
    generation: Arc<()>,
    closed: bool,
    history: BTreeMap<Id, History>,
    clipboard: String,
    commands: sumi_ui::command::Commands,
    /// The commands that are described, in the order of the app, with the kinds of the arguments
    /// of their actions.
    exported: Vec<(Command, Vec<semantics::ArgumentKind>)>,
    /// What was logged and is still wrong, so that it is not logged each time.
    mistakes: BTreeSet<String>,
    #[cfg(test)]
    logged: Vec<String>,
    popup: Option<menu::Popup>,
    redraw: bool,
    /// The letters or the space between the elements can be new since the last layout.
    other_letters: bool,
    /// What the first mouse button went down on, and the second one.
    held: Option<seen::Down>,
    held_second: Option<seen::Down>,
    /// Where and when the last press on a text or on the `×` of a label ([`menu::CROSS`]) was, for a double
    /// click.
    pressed_text: Option<(Id, (i32, i32), u64)>,
    /// A click on what has the focus has just changed what the window shows. The next update is the one
    /// that shows what became of it, and then this is over.
    clicked: bool,
    /// Of each element with a version that is whole in view: this version, and since when, in
    /// nanoseconds.
    since: BTreeMap<Id, (u64, u64)>,
    /// When the input was made that is handled now.
    pressed: Option<u64>,
    /// See [`set_time`](Self::set_time).
    time: Option<u64>,
    /// The dialogs that are open, and what had the focus before each of them.
    behind: Behind,
    /// The window that is due only follows text that was typed in a field. The field has that text
    /// already, see [`renew_to_type`](Self::renew_to_type).
    typed: bool,
    /// The password for which the person types. It can be gone, see [`secrets`].
    hands: secrets::Hands,
    /// Who had the dead key whose letter has not come yet.
    #[cfg(any(test, target_os = "sumi"))]
    accent: Option<runtime::TextOwner>,
    #[cfg(any(test, target_os = "sumi"))]
    /// The last paste that got no text, and whether the person can know.
    lost: Option<sumi_window::strip::Seen>,
    #[cfg(any(test, target_os = "sumi"))]
    strip: sumi_window::strip::Strip<Rect>,
    /// The keys whose press was left out: behind a lost paste, or when the app was ready to end. Their
    /// repeats are left out too, however late they come, until the key is pressed anew or the window has a
    /// new focus.
    #[cfg(any(test, target_os = "sumi"))]
    out: Vec<u16>,
}
impl Scene {
    pub fn new(build: impl Fn(&Environment) -> View + 'static) -> Self {
        Self {
            title: None,
            title_changed: false,
            build: Box::new(build),
            env: Appearance::new(1).snapshot(),
            dirty: Rc::new(Cell::new(true)),
            controls: Controls::default(),
            tree: Tree::new(1, Kind::Column).unwrap(),
            next: 1,
            names: semantics::Names::default(),
            size: (0, 0, 1),
            fonts: Fonts::default(),
            generation: Arc::new(()),
            closed: false,
            history: BTreeMap::new(),
            clipboard: String::new(),
            commands: menu::defaults(),
            exported: Vec::new(),
            mistakes: BTreeSet::new(),
            #[cfg(test)]
            logged: Vec::new(),
            popup: None,
            redraw: false,
            other_letters: false,
            held: None,
            held_second: None,
            pressed_text: None,
            clicked: false,
            since: BTreeMap::new(),
            pressed: None,
            time: None,
            behind: Vec::new(),
            typed: false,
            hands: Default::default(),
            #[cfg(any(test, target_os = "sumi"))]
            accent: None,
            #[cfg(any(test, target_os = "sumi"))]
            lost: None,
            #[cfg(any(test, target_os = "sumi"))]
            strip: Default::default(),
            #[cfg(any(test, target_os = "sumi"))]
            out: Vec::new(),
        }
    }
    /// Last caption requested by the root view, if any.
    pub fn window_title(&self) -> Option<&str> {
        self.title.as_deref()
    }
    pub fn work(&self) -> Work {
        Work(self.generation.clone())
    }
    pub fn complete(&self, work: Work, apply: impl FnOnce()) -> bool {
        if self.closed || !Arc::ptr_eq(&self.generation, &work.0) {
            return false;
        }
        apply();
        true
    }
    /// Consume the password and clear its field. There is no copyable binding.
    pub fn take_secret(&mut self, id: Id) -> Result<String> {
        Ok(self.tree.take_secret(id)?)
    }
    fn clear_passwords(&mut self) {
        for (&id, v) in &self.controls.views {
            if v.kind == Kind::Secret {
                let _ = self.tree.take_secret(id);
            }
        }
    }
    pub fn change_document(&mut self) {
        self.clear_passwords();
        self.generation = Arc::new(());
        self.cancel();
        self.history.clear();
        self.dirty.set(true)
    }
    pub fn close(&mut self) {
        self.clear_passwords();
        self.closed = true;
        self.cancel();
        self.dirty = Rc::new(Cell::new(false))
    }
    pub fn environment(&mut self, env: Rc<Environment>) {
        // What the person has scrolled so far was with the old letters.
        let _ = self.place();
        self.env = env;
        self.other_letters = true;
        self.dirty.set(true)
    }
    pub fn update(&mut self, w: u32, h: u32, scale: u8) -> Result<bool> {
        let mut changed = false;
        // Whoever hears of the focus can change the window by that, and the next key is for what it is
        // then. That can move the focus once more, and an app could go on like that.
        for _ in 0..8 {
            let (focused, menu) = (self.tree.focused(), self.popup.is_some());
            let unasked = Unasked {
                from: self.focused_key(),
                clicked: std::mem::take(&mut self.clicked),
            };
            changed |= self.renew_rows(w, h, scale)?;
            // Nothing in here is what the person does.
            let moved = self.focused() != focused || menu && self.popup.is_none();
            if !(moved && self.focus_unasked(unasked) && self.dirty.get()) {
                break;
            }
        }
        Ok(changed)
    }
    fn renew_rows(&mut self, w: u32, h: u32, scale: u8) -> Result<bool> {
        // Without a new window the tables have the rows that they had.
        let rebuild = self.dirty.get();
        let changed = self.make(w, h, scale)?;
        if !(changed && rebuild) {
            return Ok(changed);
        }
        // The app may show what is selected, so it makes its window again. That can take away more
        // rows, as those of a folder that is not selected any more. An app could go on like that.
        for _ in 0..8 {
            if !self.drop_gone_rows() {
                return Ok(true);
            }
            self.make(w, h, scale)?;
        }
        // No handler may get what is gone. The tables do not show it anyway, so a window that still
        // had some counts as made: else it would be due for ever, and no command or menu goes in
        // one that is due.
        if self.drop_gone_rows() {
            self.dirty.set(false)
        }
        Ok(true)
    }
    fn make(&mut self, w: u32, h: u32, scale: u8) -> Result<bool> {
        if self.closed {
            return Ok(false);
        }
        let rebuild = self.dirty.get();
        let focused = self.tree.focused();
        self.hands.before(&self.tree, &self.controls);
        let (mut asked, mut opened) = (None, false);
        // The person can have scrolled since the last layout.
        self.place()?;
        // What has the focus stays in view if it gets another place, but only if it was in view. A
        // person who has scrolled away from it reads something else.
        let in_view = focused.filter(|id| self.tree.is_revealed(*id));
        let other_look = std::mem::take(&mut self.other_letters) || self.size != (w, h, scale);
        if rebuild {
            let dirty = Rc::new(Cell::new(false));
            let mut controls = Controls::default();
            let mut tree = Tree::new(1, Kind::Column)?;
            let mut title = None;
            state::track(&dirty, || {
                let mut root = (self.build)(&self.env);
                title = root.window_title.take();
                controls.add(
                    &self.commands,
                    &self.controls,
                    &mut tree,
                    &mut self.next,
                    (1, 0),
                    root,
                )
            })?;
            controls.give_menus(&tree);
            tree.retain_controls(&self.tree);
            for (&id, v) in &controls.views {
                let before = self.controls.views.get(&id);
                if before.is_some_and(|its| its.select != v.select) {
                    tree.select_field(id)
                }
            }
            for (&id, _) in controls.views.iter().filter(|(_, v)| v.table.is_some()) {
                tables::show_picked(&mut tree, &self.tree, id)
            }
            for (&id, v) in &controls.views {
                if v.share.is_none()
                    && let Some(share) = self.tree.share(id)
                {
                    tree.split(id, share)?
                }
            }
            tree.adopt(&mut self.tree);
            for (&id, v) in &controls.views {
                if v.kind == Kind::Secret && v.key.is_some() {
                    tree.retain_secret(&self.tree, id);
                }
            }
            let (behind, had) = self.open_dialog(&mut tree, &controls)?;
            let was = |dialog| self.behind.iter().any(|(id, _)| *id == dialog);
            opened = controls.dialog.is_some_and(|dialog| !was(dialog));
            tree.layout(w, h, scale, &self.env)?;
            if let Some(id) = in_view.filter(|id| tree.focused() == Some(*id))
                && (other_look || tree.parent(id) != self.tree.parent(id))
            {
                tree.keep_revealed(id);
                tree.layout(w, h, scale, &self.env)?
            }
            asked = controls.wants_focus(&tree, |id| {
                self.controls
                    .views
                    .get(&id)
                    .is_none_or(|old| !old.autofocus)
            });
            let next = asked.or_else(|| controls.next_focus(&tree, &self.hands, had));
            if let Some(id) = next {
                if controls.give_focus(&mut tree, id)? {
                    tree.layout(w, h, scale, &self.env)?
                }
            } else if self.controls.views.is_empty()
                && let Some((&id, _)) = controls
                    .views
                    .iter()
                    .find(|(id, v)| v.interactive_canvas() && tree.active(**id))
            {
                tree.focus(id)?;
            }
            // The keys are for the dialog from the start.
            if controls.dialog.is_some()
                && tree.focused().is_none()
                && tree.traverse(false).is_some()
            {
                tree.layout(w, h, scale, &self.env)?
            }
            // A rebind may retire an editor even when the caller reused a key.
            if self
                .controls
                .views
                .iter()
                .any(|(id, v)| v.field.is_some() && !controls.views.contains_key(id))
            {
                self.generation = Arc::new(());
            }
            self.history
                .retain(|&id, _| tree.value(id).is_some() && tree.value(id) == self.tree.value(id));
            self.tree = tree;
            self.behind = behind;
            if title.is_some() && self.title != title {
                self.title = title;
                self.title_changed = true;
            }
            self.controls = controls;
            self.dirty = dirty;
            self.typed = false;
            self.popup = None;
            self.end_lost_click();
        } else {
            self.tree.layout(w, h, scale, &self.env)?;
            if let Some(id) = in_view.filter(|_| other_look) {
                self.tree.keep_revealed(id);
                self.tree.layout(w, h, scale, &self.env)?
            }
            // An area that shows all it has by now has lost the focus. The keys need a place to go.
            if focused.is_some()
                && let Some(id) = self.controls.next_focus(&self.tree, &self.hands, focused)
                && self.controls.give_focus(&mut self.tree, id)?
            {
                self.tree.layout(w, h, scale, &self.env)?
            }
            if self.size != (w, h, scale) {
                self.interrupt();
            }
        }
        self.size = (w, h, scale);
        self.hands.after(&self.tree, &self.controls, asked, opened);
        // The app may have moved the focus.
        #[cfg(any(test, target_os = "sumi"))]
        self.keep_accent(runtime::TextOwner::of(self));
        let damage = self.tree.take_damage().is_some();
        #[cfg(any(test, target_os = "sumi"))]
        {
            self.redraw |= self.strip.changed()
        }
        Ok(std::mem::take(&mut self.redraw) || rebuild || damage)
    }
    /// See [`View::on_unasked_focus`]. Returns whether somebody was told.
    fn focus_unasked(&self, unasked: Unasked) -> bool {
        let view = self.focused().map(|id| &self.controls.views[&id]);
        let handler = view.and_then(|v| v.unasked.as_ref());
        handler.inspect(|handler| handler(unasked)).is_some()
    }
    fn focused_key(&self) -> Option<Id> {
        self.controls.views.get(&self.focused()?)?.key
    }
    /// Close the menu, if one is open, though the person has not done that.
    fn lose_menu(&mut self) {
        if self.popup.is_some() {
            self.dismiss();
            let from = self.focused_key();
            self.focus_unasked(Unasked {
                from,
                clicked: false,
            });
        }
    }
    /// Open the dialog of a new window, if there is one, and give the focus back to what had it
    /// before a dialog that is gone. Returns what `behind` is then, and what should have the focus.
    fn open_dialog(&self, tree: &mut Tree, controls: &Controls) -> Result<(Behind, Option<Id>)> {
        let mut behind = self.behind.clone();
        let open = behind
            .iter()
            .position(|(id, _)| Some(*id) == controls.dialog);
        let still = |(id, _): &&(Id, Keys)| controls.views.contains_key(id);
        let stay = open.map_or_else(|| behind.iter().take_while(still).count(), |at| at + 1);
        // What had the focus before the first of those that are gone.
        let gone = behind.get(stay).map(|(_, keys)| *keys);
        behind.truncate(stay);
        if let Some(id) = controls.dialog
            && open.is_none()
        {
            behind.push((id, gone.unwrap_or(self.tree.keys())))
        }
        tree.modal(controls.dialog)?;
        // It may be gone, behind this dialog, or something now that does not take the focus.
        let had = gone.map_or(self.tree.focused(), |keys| keys.focused());
        if let Some(keys) = gone {
            tree.give_back(keys)
        }
        Ok((behind, had))
    }
    pub fn paint(&mut self, c: &mut Canvas<'_>, active: bool) -> Result<()> {
        self.tree
            .paint(c, &mut self.fonts, &self.env, active, |id, r, c| {
                if let Some(draw) = &self.controls.views[&id].draw {
                    draw(r, c)
                }
            })?;
        if let Some(menu) = &self.popup {
            menu.paint(c, &mut self.fonts, &self.env)?
        }
        #[cfg(any(test, target_os = "sumi"))]
        self.paint_strip(c)?;
        if let Some(now) = self.time {
            self.seen_at(self.time);
            self.hands.picture_sent();
            self.hands.picture_ended(true, now)
        }
        Ok(())
    }
    /// Says what time it is, from any beginning, to a scene that no desktop shows. What is painted from
    /// now on is on the screen at this time, and what is pressed is pressed then.
    /// [`only_after_seeing`](View::only_after_seeing) needs it, and so does what is typed after a
    /// [`Password`] went away. In a window the desktop says it.
    pub fn set_time(&mut self, now: Duration) {
        self.time = Some(u64::try_from(now.as_nanos()).unwrap_or(u64::MAX))
    }
    /// What measuring and laying out took since the last call.
    pub fn take_work(&mut self) -> sumi_ui::Work {
        self.tree.take_work()
    }
    pub fn tree(&self) -> &Tree {
        &self.tree
    }
    pub fn id(&self, key: Id) -> Option<Id> {
        self.controls
            .views
            .iter()
            .find(|(_, v)| v.key == Some(key))
            .map(|(&id, _)| id)
    }
    /// Give an element the focus, and scroll it into view. It counts as a click of the person there.
    pub fn focus(&mut self, id: Id) -> Result<()> {
        self.renew()?;
        self.dismiss();
        self.tree.focus(id)?;
        self.tree.reveal(id);
        self.chose(id);
        Ok(())
    }
    /// Lay out again after something scrolled. Input that comes before the next picture needs to
    /// know where the elements are now.
    fn place(&mut self) -> Result<()> {
        let (w, h, scale) = self.size;
        // Before the first update there is no size, and nothing to place.
        if !self.closed && w != 0 {
            self.tree.layout(w, h, scale, &self.env)?
        }
        Ok(())
    }
    /// As [`renew`](Self::renew), but a window for each letter is much work. The field has what was
    /// typed, so more typing in it goes without, unless a handler of the app gets that.
    fn renew_to_type(&mut self, handler: impl Fn(&View) -> bool) -> Result<()> {
        let handled = |id| handler(&self.controls.views[&id]);
        if self.typed && !self.focused().is_some_and(handled) {
            return Ok(());
        }
        self.renew()
    }
    pub fn focused(&self) -> Option<Id> {
        self.tree.focused()
    }
    /// Who gets what a person types or does with keys: what has the focus, or if that is a text
    /// without a use for it, the area around it that would have the focus if nobody could select in
    /// a text. For a label it is its field.
    fn taker(&self, takes: impl Fn(&View) -> bool) -> Option<Id> {
        let id = self.focused()?;
        let views = &self.controls.views;
        let around = match views[&id].kind {
            _ if takes(&views[&id]) => None,
            Kind::Paragraph => self.tree.area_around(id),
            _ => self.tree.field_of(id),
        };
        Some(around.filter(|id| takes(&views[id])).unwrap_or(id))
    }
    /// What is selected in a [`TextEditor`] or a [`Paragraph`].
    pub fn selection(&self, id: Id) -> Option<&str> {
        self.tree.selection(id)
    }
    pub fn edit(&mut self, e: Edit<'_>) -> Result<()> {
        if self.closed {
            return Err(Error::NoWindow);
        }
        self.renew_to_type(|_| false)?;
        self.dismiss();
        let id = self.focused().ok_or(sumi_ui::Error::Inactive)?;
        let v = &self.controls.views[&id];

        if v.readonly && !matches!(e, Edit::Move(..) | Edit::SelectAll) {
            return Err(sumi_ui::Error::Inactive.into());
        }
        if v.kind == Kind::Secret {
            return Ok(self.tree.edit(e)?);
        }
        let binding = v.field.as_ref().ok_or(sumi_ui::Error::Invalid)?;
        let before = binding.get();
        if self.tree.value(id) != Some(&before) {
            return Err(sumi_ui::Error::Inactive.into());
        }
        self.tree.edit(e)?;
        let after = self.tree.value(id).unwrap();
        if before != after {
            let h = self.history.entry(id).or_default();
            if h.undo.len() >= 64 {
                h.undo.remove(0);
            }
            h.undo.push(before);
            h.redo.clear();
            self.typed = true;
            binding.set(after.to_owned());
        }
        Ok(())
    }
    pub fn cancel(&mut self) {
        // The release may go to another window.
        self.tree.let_go();
        #[cfg(any(test, target_os = "sumi"))]
        self.keep_accent(runtime::TextOwner::Nobody);
        if !self.closed {
            self.lose_menu()
        }
        self.interrupt()
    }
    /// A held scroll bar or divider goes on.
    fn interrupt(&mut self) {
        self.dismiss();
        if self.tree.dragging().is_none() {
            self.held = None
        }
        self.held_second = None;
        self.tree.reset()
    }
}

#[test]
fn root_title_sanitizes_and_only_changed_captions_need_delivery() {
    let mut scene =
        Scene::new(|_| Text::new("x").window_title(format!("a\n\u{202e}{}", "é".repeat(100))));
    scene.update(300, 200, 1).unwrap();
    assert_eq!(
        scene.window_title().unwrap(),
        format!("a{}", "é".repeat(63))
    );
    assert!(scene.title_changed);
    scene.title_changed = false;
    scene.change_document();
    scene.update(300, 200, 1).unwrap();
    assert!(!scene.title_changed);
}
