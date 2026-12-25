//! Desktop compositor. Keep image contents separate from visible history:
//! a leased writer may lag the display by more than one submission.
use sumi_graphics::present::{Frame, MAX_SLOTS, Outcome, Pool};
#[cfg(any(test, target_os = "sumi"))]
pub mod budget;
pub mod buffers;
mod caption;
#[cfg(target_os = "sumi")]
pub mod client;
mod controls;
mod damage;
mod drag;
#[cfg(any(test, target_os = "sumi"))]
mod edit_timing;
mod kept;
pub mod keyboard;
mod keys;
mod layers;
mod menu;
#[cfg(feature = "desktop-tests")]
pub mod mode;
pub mod observe;
pub mod pace;
mod plane;
mod pointer;
mod spaces;
pub use spaces::Asked;
mod start;
pub use start::Reset;
mod watch;
#[cfg(feature = "desktop-tests")]
pub mod workload;
use layers::{Content, How, Layer, Store};
pub mod family;
pub mod interaction;
pub mod policy;
pub mod restore;
use controls::Did;
use interaction::{Action, Grab, Routing};
use keys::{Choice, Verdict};
#[cfg(any(test, target_os = "sumi"))]
pub mod leaving;
#[cfg(any(test, target_os = "sumi"))]
mod outbox;
#[cfg(any(test, target_os = "sumi"))]
mod owed;
mod render;
pub mod seen;
pub mod sheet;
pub mod slide;
pub mod state;
use render::Scene;
use sumi_proto::input::{BUTTON, REL};
#[cfg(feature = "desktop-tests")]
use sumi_proto::screen::Rect;
use sumi_proto::window::{AttachedDesktop, SeatDamage, SeatInput, SeatShown, SeatState, desktop};
use sumi_proto::{BAD_MESSAGE, Status};

/// The seat includes every physical scanline. Console geometry is independent.
pub const MAX_PAGES: u64 =
    (sumi_proto::window::MAX_WIDTH as u64 * sumi_proto::window::MAX_HEIGHT as u64 * 4)
        .div_ceil(4096);
pub fn mapping_len(layout: &AttachedDesktop) -> Option<u64> {
    let bytes =
        sumi_graphics::image::packed_bytes(layout.width, layout.height, layout.stride).ok()?;
    (bytes <= MAX_PAGES * 4096).then_some(bytes)
}

#[derive(Default)]
pub struct Desk {
    grab: Grab,
    drag: Option<drag::Drag>,
    drag_notes: Vec<drag::Note>,
    pointer: pointer::Pointer,
    plane: plane::Plane,
    held: [u64; 4],
    controls: controls::Controls,
    spaces: spaces::Spaces,
    motion: slide::Motion,
    /// False: the desktop jumps.
    slides: bool,
    current: Option<SeatState>,
    frames: Pool<Scene>,
    contents: [Option<Scene>; MAX_SLOTS],
    presented: Option<Scene>,
    /// The number of that, or of a later one from an old epoch.
    shown: u64,
    /// The window in front there, whether the frame before had another one, and when this
    /// one first came on the screen.
    front: Option<keys::Owner>,
    front_new: bool,
    front_since: u64,
    /// How often a window had opened or come to the front when that frame was painted.
    raises: u64,
    /// The window in front and that count for the frames on their way, by number. The window
    /// can be gone when they show.
    fronts: std::collections::BTreeMap<u64, (Option<keys::Owner>, u64)>,
    scene: Option<Scene>,
    suspended: bool,
    store: Store,
    appearance: Option<(u64, u64)>,
    placements: std::collections::BTreeMap<u64, state::Geometry>,
    close_requests: std::collections::BTreeSet<u64>,
    resets: std::collections::BTreeMap<u64, Reset>,
    owners: std::collections::BTreeMap<u64, observe::Owner>,
    #[cfg(feature = "desktop-tests")]
    pub fixture: Vec<u32>,
    #[cfg(feature = "desktop-tests")]
    pub force_full: bool,
}

