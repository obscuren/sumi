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
    context_hit: Option<Choice>,
    context_press: Option<Choice>,
    pressed: Option<(u64, u16)>,
    revision: u64,
    shown: u64,
}
#[derive(Clone, Copy, PartialEq)]
enum Choice {
    Open,
    Quit,
}

impl Tray {
    // Keep icon coordinates stable while a tooltip or confirmation expands
    // leftwards. The compositor clips the unused part of the backing store.
    pub fn width(&self) -> u32 {
        if self.notice.is_some() || self.confirm.is_some() || self.hover.is_some() {
            super::TRAY_WIDTH
        } else if self.rows.is_empty() {
            if self.quiet { 16 } else { 0 }
        } else {
            4 + 26 * self.rows.len().min(6) as u32
        }
    }
    pub(crate) fn first_icon(&self) -> i32 {
        super::TRAY_WIDTH as i32 - 2 - 26 * self.rows.len().min(6) as i32
    }
    // The host keeps both actions inside its own strip. Quit stays
    // under the invoking icon and Open sits at the opposite end.
    pub(crate) fn context(&self) -> Option<(i32, i32, &str)> {
        let owner = self.confirm?;
        let i = self.rows.iter().position(|p| p.0 == owner)?;
        let quit = self.first_icon() + i as i32 * 26;
        let open = if quit < 80 { 106 } else { 2 };
        Some((quit, open, &self.rows[i].1.label))
    }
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
        if self.confirm.is_some() {
            self.revision = self.revision.wrapping_add(1);
        }
        self.context_press = None;
        self.context_hit = None;
        self.hover = None;
        self.pressed = None;
        self.confirm = None;
    }
    pub fn motion(&mut self, x: i32, y: i32) {
        if let Some((quit, open, _)) = self.context() {
            if !(0..super::TRAY_WIDTH as i32).contains(&x)
                || !(0..super::HEIGHT as i32).contains(&y)
            {
                self.reset();
                return;
            }
            self.context_hit = if !(4..26).contains(&y) {
                None
            } else if (quit..quit + 26).contains(&x) {
                Some(Choice::Quit)
            } else if (open..open + 52).contains(&x) {
                Some(Choice::Open)
            } else {
                None
            };
            return;
        }
        self.hover = if (self.first_icon()..158).contains(&x)
            && (4..26).contains(&y)
            && self.shown == self.revision
        {
            self.rows
                .get(((x - self.first_icon()) / 26) as usize)
                .map(|p| p.0)
        } else {
            None
        };
    }
    pub fn button(&mut self, button: u16, down: bool) -> Option<Message> {
        if self.shown != self.revision {
            self.pressed = None;
            self.context_press = None;
            return None;
        }
        if let Some(owner) = self.confirm {
            if down {
                self.context_press = self.context_hit.filter(|_| button == 1);
                if self.context_press.is_none() {
                    self.reset();
                }
                return None;
            }
            let choice = self.context_press.take()?;
            let matched = button == 1 && self.context_hit == Some(choice);
            self.reset();
            return matched.then_some(match choice {
                Choice::Quit => Message::Quit(owner),
                Choice::Open => Message::Activate(owner),
            });
        }
        let hit = self.hover.map(|t| (t, button));
        if down {
            self.pressed = hit;
            return None;
        }
        let (token, b) = self.pressed.take()?;
        if hit != Some((token, b)) {
            return None;
        }
        match b {
            2 => {
                self.context_hit = Some(Choice::Quit);
                self.confirm = Some(token);
                self.revision = self.revision.wrapping_add(1);
                None
            }
            1 => Some(Message::Activate(token)),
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
        assert_eq!(t.width(), 0);
        t.replace(vec![(1, item.clone())]);
        assert_eq!(t.width(), 30);
        t.presented(t.revision());
        t.motion(131, 7);
        assert_eq!(t.hover, None);
        t.motion(132, 7);
        assert_eq!(t.width(), 160);
        t.motion(131, 7);
        assert_eq!(t.width(), 30);
        t.presented(t.revision());
        t.motion(136, 7);
        assert!(t.button(2, true).is_none());
        assert!(t.button(2, false).is_none());
        t.presented(t.revision());
        t.button(1, true);
        t.replace(vec![(2, item)]);
        t.motion(136, 7);
        assert_eq!(t.button(1, false), None);
        t.presented(t.revision());
        t.motion(136, 7);
        t.button(1, true);
        assert_eq!(t.button(1, false), Some(Message::Activate(2)));
        t.button(2, true);
        t.button(2, false);
        t.presented(t.revision());
        t.motion(-1, 30);
        assert_eq!(t.confirm, None);
        t.presented(t.revision());
        t.motion(136, 7);
        t.button(2, true);
        t.button(2, false);
        t.presented(t.revision());
        t.button(1, true);
        assert_eq!(t.button(1, false), Some(Message::Quit(2)));
    }
}
