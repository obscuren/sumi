use sumi_exchange::tray::{Item, Message};
/// Only the tokens in the last presented snapshot can be clicked.
/// Registry updates and seat changes invalidate a pending press.
#[derive(Default)]
pub struct Tray {
    pub(crate) rows: Vec<(u64, Item)>,
    pub(crate) hover: Option<u64>,
    pub(crate) confirm: Option<u64>,
    pressed: Option<(u64, u16)>,
    revision: u64,
    shown: u64,
}
impl Tray {
    pub fn replace(&mut self, rows: Vec<(u64, Item)>) {
        self.reset();
        self.rows = rows;
        self.revision = self.revision.wrapping_add(1);
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn presented(&mut self, revision: u64) {
        self.shown = revision;
    }
    pub fn reset(&mut self) {
        self.hover = None;
        self.pressed = None;
        self.confirm = None;
    }
    pub fn motion(&mut self, x: i32, y: i32) {
        self.hover = if (2..158).contains(&x) && (4..26).contains(&y) && self.shown == self.revision
        {
            self.rows.get(((x - 2) / 26) as usize).map(|p| p.0)
        } else {
            None
        };
        if self.hover != self.confirm {
            self.confirm = None;
        }
    }
    pub fn button(&mut self, button: u16, down: bool) -> Option<Message> {
        let hit = self.hover.map(|t| (t, button));
        if down {
            self.pressed = hit;
            return None;
        }
        let (token, b) = self.pressed.take()?;
        if hit != Some((token, b)) {
            return None;
        }
        match (b, self.confirm.take()) {
            (2, _) => {
                self.confirm = Some(token);
                None
            }
            (1, Some(k)) if k == token => Some(Message::Quit(token)),
            (1, None) => Some(Message::Activate(token)),
            _ => None,
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replacing_a_hovered_item_or_leaving_cancels_confirmation() {
        let mut t = Tray::default();
        let item = Item {
            key: 9,
            label: "Counter".into(),
            icon: [0x920; 12],
        };
        t.replace(vec![(1, item.clone())]);
        t.presented(t.revision());
        t.motion(6, 7);
        assert!(t.button(2, true).is_none());
        assert!(t.button(2, false).is_none());
        t.button(1, true);
        t.replace(vec![(2, item)]);
        t.motion(6, 7);
        assert_eq!(t.button(1, false), None);
        t.presented(t.revision());
        t.motion(6, 7);
        t.button(1, true);
        assert_eq!(t.button(1, false), Some(Message::Activate(2)));
        t.button(2, true);
        t.button(2, false);
        t.motion(-1, 30);
        assert_eq!(t.confirm, None);
        t.motion(6, 7);
        t.button(2, true);
        t.button(2, false);
        t.button(1, true);
        assert_eq!(t.button(1, false), Some(Message::Quit(2)));
    }
}
