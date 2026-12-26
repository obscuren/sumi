//! Desktop-specific state. The extra slot holds only trusted prompts.
//! No console connection, mark ticket or borrow is ever installed there.
use super::*;
use crate::room::Waiting;
use sumi_proto::screen::Input;
use sumi_proto::window::watch::Watch;
use sumi_proto::window::{SeatInput, SeatState};

pub const DESKTOP: u8 = 6;

/// A keyboard that opened again repeats a key that is still down within this time. No
/// keyboard waits longer than a second before a repeat.
const REPEATS_NS: u64 = 2_000_000_000;

#[derive(Default)]
pub(super) struct Desktop {
    live: bool,
    stopping: bool,
    watch: Option<(u64, Watch)>,
    pub(super) previous: u8,
    epoch: u64,
    changed: bool,
    /// What `windowd` has not been sent yet, oldest first.
    pub(super) input: Waiting,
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
        self.drop_review();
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
            self.gone_by_itself();
        }
        self.cancel_start();
        self.desktop = Desktop::default();
        self.pauses.forget(DESKTOP);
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
    /// The keyboard or the mouse closed at `now`.
    pub fn device_closed(&mut self, mouse: bool, now: u64) {
        self.clock(now);
        if mouse {
            self.input_broken();
        } else {
            self.disconnected();
        }
    }
    /// It is open again at `now`. What came in between is lost.
    pub fn device_opened(&mut self, mouse: bool, now: u64) {
        self.clock(now);
        if mouse {
            self.input_broken();
        } else {
            self.opened_ns = now;
            self.device_lost();
        }
    }
    /// With a new decoder, the repeat of a key that is still down may be tagged as a
    /// press. So the first one of each key held now is no press, for a while.
    pub fn disconnected(&mut self) {
        self.blocked_keys
            .extend(self.held.keys().copied().filter(|k| *k < 256));
        self.device_lost();
    }
    /// Whether `e` only says that a key is down which was so before the keyboard closed.
    /// A press long after it opened again is a new one: the key was let go meanwhile.
    pub(super) fn old_key(&mut self, e: &InputEvent) -> bool {
        if e.value == 1 && e.time_ns.saturating_sub(self.opened_ns) >= REPEATS_NS {
            self.blocked_keys.remove(&e.code);
        }
        self.blocked_keys.contains(&e.code)
    }
    /// The driver lost events, or its queue was full. After a full queue it still knows which keys
    /// are down and sends their repeats. After a keyboard without room it starts anew, and a key
    /// that is still down comes back as a press.
    pub fn reset_reader(&mut self, mouse: bool) {
        if mouse {
            self.buttons_down = 0;
            self.input_broken();
        } else {
            self.blocked_keys.clear();
            self.device_lost();
        }
    }
    /// Revoke input before any output recovery work. Emergency switches
    /// still work, but no ordinary key may enter the previous session.
    pub fn output_lost(&mut self) {
        self.output_blocked = true;
        self.require_visible_prompt();
        self.input_broken();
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
        self.input_broken();
        self.buttons_owned = 0;
        self.redraw_front();
        true
    }
    /// The keyboard lost events, so nobody knows which keys are down.
    pub fn device_lost(&mut self) {
        self.typing.lost(self.now_ns.max(self.last_ns));
        self.input_broken();
        // A password that is half typed would go on without its middle.
        self.unread = true;
        self.held.clear();
        self.mods = Modifiers::default();
    }
    /// Input was lost, or what it was meant for. The keys that are down stay known, but
    /// no screen hears of them again.
    fn input_broken(&mut self) {
        // Only the screen in front was typed for. But where one waits for a pause already,
        // a key may have come just now that nobody heard of.
        let at = self.now_ns.max(self.last_ns);
        self.pauses.renew(at);
        if self.front_hears() {
            if self.front == DESKTOP {
                self.tell_loss(at);
            } else {
                self.pauses.begin(self.front, at);
            }
        } else if self.unread || self.form_waits() {
            // What the person typed can have been for the line behind the box.
            self.pauses.begin(self.front, at);
        }
        let switched = self.interrupt_form();
        self.cancel_start();
        self.cancel_review();
        self.release_held(self.front, self.last_ns);
        if !switched {
            self.reset_desktop();
        }
    }
    /// A new epoch, and what waits is thrown away. If a key was among it, that is a loss,
    /// whatever takes the desktop away: the rest of the line can still come.
    pub(super) fn reset_desktop(&mut self) {
        if !self.has_desktop() {
            return;
        }
        if self.desktop.input.typed() {
            self.tell_loss(self.now_ns.max(self.last_ns));
        }
        self.desktop.input.clear();
        self.release_held(DESKTOP, self.last_ns);
        let d = &mut self.desktop;
        // Zero after exhaustion is invalid on the wire and forces retirement.
        d.epoch = d.epoch.checked_add(1).unwrap_or(0);
        if d.watch.take().is_some() {
            d.stopping = true;
            self.out.push(Action::Row)
        }
        d.changed = true;
    }
    pub(super) fn takes_input(&self) -> bool {
        self.has_desktop() && !self.protected() && !self.boxed(DESKTOP) && !self.reviewing()
    }
    pub(super) fn desktop_input(&mut self, e: ScreenInput) {
        if !self.takes_input() {
            if e.kind == input::KEY && e.value == 1 {
                self.missed(e.code);
            }
            return;
        }
        if !self.desktop.input.add(e) {
            self.input_lost();
        }
    }
    /// The time now, for a loss that has no time of its own.
    pub fn clock(&mut self, now: u64) {
        self.now_ns = now;
    }
    // A blocked state is superseded by the latest epoch. Input is never
    // delivered ahead of the reset.
    pub fn pending_state(&self) -> Option<SeatState> {
        self.desktop_state().filter(|_| self.desktop.changed)
    }
    pub fn sent_state(&mut self) {
        self.desktop.changed = false;
    }
    /// The oldest input that waits, as much of it as one message holds.
    pub fn take_input(&mut self) -> Option<SeatInput> {
        let d = &mut self.desktop;
        if d.changed || d.input.is_empty() {
            return None;
        }
        Some(SeatInput {
            epoch: d.epoch,
            input: Input {
                events: d.input.take_part(),
            },
        })
    }
    /// Puts back what [`State::take_input`] gave, for a channel without room. It is
    /// still the oldest.
    pub fn untake_input(&mut self, unsent: SeatInput) {
        self.desktop.input.put_back(unsent.input.events);
    }
    /// The keyboard is as it was, so the keys that are down stay known: a chord of
    /// `dispd`'s own goes on. The desktop hears no more of them.
    fn input_lost(&mut self) {
        self.tell_loss(self.last_ns);
        self.reset_desktop();
    }
    /// `windowd` asked for another size and has a new seat.
    #[cfg(feature = "desktop-tests")]
    pub fn resized(&mut self) {
        self.reset_desktop();
    }
    /// Input for the desktop was lost at `at`, and what waits goes too. The log does not say
    /// how much that is: it could be the length of a password. A device that closes and opens
    /// again is one loss.
    fn tell_loss(&mut self, at: u64) {
        let waited = !self.desktop.input.is_empty();
        self.desktop.input.clear();
        if self.pauses.begin(DESKTOP, at) || waited {
            self.out.push(Action::Log("desktop input lost".into()));
        }
    }
}
