//! The shell is a set of ordinary clients. The desktop connection is
//! sufficient for drawing, observing and making window management requests.
#[cfg(target_os = "sumi")]
pub mod guest;
mod launcher;
mod menu;
mod paint;
pub mod storage;
mod tray;
pub use launcher::Launcher;
pub use tray::Tray;
mod switcher;
pub use menu::Menu;
pub use switcher::Switcher;
#[cfg(test)]
mod tests;

use sumi_gfx::Rect;
use sumi_proto::{BAD_MESSAGE, Status, window::desktop::*};
pub const HEIGHT: u32 = 30;
pub const CLOCK: u32 = 204;
pub const TRAY_WIDTH: u32 = 160;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Target {
    Start,
    Desktop(u8),
    Window(u64),
    Previous,
    Next,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Part {
    pub target: Target,
    pub rect: Rect,
}
pub struct Layout {
    pub width: u32,
    pub parts: Vec<Part>,
    pub tray: Rect,
    pub clock: Rect,
    desks: Rect,
    offset: usize,
    hidden: usize,
}
impl Layout {
    pub fn hit(&self, x: i32, y: i32) -> Option<Target> {
        self.parts
            .iter()
            .find(|p| {
                let r = p.rect;
                (x.wrapping_sub(r.x) as u32) < r.w && (y.wrapping_sub(r.y) as u32) < r.h
            })
            .map(|p| p.target)
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Action {
    Session(sumi_exchange::program::SessionAction),
    Terminal,
    Favourite(u64, u16, bool),
    Launch,
    Separator,
    Power,
    Shortcut,
    Manage(Manage),
    Menu(Target),
    Redraw,
}
pub struct Bar {
    terminal: bool,
    launcher_relay: bool,
    pins: (u64, Vec<String>),
    tray_width: u32,
    shortcut: Option<String>,
    workspace: Workspace,
    revision: u64,
    items: Vec<Item>,
    offset: usize,
    pressed: Option<(Target, u16)>,
}
impl Bar {
    pub fn new(generation: u64) -> Self {
        Self {
            terminal: false,
            launcher_relay: false,
            pins: Default::default(),
            tray_width: 0,
            shortcut: None,
            workspace: Workspace {
                generation,
                desktop: 1,
                count: 1,
                active: 0,
            },
            revision: 0,
            items: vec![],
            offset: 0,
            pressed: None,
        }
    }
    pub fn workspace(&mut self, w: Workspace) -> Result<(), Status> {
        if self.workspace.generation != w.generation
            || w.desktop == 0
            || w.desktop > w.count
            || w.count > 16
        {
            return Err(BAD_MESSAGE);
        }
        if self.workspace.desktop != w.desktop {
            self.offset = 0;
            self.pressed = None;
        }
        self.workspace = w;
        Ok(())
    }
    pub fn windows(&mut self, mut w: Windows) -> Result<(), Status> {
        if self.workspace.generation != w.generation
            || w.revision <= self.revision
            || !matches!(w.reason, SNAPSHOT | UPDATE | RESYNC)
            || w.items.len() > WINDOWS
        {
            return Err(BAD_MESSAGE);
        }
        // A document title cannot insert a control character into a
        // text run shared by the shell or impersonate another button.
        for item in &mut w.items {
            if let Some(t) = item.title.as_mut() {
                t.retain(|c| {
                    !c.is_control() && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
                });
            }
        }
        self.revision = w.revision;
        w.items.sort_by_key(|i| i.id);
        self.items = w.items;
        if let Some((Target::Window(id), _)) = self.pressed
            && self.item(id).is_none()
        {
            self.pressed = None;
        }
        self.offset = self.offset.min(self.current().count().saturating_sub(1));
        Ok(())
    }
    fn label(&self, item: &Item) -> String {
        fn name(item: &Item) -> &str {
            item.title
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("Untitled")
        }
        let same = |i: &&Item| i.desktop == item.desktop && name(i) == name(item);
        let mut group = self.items.iter().filter(same);
        if group.clone().nth(1).is_none() {
            return name(item).to_string();
        }
        let n = group.position(|w| w.id == item.id).unwrap_or(0) + 1;
        format!("{n} · {}", name(item))
    }
    fn current(&self) -> impl Iterator<Item = &Item> {
        self.items
            .iter()
            .filter(|w| w.desktop == self.workspace.desktop)
    }
    fn item(&self, id: u64) -> Option<&Item> {
        self.current().find(|i| i.id == id)
    }
    pub fn layout(&self, width: u32) -> Layout {
        let width = width.clamp(168, 1920);
        let mut parts = vec![];
        let mut x = 4;
        let mut add = |target, x, y, w, h| {
            parts.push(Part {
                target,
                rect: Rect::new(x as i32, y, w, h),
            })
        };
        add(Target::Start, x, 4, 70, 22);
        x += 74;
        let count = u32::from(self.workspace.count);
        let cell = 24.min((width - 90) / count);
        let desks = Rect::new(x as i32, 4, cell * count + 2, 22);
        x += 2;
        for i in 1..=self.workspace.count {
            add(Target::Desktop(i), x, 6, cell - 2, 18);
            x += cell;
        }
        x += 8;
        let mut end = width - 4;
        let spare = end.saturating_sub(x);
        let cw = if spare >= CLOCK + 96 {
            CLOCK
        } else if spare >= 140 {
            80
        } else {
            0
        };
        end -= cw;
        let clock = Rect::new(end as i32, 4, cw, 22);
        let tw = if spare >= CLOCK + self.tray_width + 176 {
            self.tray_width
        } else {
            0
        };
        end = end.saturating_sub(tw + if tw == 0 { 0 } else { 4 });
        let tray = Rect::new(end as i32, 4, tw, 22);
        let mut room = end.saturating_sub(x);
        let count = self.current().count();
        let scroll = count > 0 && room < (count as u32) * 84 && room >= 68;
        if scroll {
            add(Target::Previous, x, 4, 18, 22);
            x += 22;
            room -= 44;
        }
        let visible = if room >= 24 {
            count.min((room as usize / 84).max(1))
        } else {
            0
        };
        let hidden = count - visible;
        let offset = self.offset.min(hidden);
        let slot = 224.min(room / visible.max(1) as u32);
        for item in self.current().skip(offset).take(visible) {
            add(Target::Window(item.id), x, 4, slot - 4, 22);
            x += slot;
        }
        if scroll {
            add(Target::Next, end - 22, 4, 18, 22);
        }
        Layout {
            width,
            parts,
            clock,
            tray,
            desks,
            offset,
            hidden,
        }
    }
    /// Keep a stale press from scrolling beyond the last visible page.
    pub fn displayed(&mut self, layout: &Layout) {
        self.offset = layout.offset;
    }
    pub fn reset(&mut self) {
        self.pressed = None;
    }
    pub fn press(&mut self, target: Option<Target>, button: u16) {
        self.pressed = target.map(|t| (t, button));
    }
    pub fn manage(&self, id: u64, operation: u8, value: u8) -> Action {
        Action::Manage(Manage {
            generation: self.workspace.generation,
            target: id,
            operation,
            value,
            x: 0,
            y: 0,
            w: 0,
            h: 0,
        })
    }
    pub fn release(&mut self, target: Option<Target>, button: u16) -> Option<Action> {
        let (pressed, b) = self.pressed.take()?;
        if button != b || target != Some(pressed) {
            return None;
        }
        if button == 2 && matches!(pressed, Target::Window(_)) {
            return Some(Action::Menu(pressed));
        }
        if button != 1 {
            return None;
        }
        Some(match pressed {
            Target::Start if self.terminal => Action::Menu(pressed),
            Target::Start => return None,
            Target::Desktop(n) => self.manage(0, SWITCH, n),
            Target::Window(id) => {
                self.item(id)?;
                if self.workspace.active == id {
                    self.manage(id, SET_STATE, MINIMIZED)
                } else {
                    self.manage(id, ACTIVATE, 0)
                }
            }
            Target::Next | Target::Previous => {
                self.offset = if pressed == Target::Next {
                    self.offset
                        .saturating_add(1)
                        .min(self.current().count().saturating_sub(1))
                } else {
                    self.offset.saturating_sub(1)
                };
                Action::Redraw
            }
        })
    }
}
pub fn power_clock(
    reboot: bool,
    deadline: u64,
    now: u64,
    wall: i64,
    zone: &sumi_tz::Rule,
) -> String {
    let left = deadline.saturating_sub(now).div_ceil(1_000_000_000);
    let t = zone.calendar(wall.saturating_add(left as i64));
    let action = if reboot { "Restart" } else { "Power off" };
    let countdown = if left >= 3600 {
        format!("{}:{:02} h", left / 3600, left / 60 % 60)
    } else {
        format!("{}:{:02}", left / 60, left % 60)
    };
    format!("{action} {:02}:{:02} · {countdown}", t.hour, t.minute)
}
#[test]
fn desktop_power_clock_handles_an_expired_deadline_and_midnight() {
    assert_eq!(
        power_clock(false, 0, 9, 0, &sumi_tz::Rule::UTC),
        "Power off 00:00 · 0:00"
    );
    assert_eq!(
        power_clock(true, 65_000_000_000, 0, 86340, &sumi_tz::Rule::UTC),
        "Restart 00:00 · 1:05"
    );
}
pub fn clock(user: &str, secs: i64, zone: &sumi_tz::Rule) -> String {
    let t = zone.calendar(secs);
    let day = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][usize::from(t.weekday)];
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ][usize::from(t.month) - 1];
    format!(
        "{user} · {day} {} {month} · {:02}:{:02}",
        t.day, t.hour, t.minute
    )
}
