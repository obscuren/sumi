//! The real-time clock protocol (`/dev/rtc0`, served by the `rtc` driver): [`GetTime`] is
//! answered by a [`Time`].

use crate::header::{Body, Header, Reader, Writer, codec, empty_message};
use crate::{BAD_MESSAGE, Status};

/// [`GetTime`] and its reply [`Time`].
pub const GET_TIME: u32 = 0xE00;

/// Nanoseconds in a second: a [`Time`]'s `nanos` is below it.
pub const NANOS_PER_SECOND: u32 = 1_000_000_000;

empty_message!(
    /// Asks for the wall-clock time. Answered by [`Time`].
    GetTime = GET_TIME
);

/// The reply to [`GetTime`]: the wall-clock time (UTC) as the CMOS clock had it when read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Time {
    /// Seconds since 1970-01-01 00:00:00 UTC.
    pub unix_seconds: i64,
    /// Nanoseconds past that second, below [`NANOS_PER_SECOND`] (the CMOS clock counts whole
    /// seconds, so the driver sends 0).
    pub nanos: u32,
}

impl<'a> Body<'a> for Time {
    const ORDINAL: u32 = GET_TIME;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if self.nanos >= NANOS_PER_SECOND {
            return Err(BAD_MESSAGE);
        }
        w.i64(self.unix_seconds)?;
        w.u32(self.nanos)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let unix_seconds = r.i64()?;
        let nanos = r.u32()?;
        if nanos >= NANOS_PER_SECOND {
            return Err(BAD_MESSAGE);
        }
        Ok(Time {
            unix_seconds,
            nanos,
        })
    }
}

codec!(Time);
