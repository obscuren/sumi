//! The input protocol (spec §13.3): a connection to `/dev/kbd0` or `/dev/mouse0` receives
//! [`Events`] messages (events, `txid` 0).

use alloc::vec::Vec;

use crate::header::{Body, Header, Reader, Writer, codec};
use crate::{BAD_MESSAGE, Status};

/// [`Events`] (an event).
pub const EVENTS: u32 = 0x200;

/// The most events in one [`Events`] message.
pub const MAX_EVENTS: usize = 64;

/// A key: `code` is the USB HID usage (page 7); `value` 1 down, 0 up, 2 autorepeat.
pub const KEY: u16 = 1;
/// Relative motion: `code` 0 x, 1 y (down is positive), 2 wheel (positive: rolled toward the
/// user, which scrolls down, like y); `value` the delta.
pub const REL: u16 = 2;
/// A mouse button: `code` 1 left, 2 right, 3 middle; `value` 1 down, 0 up.
pub const BUTTON: u16 = 3;

/// One input event: 16 bytes on the wire.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InputEvent {
    /// When it happened, on the kernel's monotonic clock.
    pub time_ns: u64,
    /// [`KEY`], [`REL`] or [`BUTTON`] (readers skip kinds they do not know).
    pub kind: u16,
    pub code: u16,
    pub value: i32,
}

/// 1 to [`MAX_EVENTS`] input events, oldest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Events {
    pub events: Vec<InputEvent>,
}

impl<'a> Body<'a> for Events {
    const ORDINAL: u32 = EVENTS;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if !(1..=MAX_EVENTS).contains(&self.events.len()) {
            return Err(BAD_MESSAGE);
        }
        // At most 64: fits.
        w.u8(self.events.len() as u8)?;
        for e in &self.events {
            w.u64(e.time_ns)?;
            w.u16(e.kind)?;
            w.u16(e.code)?;
            w.i32(e.value)?;
        }
        Ok(())
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let count = usize::from(r.u8()?);
        if !(1..=MAX_EVENTS).contains(&count) {
            return Err(BAD_MESSAGE);
        }
        let mut events = Vec::new();
        for _ in 0..count {
            events.push(InputEvent {
                time_ns: r.u64()?,
                kind: r.u16()?,
                code: r.u16()?,
                value: r.i32()?,
            });
        }
        Ok(Events { events })
    }
}

codec!(Events);
