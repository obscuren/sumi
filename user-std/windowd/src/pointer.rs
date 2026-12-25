//! Pointer constraints belong to the current seat focus. A reset invalidates
//! them even when the same client is active again before the next frame.
use super::*;
use sumi_proto::{
    BUSY, UNAVAILABLE,
    screen::{ScreenInput, mods},
    window::{CONFINED, ENTER, FREE_POINTER, KEY, LEAVE, RELATIVE, RELATIVE_X, RELATIVE_Y},
};
#[derive(Default)]
pub(super) struct Pointer {
    pub mode: u8,
    pub hover: Option<u64>,
    pub capture: Option<(u64, u8)>,
    pub peers: std::collections::BTreeSet<u64>,
}
impl Desk {
    pub fn constrain(&mut self, id: u64, mode: u8) -> Result<(), Status> {
        if mode > RELATIVE {
            return Err(BAD_MESSAGE);
        }
        if !self.focused(id) || self.suspended || self.menu_open() {
            return Err(UNAVAILABLE);
        }
        if self.pointer.capture.is_some() || !matches!(self.grab, Grab::None) {
            return Err(BUSY);
        }
        let s = self.scene.as_mut().unwrap();
        let g = s.layers.top().unwrap().image.geometry;
        if mode != FREE_POINTER {
            if g.mask != state::Mask::default() {
                return Err(UNAVAILABLE);
            }
            let c = g.content;
            s.x = s.x.clamp(c.x, c.x + c.w - 1);
            s.y = s.y.clamp(c.y, c.y + c.h - 1);
        }
        self.pointer.mode = mode;
        Ok(())
    }
    pub fn activate_family(&mut self, source: u64, target: u64) -> Result<(), Status> {
        if self.suspended
            || !self.focused(source)
            || self.menu_open()
            || !matches!(self.grab, Grab::None)
        {
            return Err(UNAVAILABLE);
        }
        let s = self.scene.as_ref().unwrap();
        let root = s.layers.top().unwrap().image.geometry.owner(source);
        if !s.layers.iter().any(|l| {
            let g = l.image.geometry;
            l.image.surface == target && g.takes_keys() && g.owner(target) == root
        }) || s.layers.iter().any(|l| {
            l.image
                .geometry
                .relative
                .is_some_and(|r| r.parent == target && r.modal)
        }) {
            return Err(UNAVAILABLE);
        }
        if target == source || self.raise(target) {
            Ok(())
        } else {
            Err(UNAVAILABLE)
        }
    }
}
impl Pointer {
    pub fn reset(&mut self) {
        self.mode = FREE_POINTER;
        self.hover = None;
        self.capture = None;
    }
    pub fn escape(
        &mut self,
        s: &mut Scene,
        e: &ScreenInput,
        grab: &mut Grab,
        out: &mut Vec<(u64, Routing)>,
    ) -> bool {
        if self.mode == FREE_POINTER
            || e.value != 1
            || !((e.kind == KEY && e.code == 0x29 && e.mods == 0) || e.mods & mods::SUPER != 0)
        {
            return false;
        }
        self.reset();
        if let Some(top) = s.layers.top() {
            let mut actions = vec![Action::Pointer(FREE_POINTER)];
            if matches!(grab, Grab::Client(_)) {
                actions.push(Action::Focus(true));
            }
            out.push((
                top.image.surface,
                Routing {
                    geometry: None,
                    actions,
                },
            ));
        }
        *grab = Grab::None;
        s.buttons = 0;
        e.mods == 0
    }
    // A shell button is an input target even when the desk has no key
    // window. It never acquires application keyboard focus or a gesture.
    pub(super) fn passive_at(s: &Scene) -> Option<&Layer> {
        use sumi_proto::window::desktop::{PANEL, TRAY};
        if s.layers.top().is_some_and(|l| {
            l.image
                .geometry
                .relative
                .is_some_and(|r| r.role == sumi_proto::window::POPUP)
        }) {
            return None;
        }
        let target = s.layers.iter().rev().find(|l| {
            let g = l.image.geometry;
            if matches!(g.role, PANEL | TRAY) {
                g.hit(s.x, s.y) == state::Hit::Content
            } else {
                g.pick(s.x, s.y, false) != state::Hit::Desk
            }
        })?;
        matches!(target.image.geometry.role, PANEL | TRAY).then_some(target)
    }
    pub fn panel(
        &mut self,
        s: &Scene,
        e: &ScreenInput,
        grab: &Grab,
        out: &mut Vec<(u64, Routing)>,
    ) -> bool {
        if self.mode != FREE_POINTER
            || !matches!(grab, Grab::None)
            || !matches!(e.kind, BUTTON | REL)
        {
            return false;
        }
        let captured = self.capture;
        let target = match captured {
            Some((id, _)) => s.layers.iter().find(|l| l.image.surface == id),
            None => Self::passive_at(s),
        };
        let Some(target) = target else {
            return false;
        };
        let id = target.image.surface;
        if !s.layers.visible(id) {
            self.capture = None;
            return true;
        }
        if e.kind == REL {
            // Normal hover, leave and scroll use the negotiated route.
            return false;
        }
        if !(1..=3).contains(&e.code) {
            return true;
        }
        let mask = captured.map_or(0, |(_, mask)| mask);
        let bit = 1 << (e.code - 1);
        let mask = match e.value {
            1 if mask & bit == 0 => mask | bit,
            0 if mask & bit != 0 => mask & !bit,
            _ => return true,
        };
        self.capture = (mask != 0).then_some((id, mask));
        let c = target.image.geometry.content;
        if out.last().is_none_or(|(last, _)| *last != id) {
            out.push((id, Routing::default()));
        }
        let position = Some((s.x as i32 - c.x as i32, s.y as i32 - c.y as i32));
        let route = &mut out.last_mut().unwrap().1;
        route.send(e, position);
        // A release can end a drag outside the component. Leave now so
        // this client cannot learn the position of a later unrelated move.
        if mask == 0
            && self.hover == Some(id)
            && Self::passive_at(s).is_none_or(|l| l.image.surface != id)
        {
            self.hover = None;
            if self.peers.contains(&id) {
                route.send(
                    &ScreenInput {
                        kind: REL,
                        code: LEAVE,
                        value: 0,
                        ..*e
                    },
                    position,
                );
            }
        }
        true
    }
    pub fn motion(
        &mut self,
        s: &mut Scene,
        e: &ScreenInput,
        grab: &Grab,
        out: &mut Vec<(u64, Routing)>,
    ) -> bool {
        if e.kind != REL || matches!(grab, Grab::Frame { .. } | Grab::Context { .. }) {
            return false;
        }
        let top = s.layers.top();
        if self.mode == CONFINED
            && let Some(top) = top
        {
            let c = top.image.geometry.content;
            s.x = s.x.clamp(c.x, c.x + c.w - 1);
            s.y = s.y.clamp(c.y, c.y + c.h - 1);
        }
        let target = if matches!(grab, Grab::Client(_)) || self.mode != FREE_POINTER {
            top
        } else if let Some((id, _)) = self.capture {
            s.layers.iter().find(|l| l.image.surface == id)
        } else if let Some(l) = Self::passive_at(s) {
            Some(l)
        } else {
            s.layers
                .iter()
                .rev()
                .find(|l| l.image.geometry.pick(s.x, s.y, false) != state::Hit::Desk)
                .filter(|l| l.image.geometry.pick(s.x, s.y, false) == state::Hit::Content)
        };
        let id = target.map(|l| l.image.surface);
        let send = |id: u64, code: u16, value: i32, out: &mut Vec<(u64, Routing)>| {
            let Some(l) = s.layers.iter().find(|l| l.image.surface == id) else {
                return;
            };
            let c = l.image.geometry.content;
            let cut = interaction::cut(s.cut, &l.image.geometry);
            if out.last().is_none_or(|(last, _)| *last != id) {
                out.push((id, Routing::default()))
            }
            out.last_mut().unwrap().1.send(
                &ScreenInput { code, value, ..*e },
                Some((s.x as i32 - c.x as i32, s.y as i32 - c.y as i32 + cut)),
            );
        };
        if self.hover != id {
            if let Some(old) = self.hover
                && self.peers.contains(&old)
            {
                send(old, LEAVE, 0, out)
            }
            if let Some(new) = id
                && self.peers.contains(&new)
            {
                send(new, ENTER, 0, out)
            }
            self.hover = id;
        }
        if let Some(id) = id
            && self.peers.contains(&id)
        {
            let code = match (self.mode, e.code) {
                (RELATIVE, 0) => RELATIVE_X,
                (RELATIVE, 1) => RELATIVE_Y,
                _ => e.code,
            };
            send(id, code, e.value, out);
            return true;
        }
        false
    }
}
