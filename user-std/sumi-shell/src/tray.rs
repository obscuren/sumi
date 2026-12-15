use sumi_exchange::tray::{Item, Message};
/// Only the tokens in the last presented snapshot can be clicked.
/// Registry updates and seat changes invalidate a pending press.
#[derive(Default)]
pub struct Tray {
    pub(crate) notice: Option<sumi_exchange::notice::Preview>,
    pub(crate) quiet: bool,
    pub(crate) rows: Vec<(u64, Item)>,
    pub(crate) hover: Option<u64>,
    pub(crate) confirm: Option<u64>,
    pressed: Option<(u64, u16)>,
    revision: u64,
    shown: u64,
}
impl Tray {
    pub fn display(&mut self, notice: Option<sumi_exchange::notice::Preview>) {
        self.reset();
        self.notice = notice;
        self.revision = self.revision.wrapping_add(1);
    }
    pub fn notice_button(
        &mut self,
        button: u16,
        down: bool,
        inside: bool,
    ) -> Option<sumi_exchange::notice::Message> {
        use sumi_exchange::notice::Message as N;
        let token = self.notice.as_ref().map_or(0, |p| p.token);
        if down {
            self.pressed = (inside && self.shown == self.revision).then_some((token, button));
            return None;
        }
        if self.pressed.take() != Some((token, button)) || !inside {
            return None;
        }
        if button == 3 {
            self.quiet = !self.quiet;
            return Some(N::Quiet(self.quiet));
        }
        let p = self.notice.as_ref()?;
        match button {
            1 if p.notice.action.is_some() => Some(N::Click(token)),
            1 | 2 => Some(N::Dismiss(token)),
            _ => None,
        }
    }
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
    fn stale_notice_presses_cannot_act_and_middle_click_toggles_quiet() {
        use sumi_exchange::notice::{Message as N, Notice, Preview};
        let preview = |token| Preview {
            token,
            source: "Meter".into(),
            notice: Notice {
                key: 1,
                title: "Ready".into(),
                detail: String::new(),
                progress: None,
                seconds: 10,
                action: Some("show".into()),
            },
        };
        let mut t = Tray::default();
        t.display(Some(preview(1)));
        t.presented(t.revision());
        t.notice_button(1, true, true);
        t.display(Some(preview(2)));
        t.presented(t.revision());
        assert_eq!(t.notice_button(1, false, true), None);
        t.notice_button(1, true, true);
        assert_eq!(t.notice_button(1, false, true), Some(N::Click(2)));
        t.notice_button(3, true, true);
        assert_eq!(t.notice_button(3, false, true), Some(N::Quiet(true)));
        t.display(None);
        t.presented(t.revision());
        t.notice_button(3, true, true);
        assert_eq!(t.notice_button(3, false, true), Some(N::Quiet(false)));
    }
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