impl Desk {
    pub fn retained_pixels(&self, id: u64) -> usize {
        self.store.get(&id).map_or(0, |s| s.pixels.len())
    }
    pub fn menu_open(&self) -> bool {
        self.scene.as_ref().is_some_and(|s| s.menu.is_some())
    }
    pub fn pointer(&self) -> (u32, u32) {
        self.scene.map_or((0, 0), |s| (s.x, s.y))
    }
    pub fn empty_presented(&self) -> bool {
        self.frames.is_idle()
            && self.presentation_ready()
            && self.presented.is_some_and(|s| s.layers.top().is_none())
    }
    pub fn reset_grab(&mut self) {
        self.stop_drag();
        self.end_pick();
        self.pointer.reset();
        self.held = [0; 4];
        self.grab = Grab::None;
        if let Some(scene) = &mut self.scene {
            scene.buttons = 0;
            scene.menu = None;
        }
    }
    pub fn presented_window(&self) -> Option<(state::Geometry, u64, u32, u32, u8)> {
        let scene = self.presented?;
        let i = scene.layers.top()?.image;
        let (x, y, buttons) = if scene.plane {
            self.plane.position()?
        } else {
            (scene.x, scene.y, scene.buttons)
        };
        Some((i.geometry, i.commit, x, y, buttons))
    }
    pub fn front(&self) -> Option<u64> {
        Some(self.scene.as_ref()?.layers.top()?.image.surface)
    }
    /// Whether this window has the keys and may know it. A new window hears of them
    /// after its first frame, so what it asks for then finds it on the desktop.
    pub fn focused(&self, id: u64) -> bool {
        self.keys() == Some(id) && self.spaces.was_seen(id)
    }
    pub fn contribution(&self, id: u64, commit: u64) -> Option<Frame> {
        let (frame, scene) = self.frames.latest()?;
        (scene.layers.visible(id)
            && scene
                .layers
                .iter()
                .any(|l| l.image.surface == id && l.image.commit == commit))
        .then_some(frame)
    }
    pub fn on_desktop(&self, id: u64) -> bool {
        self.scene
            .as_ref()
            .is_some_and(|s| s.layers.iter().any(|l| l.image.surface == id))
    }
    pub fn visible(&self, id: u64) -> bool {
        self.scene.as_ref().is_some_and(|s| s.layers.visible(id))
    }
    pub fn raise(&mut self, id: u64) -> bool {
        let Some(s) = self.scene.as_mut() else {
            return false;
        };
        if !s.layers.raise(id) {
            return false;
        }
        s.focused = true;
        self.spaces.touch(id);
        self.reset_grab();
        true
    }
    pub fn apply_shape(&mut self, id: u64, g: state::Geometry) {
        if let Some(scene) = self.scene.as_mut()
            && let Some(l) = scene
                .layers
                .slots
                .iter_mut()
                .flatten()
                .find(|l| l.image.surface == id)
        {
            self.spaces.reshape(l, g);
        } else {
            self.spaces.reshape_parked(id, g);
        }
    }
    /// The same as `placement`, after a `shape` that the client was told is
    /// accepted. The placement replaces the client's copy, so the shape has to
    /// be in it.
    pub fn placement_with(
        &mut self,
        id: u64,
        shape: Option<state::Geometry>,
    ) -> Option<state::Geometry> {
        if let Some(g) = shape {
            self.apply_shape(id, g);
        }
        self.placement(id)
    }
    /// The place that `windowd` gave this window since its client last asked,
    /// if there is one. The client's copy follows the layer and decides nothing.
    pub fn placement(&mut self, id: u64) -> Option<state::Geometry> {
        let asked = self.placements.remove(&id);
        let moved = self.spaces.moved.remove(&id);
        if asked.is_none() && !moved {
            return None;
        }
        self.scene
            .as_ref()
            .and_then(|s| self.spaces.layer(s, id))
            .map(|l| l.image.geometry)
            .or(asked)
    }
    /// Whether this pop-up or tooltip has to go, because the windows moved.
    pub fn take_dismissed(&mut self, id: u64) -> bool {
        self.spaces.dismissed.remove(&id)
    }
    /// A client got the place for a child `below` the content of its parent.
    pub fn child_made(&mut self, id: u64, below: u32) {
        self.spaces.child_made(id, below);
    }
    pub fn remove(&mut self) {
        if let Some(id) = self.front() {
            self.remove_surface(id);
        }
    }
    pub fn remove_surface(&mut self, id: u64) {
        if self.drag.is_some_and(|d| d.owns(id)) {
            self.stop_drag();
        }
        if self.front() == Some(id) {
            self.reset_grab();
        }
        if let Some(child) = self.spaces.child(id) {
            self.remove_surface(child);
        }
        self.unregister_controls(id);
        self.detach_role(id);
    }
    fn detach_role(&mut self, id: u64) {
        // What is down in it is not for the window behind.
        if self.front() == Some(id) {
            self.held = [0; 4];
            self.grab = Grab::None;
        }
        self.pointer.peers.remove(&id);
        if self.pointer.capture.is_some_and(|(target, _)| target == id) {
            self.pointer.capture = None;
        }
        if self.pointer.hover == Some(id) {
            self.pointer.hover = None;
        }
        self.spaces.forget(id);
        self.forget_motion();
        self.store.remove(&id);
        self.owners.remove(&id);
        self.placements.remove(&id);
        self.close_requests.remove(&id);
        self.resets.remove(&id);
        if let Some(s) = &mut self.scene
            && s.layers.remove(id)
            && s.layers.top().is_none()
        {
            s.focused = false;
        }
    }
    /// Panel leases are global and never reused in this compositor. Drop
    /// the previous palette before a new issuer can publish its own.
    pub fn retain_appearance(&mut self, layout: &AttachedDesktop, panel: Option<u64>) {
        if let Some((id, _)) = self.appearance
            && Some(id) != panel
        {
            self.appearance = None;
            let defaults = sumi_gfx::appearance::Appearance::new(id);
            self.appearance(layout, id, &defaults.snapshot());
            self.appearance = None;
        }
    }
    /// Called only by the session adapter. A transition updates the pending
    /// scene while an already submitted frame keeps its exact old pixels.
    pub fn appearance(
        &mut self,
        layout: &AttachedDesktop,
        session: u64,
        snapshot: &sumi_gfx::appearance::Snapshot,
    ) -> bool {
        if session == 0
            || snapshot.session != session
            || snapshot.version != 1
            || snapshot.revision == 0
            || self
                .appearance
                .is_some_and(|(id, r)| id != session || r >= snapshot.revision)
        {
            return false;
        }
        let scene = self.scene.get_or_insert_with(|| Scene::center(layout));
        if scene.theme.ui_size != snapshot.theme.ui_size {
            for content in self.store.values_mut() {
                content.caption = caption::Caption::new(&content.title, snapshot.theme.ui_size);
            }
        }
        scene.theme = snapshot.theme;
        self.appearance = Some((session, snapshot.revision));
        true
    }
    pub fn publish(
        &mut self,
        l: &AttachedDesktop,
        image: state::Image,
        title: &str,
        pixels: Vec<u32>,
    ) -> Result<(), Status> {
        self.publish_format(l, image, title, pixels, false)
    }
    pub fn publish_format(
        &mut self,
        layout: &AttachedDesktop,
        image: state::Image,
        title: &str,
        pixels: Vec<u32>,
        alpha: bool,
    ) -> Result<(), Status> {
        let c = image.geometry.content;
        let g = image.geometry;
        let (max_w, max_h) = sumi_proto::window::image_limit(if g.policy {
            sumi_proto::window::FEATURE_POLICY
        } else {
            0
        });
        let bare = g.bare || g.mode == sumi_proto::window::FULLSCREEN;
        let margin = if bare { 0 } else { 4 };
        if c.x < margin
            || c.y < if bare { 0 } else { 28 }
            || !(160..=max_w).contains(&c.w)
            || !((match g.role {
                desktop::PANEL | desktop::TRAY => 16,
                desktop::SHEET => desktop::sheet::LEAST,
                _ => 100,
            })..=max_h)
                .contains(&c.h)
            || u64::from(c.x) + u64::from(c.w + margin) > u64::from(layout.width)
            || u64::from(c.y) + u64::from(c.h + margin) > u64::from(layout.height)
            || pixels.len() != c.w as usize * c.h as usize
        {
            return Err(BAD_MESSAGE);
        }
        let back = self.holds_back(image.surface, &g);
        let keys = self.keys();
        let stays = self.keeps_keys(image.surface, &g);
        let menu = self.awaits_bar(&g);
        let how = if back && keys.is_some() {
            How::Behind
        } else if !back && stays.is_some() {
            How::Waits
        } else {
            How::Front
        };
        let scene = self.scene.get_or_insert_with(|| Scene::center(layout));
        let empty = scene.layers.top().is_none();
        let new = self.spaces.mapped(
            Layer {
                image,
                source: (c.w, c.h),
                alpha,
            },
            scene,
            how,
        )?;
        self.spaces.drawn(image.surface, image.commit);
        if new && back {
            if let Some(id) = keys {
                self.spaces.keep_front(id);
            }
        } else if new {
            if g.takes_keys() && how == How::Front {
                self.grab = Grab::None;
                self.pointer.reset();
                self.held = [0; 4];
                scene.menu = None;
                scene.focused = true;
            }
            if empty && g.takes_keys() && g.relative.is_none() && g.role == 0 {
                let r = self.spaces.coming(image.surface, g).outer();
                scene.x = r.x + r.w / 2;
                scene.y = r.y + 12;
            }
        }
        #[cfg(feature = "desktop-tests")]
        {
            scene.marker = 0;
        }
        if new && menu {
            self.controls.keys.bar_opened(image.surface);
        }
        if let Some(old) = self.store.get_mut(&image.surface)
            && old.title == title
        {
            old.pixels = pixels;
            return Ok(());
        }
        self.store.insert(
            image.surface,
            Content {
                caption: caption::Caption::new(title, scene.theme.ui_size),
                title: title.into(),
                pixels,
            },
        );
        Ok(())
    }

