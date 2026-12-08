//! The kernel panic page (consoles spec §8.1) as text with a role per span, and the record that
//! keeps its text across a warm restart (§8.4).
//!
//! [`page`] walks a [`Report`] and emits the page line by line through a [`PageOut`]: the
//! kernel draws it on the screen (each [`Role`] a colour), writes it to serial and into the
//! kept record ([`TextOut`]), all from the same walk, so the three say the same thing. The
//! status row comes last, announced by [`PageOut::status_row`]; it is the only place the error
//! colour is used ([`Role::ErrorOnFace`], on `kernel panic`).
//!
//! The kept record ([`KeptRecord`]) is one 4 KiB page: a magic number, the boot's id, the
//! uptime at the panic, the text's length and its CRC-32, and the text. [`encode`] writes it;
//! [`decode`] accepts it only if the magic, the length and the checksum hold and the text is
//! UTF-8, so stale or half-written memory is never taken for a report.
//!
//! `no_std`, no allocation, and nothing here waits or locks: the panic path uses it with every
//! other core halted, possibly from inside the allocator.
#![no_std]

#[cfg(test)]
extern crate std;

#[cfg(test)]
mod tests;

use core::fmt::{self, Write};

/// What a span of the page is, which decides its colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// The seal (`■`), in the seal colour.
    Seal,
    /// Ordinary text: the terminal foreground.
    Fg,
    /// A label (`what`, `where`, …) or a record's time: dim (ANSI 8).
    Dim,
    /// `kernel panic` on the status row: the error colour on `face`, the only red on the page.
    ErrorOnFace,
    /// The rest of the status row: ink on `face`.
    StatusRow,
}

/// Where [`page`] emits the page.
pub trait PageOut {
    /// How many columns a line has: the status row puts `any key restarts` at the right of
    /// them.
    fn columns(&self) -> usize;
    /// Writes `text` (no control characters) in `role` on the current line.
    fn span(&mut self, role: Role, text: &str);
    /// Ends the current line.
    fn end_line(&mut self);
    /// The status row follows: its spans, then an [`end_line`](PageOut::end_line). It is the
    /// page's last line.
    fn status_row(&mut self);
}

/// What was built: the version, the short git commit and the build date.
#[derive(Clone, Copy, Debug)]
pub struct Build<'a> {
    pub version: &'a str,
    pub commit: &'a str,
    pub date: &'a str,
}

/// Whose behalf the panicking core was running on.
#[derive(Clone, Copy, Debug)]
pub enum ThreadLine<'a> {
    /// A thread of a user process (in a system call or a fault): its process's name and pid,
    /// and the thread's id.
    Process {
        name: &'a str,
        pid: u64,
        thread: u64,
    },
    /// A kernel thread, by name.
    Kernel { name: &'a str },
}

/// What happens once the page is drawn (`sumi.panic=`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Behaviour {
    /// Wait for a key, then restart (`sumi.panic=halt`, the default).
    Halt,
    /// Restart after `seconds`, or at a key (`sumi.panic=reboot:N`); the last line counts
    /// down.
    Reboot { seconds: u32 },
}

/// One record of the log ring for `last log lines`.
#[derive(Clone, Copy, Debug)]
pub struct RecordLine<'a> {
    pub time_ns: u64,
    pub tag: &'a str,
    pub text: &'a str,
}

/// Everything the page says (spec §8.3).
#[derive(Clone, Copy, Debug)]
pub struct Report<'a> {
    /// The panic message.
    pub what: &'a str,
    /// The panic's location: `file:line:column`.
    pub location: &'a str,
    /// The panicking core's index, and how many cores came up.
    pub core: u32,
    pub cores: u32,
    pub thread: ThreadLine<'a>,
    /// Nanoseconds since boot.
    pub uptime_ns: u64,
    pub build: Build<'a>,
    /// The last records of the log ring, oldest first (the kernel passes at most
    /// [`RECORDS_MAX`]).
    pub records: &'a [RecordLine<'a>],
    pub behaviour: Behaviour,
}

/// The most log records the page shows.
pub const RECORDS_MAX: usize = 20;

/// The host name on the status row (there is no other host name yet).
pub const HOST: &str = "sumi";

/// The width labels are padded to (`what    `).
const LABEL_WIDTH: usize = 8;
/// The gap between the fields of the `core` row.
const FIELD_GAP: &str = "        ";
/// Width of a record's time column (`843.002`), as in the boot log.
const TIME_WIDTH: usize = 7;
/// Width a record's tag is padded to.
const TAG_WIDTH: usize = 8;

const STATUS_LEFT: &str = " Sumi \u{B7} ";
const STATUS_ERROR: &str = "kernel panic";
const STATUS_RIGHT: &str = "any key restarts";

