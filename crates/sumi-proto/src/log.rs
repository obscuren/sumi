//! The log protocol (consoles spec §7.5, plan 7c Task 6): `/svc/log`, served by the log screen
//! (`consoled log`) from the records it keeps, read-only. [`Read`] is answered by a
//! [`ReadReply`] with the records after a sequence number, and [`PanicReport`] by a
//! [`PanicReportReply`] with the text the kernel kept from a panic in the last boot.
//!
//! The records are in the kernel's wire form (`sumi_abi::LogRecord`): a client walks them with
//! [`sumi_abi::LogRecord::parse`]. Every client is served from the log screen's one kernel
//! log reader, so any number of clients leaves the kernel's 16 readers alone.

use sumi_abi::{LOG_RECORD_HEADER, LogRecord, PANIC_REPORT_MAX};

use crate::header::{Body, Header, Reader, Writer, codec, empty_message};
use crate::{BAD_MESSAGE, Status};

/// [`Read`] and its reply [`ReadReply`].
pub const READ: u32 = 0xF00;
/// [`PanicReport`] and its reply [`PanicReportReply`].
pub const PANIC_REPORT: u32 = 0xF01;

/// The most bytes of records one [`ReadReply`] holds: 60 KiB.
pub const RECORDS_MAX: usize = 60 * 1024;

/// Asks for the records whose sequence number is `from_seq` or more, oldest first, as many
/// whole records as fit in `max_bytes` (the server holds back anything over
/// [`RECORDS_MAX`]). Answered by [`ReadReply`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Read {
    pub from_seq: u64,
    pub max_bytes: u32,
}

impl<'a> Body<'a> for Read {
    const ORDINAL: u32 = READ;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u64(self.from_seq)?;
        w.u32(self.max_bytes)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(Read {
            from_seq: r.u64()?,
            max_bytes: r.u32()?,
        })
    }
}

codec!(Read);

/// The reply to [`Read`]: `next_seq`, the sequence number to ask for next (one more than the
/// last record returned; `from_seq` again if none was), and the records, whole, in order, at
/// most [`RECORDS_MAX`] bytes. A jump between one record's sequence number and the next is
/// records the log no longer holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadReply<'a> {
    pub next_seq: u64,
    pub records: &'a [u8],
}

/// Whether `bytes` is whole records and nothing else.
fn whole_records(mut bytes: &[u8]) -> bool {
    while !bytes.is_empty() {
        // Each step takes at least a header, so the loop ends.
        let Some((_, size)) = LogRecord::parse(bytes) else {
            return false;
        };
        debug_assert!(size >= LOG_RECORD_HEADER);
        bytes = &bytes[size..];
    }
    true
}

impl<'a> Body<'a> for ReadReply<'a> {
    const ORDINAL: u32 = READ;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if !whole_records(self.records) {
            return Err(BAD_MESSAGE);
        }
        w.u64(self.next_seq)?;
        w.blob(self.records, RECORDS_MAX)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let next_seq = r.u64()?;
        let records = r.blob(RECORDS_MAX)?;
        if !whole_records(records) {
            return Err(BAD_MESSAGE);
        }
        Ok(ReadReply { next_seq, records })
    }
}

codec!(ReadReply<'a>);

empty_message!(
    /// Asks for the panic report the kernel kept. Answered by [`PanicReportReply`].
    PanicReport = PANIC_REPORT
);

/// The reply to [`PanicReport`]: the report's text (at most [`PANIC_REPORT_MAX`] bytes, lines
/// ended by `\n`); empty if the last boot did not end in a panic or the report was lost.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PanicReportReply<'a> {
    pub text: &'a str,
}

impl<'a> Body<'a> for PanicReportReply<'a> {
    const ORDINAL: u32 = PANIC_REPORT;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.blob(self.text.as_bytes(), PANIC_REPORT_MAX)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let text = core::str::from_utf8(r.blob(PANIC_REPORT_MAX)?).map_err(|_| BAD_MESSAGE)?;
        Ok(PanicReportReply { text })
    }
}

codec!(PanicReportReply<'a>);
