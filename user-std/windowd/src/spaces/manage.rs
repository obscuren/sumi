//! Management operates on session-local window IDs. No operation accepts
//! a process ID or a job, including a request for polite close.
use super::*;
use crate::{observe::Grants, policy::Room};
use sumi_proto::{BUSY, UNAVAILABLE, window::desktop::*};
impl Desk {
    /// Only windowd's private admission connection selects this surface.
    /// Use normal activation policy for workspace, minimization and modal children.
    pub fn reopen_bound(
        &mut self,
        l: &AttachedDesktop,
        generation: u64,
        target: u64,
    ) -> Result<(), Status> {
        let found = (self.keys(), self.held);
        self.manage_now(
            l,
            Grants {
                operations: (1 << ACTIVATE) | (1 << SWITCH),
                ..Default::default()
            },
            generation,
            &Manage {
                generation,
                operation: ACTIVATE,
                target,
                value: 0,
                x: 0,
                y: 0,
                w: 0,
                h: 0,
            },
        )?;
        let chosen = self.chosen_by(None, false);
        self.settle_hold(chosen, found);
        Ok(())
    }

    /// A request that nobody stands behind. `manage_by` knows who asks.
    pub fn manage(
        &mut self,
        l: &AttachedDesktop,
        rights: Grants,
        generation: u64,
        q: &Manage,
    ) -> Result<(), Status> {
        let found = (self.keys(), self.held);
        self.manage_now(l, rights, generation, q)?;
        self.settle_hold(false, found);
        Ok(())
    }
    pub(crate) fn manage_now(
        &mut self,
        l: &AttachedDesktop,
        rights: Grants,
        generation: u64,
        q: &Manage,
    ) -> Result<(), Status> {
        if q.generation != generation || !rights.operation(q.operation, q.target) {
            return Err(UNAVAILABLE);
        }
        q.encode(&mut [0; 96])?;
        self.check_request(l)?;
        if self.pointer.mode != 0 || self.controls.picking() {
            return Err(BUSY);
        }
        let id = q.target;
        let s = self.scene.as_mut().ok_or(UNAVAILABLE)?;
        let ws = &mut self.spaces;
        if matches!(q.operation, MOVE_TO | SWITCH) && q.value > ws.count {
            return Err(UNAVAILABLE);
        }
        if q.operation == SWITCH {
            self.held = [0; 4];
            ws.current = q.value;
            ws.rebuild(s);
            return Ok(());
        }
        let row = ws
            .history
            .iter()
            .find(|w| w.id == id && w.normal.relative.is_none() && w.normal.role == 0)
            .ok_or(UNAVAILABLE)?;
        let desktop = row.desktop;
        match q.operation {
            CLOSE => {
                self.close_requests.insert(id);
            }
            ACTIVATE => {
                if desktop != ws.current && !rights.operation(SWITCH, 0) {
                    return Err(UNAVAILABLE);
                }
                self.held = [0; 4];
                ws.bring(s, id);
            }
            MOVE_TO => {
                self.held = [0; 4];
                for w in &mut ws.history {
                    if w.normal.owner(w.id) == id {
                        w.desktop = q.value
                    }
                }
                ws.rebuild(s);
            }
            SET_STATE if q.value == MINIMIZED => {
                self.held = [0; 4];
                ws.select(0x10, false, Some(id));
                ws.rebuild(s);
            }
            SET_RECT | SET_STATE => {
                if desktop != ws.current || row.minimized {
                    return Err(UNAVAILABLE);
                }
                let layer = s
                    .layers
                    .slots
                    .iter_mut()
                    .flatten()
                    .find(|w| w.image.surface == id)
                    .ok_or(UNAVAILABLE)?;
                let mut g = layer.image.geometry;
                if !g.policy {
                    return Err(UNAVAILABLE);
                }
                if q.operation == SET_RECT {
                    let (x, y) = if g.bare { (0, 0) } else { (4, 28) };
                    if q.w < 160 + 2 * x
                        || q.h < 100 + x + y
                        || q.x + q.w > l.width
                        || q.y < ws.room.top
                        || q.y + q.h > l.height - ws.room.bottom
                    {
                        return Err(BAD_MESSAGE);
                    }
                    // The request changes the place that the window has then.
                    if g.mode != NORMAL {
                        g = ws.place(layer, l, NORMAL).ok_or(UNAVAILABLE)?;
                    }
                    g.content = sumi_proto::screen::Rect {
                        x: q.x + x,
                        y: q.y + y,
                        w: q.w - 2 * x,
                        h: q.h - x - y,
                    };
                    layer.image.geometry = g;
                } else if g.mode != q.value {
                    g = ws.place(layer, l, q.value).ok_or(UNAVAILABLE)?;
                }
                self.placements.insert(id, g);
            }
            _ => return Err(BAD_MESSAGE),
        }
        Ok(())
    }
    /// A panel claims the bottom edge only. The surface must actually map
    /// before its reservation changes other applications' work areas.
    pub fn role(
        &self,
        l: &AttachedDesktop,
        rights: Grants,
        generation: u64,
        q: &Role,
        mut g: Geometry,
    ) -> Result<Geometry, Status> {
        if q.generation != generation
            || !rights.role(q.role)
            || !g.policy
            || g.relative.is_some()
            || g.mode != NORMAL
            || g.role != 0 && g.role != q.role
        {
            return Err(UNAVAILABLE);
        }
        // Updating the visible portion of an already anchored tray does not
        // move a surface or change focus. It must still work during a grab
        // or while suspended, so an owner's departure can remove its icon.
        let clipping = g.role == TRAY
            && q.role == TRAY
            && g.content.x + g.content.w == l.width.saturating_sub(q.x);
        if !clipping {
            if q.role != OVERLAY {
                self.check_request(l)?;
            } else if self.suspended || self.menu_open() || self.controls.picking() {
                return Err(BUSY);
            }
        }
        let c = &mut g.content;
        match q.role {
            OVERLAY
                if q.x == chooser::FIT_HEIGHT && g.role == OVERLAY && rights.hotkey.is_some() =>
            {
                if q.y == 0 || q.y > c.h {
                    return Err(BAD_MESSAGE);
                }
                c.x = l.width.saturating_sub(c.w) / 2;
                c.y = chooser_y(g.launcher, l.height, c.h, q.y);
                g.mask = crate::state::Mask::overlay(c.w, q.y);
            }
            OVERLAY => {
                c.x = q.x;
                c.y = q.y;
            }
            BACKGROUND if q.x == 0 && q.y == 0 => {
                c.x = 0;
                c.y = 0;
                c.w = l.width;
                c.h = l.height;
            }
            PANEL if q.x == 0 && (16..=96).contains(&q.y) && l.height >= 132 + q.y => {
                if self.spaces.room.bottom != 0 && g.role != PANEL {
                    return Err(BUSY);
                }
                c.x = 0;
                c.y = l.height - q.y;
                c.w = l.width;
                c.h = q.y;
            }
            // The host may anchor its own strip to the left of the clock.
            // Tray items cannot claim a floating input region.
            TRAY if q.y <= c.w
                && (16..=96).contains(&c.h)
                && c.w <= l.width
                && q.x <= l.width - c.w =>
            {
                // x is the clock reservation. y clips unused columns from
                // the left of the fixed-size backing store (zero for legacy hosts).
                g.mask = crate::state::Mask::tray(c.w, c.h, q.y);
                c.x = l.width - c.w - q.x;
                c.y = l.height - c.h;
            }
            _ => return Err(BAD_MESSAGE),
        }
        if c.x > l.width.saturating_sub(c.w) || c.y > l.height.saturating_sub(c.h) {
            return Err(BAD_MESSAGE);
        }
        g.bare = true;
        g.role = q.role;
        Ok(g)
    }
    pub fn reflow(&mut self, l: &AttachedDesktop) {
        self.keep_hold();
        self.clear_for_fullscreen(l);
        let Some(s) = self.scene.as_mut() else { return };
        s.layers.order_roles();
        let bottom = s
            .layers
            .iter()
            .find(|w| w.image.geometry.role == PANEL)
            .map_or(0, |w| w.image.geometry.content.h);
        self.squeeze_sheet(l, bottom);
        self.make_room(l, bottom);
    }
    /// Takes room at the top for something that is no window. The windows get
    /// a smaller desktop until this is called with 0, and then their own places
    /// again. Answers with what there is: the desktop keeps `Room::DESKTOP`. It
    /// can change when the bar comes or goes, see `top`. A sheet that was drawn
    /// decides about this room itself.
    pub fn reserve_top(&mut self, l: &AttachedDesktop, height: u32) -> u32 {
        self.spaces.wish = height;
        self.make_room(l, self.spaces.room.bottom);
        self.top()
    }
    /// The room that is taken at the top.
    pub fn top(&self) -> u32 {
        self.spaces.room.top
    }
    pub(super) fn make_room(&mut self, l: &AttachedDesktop, bottom: u32) {
        let ws = &mut self.spaces;
        if let Some(height) = ws.sheet_height() {
            ws.wish = height;
        }
        let mut new = Room::new((l.width, l.height), ws.wish, bottom);
        ws.sheet_top = new.top;
        if ws.sheet_height().is_some()
            && let Some(s) = &self.scene
            && s.layers.iter().any(|l| {
                let g = l.image.geometry;
                g.role == 0 && g.mode == FULLSCREEN
            })
        {
            new.top = 0;
        }
        let old = std::mem::replace(&mut ws.room, new);
        if old.top != new.top || new.top != 0 && old.bottom != new.bottom {
            // A drag counts from the place that the window had. The bar alone
            // ends none.
            if matches!(self.grab, Grab::Frame { .. }) {
                self.grab = Grab::None;
            }
            ws.dismiss_popups(ws.open_sheet());
        }
        if let Some(s) = self.scene.as_mut() {
            ws.show(s);
            ws.fit_sheet(s);
        }
    }
}