/// A `fmt::Write` that emits each piece as a span of one role, control characters shown as
/// spaces (a panic message or a record must not break the page's lines).
struct Spans<'o, O: PageOut> {
    out: &'o mut O,
    role: Role,
}

impl<O: PageOut> Write for Spans<'_, O> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let mut rest = s;
        while !rest.is_empty() {
            match rest.char_indices().find(|(_, c)| c.is_control()) {
                Some((at, c)) => {
                    if at > 0 {
                        self.out.span(self.role, &rest[..at]);
                    }
                    self.out.span(self.role, " ");
                    rest = &rest[at + c.len_utf8()..];
                }
                None => {
                    self.out.span(self.role, rest);
                    rest = "";
                }
            }
        }
        Ok(())
    }
}

/// Writes `args` in `role`, control characters as spaces.
fn put(out: &mut impl PageOut, role: Role, args: fmt::Arguments) {
    let _ = Spans { out, role }.write_fmt(args);
}

/// `n` spaces in `role`.
fn spaces(out: &mut impl PageOut, role: Role, mut n: usize) {
    const SPACES: &str = "                                ";
    while n > 0 {
        let k = n.min(SPACES.len());
        out.span(role, &SPACES[..k]);
        n -= k;
    }
}

/// A row with a dim label: `  what    <value>`.
fn labelled(out: &mut impl PageOut, label: &'static str, value: fmt::Arguments) {
    out.span(Role::Fg, "  ");
    labelled_field(out, label, value);
    out.end_line();
}

/// A dim label padded to [`LABEL_WIDTH`], then its value.
fn labelled_field(out: &mut impl PageOut, label: &'static str, value: fmt::Arguments) {
    put(out, Role::Dim, format_args!("{label:<LABEL_WIDTH$}"));
    put(out, Role::Fg, value);
}

/// Uptime as `minutes:seconds.milliseconds` (`14:07.312`).
struct Uptime(u64);

impl fmt::Display for Uptime {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let ms = self.0 / 1_000_000;
        write!(f, "{}:{:02}.{:03}", ms / 60_000, ms / 1000 % 60, ms % 1000)
    }
}

/// Uptime as `minutes:seconds` (`14:07`), for the boot log's warning after a panic.
pub struct MinSec(pub u64);

impl fmt::Display for MinSec {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let s = self.0 / 1_000_000_000;
        write!(f, "{}:{:02}", s / 60, s % 60)
    }
}

/// The thread field of the `core` row.
struct Thread<'a>(ThreadLine<'a>);

impl fmt::Display for Thread<'_> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self.0 {
            ThreadLine::Process { name, pid, thread } => {
                write!(f, "{name}, pid {pid}, thread {thread}")
            }
            ThreadLine::Kernel { name } => write!(f, "kernel thread {name}"),
        }
    }
}

/// Emits the page for `report` (spec §8.1): the title, the two sentences, the `what`,
/// `where`, `core` and `build` rows, `last log lines` (if there are any), the kept-report
/// sentence, the line saying how it restarts ([`restart_line`]), and the status row.
pub fn page(report: &Report, out: &mut impl PageOut) {
    out.span(Role::Seal, "\u{25A0}");
    out.span(Role::Fg, " Sumi has stopped");
    out.end_line();
    out.end_line();
    for line in [
        "  The kernel found an error it cannot recover from, so it stopped every core.",
        "  Nothing else runs until the machine restarts. Unsaved work is lost.",
    ] {
        out.span(Role::Fg, line);
        out.end_line();
    }
    out.end_line();
    labelled(out, "what", format_args!("{}", report.what));
    labelled(out, "where", format_args!("{}", report.location));
    out.span(Role::Fg, "  ");
    labelled_field(
        out,
        "core",
        format_args!("{} of {}{FIELD_GAP}", report.core, report.cores),
    );
    labelled_field(
        out,
        "thread",
        format_args!("{}{FIELD_GAP}", Thread(report.thread)),
    );
    labelled_field(out, "uptime", format_args!("{}", Uptime(report.uptime_ns)));
    out.end_line();
    let b = report.build;
    labelled(
        out,
        "build",
        format_args!(
            "Sumi {} \u{B7} {} \u{B7} built {}",
            b.version, b.commit, b.date
        ),
    );
    out.end_line();
    if !report.records.is_empty() {
        out.span(Role::Fg, "  ");
        out.span(Role::Dim, "last log lines");
        out.end_line();
        for r in report.records {
            out.span(Role::Fg, "  ");
            put(
                out,
                Role::Dim,
                format_args!(
                    "{:>w$}.{:03}",
                    r.time_ns / 1_000_000_000,
                    r.time_ns % 1_000_000_000 / 1_000_000,
                    w = TIME_WIDTH - 4
                ),
            );
            out.span(Role::Fg, "  ");
            put(out, Role::Fg, format_args!("{:<TAG_WIDTH$}", r.tag));
            out.span(Role::Fg, "  ");
            put(out, Role::Fg, format_args!("{}", r.text));
            out.end_line();
        }
        out.end_line();
    }
    for line in [
        "  This report is kept in memory and shown at the next boot if the machine restarts",
        "  without losing power. Serial has the same text.",
    ] {
        out.span(Role::Fg, line);
        out.end_line();
    }
    out.end_line();
    restart_line(report.behaviour, out);
    out.end_line();
    status_row(out);
}

