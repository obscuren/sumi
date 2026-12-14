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
        if !matches!(self.grab, Grab::None) {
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
    pub fn motion(
        &mut self,
        s: &mut Scene,
        e: &ScreenInput,
        grab: &Grab,
        out: &mut Vec<(u64, Routing)>,
    ) -> bool {
        if e.kind != REL || matches!(grab, Grab::Frame { .. }) {
            return false;
        }
        let Some(top) = s.layers.top() else {
            return false;
        };
        if self.mode == CONFINED {
            let c = top.image.geometry.content;
            s.x = s.x.clamp(c.x, c.x + c.w - 1);
            s.y = s.y.clamp(c.y, c.y + c.h - 1);
        }
        let target = if matches!(grab, Grab::Client(_)) || self.mode != FREE_POINTER {
            Some(top)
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
            if out.last().is_none_or(|(last, _)| *last != id) {
                out.push((id, Routing::default()))
            }
            out.last_mut().unwrap().1.send(
                &ScreenInput { code, value, ..*e },
                Some((s.x as i32 - c.x as i32, s.y as i32 - c.y as i32)),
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
