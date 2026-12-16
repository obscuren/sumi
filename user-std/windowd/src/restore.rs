//! Session geometry is keyed by launcher identity and stable role.
//! Never cache pixels, titles, handles, grants or user-defined input masks.
use crate::{
    policy::{Bounds, Layout, Output},
    state::Geometry,
};
use std::collections::VecDeque;
use sumi_proto::{screen::Rect, window::*};
const MAX_RECORDS: usize = 128;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    pub user: u32,
    pub installation: [u8; 32],
    pub role: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Saved {
    pub normal: Bounds,
    pub mode: u8,
    pub prior: u8,
    pub desktop: u8,
    pub output: u64,
    pub minimized: bool,
}
#[derive(Clone, Copy, Debug)]
pub struct Placement {
    pub output: Output,
    pub normal: Bounds,
    pub effective: Bounds,
    pub desktop: u8,
    pub mode: u8,
    pub prior: u8,
    pub minimized: bool,
}
impl Saved {
    pub fn restore(self, layout: &Layout<'_>, count: u8) -> Option<Placement> {
        if self.output == 0
            || !(1..=16).contains(&self.desktop)
            || !(1..=16).contains(&count)
            || !(NORMAL..=FULLSCREEN).contains(&self.mode)
            || !(NORMAL..=SNAP_RIGHT).contains(&self.prior)
            || !(1..=MAX_WIDTH).contains(&self.normal.w)
            || !(1..=MAX_HEIGHT).contains(&self.normal.h)
            || self.normal.x.checked_add_unsigned(self.normal.w).is_none()
            || self.normal.y.checked_add_unsigned(self.normal.h).is_none()
        {
            return None;
        }
        let output = layout.choose(self.normal, self.output);
        let normal = output.place(self.normal, NORMAL);
        let effective = output.place(normal, self.mode);
        let mode = if matches!(self.mode, SNAP_LEFT | SNAP_RIGHT)
            && output.place(normal, MAXIMIZED).w < 336
        {
            NORMAL
        } else {
            self.mode
        };
        Some(Placement {
            output,
            normal,
            effective,
            desktop: self.desktop.min(count),
            mode,
            prior: self.prior,
            minimized: self.minimized,
        })
    }
    pub fn seat(self, l: &AttachedDesktop) -> Option<Placement> {
        let outputs = [Output {
            id: 1,
            bounds: Bounds {
                x: 0,
                y: 0,
                w: l.width,
                h: l.height,
            },
            scale: 1,
            insets: [0; 4],
        }];
        self.restore(&Layout::new(1, &outputs).ok()?, 16)
    }
}
impl Placement {
    /// The F6 adapter uses one origin-zero 1x output. Other layouts keep
    /// their signed logical bounds until a physical output is available.
    pub fn geometry(self, mut g: Geometry, normal: bool) -> Option<Geometry> {
        if !g.policy
            || g.relative.is_some()
            || self.output.scale != 1
            || self.output.bounds.x != 0
            || self.output.bounds.y != 0
        {
            return None;
        }
        let b = if normal { self.normal } else { self.effective };
        g.mode = if normal { NORMAL } else { self.mode };
        let (x, y) = if g.mode == FULLSCREEN || g.bare {
            (0, 0)
        } else {
            (4, 28)
        };
        g.content = Rect {
            x: u32::try_from(b.x).ok()?.checked_add(x)?,
            y: u32::try_from(b.y).ok()?.checked_add(y)?,
            w: b.w.checked_sub(2 * x)?,
            h: b.h.checked_sub(x + y)?,
        };
        Some(g)
    }
}
#[derive(Default)]
pub struct Cache(VecDeque<(Key, Saved)>);
impl Cache {
    pub fn get(&self, key: Key) -> Option<Saved> {
        self.0.iter().find(|(k, _)| *k == key).map(|(_, s)| *s)
    }
    pub fn remember(&mut self, key: Key, value: Saved) {
        if key.installation == [0; 32] || key.role == 0 {
            return;
        }
        self.0.retain(|(k, _)| *k != key);
        if self.0.len() >= MAX_RECORDS {
            self.0.pop_front();
        }
        self.0.push_back((key, value))
    }
    pub fn revoke(&mut self, user: u32, installation: [u8; 32]) {
        self.0
            .retain(|(k, _)| k.user != user || k.installation != installation)
    }
}
#[cfg(test)]
mod tests;
