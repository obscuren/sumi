use super::*;

/// Recency can change as observations arrive. Keep a separate order for
/// the current user gesture so a focus change cannot reorder the choices.
#[derive(Default)]
pub struct Switcher {
    recent: Vec<u64>,
    pub(crate) order: Vec<u64>,
    pub(crate) index: usize,
}
impl Switcher {
    pub const WIDTH: u32 = 400;
    pub const HEIGHT: u32 = 162;
    pub(crate) const ROWS: usize = 7;
    pub fn height(&self) -> u32 {
        8 + 22 * self.order.len().clamp(1, Self::ROWS) as u32
    }
    pub fn observe(&mut self, bar: &Bar) {
        let live = |id: &u64| bar.items.iter().any(|w| w.id == *id);
        self.recent.retain(live);
        for w in bar.items.iter().rev() {
            if !self.recent.contains(&w.id) {
                self.recent.push(w.id);
            }
        }
        if let Some(i) = self
            .recent
            .iter()
            .position(|&id| id == bar.workspace.active)
        {
            self.recent[..=i].rotate_right(1);
        }
        let next = self
            .order
            .iter()
            .cycle()
            .skip(self.index)
            .take(self.order.len())
            .find(|id| live(id))
            .copied();
        self.order.retain(live);
        self.index = self
            .order
            .iter()
            .position(|id| Some(*id) == next)
            .unwrap_or(0);
    }
    pub fn selected(&self) -> Option<u64> {
        self.order.get(self.index).copied()
    }
    pub fn begin(&mut self, bar: &Bar) -> Option<u64> {
        self.observe(bar);
        self.order.clone_from(&self.recent);
        self.index = usize::from(self.order.len() > 1 && self.order[0] == bar.workspace.active);
        self.selected()
    }
    pub fn advance(&mut self) -> Option<u64> {
        if !self.order.is_empty() {
            self.index = (self.index + 1) % self.order.len();
        }
        self.selected()
    }
    pub fn cancel(&mut self) {
        self.order.clear();
        self.index = 0;
    }
    pub fn accept(&mut self, bar: &Bar) -> Option<Action> {
        let id = self.selected()?;
        self.cancel();
        bar.items
            .iter()
            .find(|i| i.id == id)
            .map(|_| bar.manage(id, ACTIVATE, 0))
    }
}
