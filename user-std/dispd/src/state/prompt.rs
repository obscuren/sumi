//! The admin box (plan 7d Task 5, spec §16.5): `privd` asks through the prompt connection,
//! `dispd` draws the box on the screen asked for and takes every key there until Enter or Esc.
//!
//! - Each screen has a queue of boxes; the first is shown, the rest wait. At most
//!   [`BOXES_MAX`] wait across all screens (`BUSY` past it). A zero ticket is the screen in
//!   front when the request arrives; a ticket no attached screen has is `NOT_FOUND`.
//! - While a box is shown on a screen, its mark is `■ admin` ([`State::mark`]) and, in front,
//!   the status row is drawn even over a borrow ([`State::row_hidden`]); every pass that draws
//!   anything ends with the row and the box ([`Action::Box`]), and the framebuffer is never
//!   checked against the screen's buffer (the box covers it).
//! - Keys: `dispd`'s own keys first (a switch, Ctrl+Alt+Backspace); every other press on the
//!   screen in front goes to its box, never to the screen's program or borrower, nor the
//!   mouse. Characters come from the `us` layout (Shift counts; with Ctrl, Alt or Super a key
//!   types nothing); Backspace (and its repeat) takes the last one out; Enter answers with the
//!   password, Esc cancels. Keys held when a box appears are released to their screen.
//!   The first key counts when the person can have read the box ([`State::box_hears`]).
//! - Taking a borrowed screen back leaves the box ([`State::end_borrow`] logs
//!   `box still shown on N`): the user's check that a box is `dispd`'s own.
//! - The password is held in a [`Password`], cleared when dropped, and never in a log line.

use std::fmt;

use sumi_input::layout::{Layout, Mods};
use sumi_proto::screen::{PROMPT_PASSWORD_MAX, Ticket, mods};
use sumi_proto::{BUSY, NOT_FOUND, OK, Status};
use zeroize::Zeroizing;

use super::{Action, Mark, Rect, SLOTS, State, picture, slot};
use crate::keys::usage;

/// The most boxes shown or waiting, across every screen.
pub const BOXES_MAX: usize = 16;

/// What a box asks: `<program> wants to <action>`, `as <user>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asked {
    pub program: String,
    pub user: String,
    pub action: String,
}

/// A password typed into a box: cleared when dropped; its `Debug` shows nothing of it.
#[derive(Clone, PartialEq, Eq)]
pub struct Password(Zeroizing<String>);

impl Password {
    fn new() -> Password {
        // Room for the most there may be: pushing never moves (and leaves behind) the bytes.
        Password(Zeroizing::new(String::with_capacity(PROMPT_PASSWORD_MAX)))
    }

    /// The password's bytes (UTF-8).
    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }

    /// Its length in characters (the dots the box shows).
    pub fn chars(&self) -> usize {
        self.0.chars().count()
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password(..)")
    }
}

/// A box's answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Esc.
    Cancelled,
    /// Enter, with what was typed.
    Password(Password),
}

/// The box shown on a screen, as it is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoxView<'a> {
    pub program: &'a str,
    pub user: &'a str,
    pub action: &'a str,
    /// The characters typed so far.
    pub typed: usize,
}

/// A box on a screen, shown or waiting.
#[derive(Clone, Debug)]
pub(super) struct Asking {
    id: u64,
    asked: Asked,
    typed: Password,
}

/// A withdrawal can race the last upload of a password box. Only a
/// completion after repainting its replacement may restore ordinary input.
#[derive(Clone, Copy, Debug, Default)]
pub(super) enum Reveal {
    #[default]
    Initial,
    NeedsPaint,
    Painted,
    Visible(u64),
}

impl State {
    pub(super) fn hide_private_input(&mut self) {
        self.uncovered(self.last_ns);
        if self.require_prompt_ack {
            self.reveal = Reveal::NeedsPaint;
        }
    }

    pub fn replacement_painted(&mut self) {
        if matches!(self.reveal, Reveal::NeedsPaint) {
            self.reveal = Reveal::Painted;
        }
    }

    pub fn replacement_displayed(&mut self, now: u64) -> bool {
        if !self.output_blocked && matches!(self.reveal, Reveal::Painted) {
            self.reveal = Reveal::Visible(now);
            self.uncovered(now);
            return true;
        }
        false
    }

    pub(super) fn awaiting_replacement(&self, time: u64) -> bool {
        match self.reveal {
            Reveal::Initial => false,
            Reveal::NeedsPaint | Reveal::Painted => true,
            Reveal::Visible(at) => time <= at,
        }
    }

    pub(super) fn cancel_all_boxes(&mut self) {
        for n in SLOTS {
            self.cancel_boxes(n);
        }
    }

    pub(super) fn cancel_desktop_boxes(&mut self) {
        self.cancel_boxes(super::DESKTOP);
    }
    pub(super) fn cancel_boxes(&mut self, n: u8) {
        while self.boxed(n) {
            self.close_box(n, Some(Answer::Cancelled));
        }
    }

