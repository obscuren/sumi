//! `bootlog`'s logic, without system calls (consoles spec §7.5; plan 7e Task 6): the records
//! `/svc/log` serves, as rows of the F12 screen's table (its own [`consoled::logview::row`],
//! ruling L18), filtered by level; and the kept panic report (ruling L19).

use consoled::logview::{KernelTags, gap_row, row};
use sumi_abi::{LOG_ERROR, LOG_WARN, LogRecord, PANIC_REPORT_MAX};

/// Which records `bootlog` prints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    /// All of them.
    All,
    /// `--level warn`: warnings and errors (never `ok`, whose number is above `warn`'s).
    Warn,
    /// `--level error`: errors only.
    Error,
}

impl Level {
    /// `--level`'s value: `warn` or `error`.
    #[must_use]
    pub fn parse(text: &str) -> Option<Level> {
        match text {
            "warn" => Some(Level::Warn),
            "error" => Some(Level::Error),
            _ => None,
        }
    }

    fn shows(self, level: u8) -> bool {
        match self {
            Level::All => true,
            Level::Warn => matches!(level, LOG_WARN | LOG_ERROR),
            Level::Error => level == LOG_ERROR,
        }
    }
}

/// The log read so far: where the next record should be, and the kernel's tags.
pub struct BootLog {
    level: Level,
    color: bool,
    expected: u64,
    tags: KernelTags,
}

impl BootLog {
    /// Prints the records at `level`, from the record numbered `since` on (a later first record
    /// is a gap), with colour codes if `color`.
    #[must_use]
    pub fn new(level: Level, since: u64, color: bool) -> BootLog {
        BootLog {
            level,
            color,
            expected: since,
            tags: KernelTags::default(),
        }
    }

    /// The next records, `bytes` (whole records in the kernel's wire form, in order; anything
    /// after the first bytes that are not one is ignored): their rows at the level, each ended
    /// by `\n`, and a row for each run of records the log no longer had, whatever the level.
    pub fn rows(&mut self, mut bytes: &[u8]) -> String {
        let mut out = String::new();
        while let Some((view, size)) = LogRecord::parse(bytes) {
            bytes = &bytes[size..];
            if view.seq > self.expected {
                out.push_str(&unix(gap_row(view.seq - self.expected, self.color)));
            }
            self.expected = self.expected.max(view.seq.saturating_add(1));
            let forged = self.tags.forged(&view);
            if self.level.shows(view.level) {
                out.push_str(&unix(row(&view, forged, self.color)));
            }
        }
        out
    }

    /// The sequence number to read from next.
    #[must_use]
    pub fn next_seq(&self) -> u64 {
        self.expected
    }
}

/// `row` with `\n` for the screen's `\r\n` (ruling L18: `grep ' ok$'` must match).
fn unix(mut row: String) -> String {
    if row.ends_with("\r\n") {
        row.truncate(row.len() - 2);
        row.push('\n');
    }
    row
}

/// What `bootlog --panic` prints for the kept report `report`: the report, ended by a newline,
/// and when it fills the kept area (`PANIC_REPORT_MAX`, 4064 bytes) a last line saying it was
/// cut (ruling L19); `no panic report` if there is none.
#[must_use]
pub fn panic_text(report: &str) -> String {
    if report.is_empty() {
        return "no panic report\n".into();
    }
    let mut text = report.to_owned();
    if !text.ends_with('\n') {
        text.push('\n');
    }
    if report.len() >= PANIC_REPORT_MAX {
        text.push_str(&format!(
            "bootlog: the kept report was cut at {PANIC_REPORT_MAX} bytes\n"
        ));
    }
    text
}
