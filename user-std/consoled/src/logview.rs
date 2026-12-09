//! The F12 log screen's records (consoles spec §7.3–§7.5, plan 7c Task 6): what `consoled log`
//! reads from the kernel's log, keeps, draws as the boot log's table (desktop spec §6.3) and
//! serves on `/svc/log`. No system calls: the program reads the kernel's log and passes the
//! bytes to [`LogView::feed`].
//!
//! - **The table.** `  843.002  apps     echo crashed …` and, at column 74 when the record has
//!   one, a status word: `ok` green, `warn` yellow, `error` red (ANSI 2, 3, 1); the time is
//!   dim (ANSI 8). The text is the kernel's, made safe for one line there; the view makes it
//!   safe again (it is a screen: no control character gets through whoever wrote it).
//! - **Gaps.** A jump in sequence numbers (the kernel's ring overwrote records before they
//!   were read) draws `N lines dropped`, dim, in its place; it stays in the replay.
//! - **Kernel tags** (ruling H10). A record from a process (pid ≠ 0) whose tag the kernel uses
//!   (`kmain`, and every tag seen on a record of pid 0) shows as `tag:pid`, so a process cannot
//!   pass for the kernel on this screen.
//! - **The filter**: all, warnings and errors, errors only ([`Filter`]); `replay` redraws what
//!   is kept under it.
//! - **Unseen**: the count of warnings and errors that arrived while the screen was not in
//!   front (the boot's included: ruling H9); zero when it comes to the front.
//! - **Serving**: [`LogView::read`] answers `/svc/log`'s `READ` from the kept records, whoever
//!   asks: one kernel reader serves every client (the kernel allows 16 in the system).
//! - **Shared with `bootlog`** (plan 7e ruling L18): the table's row ([`row`]), the gap's
//!   ([`gap_row`]) and the kernel tags' verdict ([`KernelTags`]) are pure functions, so
//!   `bootlog` prints what this screen shows.

use std::collections::{BTreeSet, VecDeque};
use std::fmt::Write;

use sumi_abi::{LOG_ERROR, LOG_OK, LOG_TAG_MAX, LOG_WARN, LogRecord, LogRecordView};
use sumi_proto::log::RECORDS_MAX;
use sumi_term::keys::{Mods, usage};

use crate::screen::scroll_key;

/// The records kept: the console's scrollback.
pub const KEEP: usize = 10_000;
/// The column the status word starts at.
pub const STATUS_COLUMN: usize = 74;
/// The most kernel tags remembered (tags are at most [`LOG_TAG_MAX`] bytes; the kernel has a
/// few dozen).
const KERNEL_TAGS_MAX: usize = 256;
/// The columns of the time (right-aligned) and of the tag (padded).
const TIME_WIDTH: usize = 9;
const TAG_WIDTH: usize = 8;
const DIM: &str = "\x1b[90m";
const RESET: &str = "\x1b[0m";

/// Which records the screen shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    All,
    WarnError,
    Error,
}

impl Filter {
    fn next(self) -> Filter {
        match self {
            Filter::All => Filter::WarnError,
            Filter::WarnError => Filter::Error,
            Filter::Error => Filter::All,
        }
    }

    fn shows(self, level: u8) -> bool {
        match self {
            Filter::All => true,
            Filter::WarnError => matches!(level, LOG_WARN | LOG_ERROR),
            Filter::Error => level == LOG_ERROR,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Filter::All => "all",
            Filter::WarnError => "warnings and errors",
            Filter::Error => "errors",
        }
    }
}

/// What a key does on the log screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// Shift+PgUp (+1) and Shift+PgDn (−1): pages into the history.
    Scroll(i32),
    /// End: the live tail.
    Latest,
    /// `l`: the next level filter.
    Filter,
}

/// The HID usage of the `l` key.
const KEY_L: u16 = 0x0F;

/// What the key `usage` with `mods` does on the log screen, if anything: nothing else is
/// sent anywhere (there is no program to send it to).
pub fn key(code: u16, mods: Mods) -> Option<Key> {
    if let Some(pages) = scroll_key(code, mods) {
        return Some(Key::Scroll(pages));
    }
    match (code, mods) {
        (usage::END, Mods::NONE) => Some(Key::Latest),
        (KEY_L, Mods::NONE) => Some(Key::Filter),
        _ => None,
    }
}

/// One record, kept.
#[derive(Debug)]
struct Rec {
    seq: u64,
    time_ns: u64,
    pid: u64,
    app: u64,
    level: u8,
    tag: String,
    text: String,
    /// Shown as `tag:pid`: a process with a kernel's tag.
    forged: bool,
}

#[derive(Debug)]
enum Entry {
    Rec(Rec),
    /// Records the log no longer had: `count` of them, just before the record `before`.
    Gap {
        before: u64,
        count: u64,
    },
}

