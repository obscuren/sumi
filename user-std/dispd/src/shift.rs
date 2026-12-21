//! The startup Shift latch (KuraFS stage 6, 6J-3; recovery spec "Entry and trust"): whether
//! the person at the machine held Shift as it started, which `init` asks once per boot on the
//! startup-key connection ([`sumi_proto::screen::startup`]) to choose the rescue console.
//! On terminal recovery failure the same private connection accepts
//! [`ShowRecoveryLog`] independently of the latch (Stage 7B, D16 and K-R3).
//!
//! `dispd` is the only reader of the keyboard (D7), and a driver drops the events from before
//! `dispd` opened it (`sumi_rt::driver::InputServer`: a node without a reader drops them), so
//! the latch can only watch from the keyboard's attach:
//!
//! - The latch starts with `dispd` ([`ShiftLatch::new`]). The keyboard attaches when its open
//!   succeeds ([`ShiftLatch::attached`]; only the first attach counts).
//! - **The window** is [`SHIFT_WINDOW_NS`] from that attach (owner ruling 2026-12-19, Q4). When
//!   it closes, the answer is [`StartupShift::Held`] if either Shift had a key-down (or an
//!   autorepeat, which a keyboard sends only for a key still held) with no key-up after it, and
//!   [`StartupShift::NotHeld`] otherwise: down then up inside the window is not held.
//! - **No keyboard**: with no attach within [`KEYBOARD_WAIT_NS`] of the start, the answer is
//!   [`StartupShift::NoKeyboard`] at that moment (Q4: "Normal if no keyboard within 3 s"). A
//!   keyboard that attaches later changes nothing.
//! - **Once per boot**: the first [`ShiftLatch::poll`] at or past the deadline decides, and
//!   nothing after that changes the answer: not a later key, attach, reset or loss.
//! - Events are placed by their own time (`InputEvent::time_ns`, the kernel's monotonic clock,
//!   the clock `now` is read from): one stamped at or after the window's close never counts,
//!   even if it is read before the deadline's poll.
//! - Lost history clears what is held: an `InputReset` (the driver dropped events) or a lost
//!   keyboard (its driver closed it) inside the window forgets every Shift seen down, since its
//!   key-up may be among what was lost. Nothing is guessed toward Held.
//!
//! The clock is the caller's: every method that needs the time takes `now`, so host tests run
//! the window on a fake clock. Every boot pays the window: at most [`KEYBOARD_WAIT_NS`] +
//! [`SHIFT_WINDOW_NS`] (4.5 s) after `dispd` starts the answer is known. `dispd` does not wait
//! for it: its own start goes on, and only a request that comes before the decision waits.

use sumi_proto::header::Header;
use sumi_proto::input::{self, InputEvent};
use sumi_proto::screen::startup::{
    SHOW_RECOVERY_LOG, STARTUP_KEY, ShowRecoveryLog, StartupKey, StartupShift,
};
use sumi_proto::{BAD_MESSAGE, Status, UNSUPPORTED};

use crate::access::Access;
use crate::keys::usage;

/// How long the window stays open after the keyboard attaches (owner ruling 2026-12-19, Q4:
/// "Shift window 1.5 s from keyboard attach").
pub const SHIFT_WINDOW_NS: u64 = 1_500_000_000;

/// How long after `dispd` starts a keyboard may attach and still open a window (owner ruling
/// 2026-12-19, Q4: "Normal if no keyboard within 3 s"); past it, the answer is
/// [`StartupShift::NoKeyboard`].
pub const KEYBOARD_WAIT_NS: u64 = 3_000_000_000;

/// Left Shift's bit in [`ShiftLatch::down`].
const LEFT: u8 = 1;
/// Right Shift's bit.
const RIGHT: u8 = 2;

/// The latch (see the module docs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShiftLatch {
    /// When `dispd` started.
    started: u64,
    /// When the keyboard first attached.
    attached: Option<u64>,
    /// The Shift keys down now, as far as the window has seen: [`LEFT`], [`RIGHT`].
    down: u8,
    /// The answer, once decided.
    decided: Option<StartupShift>,
}

impl ShiftLatch {
    /// A latch that starts now.
    pub fn new(now: u64) -> Self {
        Self {
            started: now,
            attached: None,
            down: 0,
            decided: None,
        }
    }