    pub fn require_visible_prompt(&mut self) {
        self.require_prompt_ack = true;
        self.visible_prompt = None;
    }
    pub fn prompt_id(&self) -> Option<u64> {
        Some(self.screen(self.front)?.boxes.front()?.id)
    }
    pub fn prompt_displayed(&mut self, id: u64, now: u64) -> bool {
        if !self.output_blocked
            && self.prompt_id() == Some(id)
            && self.visible_prompt.map(|p| p.0) != Some(id)
        {
            self.visible_prompt = Some((id, now));
            return true;
        }
        false
    }

    /// Whether a box is shown on screen `n`.
    pub(super) fn boxed(&self, n: u8) -> bool {
        self.screen(n).is_some_and(|s| !s.boxes.is_empty())
    }

    /// The box shown on screen `n`, if any.
    pub fn shown_box(&self, n: u8) -> Option<BoxView<'_>> {
        let b = self.screen(n)?.boxes.front()?;
        Some(BoxView {
            program: &b.asked.program,
            user: &b.asked.user,
            action: &b.asked.action,
            typed: b.typed.chars(),
        })
    }

    /// A box asked for as `id` (the program's, unique among those waiting) on the screen with
    /// `ticket` (zeros: the screen in front): shown at once if its screen has none, else
    /// queued. Its answer comes as [`Action::Answer`].
    pub fn prompt(&mut self, id: u64, ticket: &Ticket, asked: Asked) -> Status {
        let n = if self.desktop_ticket(ticket) {
            if self.front != super::DESKTOP {
                return BUSY;
            }
            super::DESKTOP
        } else if *ticket == [0; 16] {
            self.front
        } else {
            match self.by_ticket(ticket) {
                Some((n, _)) => n,
                None => return NOT_FOUND,
            }
        };
        if n == super::DESKTOP && (self.reviewing() || self.protected()) {
            return BUSY;
        }
        let waiting: usize = self.screens.iter().map(|s| s.boxes.len()).sum();
        if waiting >= BOXES_MAX {
            return BUSY;
        }
        let Some(i) = slot(n) else { return NOT_FOUND };
        self.screens[i].boxes.push_back(Asking {
            id,
            asked,
            typed: Password::new(),
        });
        if self.screens[i].boxes.len() == 1 {
            if n == super::DESKTOP {
                self.reset_desktop();
            }
            self.show_box(n, true);
        }
        OK
    }

    /// The asker of box `id` closed it with no answer: the box is dropped, a shown one logged
    /// `box on N withdrawn`. `privd` closes it when the requester left (ruling T5-I1), at its
    /// own 120 s deadline, and by ending; the log line names all three (task 5 rereview).
    pub fn prompt_gone(&mut self, id: u64) {
        for (i, screen) in self.screens.iter_mut().enumerate() {
            match screen.boxes.iter().position(|b| b.id == id) {
                Some(0) => {
                    if self.config.log_frames {
                        let n = SLOTS[i];
                        self.out.push(Action::Log(format!("box on {n} withdrawn")));
                    }
                    self.close_box(SLOTS[i], None);
                    if SLOTS[i] == self.front {
                        self.gone_by_itself();
                    }
                    return;
                }
                Some(at) => {
                    screen.boxes.remove(at);
                    return;
                }
                None => {}
            }
        }
    }

    /// Screen `n`'s first box is shown (`first`: it had none before).
    fn show_box(&mut self, n: u8, first: bool) {
        if self.config.log_frames {
            if !self.require_prompt_ack {
                self.out.push(Action::Log(format!("prompt on {n}")));
            }
            if first {
                self.out.push(Action::Log(format!(
                    "screen {n} mark {}",
                    Mark::Admin.word()
                )));
            }
        }
        // Keys held for the screen are released there: what follows is the box's.
        self.release_held(n, self.last_ns);
        if n == self.front {
            self.unread = true;
            // Phase 9.11 K1 (decision 3, K1d): on F6 the box comes over the frozen copy of the
            // desktop's frame from the dialog's first F6 paint, repainted whole (the next box
            // may be another size), inside the rim.
            if n == super::DESKTOP {
                self.out.push(Action::Clear);
            } else if !first {
                // Off F6 a queued box is drawn over the screen's own picture again, never
                // over the remains of the box before it: boxes differ in size, and a strip
                // of an old request (or its ringed Allow) must not show beside the new one.
                self.redraw_front();
            }
            self.out.push(Action::Box { screen: n });
        }
    }

    /// Whether one of `dispd`'s dialogs holds the screen in front: an admin box there, or the
    /// consent sheet on F6. While one does, a red rim runs around the whole output (phase 9.11
    /// K1, decision 3, [`crate::dialog::rim`]); on F6 the dialog's backdrop is a frozen copy
    /// of the desktop's frame from the dialog's first F6 paint ([`crate::dialog::Frozen`],
    /// K1d), not the terminal background.
    pub fn rimmed(&self) -> bool {
        self.boxed(self.front) || (self.front == super::DESKTOP && self.reviewing())
    }

    /// Whether one of `dispd`'s dialogs is up on F6, in front or not: an admin box there
    /// (shown or waiting) or the consent sheet. While it is, the frozen backdrop is kept
    /// (phase 9.11 K1d, [`crate::dialog::Frozen`]).
    pub fn desktop_dialog(&self) -> bool {
        self.boxed(super::DESKTOP) || self.reviewing()
    }

    /// A press (or Backspace's repeat) for the box in front.
    pub(super) fn box_key(&mut self, code: u16) {
        if self.require_prompt_ack
            && !self
                .visible_prompt
                .is_some_and(|(id, at)| self.prompt_id() == Some(id) && self.last_ns > at)
        {
            self.missed(code);
            return;
        }
        let n = self.front;
        let held = self.mods.bits();
        // A shell shortcut such as Super+Enter must not dismiss the
        // trusted box and expose subsequent typing to the client.
        if held & (mods::CTRL | mods::ALT | mods::SUPER) != 0 {
            return;
        }
        let Some(b) = slot(n).and_then(|i| self.screens[i].boxes.front_mut()) else {
            return;
        };
        match code {
            usage::ENTER | usage::KP_ENTER => {
                let typed = std::mem::replace(&mut b.typed, Password::new());
                self.close_box(n, Some(Answer::Password(typed)));
            }
            usage::ESCAPE => self.close_box(n, Some(Answer::Cancelled)),
            usage::BACKSPACE => {
                self.repeat_backspace = true;
                b.typed.0.pop();
                self.out.push(Action::Box { screen: n });
            }
            _ => {
                let shift = if held & mods::SHIFT != 0 {
                    Mods::SHIFT
                } else {
                    Mods::NONE
                };
                let Some(c) = Layout::by_name("us").and_then(|l| l.char_for(code, shift)) else {
                    return;
                };
                if b.typed.0.len() + c.len_utf8() <= PROMPT_PASSWORD_MAX {
                    b.typed.0.push(c);
                    self.out.push(Action::Box { screen: n });
                }
            }
        }
    }

    /// Screen `n`'s shown box is done (`answer`: `None` if its asker is gone): the next is
    /// shown, or the screen as it was, with its own mark.
    fn close_box(&mut self, n: u8, answer: Option<Answer>) {
        let Some(i) = slot(n) else { return };
        let Some(done) = self.screens[i].boxes.pop_front() else {
            return;
        };
        if n == self.front {
            self.visible_prompt = None;
            self.hide_private_input();
        }
        if let Some(answer) = answer {
            self.out.push(Action::Answer {
                id: done.id,
                answer,
            });
        }
        if n == super::DESKTOP {
            self.reset_desktop();
        }
        if !self.screens[i].boxes.is_empty() {
            self.show_box(n, false);
            return;
        }
        if self.config.log_frames {
            let mark = self.screens[i].mark.word();
            self.out
                .push(Action::Log(format!("screen {n} mark {mark}")));
        }
        if n != self.front {
            return;
        }
        self.redraw_front();
    }

    pub(super) fn redraw_front(&mut self) {
        let n = self.front;
        let Some(i) = slot(n) else { return };
        let whole = self.whole();
        let screen = &self.screens[i];
        match (&screen.borrow, screen.conn) {
            (Some(b), _) => {
                self.out.push(Action::Bars);
                if let Some(buffer) = b.latest {
                    let rects: Vec<Rect> = vec![picture(&b.geometry)];
                    self.out.push(Action::Present {
                        control: b.ids.control,
                        buffer,
                        rects,
                    });
                }
            }
            (None, Some(_)) => self.out.push(Action::Copy {
                screen: n,
                rects: vec![whole],
            }),
            (None, None) => self.out.push(Action::Clear),
        }
        self.out.push(Action::Row);
    }

    /// The end of a pass ([`State::take`]) with a box shown in front: no check, and if the
    /// pass drew anything, the row and the box drawn last, over it.
    pub(super) fn box_over(&self, out: &mut Vec<Action>) {
        let front = self.front;
        debug_assert!(self.boxed(front));
        let drew = out.iter().any(|a| {
            matches!(
                a,
                Action::Copy { .. }
                    | Action::Present { .. }
                    | Action::Bars
                    | Action::Clear
                    | Action::Row
                    | Action::Box { .. }
            )
        });
        out.retain(|a| !matches!(a, Action::Row | Action::Box { .. } | Action::Check { .. }));
        if drew {
            out.push(Action::Row);
            out.push(Action::Box { screen: front });
        }
    }
}