    pub fn state(&mut self, state: SeatState) -> Result<(), Status> {
        if self
            .current
            .as_ref()
            .is_some_and(|s| s.epoch >= state.epoch)
        {
            return Err(BAD_MESSAGE);
        }
        self.frames.advance(state.epoch).map_err(|_| BAD_MESSAGE)?;
        self.plane.advance(&state);
        self.contents.fill(None);
        self.reset_grab();
        self.end_motion_soon();
        self.spaces.reset();
        self.controls.cancel_chooser();
        self.suspended = !state.enabled;
        self.presented = None;
        self.front = None;
        self.fronts.clear();
        self.current = Some(state);
        // What is pressed before the first frame is for nobody.
        self.controls.keys.epoch();
        self.spaces.restart_picture();
        self.hold_on_seat();
        Ok(())
    }
    pub fn accepts(&self, epoch: u64) -> bool {
        !self.suspended
            && self
                .current
                .as_ref()
                .is_some_and(|s| s.epoch == epoch && s.enabled)
    }
    /// Keep processing the desired scene while the output is backlogged,
    /// but never deliver a key or click to an as-yet invisible recipient.
    /// Drop the matching grab or held keys too so a later repeat or break
    /// cannot disclose a press suppressed at the presentation boundary.
    /// A late frame can cover the window in front after it saw a press. It
    /// will not get the release either, so a reset lifts its keys and
    /// buttons and frees its pointer. That also ends a drag from it, and
    /// nothing is dropped.
    /// Only the keys for a window that the person chose wait until then. After the
    /// others a pause has to come (keys.rs).
    pub fn seat_input(
        &mut self,
        layout: &AttachedDesktop,
        batch: &SeatInput,
    ) -> Vec<(u64, Routing)> {
        let pressed = self.held != [0; 4] || matches!(self.grab, Grab::Client(_));
        let mut routes = self.input(layout, batch);
        for (id, route) in &mut routes {
            if self
                .presented
                .as_ref()
                .is_some_and(|shown| shown.layers.visible(*id))
            {
                continue;
            }
            let knows = self.focused(*id);
            route.actions.retain(|a| match a {
                Action::Input(_) | Action::Close | Action::Dismiss => false,
                Action::Focus(on) => knows || !on,
                _ => true,
            });
            if self.front() == Some(*id) {
                self.held = [0; 4];
                self.grab = Grab::None;
                if pressed && self.focused(*id) {
                    route.actions.push(Action::Focus(true));
                    self.stop_drag();
                    // Not a full reset: the bar may hold a press of its own.
                    self.pointer.mode = sumi_proto::window::FREE_POINTER;
                }
            }
            if self.pointer.hover == Some(*id) {
                self.pointer.hover = None;
            }
            if self
                .pointer
                .capture
                .is_some_and(|(target, _)| target == *id)
            {
                self.pointer.capture = None;
            }
        }
        routes
    }

