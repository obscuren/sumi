//! The records of the kernel's log ring, as [`log_read`](crate::log_read) writes them.

use sumi_abi::{LogRecord, LogRecordView};

/// The records in a buffer [`log_read`](crate::log_read) filled, oldest first: each a
/// [`LogRecordView`] borrowing its tag and text from the buffer. It stops at the end of the
/// buffer, or at the first bytes that are not a whole record ([`LogRecord::parse`]).
pub struct Records<'a> {
    rest: &'a [u8],
}

impl<'a> Records<'a> {
    /// The records in `buf`: pass exactly the bytes `log_read` returned.
    pub fn new(buf: &'a [u8]) -> Records<'a> {
        Records { rest: buf }
    }
}

impl<'a> Iterator for Records<'a> {
    type Item = LogRecordView<'a>;

    fn next(&mut self) -> Option<LogRecordView<'a>> {
        let Some((record, size)) = LogRecord::parse(self.rest) else {
            self.rest = &[];
            return None;
        };
        self.rest = &self.rest[size..];
        Some(record)
    }
}
