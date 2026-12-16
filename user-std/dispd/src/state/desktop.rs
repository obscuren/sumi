//! Desktop-specific state. The extra slot holds only trusted prompts.
//! No console connection, mark ticket or borrow is ever installed there.
use super::*;
use sumi_proto::screen::Input;
use sumi_proto::window::watch::Watch;
use sumi_proto::window::{SeatInput, SeatState};

pub const DESKTOP: u8 = 6;

#[derive(Default)]
pub(super) struct Desktop {
    live: bool,
    stopping: bool,
    watch: Option<(u64, Watch)>,
    pub(super) previous: u8,
    epoch: u64,
    changed: bool,
    input: Vec<ScreenInput>,
}

impl State {
    pub fn stopping(&self) -> bool {
        self.desktop.stopping
    }
    /// A frame stamped with the replacement epoch proves windowd
    /// processed the withdrawal. Until then keep the warning visible.
    pub fn received_frame(&mut self, epoch: u64) {
        if self.desktop.epoch == epoch {
            self.desktop.stopping = false
        }
    }
    pub fn watch(&self) -> Option<Watch> {
        self.desktop.watch.map(|(_, w)| w)
    }
    pub fn stop_owner(&mut self, conn: u64) {
        if self.desktop.watch.is_some_and(|(id, _)| id == conn) {
            self.reset_desktop()
        }
    }
    pub(super) fn begin_watch(&mut self, owner: u64, w: Watch) {
        self.desktop.watch = Some((owner, w));
    }
    pub fn has_desktop(&self) -> bool {
        self.desktop.live
    }
    pub fn register_desktop(&mut self) -> Result<(), Status> {
        if self.has_desktop() {
            return Err(BUSY);
        }
        self.desktop.live = true;
        self.reset_desktop();
        self.out.push(Action::Row);
        Ok(())
    }
    pub fn retire_desktop(&mut self) {
        if !self.has_desktop() {
            return;
        }
        self.cancel_review();
        self.cancel_desktop_boxes();
        if self.front == DESKTOP {
            let live = |n| self.screen(n).is_some_and(|s| s.conn.is_some());
            let previous = self.desktop.previous;
            let target = if (1..=5).contains(&previous) && live(previous) {
                previous
            } else {
                (1..=5).find(|&n| live(n)).unwrap_or(1)
            };
            self.switch(target, self.last_ns);
        }
        self.cancel_start();
        self.desktop = Desktop::default();
        self.out.push(Action::Row);
    }
    pub fn desktop_state(&self) -> Option<SeatState> {
        let foreground = self.front == DESKTOP;
        self.has_desktop().then_some(SeatState {
            epoch: self.desktop.epoch,
            foreground,
            watch: self.watch(),
            enabled: foreground
                && !self.output_blocked
                && !self.protected()
                && !self.boxed(DESKTOP)
                && !self.reviewing(),
        })
    }
    /// With a new decoder, a typematic make may be tagged as a press.
    /// Require a physical break for controls still down at disconnect.
    pub fn disconnected(&mut self) {
        self.blocked_keys
            .extend(self.held.keys().copied().filter(|k| *k < 256));
        self.device_lost();
    }
    /// In-band loss: the decoder still tracks held keys and sends repeats.
    pub fn reset_reader(&mut self, mouse: bool) {
        if mouse {
            self.buttons_down = 0;
        } else {
            self.blocked_keys.clear();
        }
        self.device_lost();
    }
    /// Revoke input before any output recovery work. Emergency switches
    /// still work, but no ordinary key may enter the previous session.
    pub fn output_lost(&mut self) {
        self.output_blocked = true;
        self.require_visible_prompt();
        self.disconnected();
        self.buttons_owned = 0;
        self.cancel_all_boxes();
        self.hide_private_input();
        self.lock_output();
        self.redraw_front();
    }
    /// Called only on completion of a fresh private upload.
    pub fn output_restored(&mut self) -> bool {
        if !std::mem::take(&mut self.output_blocked) {
            return false;
        }
        self.disconnected();
        self.buttons_owned = 0;
        self.redraw_front();
        true
    }
    pub fn device_lost(&mut self) {
        let switched = self.interrupt_form();
        self.cancel_start();
        self.cancel_review();
        self.release_held(self.front, self.last_ns);
        self.held.clear();
        self.mods = Modifiers::default();
        if !switched {
            self.reset_desktop();
        }
    }
    pub(super) fn reset_desktop(&mut self) {
        if !self.has_desktop() {
            return;
        }
        self.release_held(DESKTOP, self.last_ns);
        let d = &mut self.desktop;
        // Zero after exhaustion is invalid on the wire and forces retirement.
        d.epoch = d.epoch.checked_add(1).unwrap_or(0);
        if d.watch.take().is_some() {
            d.stopping = true;
            self.out.push(Action::Row)
        }
        d.input.clear();
        d.changed = true;
    }
    pub(super) fn desktop_input(&mut self, e: ScreenInput) {
        if !self.protected() && !self.boxed(DESKTOP) && !self.reviewing() {
            if self.desktop.input.len() >= MAX_INPUTS {
                self.input_lost();
            } else {
                self.desktop.input.push(e);
            }
        }
    }
    // A blocked state is superseded by the latest epoch. Input is never
    // delivered ahead of the reset. A full input channel forces a reset.
    pub fn pending_state(&self) -> Option<SeatState> {
        self.desktop_state().filter(|_| self.desktop.changed)
    }
    pub fn sent_state(&mut self) {
        self.desktop.changed = false;
    }
    pub fn take_input(&mut self) -> Option<SeatInput> {
        let d = &mut self.desktop;
        if d.changed || d.input.is_empty() {
            return None;
        }
        Some(SeatInput {
            epoch: d.epoch,
            input: Input {
                events: std::mem::take(&mut d.input),
            },
        })
    }
    pub fn input_lost(&mut self) {
        if self.front == DESKTOP {
            self.held.clear();
            self.mods = Modifiers::default();
        }
        self.reset_desktop();
    }
}