impl Entry {
    /// Non-decreasing along the list, to search it.
    fn key(&self) -> u64 {
        match self {
            Entry::Rec(r) => r.seq,
            Entry::Gap { before, .. } => *before,
        }
    }
}

/// The kept records and what is drawn from them.
#[derive(Debug)]
pub struct LogView {
    keep: usize,
    entries: VecDeque<Entry>,
    /// Records in `entries` (the rest are gaps).
    records: usize,
    /// The sequence number the next record should have: 0 before the first (B10: the
    /// kernel's sequences start at 0, so a first read that starts later missed records).
    expected: Option<u64>,
    filter: Filter,
    kernel_tags: KernelTags,
    front: bool,
    unseen: u32,
}

/// `s` with control characters shown as `?`.
fn clean(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

fn status_word(level: u8) -> Option<(&'static str, &'static str)> {
    match level {
        LOG_OK => Some(("\x1b[32m", "ok")),
        LOG_WARN => Some(("\x1b[33m", "warn")),
        LOG_ERROR => Some(("\x1b[31m", "error")),
        _ => None,
    }
}

/// The table row of the record `view`, ended by `\r\n`: the time since boot, the tag (as
/// `tag:pid` if `forged`: a process under a kernel tag, [`KernelTags`]), the text, and at
/// [`STATUS_COLUMN`] the status word of `ok`, `warn` and `error` records. `color` adds the
/// colour codes. Control characters in the tag and text show as `?`.
pub fn row(view: &LogRecordView<'_>, forged: bool, color: bool) -> String {
    let secs = view.time_ns / 1_000_000_000;
    let millis = view.time_ns % 1_000_000_000 / 1_000_000;
    let time = format!("{secs}.{millis:03}");
    let tag = if forged {
        format!("{}:{}", clean(view.tag), view.pid)
    } else {
        clean(view.tag)
    };
    let (dim, reset) = if color { (DIM, RESET) } else { ("", "") };
    let mut row = format!("{dim}{time:>TIME_WIDTH$}{reset}  {tag:<TAG_WIDTH$} ");
    row.push_str(&clean(view.text));
    if let Some((code, word)) = status_word(view.level) {
        let width = row_width(&row);
        let pad = STATUS_COLUMN.saturating_sub(width).max(1);
        row.extend(std::iter::repeat_n(' ', pad));
        if color {
            let _ = write!(row, "{code}{word}{reset}");
        } else {
            row.push_str(word);
        }
    }
    row.push_str("\r\n");
    row
}

/// The tags the kernel logs under (ruling H10), learnt from the records as they are read:
/// `kmain`, and every tag of a record of pid 0.
#[derive(Debug, Default)]
pub struct KernelTags(BTreeSet<String>);

impl KernelTags {
    /// Takes the next record, `view`, in order: whether it is a process's (pid ≠ 0) under a
    /// kernel tag, to be shown as `tag:pid` so that a process cannot pass for the kernel.
    pub fn forged(&mut self, view: &LogRecordView<'_>) -> bool {
        if view.pid == 0 && self.0.len() < KERNEL_TAGS_MAX && view.tag.len() <= LOG_TAG_MAX {
            self.0.insert(view.tag.to_owned());
        }
        view.pid != 0 && (view.tag == "kmain" || self.0.contains(view.tag))
    }
}

impl Rec {
    /// The record as the kernel's log gave it.
    fn view(&self) -> LogRecordView<'_> {
        LogRecordView {
            seq: self.seq,
            time_ns: self.time_ns,
            pid: self.pid,
            app: self.app,
            level: self.level,
            tag: &self.tag,
            text: &self.text,
        }
    }

    /// The record's table row ([`row`]), ended by `\r\n`; `color` adds the colour codes.
    fn row(&self, color: bool) -> String {
        row(&self.view(), self.forged, color)
    }
}

/// The columns `row` takes, not counting its colour codes (it has only the dim code before
/// the time, so far).
fn row_width(row: &str) -> usize {
    let mut width = 0;
    let mut chars = row.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            width += 1;
        }
    }
    width
}

/// The row for `count` records the log no longer had, ended by `\r\n`: `  N lines dropped`,
/// dim if `color`.
pub fn gap_row(count: u64, color: bool) -> String {
    let what = if count == 1 { "line" } else { "lines" };
    let (dim, reset) = if color { (DIM, RESET) } else { ("", "") };
    format!("{dim}  {count} {what} dropped{reset}\r\n")
}

impl LogView {
    /// A view keeping at most `keep` entries (records and gaps).
    pub fn new(keep: usize) -> LogView {
        LogView {
            keep: keep.max(1),
            entries: VecDeque::new(),
            records: 0,
            expected: Some(0),
            filter: Filter::All,
            kernel_tags: KernelTags::default(),
            front: false,
            unseen: 0,
        }
    }

    /// The records kept.
    pub fn len(&self) -> usize {
        self.records
    }

    pub fn is_empty(&self) -> bool {
        self.records == 0
    }

    pub fn filter(&self) -> Filter {
        self.filter
    }

