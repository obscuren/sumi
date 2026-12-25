//! Resolve hits at each event's position. A drag remembers the press
//! geometry, so reversing at a screen edge never changes the grab offset.
use crate::{
    policy::Room,
    render::Scene,
    spaces::Command,
    state::{Geometry, Hit},
};
use sumi_proto::{
    screen::ScreenInput,
    window::{AttachedDesktop, BUTTON, KEY, LocalInput, MOTION},
};

#[derive(Default, Debug)]
pub struct Routing {
    pub geometry: Option<Geometry>,
    pub actions: Vec<Action>,
}
#[derive(Debug)]
pub enum Action {
    Focus(bool),
    Close,
    Pointer(u8),
    Shortcut(u64),
    Dismiss,
    Input(Vec<LocalInput>),
}
impl Routing {
    pub(super) fn send(&mut self, e: &ScreenInput, position: Option<(i32, i32)>) {
        let item = LocalInput {
            time_ns: e.time_ns,
            kind: e.kind,
            code: e.code,
            value: e.value,
            mods: e.mods,
            position,
        };
        if let Some(Action::Input(list)) = self.actions.last_mut()
            && list.len() < sumi_proto::screen::MAX_INPUTS
        {
            list.push(item)
        } else {
            self.actions.push(Action::Input(vec![item]))
        }
    }
}
/// For the position in this surface, of what `Scene::cut` says.
pub(super) fn cut(cut: i32, g: &Geometry) -> i32 {
    let sheet = g.role == sumi_proto::window::desktop::SHEET;
    if sheet { cut } else { 0 }
}
#[derive(Debug, Default)]
pub(super) enum Grab {
    #[default]
    None,
    Frame {
        part: Hit,
        button: u16,
        x: u32,
        y: u32,
        start: Geometry,
    },
    Context {
        id: u64,
        part: Hit,
        x: u32,
        y: u32,
    },
    Client(u8),
}
impl Grab {
    pub(super) fn route(
        &mut self,
        scene: &mut Scene,
        layout: &AttachedDesktop,
        room: Room,
        e: &ScreenInput,
        out: &mut Routing,
    ) -> Option<Command> {
        let image = &mut scene.layers.top_mut()?.image;
        let (x, y) = (scene.x, scene.y);
        let g = &mut image.geometry;
        let hit = g.pick(x, y, e.mods == sumi_proto::screen::mods::SUPER);
        let cut = cut(scene.cut, g);
        let pos = Some((
            x as i32 - g.content.x as i32,
            y as i32 - g.content.y as i32 + cut,
        ));
        match (e.kind, e.code, e.value) {
            (KEY, _, _) if scene.focused => out.send(e, None),
            (BUTTON, 1..=3, 1) => {
                let bit = 1 << (e.code - 1);
                match self {
                    Self::Client(mask) => {
                        if *mask & bit == 0 {
                            *mask |= bit;
                            out.send(e, pos);
                        }
                    }
                    Self::Frame { .. } | Self::Context { .. } => {}
                    Self::None => {
                        let focus = hit != Hit::Desk;
                        if scene.focused != focus {
                            scene.focused = focus;
                            out.actions.push(Action::Focus(focus));
                        }
                        let system = focus
                            && g.role == 0
                            && e.mods == sumi_proto::screen::mods::SUPER
                            && matches!(e.code, 1 | 2);
                        if system {
                            *self = Self::Frame {
                                button: e.code,
                                part: if e.code == 1 {
                                    Hit::Title
                                } else {
                                    Hit::SuperResize
                                },
                                x,
                                y,
                                start: *g,
                            };
                        } else if hit == Hit::Content {
                            *self = Self::Client(bit);
                            out.send(e, pos);
                        } else if e.code == 2 && focus {
                            *self = Self::Context {
                                id: image.surface,
                                part: hit,
                                x,
                                y,
                            };
                        } else if e.code == 1 {
                            *self = Self::Frame {
                                part: hit,
                                button: e.code,
                                x,
                                y,
                                start: *g,
                            };
                        }
                    }
                }
            }
            (BUTTON, 1..=3, 0) => match self {
                Self::Client(mask) if *mask & (1 << (e.code - 1)) != 0 => {
                    *mask &= !(1 << (e.code - 1));
                    out.send(e, pos);
                    if *mask == 0 {
                        *self = Self::None;
                    }
                }
                Self::Context { id, part, .. } if e.code == 2 => {
                    let matched = *id == image.surface && *part == hit;
                    *self = Self::None;
                    if matched {
                        return Some(Command::FrameMenu);
                    }
                }
                Self::Frame { part, button, .. } if e.code == *button => {
                    let matched = *part == hit;
                    *self = Self::None;
                    if matched {
                        match hit {
                            Hit::Close => out.actions.push(Action::Close),
                            Hit::Minimize => return Some(Command::MINIMIZE),
                            Hit::Maximize => {
                                return Some(Command::Place(sumi_proto::window::MAXIMIZED));
                            }
                            Hit::Restore => {
                                return Some(Command::Place(sumi_proto::window::NORMAL));
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            },
            (MOTION, _, _) => match *self {
                Self::Context { x: px, y: py, .. } if px.abs_diff(x) > 4 || py.abs_diff(y) > 4 => {
                    *self = Self::None
                }
                Self::Frame {
                    part,
                    x: px,
                    y: py,
                    start,
                    ..
                } => {
                    if start.mode != sumi_proto::window::NORMAL {
                        return None;
                    }
                    let shift = |base: u32, at: u32, from: u32, min: u32, max: u32| {
                        (i64::from(base) + i64::from(at) - i64::from(from))
                            .clamp(i64::from(min), i64::from(max)) as u32
                    };
                    let r = start.content;
                    let (mx, my) = if start.bare { (0, 0) } else { (4, 28) };
                    let (maxw, maxh) = if start.relative.is_some() {
                        (
                            sumi_proto::window::CHILD_WIDTH,
                            sumi_proto::window::CHILD_HEIGHT,
                        )
                    } else {
                        sumi_proto::window::image_limit(if start.policy {
                            sumi_proto::window::FEATURE_POLICY
                        } else {
                            0
                        })
                    };
                    // Not into the room at the top. What is there already may stay.
                    let least_y = (room.top + my).min(r.y);
                    // Dialogs and windows that keep their own size may lie under the bar.
                    let bar = if start.policy && start.relative.is_none() {
                        room.bottom
                    } else {
                        0
                    };
                    let end = layout.height.saturating_sub(bar + mx);
                    let c = &mut g.content;
                    match part {
                        Hit::Title => {
                            c.x = shift(r.x, x, px, mx, layout.width - r.w - mx);
                            c.y = shift(r.y, y, py, least_y, end.saturating_sub(r.h).max(least_y));
                        }
                        Hit::Border | Hit::SuperResize => {
                            // Pick axes at press time. Corners extend 12 px along
                            // the frame, never into client content.
                            let outer = start.outer();
                            let free = part == Hit::SuperResize;
                            if !free && px < outer.x + 12 {
                                c.w = shift(r.w, px, x, 160, maxw.min(r.x + r.w - mx));
                                c.x = r.x + r.w - c.w;
                            } else if free || px + 12 >= outer.x + outer.w {
                                c.w = shift(r.w, x, px, 160, maxw.min(layout.width - r.x - mx));
                            }
                            if !free && py < outer.y + 12 {
                                // The lower edge stays, but not under a bar that came
                                // since the press. The bar leaves 132 pixels and the
                                // room 205, so there are 100 for the content.
                                let low = (r.y + r.h).min(end);
                                let h = low.saturating_sub(r.y);
                                c.h = shift(h, py, y, 100, maxh.min(low - least_y));
                                c.y = low - c.h;
                            } else if free || py + 12 >= outer.y + outer.h {
                                c.h = shift(
                                    r.h,
                                    y,
                                    py,
                                    100,
                                    maxh.min(end.saturating_sub(r.y)).max(100),
                                );
                            }
                        }
                        _ => return None,
                    }
                    out.geometry = Some(*g);
                }
                Self::Client(_) => out.send(e, pos),
                Self::None if hit == Hit::Content && scene.focused => out.send(e, pos),
                _ => {}
            },
            _ => {}
        }
        None
    }
}
