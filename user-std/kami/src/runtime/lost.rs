//! What was pressed behind a paste that got no text. The person typed it for a field with the text in
//! it, so a Return, a shortcut or a click on a button would send the form without that text. These do
//! nothing until the person has had time (`LOOK_NS`) to see that the text is missing. What is only typed
//! goes on: it stays in the field, and the person sees it there.
//!
//! That time begins with a picture and not with the loss. It has the [`strip`] that says so,
//! if there is a place for that. Nothing else tells the person, and on a slow machine a picture can take a
//! while. Keys have the time of their press, by the same clock, so this also finds those that were still on
//! their way. More keys do not make it longer, as in Suzuri: here nothing that was typed is missing, so no
//! line is cut in the middle.
use super::{
    clipboard::{COPY, CUT, PASTE, copies},
    *,
};
use crate::keys::*;
use sumi_proto::window::{BUTTON, KEY, LocalInput};
use sumi_window::{
    hold::LOOK_NS,
    strip::{Nothing, Seen},
};

impl Scene {
    /// A paste has ended without its text.
    pub(super) fn paste_lost(&mut self) {
        self.lost = Some(Seen::Due);
        self.strip.say(Nothing::Pasted, true)
    }
    /// What came to a window without a queue, which is any but the main one, and the main one of an app that
    /// no desktop started. `prepared`: the app is ready to end and takes nothing.
    pub(super) fn take_input(
        &mut self,
        events: Vec<LocalInput>,
        edits: Vec<sumi_proto::window::Edit>,
        prepared: bool,
    ) -> Result<()> {
        if prepared {
            self.not_taken(&events);
            return Ok(());
        }
        self.dispatch_input(events, edits)
    }
    /// The app is ready to end and takes no input. If that is called off, a paste is missing, and a key
    /// that is still held was never pressed for the window.
    pub(super) fn not_taken(&mut self, events: &[LocalInput]) {
        for e in events.iter().filter(|e| is_press(e)) {
            if e.kind == KEY && !self.out.contains(&e.code) {
                self.out.push(e.code)
            }
            if self.popup.is_some() {
                continue;
            }
            if (e.kind, e.code, e.mods) == (KEY, PASTE, SUPER) {
                self.paste_lost()
            } else if copies(e) {
                self.copy_lost(e.time_ns)
            }
        }
    }
    pub(super) fn picture_sent(&mut self) {
        self.tree.picture_sent();
        if let Some(lost) = &mut self.lost {
            lost.sent()
        }
        let place = self.lay_strip().map(|laid| laid.place);
        self.strip.sent(place)
    }
    pub(super) fn picture_ended(&mut self, shown: bool, now: u64) {
        self.tree.picture_ended(shown);
        self.seen_at(shown.then_some(now));
        if let Some(lost) = &mut self.lost {
            lost.ended(shown, now)
        }
        self.strip.ended(shown, now)
    }
    pub(super) fn is_behind(&self, e: &LocalInput) -> bool {
        self.held_back(e.time_ns)
    }
    /// Whether most keys of this time do nothing.
    pub(super) fn held_back(&self, time: u64) -> bool {
        match self.lost {
            None => false,
            Some(Seen::Shown(at)) => time < at.saturating_add(LOOK_NS),
            Some(_) => true,
        }
    }
    /// Whether a press without a text of its own goes on there: what belongs to typing, and a copy, cut
    /// or paste. Tab does too, or the letters after it would come into the field before. Everything
    /// else can be an action of the app.
    pub(super) fn only_types(&mut self, e: &LocalInput, seen: Option<&seen::Seen>) -> bool {
        match (e.kind, e.code) {
            (KEY, COPY | CUT | PASTE) if e.mods == SUPER => true,
            (KEY, TAB) => e.mods & !SHIFT == 0,
            (KEY, BACKSPACE | DELETE | LEFT | RIGHT | UP | DOWN | HOME | END)
            | (KEY, PAGE_UP | PAGE_DOWN) => {
                e.mods & !SHIFT == 0 && matches!(self.text_owner(), TextOwner::Responder(_))
            }
            // It moves the caret, and the letters after it belong there.
            (BUTTON, 1) => {
                let on = seen.filter(|seen| seen.menu.is_none() && seen.bar.is_none());
                let view = on.and_then(|seen| self.controls.views.get(&seen.on.as_ref()?.id));
                self.popup.is_none() && view.is_some_and(|v| takes_text(v) && v.click.is_none())
            }
            _ => false,
        }
    }
}