    pub fn cycle_filter(&mut self) {
        self.filter = self.filter.next();
    }

    /// Warnings and errors that arrived while the screen was not in front.
    pub fn unseen(&self) -> u32 {
        self.unseen
    }

    /// The screen came to the front (`true`: the count is zero, everything is in view) or went
    /// back.
    pub fn set_front(&mut self, front: bool) {
        self.front = front;
        if front {
            self.unseen = 0;
        }
    }

    pub fn is_front(&self) -> bool {
        self.front
    }

    /// The footer: the filter and the keys.
    pub fn footer(&self) -> String {
        format!(
            "filter: {}   l changes it   Shift+PgUp/PgDn scroll   End: latest",
            self.filter.name()
        )
    }

    /// Takes the records in `bytes` (what `log_read` wrote; whole records, and anything after
    /// the first bytes that are not one is ignored), keeps them, counts the warnings, and
    /// returns what to show for them under the filter, with colours.
    pub fn feed(&mut self, mut bytes: &[u8]) -> String {
        let mut shown = String::new();
        while let Some((view, size)) = LogRecord::parse(bytes) {
            bytes = &bytes[size..];
            self.push(&view, &mut shown);
        }
        shown
    }

    fn push(&mut self, view: &LogRecordView<'_>, shown: &mut String) {
        if let Some(expected) = self.expected
            && view.seq > expected
        {
            let count = view.seq - expected;
            shown.push_str(&gap_row(count, true));
            self.add(Entry::Gap {
                before: view.seq,
                count,
            });
        }
        self.expected = Some(view.seq.saturating_add(1));
        let forged = self.kernel_tags.forged(view);
        let rec = Rec {
            seq: view.seq,
            time_ns: view.time_ns,
            pid: view.pid,
            app: view.app,
            level: view.level,
            tag: view.tag.to_owned(),
            text: view.text.to_owned(),
            forged,
        };
        if !self.front && matches!(rec.level, LOG_WARN | LOG_ERROR) {
            self.unseen = self.unseen.saturating_add(1);
        }
        if self.filter.shows(rec.level) {
            shown.push_str(&rec.row(true));
        }
        self.add(Entry::Rec(rec));
    }

    fn add(&mut self, entry: Entry) {
        if matches!(entry, Entry::Rec(_)) {
            self.records += 1;
        }
        self.entries.push_back(entry);
        while self.entries.len() > self.keep {
            if let Some(Entry::Rec(_)) = self.entries.pop_front() {
                self.records -= 1;
            }
        }
    }

    /// Everything kept that the filter shows, as a screen would show it.
    pub fn replay(&self) -> String {
        let mut out = String::new();
        for entry in &self.entries {
            match entry {
                Entry::Rec(r) if self.filter.shows(r.level) => out.push_str(&r.row(true)),
                Entry::Rec(_) => {}
                Entry::Gap { count, .. } => out.push_str(&gap_row(*count, true)),
            }
        }
        out
    }

    /// What to feed a freshly reset terminal of `rows` rows to show everything kept under the
    /// filter, with the footer on the last row: the scroll region stops above it, so lines
    /// scrolled off the top (into the history) never take the footer with them, and the
    /// cursor is hidden. With fewer than 3 rows there is no footer.
    pub fn screen_text(&self, rows: usize) -> String {
        let mut s = String::from("\x1b[?25l\x1b[0m\x1b[r\x1b[H\x1b[2J\x1b[3J");
        let footer = rows >= 3;
        if footer {
            let _ = write!(s, "\x1b[1;{}r\x1b[H", rows - 1);
        }
        s.push_str(&self.replay());
        if footer {
            let _ = write!(
                s,
                "\x1b7\x1b[{rows};1H\x1b[2K{DIM}{}{RESET}\x1b8",
                self.footer()
            );
        }
        s
    }

    /// The answer to `/svc/log`'s `READ`: the kept records with a sequence number of
    /// `from_seq` or more, oldest first, in the kernel's wire form, as many whole ones as fit
    /// in `max_bytes` (and in [`RECORDS_MAX`]); and the sequence number to ask for next (one
    /// more than the last returned, or `from_seq` if none was).
    pub fn read(&self, from_seq: u64, max_bytes: u32) -> (u64, Vec<u8>) {
        let limit = (max_bytes as usize).min(RECORDS_MAX);
        let start = self.entries.partition_point(|e| e.key() < from_seq);
        let mut out = Vec::new();
        let mut next = from_seq;
        for entry in self.entries.iter().skip(start) {
            let Entry::Rec(r) = entry else { continue };
            let view = r.view();
            let size = view.size();
            if out.len() + size > limit {
                break;
            }
            let at = out.len();
            out.resize(at + size, 0);
            if view.encode(&mut out[at..]).is_none() {
                out.truncate(at);
                break;
            }
            next = r.seq.saturating_add(1);
        }
        (next, out)
    }
}

#[cfg(test)]
mod tests;