    fn input(&mut self, layout: &AttachedDesktop, batch: &SeatInput) -> Vec<(u64, Routing)> {
        let mut routes: Vec<(u64, Routing)> = Vec::new();
        if !self.accepts(batch.epoch) {
            return routes;
        }
        // A window drops text before it knows that it has the keys.
        let tell = |id| {
            let mut route = Routing::default();
            route.actions.push(Action::Focus(true));
            (id, route)
        };
        routes.extend(self.follow().map(tell));
        let mut last = None;
        let mut away = slide::Away::default();
        for e in &batch.input.events {
            self.places_last(&mut away);
            let keys = self.keys();
            self.keep_hold();
            if let Some(last) = last.take() {
                self.person_did(last);
            }
            self.places_shown(e, &mut away);
            let row = self.on_row();
            let edge = self.edge_input(layout, e, &mut routes);
            last = Some(kept::Read { e, edge, row });
            match (e.kind, e.value) {
                (BUTTON, 1) if !edge => self.controls.clicked = true,
                (sumi_proto::input::KEY, 1) => self.typed_on(),
                _ => {}
            }
            let heard = (e.kind == sumi_proto::input::KEY).then(|| {
                let s = self.sight();
                self.controls.keys.hear(e, &s)
            });
            let scene = self.scene.get_or_insert_with(|| Scene::center(layout));
            if let Some(drag) = self.drag.as_mut().filter(|_| !edge) {
                match (e.kind, e.code, e.value) {
                    (BUTTON, 1, 0) if matches!(self.grab, Grab::Client(1)) => {
                        if !drag.release(scene, e.time_ns, &mut self.drag_notes) {
                            self.drag = None;
                        }
                    }
                    (BUTTON, _, _) | (sumi_proto::input::KEY, _, 1) => {
                        drag::stop(&mut self.drag, self.controls.now, &mut self.drag_notes)
                    }
                    _ => {}
                }
            }
            let done =
                edge || self.super_space(layout, e, &mut routes) || self.escape_start(layout, e);
            routes.extend(self.keys().filter(|&id| keys != Some(id)).map(tell));
            if done {
                continue;
            }
            let scene = self.scene.get_or_insert_with(|| Scene::center(layout));
            let key = |s: &Scene| {
                s.layers
                    .top()
                    .filter(|_| s.focused)
                    .map(|w| w.image.surface)
            };
            if self.controls.intercept(scene, layout, e) {
                if e.kind == sumi_proto::input::KEY {
                    self.spaces.consume(e.code);
                }
                continue;
            }
            // The person holds a key of windowd itself.
            if e.kind == sumi_proto::input::KEY && e.value == 2 && self.spaces.consumed(e.code) {
                continue;
            }
            let can_start = matches!(self.grab, Grab::None)
                && self.pointer.capture.is_none()
                && self.pointer.mode == 0
                && !self.controls.picking()
                && !scene.layers.top().is_some_and(|l| {
                    l.image
                        .geometry
                        .relative
                        .is_some_and(|r| r.role == sumi_proto::window::POPUP)
                });
            let any_window = self.spaces.any_window();
            if self
                .controls
                .chooser(scene, e, can_start, any_window, &mut routes)
            {
                if e.kind == sumi_proto::input::KEY && e.code < 256 && e.value == 1 {
                    self.spaces.consume(e.code);
                }
                continue;
            }
            let old = key(scene);
            let captured = matches!(self.grab, Grab::Client(_));
            if self.pointer.escape(scene, e, &mut self.grab, &mut routes) {
                if captured {
                    self.held = [0; 4];
                }
                self.spaces.consume(e.code);
                continue;
            }
            match (e.kind, e.code) {
                (REL, 0 | 1) if self.pointer.mode == sumi_proto::window::RELATIVE => (),
                (REL, 0) => scene.x = scene.x.saturating_add_signed(e.value).min(layout.width - 1),
                (REL, 1) => {
                    scene.y = scene
                        .y
                        .saturating_add_signed(e.value)
                        .min(layout.height - 1)
                }
                _ => {}
            }
            // A panel or tray drag owns its release until capture ends.
            if self.pointer.capture.is_some()
                && e.kind == sumi_proto::input::KEY
                && e.code == 0x29
                && e.value == 1
                && e.mods == sumi_proto::screen::mods::SUPER
            {
                self.spaces.consume(e.code);
                continue;
            }
            // A menu consumes releases. If focus and client capture did
            // not already reset the input epoch, retire outstanding presses.
            let finish_input = |scene: &Scene,
                                lost_capture: bool,
                                held: &mut [u64; 4],
                                controls: &mut controls::Controls,
                                routes: &mut Vec<(u64, Routing)>| {
                if scene.menu.is_some() {
                    controls.keys.release(e.time_ns);
                }
                if old != key(scene) || lost_capture {
                    *held = [0; 4];
                } else if scene.menu.is_some() && *held != [0; 4] {
                    *held = [0; 4];
                    if let Some(id) = old {
                        routes.push((
                            id,
                            Routing {
                                actions: vec![Action::Focus(true)],
                                ..Default::default()
                            },
                        ));
                    }
                }
            };
            // A click may have set this.
            self.spaces.picked = false;
            self.spaces.closed = None;
            if self
                .spaces
                .shortcut(scene, layout, e, &mut self.grab, &mut routes)
            {
                finish_input(
                    scene,
                    captured && matches!(self.grab, Grab::None),
                    &mut self.held,
                    &mut self.controls,
                    &mut routes,
                );
                if let Some(id) = self.spaces.closed {
                    let goes = self.spaces.is_panel(self.spaces.root(id));
                    self.controls.did.push(Did::SendAway { id, goes });
                }
                if std::mem::take(&mut self.spaces.picked) {
                    self.controls.did.push(Did::Choose(Choice::Here));
                }
                continue;
            }
            if let Some(action) = self.controls.shortcut(e) {
                self.spaces.consume(e.code);
                routes.push(action);
                continue;
            }
            // Plain F6 and Space on an empty desktop. No action on a release or repeat.
            #[cfg(feature = "desktop-tests")]
            if (e.kind, e.value, e.mods) == (sumi_proto::input::KEY, 1, 0)
                && matches!(e.code, 0x3f | 0x2c)
                && scene.layers.top().is_none()
            {
                scene.marker = (scene.marker + 1) % 3;
            }
            if let Some(heard) = heard {
                let s = self.sight();
                match self.controls.keys.route(heard, &s, &self.held) {
                    Verdict::Give => {}
                    Verdict::Keep => continue,
                    Verdict::Drop(why) => {
                        self.note_why(e, why);
                        let known = e.value == 1 || keys::is_down(&self.held, e.code);
                        if s.owner.is_none() || s.seen || !known {
                            continue;
                        }
                        // `seat_input` keeps it from this window, and ends what is down there.
                    }
                }
                if let Some(word) = self.held.get_mut(e.code as usize / 64) {
                    let bit = 1u64 << (e.code % 64);
                    match e.value {
                        0 => *word &= !bit,
                        _ => *word |= bit,
                    }
                }
            }
            let scene = self.scene.get_or_insert_with(|| Scene::center(layout));
            if e.kind == BUTTON && (1..=3).contains(&e.code) {
                let bit = 1 << (e.code - 1);
                match e.value {
                    1 => scene.buttons |= bit,
                    0 => scene.buttons &= !bit,
                    _ => {}
                }
            }
            if self.pointer.panel(scene, e, &self.grab, &mut routes)
                || self.pointer.motion(scene, e, &self.grab, &mut routes)
            {
                continue;
            }
            let Some(top) = scene.layers.top() else {
                continue;
            };
            let mut id = top.image.surface;
            if routes.last().is_none_or(|(last, _)| *last != id) {
                routes.push((id, Routing::default()));
            }
            if matches!((e.kind, e.code, e.value), (BUTTON, 1..=3, 1))
                && matches!(self.grab, Grab::None)
            {
                let coming = scene.layers.coming;
                let picked = scene
                    .layers
                    .iter()
                    .rev()
                    .find(|l| {
                        // Nobody clicks on a window that no frame has shown.
                        l.image.geometry.takes_keys()
                            && !coming.contains(&Some(l.image.surface))
                            && l.image.geometry.pick(
                                scene.x,
                                scene.y,
                                e.mods == sumi_proto::screen::mods::SUPER,
                            ) != state::Hit::Desk
                    })
                    .map(|l| l.image.surface);
                if picked != Some(id)
                    && scene.layers.top().is_some_and(|l| {
                        l.image
                            .geometry
                            .relative
                            .is_some_and(|a| a.role == sumi_proto::window::POPUP)
                    })
                {
                    routes.last_mut().unwrap().1.actions.push(Action::Dismiss);
                    let root = self.spaces.root(id);
                    if self.spaces.is_panel(root) {
                        self.controls.did.push(Did::SendAway { id, goes: true });
                    }
                    continue;
                }
                let modal = picked.and_then(|target| {
                    scene
                        .layers
                        .iter()
                        .find(|l| {
                            l.image
                                .geometry
                                .relative
                                .is_some_and(|a| a.parent == target && a.modal)
                        })
                        .map(|l| l.image.surface)
                });
                if let Some(modal) = modal {
                    if modal != id {
                        if scene.focused {
                            routes
                                .last_mut()
                                .unwrap()
                                .1
                                .actions
                                .push(Action::Focus(false));
                        }
                        self.held = [0; 4];
                        scene.layers.raise(modal);
                        self.spaces.touch(modal);
                        scene.focused = true;
                        routes.push((
                            modal,
                            Routing {
                                actions: vec![Action::Focus(true)],
                                ..Default::default()
                            },
                        ));
                    }
                    continue;
                }
                if let Some(target) = picked
                    && target != id
                {
                    if scene.focused {
                        routes
                            .last_mut()
                            .unwrap()
                            .1
                            .actions
                            .push(Action::Focus(false));
                    }
                    scene.layers.raise(target);
                    self.spaces.touch(target);
                    scene.focused = false;
                    id = target;
                    routes.push((id, Routing::default()));
                } else if picked.is_some() && coming[0].is_some() {
                    // The person chose the window that they see in front.
                    scene.layers.raise(id);
                    self.spaces.touch(id);
                }
            }
            if routes.last().is_none_or(|(last, _)| *last != id) {
                routes.push((id, Routing::default()))
            }
            if let Some(command) = self.grab.route(
                scene,
                layout,
                self.spaces.room,
                e,
                &mut routes.last_mut().unwrap().1,
            ) && self
                .presented
                .as_ref()
                .is_some_and(|shown| shown.layers.visible(id))
            {
                self.spaces
                    .apply(scene, layout, command, None, &mut self.grab, &mut routes);
            }
            finish_input(
                scene,
                false,
                &mut self.held,
                &mut self.controls,
                &mut routes,
            );
        }
        self.places_last(&mut away);
        self.keep_hold();
        if let Some(last) = last {
            self.person_did(last);
        }
        routes
    }