    /// The keyboard's open succeeded at `now`. Only the first attach counts; one at or past
    /// [`KEYBOARD_WAIT_NS`] after the start opens no window.
    pub fn attached(&mut self, now: u64) {
        if self.decided.is_none() && self.attached.is_none() {
            self.attached = Some(now);
        }
    }

    /// When the window closes: [`SHIFT_WINDOW_NS`] after an attach in time, else `None`.
    fn window_end(&self) -> Option<u64> {
        let at = self.attached?;
        (at < self.keyboard_deadline()).then(|| at.saturating_add(SHIFT_WINDOW_NS))
    }

    fn keyboard_deadline(&self) -> u64 {
        self.started.saturating_add(KEYBOARD_WAIT_NS)
    }

    /// One event from the keyboard. Only Shift keys inside an open window count.
    pub fn key(&mut self, e: &InputEvent) {
        if self.decided.is_some() || e.kind != input::KEY {
            return;
        }
        let Some(end) = self.window_end() else { return };
        if e.time_ns >= end {
            return;
        }
        let bit = match e.code {
            usage::LEFT_SHIFT => LEFT,
            usage::RIGHT_SHIFT => RIGHT,
            _ => return,
        };
        match e.value {
            // A press, or an autorepeat: a keyboard repeats only a key still held.
            1 | 2 => self.down |= bit,
            0 => self.down &= !bit,
            _ => {}
        }
    }

    /// The keyboard's history was lost (an `InputReset`, or its driver closed it): every Shift
    /// seen down is forgotten.
    pub fn lost(&mut self) {
        if self.decided.is_none() {
            self.down = 0;
        }
    }

    /// When [`ShiftLatch::poll`] will decide: the window's close, or the keyboard deadline;
    /// `None` once decided.
    pub fn deadline(&self) -> Option<u64> {
        if self.decided.is_some() {
            return None;
        }
        Some(self.window_end().unwrap_or(self.keyboard_deadline()))
    }

    /// Decides if `now` is at or past the deadline; the answer once decided.
    pub fn poll(&mut self, now: u64) -> Option<StartupShift> {
        if self.decided.is_none() && self.deadline().is_some_and(|d| now >= d) {
            self.decided = Some(match self.window_end() {
                None => StartupShift::NoKeyboard,
                Some(_) if self.down != 0 => StartupShift::Held,
                Some(_) => StartupShift::NotHeld,
            });
        }
        self.decided
    }

    /// The answer, if decided (no clock: [`ShiftLatch::poll`] decides).
    pub fn answer(&self) -> Option<StartupShift> {
        self.decided
    }
}

/// What `dispd` does with a request that is the startup key's business ([`ask`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    /// Ask the display to show the restart instruction immediately.
    ShowRecoveryLog,
    /// Answer it now with the latched answer.
    Answer(StartupShift),
    /// Keep it (its connection and transaction id) and answer it when the latch decides.
    Wait,
    /// Answer it access denied: not the startup-key connection (only `init` reaches that).
    Denied,
    /// Answer it with this bare status.
    Refuse(Status),
    /// An event (transaction id 0): nothing to answer, nothing done.
    Ignore,
}

/// Dispatch both private startup requests. Refuse them on every other
/// connection before examining the body. Return `None` for unrelated traffic.
/// Only [`STARTUP_KEY`] waits for [`ShiftLatch::answer`]. A failure can
/// precede any Shift answer, including on an explicit recovery launch.
pub fn ask(
    access: Option<Access>,
    header: &Header,
    msg: &[u8],
    handles: usize,
    answer: Option<StartupShift>,
) -> Option<Ask> {
    let ours = access == Some(Access::StartupKey);
    if !ours && !matches!(header.ordinal, STARTUP_KEY | SHOW_RECOVERY_LOG) {
        return None;
    }
    Some(if header.txid == 0 {
        Ask::Ignore
    } else if !ours {
        Ask::Denied
    } else if header.ordinal == SHOW_RECOVERY_LOG {
        if handles == 0 && ShowRecoveryLog::decode(msg).is_ok() {
            Ask::ShowRecoveryLog
        } else {
            Ask::Refuse(BAD_MESSAGE)
        }
    } else if header.ordinal != STARTUP_KEY {
        Ask::Refuse(UNSUPPORTED)
    } else if handles != 0 || StartupKey::decode(msg).is_err() {
        Ask::Refuse(BAD_MESSAGE)
    } else {
        answer.map_or(Ask::Wait, Ask::Answer)
    })
}

#[cfg(test)]
mod tests;
