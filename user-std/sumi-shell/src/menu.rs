//! A menu owns a snapshot of the choices visible when it opened. Never
//! resolve an old index in a new list of windows.
use super::*;
use sumi_proto::window::{MAXIMIZED, NORMAL};

pub struct Menu {
    pub(crate) headings: Vec<String>,
    pub(crate) page: usize,
    page_press: Option<i32>,
    pub(crate) rows: Vec<(String, Action)>,
    pub(crate) selected: usize,
    pub(crate) offset: usize,
    desktop: u8,
    task: Option<(u64, u8)>,
    pressed: Option<usize>,
    dialog_height: Option<u32>,
}
impl Menu {
    pub const WIDTH: u32 = 268;
    pub(crate) const HEADING: Rect = Rect::new(34, 3, Self::WIDTH - 88, 22);
    pub(crate) const ARROWS: [Rect; 2] = [
        Rect::new(Self::WIDTH as i32 - 50, 3, 21, 21),
        Rect::new(Self::WIDTH as i32 - 28, 3, 21, 21),
    ];
    // A child has a 65,536 pixel quota. With both etched rules this
    // fits eleven actions, and longer lists retain their full model.
    pub const ROWS: usize = 11;
    pub fn open(bar: &Bar, target: Target) -> Option<Self> {
        let mut rows = Vec::new();
        let title = |i: &Item| bar.label(i);
        let desktop = bar.workspace.desktop;
        let mut task = None;
        let heading = match target {
            Target::Start => {
                if !bar.terminal {
                    return None;
                }
                rows.push(("Terminal".into(), Action::Terminal));
                for (i, name) in bar.pins.1.iter().enumerate() {
                    rows.push((name.clone(), Action::Favourite(bar.pins.0, i as u16, false)));
                }
                if let Some(label) = &bar.shortcut {
                    rows.push((label.clone(), Action::Shortcut));
                }
                if bar.launcher_relay {
                    rows.push((String::new(), Action::Separator));
                    rows.push(("Launch…".into(), Action::Launch));
                }
                use sumi_exchange::program::SessionAction::*;
                rows.extend([
                    (String::new(), Action::Separator),
                    ("Lock".into(), Action::Session(Lock)),
                    ("Log out".into(), Action::Session(Logout)),
                    ("Shut down…".into(), Action::Power),
                ]);
                String::new()
            }
            Target::Window(id) => {
                let i = bar.item(id)?;
                task = Some((id, i.state));
                let mut add =
                    |s: &str, op, val| rows.push((s.to_string(), bar.manage(id, op, val)));
                if i.state == MINIMIZED {
                    add("Restore", ACTIVATE, 0);
                } else if i.state != NORMAL {
                    add("Restore", SET_STATE, NORMAL);
                }
                if i.state != MINIMIZED {
                    add("Minimise", SET_STATE, MINIMIZED);
                }
                if !matches!(i.state, MAXIMIZED | MINIMIZED) {
                    add("Maximise", SET_STATE, MAXIMIZED);
                }
                for n in 1..=bar.workspace.count {
                    if n != desktop {
                        add(&format!("Move to desktop {n}"), MOVE_TO, n);
                    }
                }
                add("Close", CLOSE, 0);
                title(i)
            }
            _ => return None,
        };
        Some(Self {
            headings: vec![heading],
            page: 0,
            page_press: None,
            rows,
            selected: 0,
            offset: 0,
            pressed: None,
            dialog_height: None,
            desktop,
            task,
        })
    }
    /// Keep a fixed popup size. A long context title can be read with
    /// the two header arrows or Left and Right on the keyboard.
    pub fn paginate(&mut self, size: u8) -> Result<(), sumi_gfx::text::Error> {
        use sumi_gfx::text::{Face, layout_primary};
        let title = self.headings.concat();
        let mut tail = title.as_str();
        let mut parts = Vec::new();
        while !tail.is_empty() {
            let line = layout_primary(tail, Face::Title, size, 1)?;
            let n = line.prefix(Self::HEADING.w);
            if n == 0 {
                return Ok(());
            }
            parts.push(tail[..n].to_string());
            tail = &tail[n..];
        }
        if !parts.is_empty() {
            self.headings = parts;
            self.page = 0
        }
        Ok(())
    }
    pub fn turn(&mut self, delta: i32) {
        self.pressed = None;
        self.page_press = None;
        self.page =
            (self.page as i64 + i64::from(delta)).rem_euclid(self.headings.len() as i64) as usize;
    }
    pub(crate) fn start(&self) -> bool {
        self.task.is_none() && self.headings[0].is_empty()
    }
    pub(crate) fn row_height(&self) -> u32 {
        if self.start() && self.rows.len() >= Self::ROWS + 2 {
            20
        } else {
            22
        }
    }
    pub(crate) fn row_y(&self, i: usize) -> i32 {
        if self.start() {
            4 + self.rows[self.offset..i]
                .iter()
                .map(|(_, a)| {
                    if *a == Action::Separator {
                        8
                    } else {
                        self.row_height() as i32
                    }
                })
                .sum::<i32>()
        } else {
            28 + 22 * (i - self.offset) as i32
        }
    }
    pub fn height(&self) -> u32 {
        self.dialog_height.unwrap_or_else(|| {
            if self.start() {
                if self.rows.len() >= Self::ROWS + 2 {
                    244
                } else {
                    (self.row_y(self.rows.len()) as u32 + 4).max(100)
                }
            } else {
                (32 + 22 * self.rows.len().min(9) as u32).max(100)
            }
        })
    }
    pub(crate) fn visible_end(&self) -> usize {
        (self.offset..self.rows.len())
            .take_while(|i| self.row_y(i + 1) <= self.height() as i32 - 4)
            .last()
            .map_or(self.offset, |i| i + 1)
    }
    #[cfg(any(test, target_os = "sumi"))]
    pub(crate) fn dialog(&mut self, title: String, rows: Vec<(String, Action)>) {
        self.dialog_height = Some(self.height());
        self.headings = vec![title];
        self.rows = rows;
        self.selected = 0;
        self.offset = 0;
        self.pressed = None;
    }
    pub fn step(&mut self, delta: i32) {
        self.pressed = None;
        self.page_press = None;
        self.selected =
            (self.selected as i64 + i64::from(delta)).rem_euclid(self.rows.len() as i64) as usize;
        if self.rows[self.selected].1 == Action::Separator {
            self.selected = if delta < 0 {
                self.selected - 1
            } else {
                self.selected + 1
            };
        }
        self.offset = self.offset.min(self.selected);
        while self.selected >= self.visible_end() {
            self.offset += 1;
        }
    }
    /// The wheel turned by `value`: positive is toward the user, and goes down.
    pub fn wheel(&mut self, value: i32) {
        self.step(value.signum());
    }
    pub fn choose(&self, bar: &Bar) -> Option<Action> {
        let action = &self.rows.get(self.selected)?.1;
        if *action == Action::Separator
            || (*action == Action::Launch && !bar.launcher_relay)
            || matches!(action,Action::Favourite(rev,..) if *rev!=bar.pins.0)
        {
            return None;
        }
        if bar.workspace.desktop != self.desktop {
            return None;
        }
        if let Some((id, state)) = self.task
            && bar.item(id)?.state != state
        {
            return None;
        }
        if let Action::Manage(q) = action
            && (q.generation != bar.workspace.generation
                || matches!(q.operation, MOVE_TO | SWITCH) && q.value > bar.workspace.count)
        {
            return None;
        }
        if let Action::Manage(q) = action
            && q.target != 0
            && !bar
                .items
                .iter()
                .any(|i| i.id == q.target && (q.operation == ACTIVATE || i.desktop == self.desktop))
        {
            return None;
        }
        Some(action.clone())
    }
    /// The chooser keeps the popup lease. Distribute its buttons in the
    /// available space, reserving the title and two focus pixels per side.
    pub(crate) fn dialog_button(&self, index: usize) -> Option<Rect> {
        let pitch = (self.dialog_height? - 28) / self.rows.len() as u32;
        let h = (pitch - 4).min(30);
        Some(Rect::new(
            14,
            (26 + index as u32 * pitch + (pitch - h) / 2) as i32,
            Self::WIDTH - 28,
            h,
        ))
    }
    pub(crate) fn button_pressed(&self, i: usize) -> bool {
        self.pressed == Some(i) && self.selected == i
    }
    fn hit(&self, x: i32, y: i32) -> Option<usize> {
        if self.dialog_height.is_some() {
            return (0..self.rows.len()).find(|&i| {
                self.dialog_button(i).is_some_and(|r| {
                    (r.x..r.x + r.w as i32).contains(&x) && (r.y..r.y + r.h as i32).contains(&y)
                })
            });
        }
        if self.start() {
            if !(38..Self::WIDTH as i32 - 4).contains(&x) {
                return None;
            }
            return (self.offset..self.visible_end()).find(|&i| {
                self.rows[i].1 != Action::Separator
                    && (self.row_y(i)..self.row_y(i) + self.row_height() as i32).contains(&y)
            });
        }
        if !(4..Self::WIDTH as i32 - 4).contains(&x) || !(28..self.height() as i32 - 4).contains(&y)
        {
            return None;
        }
        let i = self.offset + ((y - 28) / 22) as usize;
        (i < self.rows.len()).then_some(i)
    }
    pub fn hover(&mut self, x: i32, y: i32) {
        if let Some(i) = self.hit(x, y) {
            self.selected = i;
        }
    }
    pub fn click(&mut self, bar: &Bar, x: i32, y: i32, down: bool) -> Option<Action> {
        let arrow = Self::ARROWS
            .iter()
            .position(|r| {
                self.headings.len() > 1
                    && (r.x..r.x + r.w as i32).contains(&x)
                    && (r.y..r.y + r.h as i32).contains(&y)
            })
            .map(|i| if i == 0 { -1 } else { 1 });
        if down {
            self.page_press = arrow
        } else if let Some(a) = self.page_press.take() {
            if arrow == Some(a) {
                self.turn(a)
            }
            return None;
        }
        let hit = self.hit(x, y);
        if down {
            self.pressed = hit;
            self.hover(x, y);
            return None;
        }
        let old = self.pressed.take()?;
        if hit != Some(old) {
            return None;
        }
        self.selected = old;
        self.choose(bar)
    }
}