    #[cfg(feature = "desktop-tests")]
    pub fn cursor_x(&self) -> u32 {
        self.scene.map_or(0, |s| s.x)
    }
    #[cfg(feature = "desktop-tests")]
    pub fn idle(&self) -> bool {
        self.frames.is_idle() && self.plane.idle()
    }
    #[cfg(feature = "desktop-tests")]
    pub fn set_fixture(&mut self, rect: Option<Rect>) {
        if let Some(scene) = &mut self.scene {
            scene.tile = rect;
        }
    }
    #[cfg(feature = "desktop-tests")]
    pub fn fixture_changed(&mut self) {
        if let Some(scene) = &mut self.scene {
            scene.tile_revision = scene
                .tile_revision
                .checked_add(1)
                .expect("fixture revision");
        }
    }

    pub fn with_pool(generation: u64, count: usize) -> Result<Self, Status> {
        Ok(Self {
            frames: Pool::new(generation, count).map_err(|_| BAD_MESSAGE)?,
            ..Self::default()
        })
    }

    pub fn next_slot(&self) -> Option<u8> {
        self.frames.next_slot()
    }

    /// Whether the scene differs from the latest submitted or presented
    /// one: the comparison `paint_slot` makes before it draws (it can still
    /// find no damage, or no writable slot). Used only to decide whether the
    /// frame pace holds a frame back.
    pub fn changed(&self, layout: &AttachedDesktop) -> bool {
        self.target(layout)
            .is_some_and(|(scene, prior)| prior != Some(scene))
    }

