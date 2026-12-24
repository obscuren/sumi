use super::Pane;
use consoled::{
    history::Bounded,
    jobs::{Jobs, Out},
    screen,
};
use sumi_proto::{screen::mods, window::*};
use sumi_term::{
    keys::{self, KeyModes, Mods},
    layout::Layout,
};
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shortcut {
    Copy,
    Paste,
    Select,
    Middle,
    Drag,
}
fn brackets(t: &Bounded, jobs: &Jobs) -> bool {
    t.modes().bracketed_paste && !jobs.modes().canonical
}
fn moves(e: &LocalInput) -> bool {
    e.position.is_some() && e.kind == MOTION && e.code != SCROLL
}
impl Pane {
    /// One event can yield either a text edit or a control sequence.
    /// Never re-encode a printable key after the compositor translated it.
    pub fn input(
        &mut self,
        term: &mut Bounded,
        jobs: &mut Jobs,
        events: &[LocalInput],
        edits: &[Edit],
    ) -> (Vec<Out>, Option<Shortcut>) {
        let mut out = Vec::new();
        let mut shortcut = None;
        let mut edits = edits.iter().peekable();
        for (i, k) in events.iter().enumerate() {
            if let Some(p) = k.position {
                match (k.kind, k.code, k.value) {
                    (BUTTON, 1, 1) if k.mods == 0 && self.in_selection(term, p) => {
                        shortcut = Some(Shortcut::Drag)
                    }
                    (BUTTON, 1, 1) => self.start(term, p),
                    // The click is over before its proof comes.
                    (BUTTON, 1, 0) if shortcut == Some(Shortcut::Drag) => shortcut = None,
                    (BUTTON, 1, 0) if self.dragging => {
                        self.extend(term, p, true);
                        if self.selection.is_some() && term.selects_more() {
                            shortcut = Some(Shortcut::Select);
                        }
                    }
                    (BUTTON, 3, 1) if k.mods == 0 => shortcut = Some(Shortcut::Middle),
                    (MOTION, SCROLL, v) => self.scroll(term, v.saturating_mul(-3)),
                    // Each one reads all rows it selects, and the next one does that again.
                    (MOTION, _, _) if events.get(i + 1).is_some_and(moves) => (),
                    (MOTION, _, _) => self.extend(term, p, false),
                    _ => (),
                }
                continue;
            }
            if k.kind != KEY || !matches!(k.value, 1 | 2) {
                continue;
            }
            if k.mods & mods::SUPER != 0 {
                // The proof is not for a modifier either.
                if k.mods == mods::SUPER && k.value == 1 && k.code < 0xe0 {
                    shortcut = match k.code {
                        6 => Some(Shortcut::Copy),
                        0x19 => Some(Shortcut::Paste),
                        _ => None,
                    }
                }
                continue;
            }
            let mods = Mods(k.mods as u8);
            if let Some(pages) = screen::scroll_key(k.code, mods) {
                self.scroll(term, pages * (term.rows().saturating_sub(1).max(1) as i32));
                continue;
            }
            let encoded;
            let bytes = if let Some(edit) = edits.next_if(|edit| usize::from(edit.index) == i) {
                if edit.kind != COMMIT_TEXT {
                    continue;
                }
                edit.text.as_bytes()
            } else {
                let m = term.modes();
                encoded = keys::encode(
                    k.code,
                    mods,
                    &KeyModes {
                        app_cursor: m.app_cursor,
                        app_keypad: m.app_keypad,
                    },
                    Layout::by_name("us").expect("built-in layout"),
                );
                encoded.as_bytes()
            };
            if !bytes.is_empty() {
                self.clear();
                if term.display_offset() != 0 {
                    term.reset_display_offset();
                    self.invalidate()
                }
                out.extend(jobs.key(bytes));
            }
        }
        (out, shortcut)
    }
    /// Whether `paste` takes this text as things are now.
    pub fn takes(&self, t: &Bounded, jobs: &Jobs, text: &str) -> bool {
        !text.is_empty()
            && text.len() <= 4096
            && !text.chars().any(|c| c.is_control() && c != '\n')
            && (brackets(t, jobs) || !text.contains('\n'))
    }
    /// Clipboard text never synthesises control keys or executes a second
    /// line at a prompt. Preserve line breaks only in bracketed paste mode.
    pub fn paste(&mut self, t: &mut Bounded, jobs: &mut Jobs, text: &str) -> Option<Vec<Out>> {
        if !self.takes(t, jobs, text) {
            return None;
        }
        let bracket = brackets(t, jobs);
        self.clear();
        if t.display_offset() != 0 {
            t.reset_display_offset();
            self.invalidate()
        }
        let mut bytes = if bracket {
            format!("\x1b[200~{text}\x1b[201~").into_bytes()
        } else {
            text.as_bytes().to_vec()
        };
        let out = jobs.key(&bytes);
        sumi_term::discipline::wipe(&mut bytes);
        Some(out)
    }
}
