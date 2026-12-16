//! The input protocol (spec §13.3): a connection to `/dev/kbd0` or `/dev/mouse0` receives
//! [`Events`] batches and [`InputReset`] barriers (events, `txid` 0).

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

/// Ordered after previously delivered events, before any surviving new ones.
/// Generation is scoped to one reader connection and may skip values.
pub const INPUT_RESET: u32 = 0x201;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputReset {
    pub generation: u64,
}

impl<'a> Body<'a> for InputReset {
    const ORDINAL: u32 = INPUT_RESET;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if self.generation == 0 {
            return Err(BAD_MESSAGE);
        }
        w.u64(self.generation)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let generation = r.u64()?;
        if generation == 0 {
            return Err(BAD_MESSAGE);
        }
        Ok(Self { generation })
    }
}
codec!(InputReset);

#[derive(Debug, PartialEq, Eq)]
pub enum DeviceMessage {
    Events(Events),
    Reset(InputReset),
}

impl DeviceMessage {
    /// Each device has its own generation, initially zero on open.
    pub fn decode(msg: &[u8], generation: &mut u64) -> Result<Self, Status> {
        let header = Header::decode(msg)?;
        if header != Header::new(header.ordinal) {
            return Err(BAD_MESSAGE);
        }
        match header.ordinal {
            EVENTS => Events::decode(msg).map(Self::Events),
            INPUT_RESET => {
                let reset = InputReset::decode(msg)?;
                if reset.generation <= *generation {
                    return Err(BAD_MESSAGE);
                }
                *generation = reset.generation;
                Ok(Self::Reset(reset))
            }
            _ => Err(BAD_MESSAGE),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reset_wire_generation_and_envelope() {
        let mut bytes = [0; 25];
        let reset = InputReset { generation: 7 };
        let n = reset.encode(&mut bytes).unwrap();
        assert_eq!(n, 24);
        assert_eq!(&bytes[4..8], &[1, 2, 0, 0]);
        assert_eq!(&bytes[16..24], &7u64.to_le_bytes());
        let mut generation = 0;
        for i in [0, 4, 8, 12, 16] {
            let mut bad = bytes;
            bad[i] = if i == 16 { 0 } else { 99 };
            assert_eq!(
                DeviceMessage::decode(&bad[..n], &mut generation),
                Err(BAD_MESSAGE)
            );
        }
        for size in [0, 15, 23, 25] {
            assert_eq!(
                DeviceMessage::decode(&bytes[..size], &mut generation),
                Err(BAD_MESSAGE)
            );
        }
        assert_eq!(generation, 0);
        assert_eq!(
            DeviceMessage::decode(&bytes[..n], &mut generation),
            Ok(DeviceMessage::Reset(reset))
        );
        assert_eq!(
            DeviceMessage::decode(&bytes[..n], &mut generation),
            Err(BAD_MESSAGE)
        );
        assert_eq!(generation, 7);
    }
}