    /// The scene a paint would draw and the one it is compared with: the
    /// latest submission, else the presented image. None while suspended or
    /// before a seat state. `paint_slot` and `changed` share it, so the
    /// frame pace and painting cannot disagree on whether a scene changed.
    fn target(&self, layout: &AttachedDesktop) -> Option<(Scene, Option<Scene>)> {
        if self.suspended || self.current.is_none() {
            return None;
        }
        let scene = self.scene.unwrap_or_else(|| Scene::center(layout));
        let mut scene = self.view(scene.settled());
        if self.plane.active {
            scene = scene.without_cursor();
        }
        // FIFO output damage compares against the previous submission.
        // On a skipped presentation the consumer discards its dependants.
        let prior = self
            .frames
            .latest()
            .map(|(_, s)| s)
            .or(self.presented.as_ref())
            .copied();
        Some((scene, prior))
    }

    /// The original wire event implies both copy completion and release.
    pub fn shown(&mut self, msg: SeatShown) -> Result<bool, Status> {
        let frame = self.frames.lookup(msg.submission).ok_or(BAD_MESSAGE)?;
        let current = self.outcome(frame, msg.presented)?;
        self.release(frame)?;
        Ok(current)
    }

    pub fn release(&mut self, frame: Frame) -> Result<(), Status> {
        self.frames.release(frame).map_err(|_| BAD_MESSAGE)
    }

