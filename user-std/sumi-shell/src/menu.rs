//! A menu owns a snapshot of the choices visible when it opened. Never
//! resolve an old index in a new list of windows.
use super::*;
use sumi_proto::window::{MAXIMIZED, NORMAL};

pub struct Menu {
    pub(crate) heading: String,
    pub(crate) rows: Vec<(String, Action)>,
    pub(crate) selected: usize,
    pub(crate) offset: usize,
    desktop: u8,
    pressed: Option<usize>,
}
impl Menu {
    pub const WIDTH: u32 = 240;
    pub const ROWS: usize = 10;
    pub fn open(bar: &Bar, target: Target) -> Option<Self> {
        let mut rows = Vec::new();
        let title = |i: &Item| {
            i.title
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("Untitled")
                .to_string()
        };
        let desktop = bar.workspace.desktop;
        let heading = match target {
            Target::Start => {
                for n in 1..=bar.workspace.count {
                    rows.push((
                        format!("Desktop {n}{}", if n == desktop { "   •" } else { "" }),
                        bar.manage(0, SWITCH, n),
                    ));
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
            heading,
            rows,
            selected: 0,
            offset: 0,
            pressed: None,
            desktop,
        })
    }
    pub fn height(&self) -> u32 {
        32 + 22 * self.rows.len().min(Self::ROWS) as u32
    }
    pub fn step(&mut self, delta: i32) {
        self.pressed = None;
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