/// Emits the page's last line, without ending it: `  Press any key to restart.`, or with
/// [`Behaviour::Reboot`] `  Restarting in N s. Press any key to restart now.` (the kernel
/// redraws it each second with the seconds left).
pub fn restart_line(behaviour: Behaviour, out: &mut impl PageOut) {
    match behaviour {
        Behaviour::Halt => out.span(Role::Fg, "  Press any key to restart."),
        Behaviour::Reboot { seconds } => put(
            out,
            Role::Fg,
            format_args!("  Restarting in {seconds} s. Press any key to restart now."),
        ),
    }
}

/// The status row: `■ Sumi · sumi    kernel panic`, and `any key restarts` at the right
/// (at least two spaces after the rest).
fn status_row(out: &mut impl PageOut) {
    out.status_row();
    out.span(Role::Seal, "\u{25A0}");
    out.span(Role::StatusRow, STATUS_LEFT);
    out.span(Role::StatusRow, HOST);
    out.span(Role::StatusRow, "    ");
    out.span(Role::ErrorOnFace, STATUS_ERROR);
    let left = 1 + STATUS_LEFT.chars().count() + HOST.chars().count() + 4 + STATUS_ERROR.len();
    let gap = out
        .columns()
        .saturating_sub(left + STATUS_RIGHT.len())
        .max(2);
    spaces(out, Role::StatusRow, gap);
    out.span(Role::StatusRow, STATUS_RIGHT);
    out.end_line();
}

/// The page as plain UTF-8 text in a fixed buffer, lines ended by `\n`: what serial gets and
/// what the kept record holds. Keeps whole characters while they fit; from the first one that
/// does not, nothing more (so the text is always a prefix of the page).
pub struct TextOut<'a> {
    buf: &'a mut [u8],
    len: usize,
    columns: usize,
    full: bool,
}

impl<'a> TextOut<'a> {
    /// An empty text in `buf`, for a page `columns` wide.
    pub fn new(buf: &'a mut [u8], columns: usize) -> Self {
        TextOut {
            buf,
            len: 0,
            columns,
            full: false,
        }
    }

    /// The bytes written so far.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether nothing was written yet.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The text written so far.
    pub fn as_str(&self) -> &str {
        // Only whole characters are ever copied in.
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }

    fn push(&mut self, s: &str) {
        for c in s.chars() {
            let n = c.len_utf8();
            if self.full || self.len + n > self.buf.len() {
                self.full = true;
                return;
            }
            c.encode_utf8(&mut self.buf[self.len..]);
            self.len += n;
        }
    }
}

impl PageOut for TextOut<'_> {
    fn columns(&self) -> usize {
        self.columns
    }

    fn span(&mut self, _role: Role, text: &str) {
        self.push(text);
    }

    fn end_line(&mut self) {
        self.push("\n");
    }

    fn status_row(&mut self) {}
}

/// The file name and line of a location `path/file.rs:line:column` (`("port.rs", "412")`),
/// for the boot log's warning; `None` if it is not of that form.
pub fn short_location(location: &str) -> Option<(&str, &str)> {
    let mut parts = location.rsplitn(3, ':');
    let column = parts.next()?;
    let line = parts.next()?;
    let path = parts.next()?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(line) || !digits(column) {
        return None;
    }
    Some((path.rsplit('/').next().unwrap_or(path), line))
}

// --- The kept record (spec §8.4) ----------------------------------------------------------------

/// The kept record's magic number: `SUMIPANC` read as a big-endian number.
pub const KEPT_MAGIC: u64 = 0x5355_4D49_5041_4E43;
/// The kept record's size: one page.
pub const KEPT_SIZE: usize = 4096;
/// The most bytes of text it holds.
pub const KEPT_TEXT_MAX: usize = 4064;

/// The layout of the kept record, little-endian, in one 4 KiB page. [`encode`] and [`decode`]
/// work on the page's bytes at these offsets (a host test pins them).
#[repr(C)]
pub struct KeptRecord {
    /// [`KEPT_MAGIC`].
    pub magic: u64,
    /// The id of the boot that panicked.
    pub boot_id: u64,
    /// Nanoseconds since that boot, at the panic.
    pub uptime_ns: u64,
    /// The bytes of `text` used.
    pub len: u32,
    /// CRC-32 (IEEE) of those bytes.
    pub crc32: u32,
    /// The page's text, UTF-8; the rest zero.
    pub text: [u8; KEPT_TEXT_MAX],
}