    pub fn outcome(&mut self, frame: Frame, shown: bool) -> Result<bool, Status> {
        let current = self.feedback(frame, shown)?;
        if current && self.plane.active {
            // A copied presentation cannot own a hardware cursor.
            self.software_pointer();
        }
        Ok(current)
    }

    /// Only DirectDone proves both presentation and final reader retirement.
    pub fn direct_done(&mut self, frame: Frame) -> Result<bool, Status> {
        let current = self.feedback(frame, true)?;
        self.release(frame)?;
        Ok(current)
    }

    fn feedback(&mut self, frame: Frame, shown: bool) -> Result<bool, Status> {
        let result = if shown {
            Outcome::Committed
        } else {
            Outcome::Skipped
        };
        // Who has the keys now, as the person did not see that before.
        self.follow();
        let feedback = self
            .frames
            .feedback(frame, result)
            .map_err(|_| BAD_MESSAGE)?;
        if !feedback.current || !self.accepts(frame.epoch) {
            return Ok(false);
        }
        if shown {
            self.shown = frame.submission;
            self.presented = Some(feedback.data);
            self.arrive();
        } else {
            // Unknown copy extent. Only a fresh seat epoch may resume.
            self.presented = None;
            self.contents.fill(None);
            self.suspended = true;
            self.plane.disable();
        }
        Ok(shown)
    }

