//! Per-surface keyboard context. The seat establishes physical origin.
//! No application endpoint can write an input event into this path.
use sumi_input::layout::{Layout, Mods};
use sumi_proto::{BAD_MESSAGE, NO_SPACE, Status, UNAVAILABLE, window::*};
#[derive(Default)]
pub struct Keyboard {
    pub text: bool,
    accent: Option<char>,
    next: u64,
    ticket: Option<Gesture>,
    usage: Option<admission::Purpose>,
    chooser: bool,
}
impl Keyboard {
    pub fn reset(&mut self) {
        self.accent = None;
        self.ticket = None;
    }
    pub fn set_text(&mut self, enabled: bool) -> bool {
        self.text = enabled;
        !enabled && self.accent.take().is_some()
    }
    fn key(&mut self, e: &LocalInput) -> Option<(u8, String)> {
        use sumi_proto::screen::mods;
        // A text-mode change cannot arrive between events of one batch.
        if e.ends_composition() {
            self.accent = None;
            return None;
        }
        if e.kind != KEY || !matches!(e.value, 1 | 2) {
            return None;
        }
        if e.value == 1 && e.mods == mods::ALT && matches!(e.code, 0x34 | 0x35) {
            let accent = if e.code == 0x34 { '´' } else { '`' };
            self.accent = Some(accent);
            return Some((PREEDIT, accent.to_string()));
        }
        if matches!(e.code, 0x29 | 0x2a) && self.accent.take().is_some() {
            return Some((CANCEL_TEXT, String::new()));
        }
        if e.mods & !mods::SHIFT != 0 {
            return None;
        }
        let ch = Layout::by_name("us")?
            .char_for(e.code, Mods(e.mods as u8))
            .filter(|c| !c.is_control())?;
        let Some(accent) = self.accent.take() else {
            return Some((COMMIT_TEXT, ch.to_string()));
        };
        let base = "aeiouAEIOU";
        let mapped = if accent == '´' {
            "áéíóúÁÉÍÓÚ"
        } else {
            "àèìòùÀÈÌÒÙ"
        };
        let text = if ch == ' ' {
            accent.to_string()
        } else if let Some(i) = base.find(ch) {
            mapped.chars().nth(i)?.to_string()
        } else {
            format!("{accent}{ch}")
        };
        Some((COMMIT_TEXT, text))
    }
    pub fn edits(&mut self, events: &[LocalInput]) -> Vec<Edit> {
        if !self.text {
            return Vec::new();
        }
        events
            .iter()
            .enumerate()
            .filter_map(|(i, e)| {
                self.key(e).map(|(kind, text)| Edit {
                    index: i as u8,
                    kind,
                    text,
                })
            })
            .collect()
    }
    /// A serial is useful only on this precise stamped surface connection.
    /// The initiating endpoint consumes it for a single activation.
    pub fn issue(
        &mut self,
        epoch: u64,
        now: u64,
        events: &[LocalInput],
    ) -> Result<Option<Gesture>, Status> {
        let Some(e) = events
            .iter()
            .rev()
            .find(|e| e.value == 1 && (e.kind == BUTTON || (e.kind == KEY && e.code < 0xe0)))
        else {
            return Ok(None);
        };
        let expires = e.time_ns.checked_add(2_000_000_000).ok_or(BAD_MESSAGE)?;
        if now >= expires || e.time_ns > now {
            return Ok(None);
        }
        self.next = self.next.checked_add(1).ok_or(NO_SPACE)?;
        let ticket = Gesture {
            epoch,
            serial: self.next,
            expires,
        };
        use admission::Purpose;
        use sumi_proto::screen::mods::SUPER;
        self.chooser = matches!((e.kind, e.code, e.mods), (KEY, 0x28, 0) | (BUTTON, 1, 0));
        self.usage = match (e.kind, e.code, e.mods) {
            (KEY, 6, SUPER) => Some(Purpose::Copy),
            (KEY, 0x1b, SUPER) => Some(Purpose::Cut),
            (KEY, 0x19, SUPER) => Some(Purpose::Paste),
            (KEY, 0x12, SUPER) => Some(Purpose::Open),
            (KEY, 0x16, SUPER) => Some(Purpose::SaveAs),
            (BUTTON, 1, 0) => Some(Purpose::Drag),
            (BUTTON, 3, 0) => Some(Purpose::Primary),
            _ => None,
        };
        self.ticket = Some(ticket.clone());
        Ok(Some(ticket))
    }
    pub fn exchange(&mut self, q: admission::Evidence, now: u64) -> Result<(), Status> {
        if self.usage != Some(q.purpose)
            && !(self.chooser
                && matches!(
                    q.purpose,
                    admission::Purpose::Open | admission::Purpose::SaveAs
                ))
        {
            return Err(UNAVAILABLE);
        }
        self.consume(
            &Activate {
                epoch: q.epoch,
                serial: q.serial,
                target: 0,
            },
            now,
        )
    }
    pub fn consume(&mut self, q: &Activate, now: u64) -> Result<(), Status> {
        let t = self.ticket.as_ref().ok_or(UNAVAILABLE)?;
        if (q.epoch, q.serial) != (t.epoch, t.serial) || now >= t.expires {
            return Err(UNAVAILABLE);
        }
        self.ticket = None;
        Ok(())
    }
}
#[cfg(test)]
mod tests;
