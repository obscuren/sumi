//! Workspace membership and focus history. The packed scene holds only
//! mapped layers on the selected desktop. Parked windows retain their last
//! image and own no input until selected again.
use super::*;
use crate::{
    layers::How,
    menu::{self, Menu},
    policy::{Bounds, Output, Room},
    state::Geometry,
};
use std::collections::{BTreeMap, BTreeSet};
use sumi_proto::{
    input::KEY,
    screen::{ScreenInput, mods},
    window::{FULLSCREEN, MAXIMIZED, NORMAL, SNAP_LEFT, SNAP_RIGHT, desktop::SHEET},
};
mod manage;
mod room;
mod sheet;
mod view;
use room::{bounds, framed, output_of};
pub use sheet::Asked;
pub(super) enum Command {
    Place(u8),
    FrameMenu,
    MoveNext,
    Select(u16, bool),
}
impl Command {
    pub(super) const MINIMIZE: Self = Self::Select(0x10, false);
}
#[derive(Clone, Copy)]
struct Entry {
    id: u64,
    desktop: u8,
    minimized: bool,
    prior: u8,
    /// Its place in the full desktop, also while there is room at the top. If
    /// the person moved it since, `Spaces::settle` brings this up to date.
    normal: Geometry,
    /// What `windowd` last showed for it, and in which room. Only a layer that
    /// differs from this was changed by the person.
    shown: Geometry,
    room: Room,
    /// How far an edge of the desktop pushed a dialog up from its place below its window.
    pushed: i32,
    parked: Option<Layer>,
    /// A frame has shown it.
    seen: bool,
    /// The count of `Spaces::raises` when it last opened or came to the front.
    raised: u64,
}
pub(super) struct Spaces {
    current: u8,
    count: u8,
    // Least recent at the front. Each surface occurs exactly once.
    history: Vec<Entry>,
    raises: u64,
    consumed: [u64; 4],
    pub room: Room,
    /// The height of the open sheet. Over a fullscreen window it takes no room.
    sheet_top: u32,
    /// The room at the top that was asked for. There can be less.
    wish: u32,
    sheet: Option<sheet::Sheet>,
    /// Counts the times that windows had to move for a room.
    changes: u32,
    /// Children without a picture: how far below their parent, and at which count.
    made: BTreeMap<u64, (u32, u32)>,
    /// Windows with a new place that their client does not know yet.
    pub moved: BTreeSet<u64>,
    /// Pop-ups and tooltips that have to go.
    pub dismissed: BTreeSet<u64>,
    /// A command picked a window or a desktop.
    pub picked: bool,
    /// The same, and some window can have the keys by it. `Desk::keep_hold`
    /// takes this.
    pub chose: bool,
    /// A window went fullscreen. `Desk::reflow` takes this.
    pub filled: bool,
    /// A menu, or Escape in a popup, sent this surface away.
    pub closed: Option<u64>,
}
impl Default for Spaces {
    fn default() -> Self {
        Self {
            current: 1,
            room: Room::default(),
            sheet_top: 0,
            wish: 0,
            sheet: None,
            changes: 0,
            made: BTreeMap::new(),
            moved: BTreeSet::new(),
            dismissed: BTreeSet::new(),
            count: 4,
            history: Vec::new(),
            raises: 0,
            consumed: [0; 4],
            picked: false,
            chose: false,
            filled: false,
            closed: None,
        }
    }
}
impl Spaces {
    pub(super) fn rows(&self, scene: &Scene) -> Vec<(Layer, u8, bool)> {
        let mut rows = Vec::new();
        for w in &self.history {
            if let Some(l) = w.parked {
                rows.push((l, w.desktop, w.minimized))
            }
        }
        for l in scene.layers.iter() {
            if let Some(w) = self.history.iter().find(|w| w.id == l.image.surface) {
                rows.push((*l, w.desktop, w.minimized))
            }
        }
        rows
    }
    pub fn reset(&mut self) {
        self.consumed = [0; 4];
    }
    /// Whether the switcher has anything to choose from.
    pub fn any_window(&self) -> bool {
        self.history
            .iter()
            .any(|e| e.normal.relative.is_none() && e.normal.role == 0)
    }
    pub fn child(&self, id: u64) -> Option<u64> {
        self.history
            .iter()
            .find(|e| e.normal.relative.is_some_and(|r| r.parent == id))
            .map(|e| e.id)
    }
    /// The modal dialog of this window, or the window.
    pub(super) fn key_of(&self, id: u64) -> u64 {
        let modal = |w: &&Entry| {
            let r = w.normal.relative;
            r.is_some_and(|r| r.parent == id && r.modal)
        };
        self.history.iter().find(modal).map_or(id, |w| w.id)
    }
    pub(super) fn is_panel(&self, id: u64) -> bool {
        self.position(id)
            .is_some_and(|i| self.history[i].normal.role == sumi_proto::window::desktop::PANEL)
    }
    /// Brings a window to the front, with its desktop, also a minimised one.
    /// Answers with the surface that has the keys then: it, or its modal dialog.
    pub(super) fn bring(&mut self, s: &mut Scene, id: u64) -> Option<u64> {
        let desktop = self.history[self.position(id)?].desktop;
        let key = self.key_of(id);
        self.current = desktop;
        for w in &mut self.history {
            if w.normal.owner(w.id) == id {
                w.minimized = false
            }
        }
        self.touch(key);
        self.rebuild(s);
        s.layers.raise(key);
        Some(key)
    }
    pub(super) fn root(&self, id: u64) -> u64 {
        self.history
            .iter()
            .find(|e| e.id == id)
            .map_or(id, |e| e.normal.owner(id))
    }
    pub fn forget(&mut self, id: u64) {
        self.forget_sheet(id);
        self.history.retain(|w| w.id != id);
        self.made.remove(&id);
        self.moved.remove(&id);
        self.dismissed.remove(&id);
    }
    pub fn mapped(
        &mut self,
        mut layer: Layer,
        scene: &mut Scene,
        how: How,
    ) -> Result<bool, Status> {
        let id = layer.image.surface;
        if matches!(
            layer.image.geometry.role,
            sumi_proto::window::desktop::PANEL | sumi_proto::window::desktop::TRAY
        ) && self
            .history
            .iter()
            .any(|w| w.id != id && w.normal.role == layer.image.geometry.role)
        {
            return Err(sumi_proto::BUSY);
        }
        if let Some(i) = self.position(id) {
            // A picture never moves a window: it can be older than the place.
            // The renderer cuts it or fills what is left.
            if let Some(old) = self.layer(scene, id)
                && matches!(layer.image.geometry.role, 0 | SHEET)
            {
                let g = std::mem::replace(&mut layer.image.geometry, old.image.geometry);
                // One that was drawn in another form says nothing about this one.
                if (g.role, old.image.geometry.role) == (0, 0)
                    && (g.bare, g.mask) != (old.image.geometry.bare, old.image.geometry.mask)
                {
                    self.reshape(&mut layer, g);
                }
            }
            if self.history[i].parked.is_some() {
                self.history[i].parked = Some(layer);
                return Ok(false);
            }
            return scene.layers.set(layer, how);
        }
        if self.history.len() >= layers::CAPACITY {
            return Err(sumi_proto::NO_SPACE);
        }
        let g = layer.image.geometry;
        self.filled |= g.role == 0 && g.mode == FULLSCREEN;
        // Its parent can be out of sight since its client asked for it: the sheet
        // has closed, or the window was minimised.
        let mut hidden = None;
        if let Some(r) = g.relative {
            let i = self.position(r.parent).ok_or(BAD_MESSAGE)?;
            let parent = &self.history[i];
            if parent.normal.relative.is_some() || self.child(r.parent).is_some() {
                return Err(BAD_MESSAGE);
            }
            if !self.present(parent) {
                hidden = Some((i, parent.desktop, parent.minimized));
            }
        }
        self.raises += 1;
        let mut entry = Entry {
            id,
            desktop: self.current,
            minimized: false,
            prior: NORMAL,
            normal: g,
            shown: g,
            // None yet: the next `show` gives it its place in the room.
            room: Room::default(),
            pushed: 0,
            parked: None,
            seen: false,
            raised: self.raises,
        };
        if g.relative.is_some() {
            self.first_place(&mut entry, &mut layer, scene);
        } else if g.role == 0
            && let Some((place, prior)) = self.first_form(id)
        {
            (entry.normal, entry.prior) = (place, prior);
        }
        if let Some((i, desktop, minimized)) = hidden {
            // It waits with its parent. A pop-up would come back at no use.
            (entry.desktop, entry.minimized) = (desktop, minimized);
            entry.parked = Some(layer);
            if room::is_popup(&g) {
                self.dismissed.insert(id);
            }
            self.history.insert(i + 1, entry);
            return Ok(false);
        }
        // A closed sheet is out of sight from its first picture on.
        let present = self.present(&entry);
        if present {
            scene.layers.set(layer, how)?;
        } else {
            entry.parked = Some(layer);
        }
        self.history.push(entry);
        Ok(present)
    }
    /// This window came to the front, with its child.
    pub fn touch(&mut self, id: u64) {
        self.raises += 1;
        let raises = self.raises;
        self.stay(id, |w| w.raised = raises);
    }
    /// It stays in front of one that came by itself.
    pub fn keep_front(&mut self, id: u64) {
        self.stay(id, |_| {});
    }
    fn stay(&mut self, id: u64, mark: impl Fn(&mut Entry)) {
        let root = self.root(id);
        let child = self.child(root);
        for target in [Some(root), child].into_iter().flatten() {
            if let Some(i) = self.history.iter().position(|w| w.id == target) {
                let mut w = self.history.remove(i);
                mark(&mut w);
                self.history.push(w);
            }
        }
    }
    /// When this window last opened or came to the front, counted.
    pub fn raised(&self, id: u64) -> u64 {
        self.position(id).map_or(0, |i| self.history[i].raised)
    }
    pub fn raises(&self) -> u64 {
        self.raises
    }
    fn rebuild(&mut self, s: &mut Scene) {
        // Park all first so a cross-desktop switch never needs an extra slot.
        for layer in s.layers.iter() {
            let w = self
                .history
                .iter_mut()
                .find(|w| w.id == layer.image.surface)
                .unwrap();
            w.parked = Some(*layer);
        }
        let coming = std::mem::take(&mut s.layers).coming;
        let present: Vec<bool> = self.history.iter().map(|w| self.present(w)).collect();
        for (w, present) in self.history.iter_mut().zip(present) {
            if present {
                let layer = w.parked.take().unwrap();
                let how = if coming.contains(&Some(w.id)) {
                    How::Waits
                } else {
                    How::Front
                };
                s.layers
                    .set(layer, how)
                    .expect("membership bounded by layer capacity");
            }
        }
        s.focused = s.layers.top().is_some();
        self.show(s);
    }
    fn move_family(&mut self, front: Option<u64>, desktop: u8) {
        for w in &mut self.history {
            if Some(w.normal.owner(w.id)) == front {
                w.desktop = desktop;
            }
        }
    }
    fn select(&mut self, key: u16, shift: bool, front: Option<u64>) {
        let front = front.map(|id| self.root(id));
        match (key, shift) {
            (0x1e..=0x21, _) => {
                let n = (key - 0x1d) as u8;
                if n > self.count {
                    return;
                }
                if shift {
                    self.move_family(front, n);
                } else {
                    self.current = n;
                }
            }
            (0x4f, true) => self.current = self.current % self.count + 1,
            (0x50, true) => self.current = (self.current + self.count - 2) % self.count + 1,
            (0x10, false) => {
                for w in self
                    .history
                    .iter_mut()
                    .filter(|w| Some(w.normal.owner(w.id)) == front)
                {
                    w.minimized = true;
                }
            }
            (0x2b, false) => {
                if let Some(w) = self.history.iter_mut().rev().find(|w| {
                    w.normal.relative.is_none() && w.normal.role == 0 && Some(w.id) != front
                }) {
                    self.current = w.desktop;
                    let id = w.id;
                    for w in self
                        .history
                        .iter_mut()
                        .filter(|w| w.normal.owner(w.id) == id)
                    {
                        w.minimized = false;
                    }
                    self.touch(id);
                }
            }
            _ => {}
        }
    }
    /// Whether this window can go to another place on this screen.
    fn places(g: &Geometry, (w, h): (u32, u32)) -> bool {
        g.role == 0 && g.policy && (168..=1920).contains(&w) && (132..=1200).contains(&h)
    }
    /// The menu of a window, with a row for all that changes something now.
    fn menu(&self, layer: &Layer, l: &AttachedDesktop, anchor: Option<(u32, u32)>) -> Menu {
        let g = &layer.image.geometry;
        let other = |mode| Self::places(g, (l.width, l.height)) && g.mode != mode;
        let offered = |key| match key {
            menu::RESTORE => other(NORMAL),
            menu::MAXIMISE => other(MAXIMIZED),
            menu::FULL_SCREEN => other(FULLSCREEN),
            menu::NEXT_WORKSPACE => self.count > 1,
            _ => true,
        };
        let id = layer.image.surface;
        Menu::new(id, l, self.room.bottom, anchor, offered)
    }
    fn place(&mut self, layer: &mut Layer, l: &AttachedDesktop, mode: u8) -> Option<Geometry> {
        let g = layer.image.geometry;
        let output = (l.width, l.height);
        if !Self::places(&g, output) || (matches!(mode, SNAP_LEFT | SNAP_RIGHT) && l.width < 336) {
            return None;
        }
        let room = Room {
            output,
            ..self.room
        };
        let i = self.position(layer.image.surface)?;
        self.settle(i, g, None);
        let w = &mut self.history[i];
        let mode = if mode == FULLSCREEN {
            if g.mode == FULLSCREEN {
                w.prior
            } else {
                w.prior = g.mode;
                self.filled = true;
                FULLSCREEN
            }
        } else {
            mode
        };
        if mode == NORMAL {
            w.normal = framed(
                g,
                output_of(room, 0).place(bounds(&w.normal), NORMAL),
                NORMAL,
            );
        }
        let (g, _) = self.fit(&self.history[i], room, Geometry { mode, ..g }, None);
        let w = &mut self.history[i];
        (w.shown, w.room) = (g, room);
        layer.image.geometry = g;
        Some(g)
    }
    /// These windows are on the screen.
    pub(super) fn see(&mut self, shown: &layers::Stack) {
        for w in self.history.iter_mut().filter(|w| !w.seen) {
            w.seen = shown.visible(w.id);
        }
    }
    /// Whether a frame has shown this window. What Super+Space brings, and the
    /// launcher, hear of their keys at once.
    pub(super) fn was_seen(&self, id: u64) -> bool {
        self.position(id)
            .is_some_and(|i| self.history[i].seen || self.history[i].normal.role != 0)
    }
    /// Whether the press of this key was for windowd itself, and it is still down.
    pub(super) fn consumed(&self, code: u16) -> bool {
        let word = self.consumed.get(code as usize / 64);
        word.is_some_and(|w| w & (1 << (code % 64)) != 0)
    }
    pub(super) fn consume(&mut self, code: u16) {
        self.consumed[code as usize / 64] |= 1u64 << (code % 64);
    }
    pub fn shortcut(
        &mut self,
        s: &mut Scene,
        l: &AttachedDesktop,
        e: &ScreenInput,
        grab: &mut Grab,
        out: &mut Vec<(u64, Routing)>,
    ) -> bool {
        if e.kind != KEY {
            let Some(menu) = s.menu.as_mut() else {
                return false;
            };
            let choice = match (e.kind, e.code, e.value) {
                (REL, 0 | 1, _) => {
                    menu.point(s.x, s.y);
                    None
                }
                (BUTTON, 1, 1) => menu.button(s.x, s.y, true),
                (BUTTON, _, 1) => Some(0),
                (BUTTON, 1..=3, 0) => {
                    s.buttons &= !(1 << (e.code - 1));
                    if e.code == 1 {
                        menu.button(s.x, s.y, false)
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if let Some(choice) = choice {
                self.menu_action(s, l, choice, grab, out);
            }
            return true;
        }
        if e.code >= 256 {
            return s.menu.is_some();
        }
        let word = &mut self.consumed[e.code as usize / 64];
        let bit = 1u64 << (e.code % 64);
        if *word & bit != 0 {
            if e.value == 0 {
                *word &= !bit;
            }
            return true;
        }
        if let Some(menu) = s.menu.as_mut() {
            if e.value != 1 {
                return true;
            }
            *word |= bit;
            if let Some(choice) = menu.choose(e.code) {
                self.menu_action(s, l, choice, grab, out);
            }
            return true;
        }
        if e.value == 1
            && e.code == 0x29
            && e.mods == 0
            && let Some(layer) = s.layers.top()
            && layer
                .image
                .geometry
                .relative
                .is_some_and(|r| r.role == sumi_proto::window::POPUP)
        {
            *word |= bit;
            self.closed = Some(layer.image.surface);
            out.push((
                layer.image.surface,
                Routing {
                    actions: vec![Action::Dismiss],
                    ..Default::default()
                },
            ));
            return true;
        }
        if e.value != 1 || e.mods & !mods::SHIFT != mods::SUPER {
            return false;
        }
        if e.code == 0x29 && e.mods == mods::SUPER {
            *word |= bit;
            if let Some(layer) = s.layers.top()
                && !self.in_sheet(layer.image.surface)
            {
                let id = layer.image.surface;
                if matches!(grab, Grab::Client(_)) {
                    out.push((
                        id,
                        Routing {
                            actions: vec![Action::Focus(false), Action::Focus(true)],
                            ..Default::default()
                        },
                    ));
                }
                *grab = Grab::None;
                s.menu = Some(self.menu(layer, l, None));
            }
            return true;
        }
        if matches!(e.code, 0x28 | 0x2c) && e.mods == mods::SUPER {
            *word |= bit;
            return true;
        }
        let shift = e.mods & mods::SHIFT != 0;
        let command = match (e.code, shift) {
            (0x50, false) => Command::Place(SNAP_LEFT),
            (0x4f, false) => Command::Place(SNAP_RIGHT),
            (0x52, false) => Command::Place(MAXIMIZED),
            (0x51, false) => Command::Place(NORMAL),
            (9, true) => Command::Place(FULLSCREEN),
            (0x1e..=0x21, _) | (0x4f | 0x50, true) | (0x10 | 0x2b, false) => {
                Command::Select(e.code, shift)
            }
            _ => return false,
        };
        *word |= bit;
        self.apply(s, l, command, None, grab, out);
        true
    }

    fn menu_action(
        &mut self,
        s: &mut Scene,
        l: &AttachedDesktop,
        choice: u16,
        grab: &mut Grab,
        out: &mut Vec<(u64, Routing)>,
    ) {
        let Some(menu) = s.menu.take() else {
            return;
        };
        let id = menu.id;
        if s.layers.top().map(|layer| layer.image.surface) != Some(id) {
            return;
        }
        let command = match choice {
            6 | 0x1b => {
                self.closed = Some(id);
                out.push((
                    id,
                    Routing {
                        actions: vec![if choice == 6 {
                            Action::Close
                        } else {
                            Action::Dismiss
                        }],
                        ..Default::default()
                    },
                ));
                return;
            }
            0x11 => Command::MINIMIZE,
            menu::FULL_SCREEN => Command::Place(FULLSCREEN),
            menu::RESTORE => Command::Place(NORMAL),
            menu::MAXIMISE => Command::Place(MAXIMIZED),
            menu::NEXT_WORKSPACE => Command::MoveNext,
            _ => return,
        };
        self.apply(s, l, command, Some(id), grab, out);
    }

    pub(super) fn apply(
        &mut self,
        s: &mut Scene,
        l: &AttachedDesktop,
        command: Command,
        menu_target: Option<u64>,
        grab: &mut Grab,
        out: &mut Vec<(u64, Routing)>,
    ) {
        let key = |s: &Scene| {
            s.layers
                .top()
                .filter(|_| s.focused)
                .map(|w| w.image.surface)
        };
        let old = key(s);
        // A keyboard menu can target the top layer without giving it focus.
        let target = menu_target.or(old);
        let changes = !matches!(command, Command::Select(0x2b | 0x4f | 0x50, _))
            && !matches!(command, Command::Select(0x1e..=0x21, false));
        if changes && target.is_some_and(|id| self.in_sheet(id)) {
            return;
        }
        let captured = matches!(grab, Grab::Client(_));
        *grab = Grab::None;
        let picked = matches!(command, Command::MoveNext | Command::Select(..));
        self.picked |= picked;
        self.chose |= picked && (!changes || target.is_some());
        match command {
            Command::MoveNext => {
                self.move_family(
                    target.map(|id| self.root(id)),
                    self.current % self.count + 1,
                );
                self.rebuild(s);
            }
            Command::FrameMenu => {
                if target.is_some()
                    && let Some(layer) = s.layers.top()
                {
                    s.menu = Some(self.menu(layer, l, Some((s.x, s.y))));
                }
            }
            Command::Place(mode) => {
                if let Some(id) = target
                    && let Some(layer) = s.layers.top_mut()
                    && let Some(g) = self.place(layer, l, mode)
                {
                    out.push((
                        id,
                        Routing {
                            geometry: Some(g),
                            ..Default::default()
                        },
                    ));
                }
            }
            Command::Select(code, shift) => {
                self.select(code, shift, target);
                self.rebuild(s);
            }
        }
        let new = key(s);
        if old != new || captured {
            for (id, on) in [(old, false), (new, true)] {
                if let Some(id) = id {
                    out.push((
                        id,
                        Routing {
                            actions: vec![Action::Focus(on)],
                            ..Default::default()
                        },
                    ));
                }
            }
        }
    }
}
impl Desk {
    pub fn desktop_count(&self) -> u8 {
        self.spaces.count
    }
    pub fn desktop(&self) -> u8 {
        self.spaces.current
    }
    pub fn set_desktops(&mut self, count: u8) -> Result<(), Status> {
        if !(1..=16).contains(&count) {
            return Err(BAD_MESSAGE);
        }
        self.reset_grab();
        self.spaces.count = count;
        self.spaces.current = self.spaces.current.min(count);
        for w in &mut self.spaces.history {
            w.desktop = w.desktop.min(count);
        }
        if let Some(s) = &mut self.scene {
            self.grab = Grab::None;
            self.spaces.rebuild(s);
        }
        Ok(())
    }
}

impl Desk {
    fn check_request(&self, l: &AttachedDesktop) -> Result<(), Status> {
        if self.suspended || !self.current.as_ref().is_some_and(|s| s.enabled) {
            return Err(sumi_proto::UNAVAILABLE);
        }
        if self.pointer.capture.is_some()
            || !matches!(self.grab, Grab::None)
            || self.menu_open()
            || self.controls.picking()
        {
            return Err(sumi_proto::BUSY);
        }
        if !(168..=sumi_proto::window::MAX_WIDTH).contains(&l.width)
            || !(132..=sumi_proto::window::MAX_HEIGHT).contains(&l.height)
        {
            return Err(sumi_proto::UNSUPPORTED);
        }
        Ok(())
    }
    pub fn initial_fullscreen(
        &self,
        l: &AttachedDesktop,
        mut normal: Geometry,
    ) -> Result<Geometry, Status> {
        self.check_request(l)?;
        if self.front().is_some() || !normal.policy || normal.relative.is_some() || normal.role != 0
        {
            return Err(sumi_proto::UNAVAILABLE);
        }
        normal.mode = FULLSCREEN;
        normal.content = sumi_proto::screen::Rect {
            x: 0,
            y: 0,
            w: l.width,
            h: l.height,
        };
        Ok(normal)
    }
    pub fn remember_normal(&mut self, id: u64, normal: Geometry) {
        if let Some(w) = self.spaces.history.iter_mut().find(|w| w.id == id) {
            w.normal = normal;
        }
    }
    pub fn request_fullscreen(
        &mut self,
        l: &AttachedDesktop,
        id: u64,
        enabled: bool,
    ) -> Result<Geometry, Status> {
        self.check_request(l)?;
        // A program can ask before its first frame, if nobody else has the keys.
        if self.keys() != Some(id) {
            return Err(sumi_proto::UNAVAILABLE);
        }
        let layer = self
            .scene
            .as_mut()
            .and_then(|s| s.layers.top_mut())
            .ok_or(sumi_proto::UNAVAILABLE)?;
        let g = layer.image.geometry;
        if !g.policy || g.relative.is_some() || g.role != 0 {
            return Err(sumi_proto::UNSUPPORTED);
        }
        if (g.mode == FULLSCREEN) == enabled {
            return Ok(g);
        }
        self.spaces
            .place(layer, l, FULLSCREEN)
            .ok_or(sumi_proto::UNAVAILABLE)
    }
}

impl Desk {
    /// Only root windows may contribute an automatic geometry record.
    pub fn saved(&self, id: u64) -> Option<crate::restore::Saved> {
        if let Some(form) = self.spaces.saved_form(id) {
            return form;
        }
        let e = self
            .spaces
            .history
            .iter()
            .find(|e| e.id == id && e.normal.relative.is_none())?;
        let layer = e.parked.as_ref().or_else(|| {
            self.scene
                .as_ref()?
                .layers
                .iter()
                .find(|l| l.image.surface == id)
        })?;
        let g = layer.image.geometry;
        // Never what is shown while there is room at the top.
        let r = self.spaces.full(e, g, None).outer();
        Some(crate::restore::Saved {
            output: 1,
            normal: Bounds {
                x: r.x.try_into().ok()?,
                y: r.y.try_into().ok()?,
                w: r.w,
                h: r.h,
            },
            mode: g.mode,
            prior: e.prior,
            desktop: e.desktop,
            minimized: e.minimized,
        })
    }
    pub fn restore_membership(&mut self, id: u64, p: crate::restore::Placement) {
        let Some(w) = self
            .spaces
            .history
            .iter_mut()
            .find(|e| e.id == id && e.normal.relative.is_none())
        else {
            return;
        };
        if let Some(n) = p.geometry(w.normal, true) {
            w.normal = n;
        }
        w.prior = p.prior;
        w.minimized = p.minimized;
        w.desktop = p.desktop.min(self.spaces.count);
        if let Some(s) = self.scene.as_mut() {
            self.spaces.rebuild(s);
        }
    }
}

// Keep the full backing store in bounds, including rows hidden after filtering.
pub(crate) fn chooser_y(launcher: bool, height: u32, buffer: u32, visible: u32) -> u32 {
    let y = if launcher {
        (height * 11 + 30) / 60
    } else {
        height.saturating_sub(visible) / 2
    };
    y.min(height.saturating_sub(buffer))
}

impl Desk {
    /// Resolve at first publication so concurrently created roots see one another.
    pub(crate) fn cascade(&self, l: &AttachedDesktop, g: &mut Geometry) {
        if g.role != 0 || g.relative.is_some() || g.mode != NORMAL || g.bare {
            return;
        }
        let base = g.outer();
        let bottom = l.height.saturating_sub(self.spaces.room.bottom);
        let y = base.y.min(bottom.saturating_sub(base.h));
        g.content.y = y + 28;
        let Some(scene) = self.scene.as_ref() else {
            return;
        };
        for step in 0..=layers::CAPACITY as u32 {
            let nx = base.x + step * 32;
            let ny = (y + step * 32).min(bottom.saturating_sub(base.h));
            if nx + base.w > l.width || ny + base.h > bottom {
                break;
            }
            // In the numbers of the full desktop, as those of the new window are.
            if !scene.layers.iter().any(|w| {
                let other = w.image.geometry;
                let b = self.spaces.full_place(w, l);
                other.role == 0 && other.relative.is_none() && (b.x, b.y) == (nx as i32, ny as i32)
            }) {
                g.content.x = nx + 4;
                g.content.y = ny + 28;
                break;
            }
        }
    }
}