const _: () = assert!(size_of::<KeptRecord>() == KEPT_SIZE);

const MAGIC_AT: usize = core::mem::offset_of!(KeptRecord, magic);
const BOOT_ID_AT: usize = core::mem::offset_of!(KeptRecord, boot_id);
const UPTIME_AT: usize = core::mem::offset_of!(KeptRecord, uptime_ns);
const LEN_AT: usize = core::mem::offset_of!(KeptRecord, len);
const CRC_AT: usize = core::mem::offset_of!(KeptRecord, crc32);
const TEXT_AT: usize = core::mem::offset_of!(KeptRecord, text);

/// A valid kept record, as [`decode`] found it.
#[derive(Clone, Copy, Debug)]
pub struct KeptView<'a> {
    pub boot_id: u64,
    pub uptime_ns: u64,
    /// The page's text.
    pub text: &'a str,
}

impl<'a> KeptView<'a> {
    /// The value of the page's row labelled `label` (`what`, `where`): the rest of the first
    /// line `  <label>  …`, spaces after the label skipped.
    pub fn field(&self, label: &str) -> Option<&'a str> {
        self.text.lines().find_map(|line| {
            let rest = line.strip_prefix("  ")?.strip_prefix(label)?;
            rest.starts_with(' ').then(|| rest.trim_start())
        })
    }
}

/// The IEEE CRC-32 table, built at compile time.
const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

/// CRC-32 (IEEE 802.3, as zlib's) of `bytes`.
pub fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0u32, |crc, &b| {
        CRC_TABLE[((crc ^ u32::from(b)) & 0xff) as usize] ^ (crc >> 8)
    })
}

/// Writes a kept record holding `text` into `page`: the magic, `boot_id`, `uptime_ns`, as much
/// of `text` as fits in [`KEPT_TEXT_MAX`] bytes (cut at a character), its length and checksum,
/// and zeros after it. Returns the bytes of text kept.
pub fn encode(page: &mut [u8; KEPT_SIZE], boot_id: u64, uptime_ns: u64, text: &str) -> usize {
    let mut len = text.len().min(KEPT_TEXT_MAX);
    while !text.is_char_boundary(len) {
        len -= 1;
    }
    let text = &text.as_bytes()[..len];
    page[MAGIC_AT..MAGIC_AT + 8].copy_from_slice(&KEPT_MAGIC.to_le_bytes());
    page[BOOT_ID_AT..BOOT_ID_AT + 8].copy_from_slice(&boot_id.to_le_bytes());
    page[UPTIME_AT..UPTIME_AT + 8].copy_from_slice(&uptime_ns.to_le_bytes());
    // At most KEPT_TEXT_MAX, so it fits.
    page[LEN_AT..LEN_AT + 4].copy_from_slice(&(len as u32).to_le_bytes());
    page[CRC_AT..CRC_AT + 4].copy_from_slice(&crc32(text).to_le_bytes());
    page[TEXT_AT..TEXT_AT + len].copy_from_slice(text);
    page[TEXT_AT + len..].fill(0);
    len
}

fn u64_at(page: &[u8; KEPT_SIZE], at: usize) -> u64 {
    let mut b = [0u8; 8];
    b.copy_from_slice(&page[at..at + 8]);
    u64::from_le_bytes(b)
}

fn u32_at(page: &[u8; KEPT_SIZE], at: usize) -> u32 {
    let mut b = [0u8; 4];
    b.copy_from_slice(&page[at..at + 4]);
    u32::from_le_bytes(b)
}

/// The record in `page`, if it is one: the magic matches, the length is at most
/// [`KEPT_TEXT_MAX`], the text's CRC-32 matches and the text is UTF-8. Anything else (memory a
/// cold boot left, a record cut off mid-write) is `None`.
pub fn decode(page: &[u8; KEPT_SIZE]) -> Option<KeptView<'_>> {
    if u64_at(page, MAGIC_AT) != KEPT_MAGIC {
        return None;
    }
    let len = usize::try_from(u32_at(page, LEN_AT)).ok()?;
    if len > KEPT_TEXT_MAX {
        return None;
    }
    let text = &page[TEXT_AT..TEXT_AT + len];
    if crc32(text) != u32_at(page, CRC_AT) {
        return None;
    }
    Some(KeptView {
        boot_id: u64_at(page, BOOT_ID_AT),
        uptime_ns: u64_at(page, UPTIME_AT),
        text: core::str::from_utf8(text).ok()?,
    })
}
