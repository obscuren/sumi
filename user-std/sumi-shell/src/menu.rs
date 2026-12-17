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
}
impl Menu {
    pub const WIDTH: u32 = 240;
    pub const ROWS: usize = 10;
    pub fn open(bar: &Bar, target: Target) -> Option<Self> {
        let mut rows = Vec::new();
        let title = |i: &Item| bar.label(i);
        let desktop = bar.workspace.desktop;
        let mut task = None;
        let heading = match target {
            Target::Start => {
                if bar.terminal {
                    rows.push(("New Terminal    Super+Enter".into(), Action::Terminal));
                    if let Some(label) = &bar.shortcut {
                        rows.push((label.clone(), Action::Shortcut));
                    }
                }
                for n in 1..=bar.workspace.count {
                    rows.push((
                        format!("Desktop {n}{}", if n == desktop { "   •" } else { "" }),
                        bar.manage(0, SWITCH, n),
                    ));
                }
                if bar.terminal {
                    use sumi_exchange::program::SessionAction::*;
                    for (title, action) in [
                        ("Lock Screen", Lock),
                        ("Log Out…", Logout),
                        ("Restart…", Restart),
                        ("Shut Down…", Shutdown),
                    ] {
                        rows.push((title.into(), Action::Session(action)));
                    }
                }
                for i in &bar.items {
                    rows.push((
                        format!("{}   {}", i.desktop, title(i)),
                        bar.manage(i.id, ACTIVATE, 0),
                    ));
                }
                "Sumi".into()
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
            let n = line.prefix(Self::WIDTH - 88);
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
    pub fn height(&self) -> u32 {
        32 + 22 * self.rows.len().min(Self::ROWS) as u32
    }
    pub fn step(&mut self, delta: i32) {
        self.pressed = None;
        self.page_press = None;
        self.selected =
            (self.selected as i64 + i64::from(delta)).rem_euclid(self.rows.len() as i64) as usize;
        self.offset = self
            .offset
            .min(self.selected)
            .max((self.selected + 1).saturating_sub(Self::ROWS));
    }
    pub fn choose(&self, bar: &Bar) -> Option<Action> {
        let action = &self.rows.get(self.selected)?.1;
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
    fn hit(&self, x: i32, y: i32) -> Option<usize> {
        if !(4..Self::WIDTH as i32 - 4).contains(&x) || !(28..self.height() as i32 - 4).contains(&y)
        {
            return None;
        }
        Some(self.offset + ((y - 28) / 22) as usize)
    }
    pub fn hover(&mut self, x: i32, y: i32) {
        if let Some(i) = self.hit(x, y) {
            self.selected = i;
        }
    }
    pub fn click(&mut self, bar: &Bar, x: i32, y: i32, down: bool) -> Option<Action> {
        let arrow = (self.headings.len() > 1 && (3..25).contains(&y) && (190..234).contains(&x))
            .then_some(if x < 212 { -1 } else { 1 });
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