    pub fn paint(
        &mut self,
        layout: &AttachedDesktop,
        pixels: &mut [u32],
    ) -> Result<Option<SeatDamage>, Status> {
        self.paint_slot(layout, 0, pixels)
    }

    pub fn paint_slot(
        &mut self,
        layout: &AttachedDesktop,
        slot: u8,
        pixels: &mut [u32],
    ) -> Result<Option<SeatDamage>, Status> {
        if self.suspended || self.current.is_none() || !self.frames.writable(slot) {
            return Ok(None);
        }
        if mapping_len(layout) != Some(pixels.len() as u64 * 4) {
            return Err(BAD_MESSAGE);
        }
        self.scene.get_or_insert_with(|| Scene::center(layout));
        // Never None here: the same checks returned above.
        let Some((scene, prior)) = self.target(layout) else {
            return Ok(None);
        };
        if prior == Some(scene) {
            return Ok(None);
        }
        let history = self.contents[slot as usize];
        #[cfg(feature = "desktop-tests")]
        let (prior, history) = if self.force_full {
            (None, None)
        } else {
            (prior, history)
        };
        let damage = damage::between(layout, prior, scene);
        if damage.rects.is_empty() {
            return Ok(None);
        }
        let frame = self.frames.acquire(slot).map_err(|_| BAD_MESSAGE)?;
        // Reconstruct from this slot's own contents, including damage the
        // display already received through a different slot.
        let repair;
        let redraw = if history == prior {
            &damage
        } else {
            repair = damage::between(layout, history, scene);
            &repair
        };
        for &rect in &redraw.rects {
            scene.draw::<true>(
                layout,
                pixels,
                rect,
                &self.store,
                #[cfg(feature = "desktop-tests")]
                &self.fixture,
            );
        }
        self.contents[slot as usize] = Some(scene);
        // Local reservation is irrevocable. A failed channel send retires
        // the attachment, never reusing an ambiguously delivered image.
        self.frames.offer(frame, scene).map_err(|_| BAD_MESSAGE)?;
        self.frames.accept(frame).map_err(|_| BAD_MESSAGE)?;
        let noted = (self.front_of(&scene), self.spaces.raises());
        self.fronts.insert(frame.submission, noted);
        Ok(Some(SeatDamage {
            epoch: frame.epoch,
            submission: frame.submission,
            damage,
        }))
    }
}

#[cfg(test)]
mod lifecycle;
#[cfg(test)]
mod tests;
