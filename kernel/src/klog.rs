//! Kernel log: the boot log of design spec §6.3, an aligned table on serial (ANSI colours) and
//! the framebuffer console.
//!
//! ```text
//! ■ Sumi 0.1.0  x86_64
//!
//!   0.003  heap     16 MiB at 0xffffe00000000000                            ok
//! ```
//!
//! Each line: seconds since boot (3 decimals, right-aligned to [`TIME_WIDTH`], in ANSI 8), two
//! spaces, the tag padded to [`TAG_WIDTH`], a space, the message, and an optional status word
//! at column [`STATUS_COL`]. The log never allocates, so it works before the heap exists. Serial
//! and framebuffer output share one [`IrqSpinLock`].
//!
//! A message is formatted outside the lock and emitted in lines of at most [`WRAP_CHARS`]
//! characters, each continuation line with the same time and tag, and the status word (if any)
//! on the last. The lock is taken once per line, so interrupts are never held off for longer
//! than drawing one line, however long the message.
//!
//! Each message also goes to the kernel's log ring (`log_ring`, the system log) whole, not
//! wrapped: one record per [`LOG_TEXT_MAX`] bytes of it (whole characters), every record with
//! the message's time, each appended with the log lock let go. The kernel's own messages have
//! pid 0, app 0 and the module's tag, at their level (`LOG_OK` for a `kok!` line); a process's
//! (`log_write`, [`log_from`]) its pid, app and name, the name made safe for one line. Messages
//! at [`Level::Debug`] go to serial and the ring, never to the screen.

use core::fmt::{self, Write};
#[cfg(feature = "ktest")]
use core::sync::atomic::AtomicU64;
use core::sync::atomic::{AtomicBool, Ordering};

use sumi_abi::{LOG_DEBUG, LOG_ERROR, LOG_INFO, LOG_OK, LOG_TAG_MAX, LOG_TEXT_MAX, LOG_WARN};
use sumi_fbcon::{PixelFormat, Surface, TextConsole};
use sumi_style::{ANSI, BOOT_LOG_PADDING_X_PX, BOOT_LOG_PADDING_Y_PX, Rgb, SEAL, TERM_BG, TERM_FG};

use crate::arch::serial;
use crate::log_ring;
use crate::sync::IrqSpinLock;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    Debug,
    Info,
    Warn,
    Error,
}

/// The status word at the end of a log line.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Ok,
    Warn,
    Error,
}

impl Status {
    /// The status shown for a line at `level`; `ok` marks a successful setup step (`kok!`).
    fn of(level: Level, ok: bool) -> Option<Status> {
        match level {
            Level::Warn => Some(Status::Warn),
            Level::Error => Some(Status::Error),
            Level::Info if ok => Some(Status::Ok),
            Level::Debug | Level::Info => None,
        }
    }

    fn word(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::Warn => "warn",
            Status::Error => "error",
        }
    }

    fn color(self) -> Color {
        match self {
            Status::Ok => Color::Ansi(2),
            Status::Warn => Color::Ansi(3),
            Status::Error => Color::Ansi(1),
        }
    }
}

impl Level {
    /// The level a line at this level, a successful setup step if `ok`, has in the log ring.
    fn record(self, ok: bool) -> u8 {
        match self {
            Level::Debug => LOG_DEBUG,
            Level::Info if ok => LOG_OK,
            Level::Info => LOG_INFO,
            Level::Warn => LOG_WARN,
            Level::Error => LOG_ERROR,
        }
    }
}

/// Who wrote a line, as its log-ring record says: a process's pid and app, or 0 and 0 for the
/// kernel.
#[derive(Clone, Copy)]
struct Writer {
    pid: u64,
    app: u64,
}

/// The kernel, as a writer of lines.
const KERNEL: Writer = Writer { pid: 0, app: 0 };

/// Width of the time column (`  0.003`).
pub const TIME_WIDTH: usize = 7;
/// Width the tag is padded to (a space follows it).
pub const TAG_WIDTH: usize = 8;
/// Column (0-based) where the status word starts, unless the message reaches it.
pub const STATUS_COL: usize = 74;
/// The most characters of a message on one log line; a longer message wraps onto more lines.
pub const WRAP_CHARS: usize = 160;

/// A colour of the boot log: the terminal foreground, one of the 16 terminal colours, or the seal.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Color {
    Fg,
    Ansi(u8),
    Seal,
}

impl Color {
    fn rgb(self) -> Rgb {
        match self {
            Color::Fg => TERM_FG,
            Color::Ansi(n) => ANSI[n as usize],
            Color::Seal => SEAL,
        }
    }
}

/// A text sink that can change colour.
trait Out: fmt::Write {
    fn color(&mut self, c: Color);
}

/// Serial output: terminal colours as their SGR palette codes (so the host terminal's theme
/// applies), the seal as 24-bit colour, the foreground as a reset.
struct SerialOut;

impl fmt::Write for SerialOut {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        serial::write_bytes(s.as_bytes());
        Ok(())
    }
}

impl Out for SerialOut {
    fn color(&mut self, c: Color) {
        let _ = match c {
            Color::Fg => self.write_str("\x1b[0m"),
            Color::Ansi(n @ 0..=7) => write!(self, "\x1b[{}m", 30 + n),
            Color::Ansi(n) => write!(self, "\x1b[{}m", 90 + (n - 8)),
            Color::Seal => {
                let Rgb(r, g, b) = SEAL;
                write!(self, "\x1b[38;2;{r};{g};{b}m")
            }
        };
    }
}

impl Out for TextConsole<'_> {
    fn color(&mut self, c: Color) {
        self.set_fg(c.rgb());
    }
}

/// Counts the characters (one console cell each) written to it.
struct Width(usize);

impl fmt::Write for Width {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.0 += s.chars().count();
        Ok(())
    }
}

struct Sink {
    /// The console the log is drawn on; `None` without a framebuffer, and while a display
    /// manager holds the screen ([`hand_over_screen`]).
    console: Option<TextConsole<'static>>,
    /// While `capture` runs: every line logged, as `<tag> <message>\n`.
    #[cfg(feature = "ktest")]
    capture: Option<alloc::string::String>,
    /// Every cell drawn on the screen since boot, across consoles ([`screen_cells`]).
    #[cfg(feature = "ktest")]
    cells: usize,
}

static INITIALIZED: AtomicBool = AtomicBool::new(false);

static SINK: IrqSpinLock<Sink> = IrqSpinLock::new(Sink {
    console: None,
    #[cfg(feature = "ktest")]
    capture: None,
    #[cfg(feature = "ktest")]
    cells: 0,
});

/// Whether a display manager holds the screen: set by [`hand_over_screen`] (with the console
/// gone), cleared by the one [`take_screen_back`] that rebuilds the console.
static HANDED_OVER: AtomicBool = AtomicBool::new(false);

/// How many times the screen was handed over (ktest builds), so a test can tell that no
/// take-back came between two looks.
#[cfg(feature = "ktest")]
static HAND_OVERS: AtomicU64 = AtomicU64::new(0);

/// The kernel's own mapping of the framebuffer, kept for the kernel's lifetime apart from the
/// console, so that a panic can always take the screen back ([`panic_print`]).
///
/// A display manager's claim (`object::framebuffer`) takes the console away
/// ([`hand_over_screen`]: `SINK.console` becomes `None`) and leaves this mapping in place:
/// nothing ever unmaps it, so a panic always takes the screen back through it, and so does
/// [`take_screen_back`] when the claim ends.
#[derive(Clone, Copy)]
pub struct KeptFramebuffer {
    /// Virtual address of the kernel's (Limine's HHDM) mapping, 4-byte aligned.
    pub address: usize,
    /// Its physical address (the HHDM address less the HHDM's offset).
    pub phys: u64,
    /// Bytes of pixels: the pitch times the height.
    pub size: u64,
    pub width: usize,
    pub height: usize,
    /// Pixels per row (the pitch / 4).
    pub stride: usize,
    pub format: PixelFormat,
}

/// Set once by [`init`] when a supported framebuffer exists; never cleared.
static KEPT_FRAMEBUFFER: spin::Once<KeptFramebuffer> = spin::Once::new();

/// Early presentation only. The physical screen returns to the log on
/// error or claim loss. Serial and ring output never depend on this.
static SPLASH: AtomicBool = AtomicBool::new(false);
pub fn graphical_boot() -> bool {
    SPLASH.load(Ordering::Acquire)
}

/// The framebuffer the kernel keeps (B8), if the bootloader gave it a usable one: for the
/// framebuffer object (`object::framebuffer`).
pub fn kept_framebuffer() -> Option<KeptFramebuffer> {
    KEPT_FRAMEBUFFER.get().copied()
}

/// The framebuffer `fb` as the kernel keeps it, if it can draw on it: 32 bits per pixel with
/// 8-bit channels, a pitch of whole pixels, a mapping 4-byte aligned in the HHDM, a size that
/// fits, and the surface contract [`Framebuffer::validate`] checks. `None` is treated as no
/// framebuffer (serial only).
///
/// [`Framebuffer::validate`]: crate::boot::Framebuffer::validate
fn usable(fb: &crate::boot::Framebuffer, hhdm: u64) -> Option<KeptFramebuffer> {
    let ok = fb.bpp == 32
        && fb.red_mask_size == 8
        && fb.green_mask_size == 8
        && fb.blue_mask_size == 8
        && fb.pitch.is_multiple_of(4)
        && fb.validate()
        && (fb.address as usize).is_multiple_of(4);
    if !ok {
        return None;
    }
    let fits = |v: u64| u32::try_from(v).ok().map(|v| v as usize);
    Some(KeptFramebuffer {
        address: fb.address as usize,
        phys: (fb.address as u64).checked_sub(hhdm)?,
        size: fb.pitch.checked_mul(fb.height)?,
        width: fits(fb.width)?,
        height: fits(fb.height)?,
        stride: fits(fb.pitch / 4)?,
        format: PixelFormat {
            red_shift: fb.red_mask_shift,
            green_shift: fb.green_mask_shift,
            blue_shift: fb.blue_mask_shift,
        },
    })
}

impl KeptFramebuffer {
    /// The pixels: `stride * height` of them, rows `stride` apart.
    ///
    /// # Safety
    ///
    /// As for [`KeptFramebuffer::console`]: no other live view of the pixels may be used
    /// while these are.
    pub unsafe fn pixels(self) -> &'static mut [u32] {
        // SAFETY: Limine maps `pitch * height` bytes at `address` (writable, in the HHDM) for
        // the lifetime of the kernel, and the kernel never unmaps it; exclusivity is the
        // caller's contract.
        unsafe {
            core::slice::from_raw_parts_mut(self.address as *mut u32, self.stride * self.height)
        }
    }

    /// Paints the whole screen in the terminal background (the padding too, not just the text
    /// area) and returns a fresh console over it.
    ///
    /// # Safety
    ///
    /// No other live view of the pixels may be used while the console is: either nothing else
    /// has one (the first call, from [`init`]), or every other holder never runs again (the
    /// panic path, once the other cores are halted: it never returns to code that draws).
    unsafe fn console(self) -> TextConsole<'static> {
        // SAFETY: exclusivity is the caller's contract.
        let pixels = unsafe { self.pixels() };
        let bg = (TERM_BG.0 as u32) << self.format.red_shift
            | (TERM_BG.1 as u32) << self.format.green_shift
            | (TERM_BG.2 as u32) << self.format.blue_shift;
        for row in pixels.chunks_exact_mut(self.stride).take(self.height) {
            row[..self.width].fill(bg);
        }
        TextConsole::new(
            Surface {
                pixels,
                width: self.width,
                height: self.height,
                stride: self.stride,
                format: self.format,
            },
            BOOT_LOG_PADDING_X_PX,
            BOOT_LOG_PADDING_Y_PX,
            TERM_FG,
            TERM_BG,
        )
    }
}

/// Writes `  1.234` (seconds since boot, 3 decimals, right-aligned to [`TIME_WIDTH`]).
pub fn format_prefix(nanos: u64, out: &mut impl fmt::Write) -> fmt::Result {
    write!(
        out,
        "{:>w$}.{:03}",
        nanos / 1_000_000_000,
        nanos % 1_000_000_000 / 1_000_000,
        w = TIME_WIDTH - 4
    )
}

/// Writes one log line (with its newline) in the §6.3 layout. Measures the message by formatting
/// it twice when there is a status word, so nothing is allocated.
fn write_line(
    out: &mut impl Out,
    nanos: u64,
    tag: &str,
    args: fmt::Arguments,
    status: Option<Status>,
) {
    let mut col = Width(0);
    out.color(Color::Ansi(8));
    let _ = format_prefix(nanos, out);
    let _ = format_prefix(nanos, &mut col);
    out.color(Color::Fg);
    let _ = write!(out, "  {tag:<TAG_WIDTH$} ");
    let _ = write!(col, "  {tag:<TAG_WIDTH$} ");
    let _ = out.write_fmt(args);
    if let Some(status) = status {
        let _ = col.write_fmt(args);
        let pad = if col.0 < STATUS_COL {
            STATUS_COL - col.0
        } else {
            2
        };
        let _ = write!(out, "{:pad$}", "");
        out.color(status.color());
        let _ = out.write_str(status.word());
        out.color(Color::Fg);
    }
    let _ = out.write_str("\n");
}

/// Writes the first line of the boot log and the blank line after it: `■ Sumi 0.1.0  x86_64`.
fn write_banner(out: &mut impl Out) {
    out.color(Color::Seal);
    let _ = out.write_str("\u{25A0}");
    out.color(Color::Fg);
    let _ = write!(out, " Sumi {}  ", env!("CARGO_PKG_VERSION"));
    out.color(Color::Ansi(8));
    let _ = out.write_str(env!("SUMI_KERNEL_ARCH"));
    out.color(Color::Fg);
    let _ = out.write_str("\n\n");
}

/// Sets up the framebuffer console (when a supported framebuffer exists) and warns once if there
/// is none. Call after `serial::init` and `time::init`. Must be called once; a second call is a
/// no-op (it would otherwise alias the framebuffer with a second `&'static mut`).
#[cfg(target_arch = "x86_64")]
pub fn init() {
    // SAFETY: Limine mapped the boot framebuffer for the kernel's lifetime.
    unsafe { init_with(crate::boot::framebuffer(), crate::boot::hhdm_offset()) };
}

/// # Safety
/// The framebuffer must be exclusively available, permanently mapped and
/// addressable at its physical address plus the supplied virtual offset.
pub(crate) unsafe fn init_with(framebuffer: Option<&crate::boot::Framebuffer>, offset: u64) {
    if INITIALIZED.swap(true, Ordering::SeqCst) {
        return;
    }
    let kept = framebuffer
        .and_then(|fb| usable(fb, offset))
        .map(|fb| *KEPT_FRAMEBUFFER.call_once(|| fb));
    // SAFETY: `init` runs at most once (INITIALIZED guard), so this is the only console over the
    // mapping, owned by the SINK lock from here on (the panic path's is the one exception, see
    // `KeptFramebuffer::console`).
    let console = kept.and_then(|fb| {
        if sumi_fbcon::splash::graphical(crate::boot::cmdline()) {
            let drawn = Surface {
                // SAFETY: before the first console and before any claim.
                pixels: unsafe { fb.pixels() },
                width: fb.width,
                height: fb.height,
                stride: fb.stride,
                format: fb.format,
            }.splash(0, 0);
            if drawn {
                SPLASH.store(true, Ordering::Release);
                return None;
            }
        }
        // SAFETY: the temporary surface above has been dropped.
        Some(unsafe { fb.console() })
    });
    {
        let mut sink = SINK.lock();
        sink.console = console;
        write_banner(&mut SerialOut);
        if let Some(con) = sink.console.as_mut() {
            write_banner(con);
        }
    }
    match kept {
        // The mode the bootloader set: 1920x1200 in the copy-cost measurement's boot, the
        // firmware's choice in every other (xtask).
        Some(fb) => log_ok(
            "fb",
            format_args!("{}x{}, stride {}, 32 bpp", fb.width, fb.height, fb.stride),
        ),
        None => log(
            Level::Warn,
            module_path!(),
            format_args!("no usable 32-bpp framebuffer; logging to serial only"),
        ),
    }
}

/// Logs one line. `module` may be a full module path; only its last segment is shown. Warn and
/// Error lines end in the status word `warn` or `error`.
pub fn log(level: Level, module: &str, args: fmt::Arguments) {
    emit(
        level,
        false,
        module.rsplit("::").next().unwrap_or(module),
        KERNEL,
        args,
    );
}

/// Logs one Info line ending in the status word `ok`: a setup step that succeeded.
pub fn log_ok(module: &str, args: fmt::Arguments) {
    emit(
        Level::Info,
        true,
        module.rsplit("::").next().unwrap_or(module),
        KERNEL,
        args,
    );
}

/// Logs one line for a process: tagged with its name `tag`, and kept in the log ring with its
/// `pid` and `app`. `args` must already be safe for one line (`log_write` made it so). `spawn`
/// refuses names with control characters or bidi controls; the tag is made safe here as well
/// (escaped as `log_write` escapes text, cut to [`LOG_TAG_MAX`] bytes of whole characters), so
/// no name can start a second line or pass for another tag.
pub fn log_from(level: Level, tag: &str, pid: u64, app: u64, args: fmt::Arguments) {
    let mut safe = TagBuf {
        buf: [0; LOG_TAG_MAX],
        len: 0,
        full: false,
    };
    let _ = write!(safe, "{}", crate::user::syscalls::Sanitized(tag.as_bytes()));
    emit(level, false, safe.as_str(), Writer { pid, app }, args);
}

/// A tag of at most [`LOG_TAG_MAX`] bytes: whole characters while they fit, then nothing.
struct TagBuf {
    buf: [u8; LOG_TAG_MAX],
    len: usize,
    full: bool,
}

impl TagBuf {
    fn as_str(&self) -> &str {
        // Only whole characters copied from `&str`s.
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }
}

impl fmt::Write for TagBuf {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for c in s.chars() {
            if self.full || self.len + c.len_utf8() > LOG_TAG_MAX {
                self.full = true;
                break;
            }
            self.len += c.encode_utf8(&mut self.buf[self.len..]).len();
        }
        Ok(())
    }
}

fn emit(level: Level, ok: bool, tag: &str, writer: Writer, args: fmt::Arguments) {
    let mut lines = Lines {
        buf: [0; WRAP_CHARS * 4],
        len: 0,
        chars: 0,
        nanos: crate::time::nanos_since_boot(),
        tag,
        on_screen: level != Level::Debug,
        record: [0; LOG_TEXT_MAX],
        record_len: 0,
        record_level: level.record(ok),
        writer,
    };
    let _ = lines.write_fmt(args);
    lines.flush(Status::of(level, ok));
    lines.flush_record();
}

/// Formats a message into lines of at most [`WRAP_CHARS`] characters, emitting each full line
/// as the next character arrives (so a message of exactly `WRAP_CHARS` is one line); and,
/// apart from that, into log-ring records of at most [`LOG_TEXT_MAX`] bytes, each appended once
/// the next character would not fit (so a message of exactly `LOG_TEXT_MAX` bytes is one
/// record), all with the message's time.
struct Lines<'a> {
    /// UTF-8 text of the current line: at most `WRAP_CHARS` characters of up to 4 bytes.
    buf: [u8; WRAP_CHARS * 4],
    len: usize,
    chars: usize,
    nanos: u64,
    tag: &'a str,
    /// Drawn on the screen (all but debug lines).
    on_screen: bool,
    /// UTF-8 text of the current log-ring record: whole characters, at most `LOG_TEXT_MAX`
    /// bytes.
    record: [u8; LOG_TEXT_MAX],
    record_len: usize,
    /// The level of its log-ring records.
    record_level: u8,
    writer: Writer,
}

impl Lines<'_> {
    /// Emits the current line (even if empty) and starts a new one.
    fn flush(&mut self, status: Option<Status>) {
        // `buf[..len]` holds only whole characters copied from `&str`s.
        let text = core::str::from_utf8(&self.buf[..self.len]).unwrap_or("");
        emit_line(self.nanos, self.tag, text, status, self.on_screen);
        self.len = 0;
        self.chars = 0;
    }

    /// Appends the current record (even if empty) to the log ring, with the message's time,
    /// and starts a new one.
    fn flush_record(&mut self) {
        // `record[..record_len]` holds only whole characters copied from `&str`s.
        let text = core::str::from_utf8(&self.record[..self.record_len]).unwrap_or("");
        log_ring::append(
            self.nanos,
            self.record_level,
            self.writer.pid,
            self.writer.app,
            self.tag,
            text,
        );
        self.record_len = 0;
    }
}

impl fmt::Write for Lines<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for c in s.chars() {
            if self.chars == WRAP_CHARS {
                self.flush(None);
            }
            self.len += c.encode_utf8(&mut self.buf[self.len..]).len();
            self.chars += 1;
            if self.record_len + c.len_utf8() > LOG_TEXT_MAX {
                self.flush_record();
            }
            self.record_len += c.encode_utf8(&mut self.record[self.record_len..]).len();
        }
        Ok(())
    }
}

#[cfg(all(target_arch = "aarch64", arm_boot_check))]
pub(crate) fn with_serial<T>(write: impl FnOnce() -> T) -> T {
    let _guard = SINK.lock();
    write()
}

/// Writes one line to serial and, if `on_screen`, the screen, holding the log lock (and so
/// interrupts off) only for it.
fn emit_line(nanos: u64, tag: &str, text: &str, status: Option<Status>, on_screen: bool) {
    let args = format_args!("{text}");
    let mut sink = SINK.lock();

    if status == Some(Status::Error) && SPLASH.swap(false, Ordering::AcqRel)
        && let Some(fb) = KEPT_FRAMEBUFFER.get()
    {
        // SAFETY: SPLASH is set only without a console and cleared under
        // this lock before handing the screen over.
        sink.console = Some(unsafe { fb.console() });
    }
    write_line(&mut SerialOut, nanos, tag, args, status);
    if on_screen && let Some(con) = sink.console.as_mut() {
        #[cfg(feature = "ktest")]
        let before = con.cells_drawn();
        write_line(con, nanos, tag, args, status);
        #[cfg(feature = "ktest")]
        {
            let drawn = con.cells_drawn().wrapping_sub(before);
            sink.cells += drawn;
        }
    }

    #[cfg(feature = "ktest")]
    if let Some(buf) = sink.capture.as_mut() {
        let _ = writeln!(buf, "{tag} {text}");
    }
}

/// Hands the screen to a display manager (`object::framebuffer`'s claim): the console goes,
/// so the kernel draws no more log lines on the screen; they still go to serial and the log
/// ring. The kernel's own mapping stays ([`KeptFramebuffer`], B8): nothing here unmaps it.
/// Takes the log lock, so a line being drawn is finished first.
pub fn hand_over_screen() {
    let mut sink = SINK.lock();
    SPLASH.store(false, Ordering::Release);
    sink.console = None;
    HANDED_OVER.store(true, Ordering::SeqCst);
    #[cfg(feature = "ktest")]
    HAND_OVERS.fetch_add(1, Ordering::SeqCst);
}

/// Takes the screen back from a display manager whose claim ended (`object::framebuffer`'s
/// `release`, once the claimed object died, so no mapping of it is left): a fresh console over
/// the kernel's own mapping, the whole screen cleared, then the warning
/// `fb  display manager ended; the kernel draws the log again`. Does nothing unless the screen
/// was handed over. Clearing the screen is the screen's size of work, done before the log lock
/// is taken, so interrupts stay off only to install the console.
pub fn take_screen_back() {
    let Some(fb) = KEPT_FRAMEBUFFER.get() else {
        return;
    };
    // Only one caller gets past this for each hand-over, so at most one console is built.
    if !HANDED_OVER.swap(false, Ordering::SeqCst) {
        return;
    }
    // SAFETY: the claimed object is gone with its last mapping (and the claim is not free
    // until this returns, so no new one exists), and the sink has no console: no other live
    // view of the pixels is used while this one is but the panic path's, which draws only once
    // every other core is halted (see `KeptFramebuffer::console`).
    let console = unsafe { fb.console() };
    SINK.lock().console = Some(console);
    log(
        Level::Warn,
        "fb",
        format_args!("display manager ended; the kernel draws the log again"),
    );
}

/// Whether a display manager holds the screen (ktest builds).
#[cfg(feature = "ktest")]
pub fn screen_handed_over() -> bool {
    HANDED_OVER.load(Ordering::SeqCst)
}

/// How many times the screen has been handed over since boot (ktest builds).
#[cfg(feature = "ktest")]
pub fn hand_overs() -> u64 {
    HAND_OVERS.load(Ordering::SeqCst)
}

/// Every cell the log has drawn on the screen since boot, across consoles (ktest builds);
/// `None` without a framebuffer.
#[cfg(feature = "ktest")]
pub fn screen_cells() -> Option<usize> {
    KEPT_FRAMEBUFFER.get()?;
    Some(SINK.lock().cells)
}

/// Runs `f` and returns every line logged meanwhile (by any thread), each as
/// `<tag> <message>\n`, without timestamps, status words or colors. Not reentrant.
#[cfg(feature = "ktest")]
pub fn capture<F: FnOnce()>(f: F) -> alloc::string::String {
    {
        let mut sink = SINK.lock();
        assert!(sink.capture.is_none(), "klog::capture is not reentrant");
        sink.capture = Some(alloc::string::String::new());
    }
    f();
    SINK.lock()
        .capture
        .take()
        .expect("klog: capture buffer vanished")
}

/// Takes the log lock and never lets it go, leaving interrupts off (ktest builds): for a core
/// that is to hold it when a panic comes.
#[cfg(all(feature = "ktest", target_arch = "x86_64"))]
pub fn hold_lock_for_test() {
    core::mem::forget(SINK.lock());
}

/// What the panic path put on the screen: `cells` glyphs drawn for a page of `chars`
/// printable characters (both 0 if it drew nothing).
/// Read by the ktest harness only.
#[derive(Clone, Copy, Debug)]
#[cfg_attr(not(feature = "ktest"), allow(dead_code))]
pub struct PanicScreen {
    pub cells: usize,
    pub chars: usize,
}

impl PanicScreen {
    /// Nothing drawn.
    pub const NOTHING: PanicScreen = PanicScreen { cells: 0, chars: 0 };

    /// Whether every character of the page was drawn.
    #[cfg_attr(not(feature = "ktest"), allow(dead_code))]
    pub fn whole(self) -> bool {
        self.chars > 0 && self.cells == self.chars
    }
}

/// Draws the panic page (`panic_page::Screen`) for `report` over the whole screen. For the
/// panic handler, with interrupts off; never allocates and never waits. Returns what it drew
/// and the screen, for the countdown (`None` if it drew nothing).
///
/// `others_halted` says that every other core is halted for good (`smp::stop_other_cores`
/// saw each one confirm). Then a held log lock is taken anyway: its holder is this core, in a
/// panic that never returns to it, or a halted core, so nobody would ever release it. If a
/// core did not confirm, a held lock is left alone and nothing is drawn (serial still has the
/// report).
///
/// The log lock is kept for good, so no log line is drawn over the page. The log's console is
/// dropped, whoever had it last, and the page is drawn on fresh consoles over the kept mapping
/// ([`KeptFramebuffer`]), so a screen handed over to a display manager is taken back too.
/// Without a supported framebuffer it draws nothing.
pub fn panic_print(
    report: &sumi_panic::Report,
    others_halted: bool,
) -> (PanicScreen, Option<crate::panic_page::Screen>) {
    let sink = match SINK.try_lock() {
        Some(sink) => Some(sink),
        // SAFETY: every other core is halted for good, and this one never returns from the
        // panic: the holder never touches the sink again, and no core can take it meanwhile.
        None if others_halted => Some(unsafe { SINK.steal() }),
        None => None,
    };
    let Some(mut sink) = sink else {
        return (PanicScreen::NOTHING, None);
    };
    // The log's console (if any) ends here: the page's consoles are the only views of the
    // pixels from now on.
    sink.console = None;
    // Never released: the panic never returns to anything that logs to the screen.
    core::mem::forget(sink);
    let Some(fb) = KEPT_FRAMEBUFFER.get() else {
        return (PanicScreen::NOTHING, None);
    };
    // SAFETY: the log's console was dropped above and the sink is held for good, so the
    // kernel has no other view of the pixels (a display manager draws through its own
    // mapping, not a kernel reference; at worst, on a core that did not stop, the screen is
    // garbled); the panic path calls this once.
    let pixels = unsafe { fb.pixels() };
    let (screen, drawn) = crate::panic_page::Screen::draw(*fb, pixels, report);
    (drawn, Some(screen))
}

/// Writes one line on serial in the log's format (`  1.234  <tag>  <message>`), taking no
/// lock and keeping nothing in the ring: for the panic path's own lines, which must not wait
/// for the log lock (B4) and which the boot checks match by tag.
pub fn panic_line(tag: &str, args: fmt::Arguments) {
    write_line(
        &mut SerialOut,
        crate::time::nanos_since_boot(),
        tag,
        args,
        None,
    );
}

#[allow(unused_macros)]
macro_rules! klog {
    ($level:expr, tag: $tag:expr, $($arg:tt)*) => {
        $crate::klog::log($level, $tag, format_args!($($arg)*))
    };
    ($level:expr, $($arg:tt)*) => {
        $crate::klog::log($level, module_path!(), format_args!($($arg)*))
    };
}
#[allow(unused_macros)]
macro_rules! kdebug {
    ($($arg:tt)*) => { $crate::klog::klog!($crate::klog::Level::Debug, $($arg)*) };
}
#[allow(unused_macros)]
macro_rules! kinfo {
    ($($arg:tt)*) => { $crate::klog::klog!($crate::klog::Level::Info, $($arg)*) };
}
/// Like `kinfo!`, ending in the status word `ok`: for setup steps that succeeded.
#[allow(unused_macros)]
macro_rules! kok {
    (tag: $tag:expr, $($arg:tt)*) => {
        $crate::klog::log_ok($tag, format_args!($($arg)*))
    };
    ($($arg:tt)*) => {
        $crate::klog::log_ok(module_path!(), format_args!($($arg)*))
    };
}
#[allow(unused_macros)]
macro_rules! kwarn {
    ($($arg:tt)*) => { $crate::klog::klog!($crate::klog::Level::Warn, $($arg)*) };
}
#[allow(unused_macros)]
macro_rules! kerror {
    ($($arg:tt)*) => { $crate::klog::klog!($crate::klog::Level::Error, $($arg)*) };
}
#[allow(unused_imports)]
pub(crate) use {kdebug, kerror, kinfo, klog, kok, kwarn};

#[cfg(feature = "ktest")]
mod tests {
    use alloc::string::String;

    use super::*;
    use crate::ktest::ktest;

    /// Records text, with each colour change as `{fg}`, `{seal}` or `{N}` (terminal colour N).
    struct Rec(String);

    impl fmt::Write for Rec {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            self.0.push_str(s);
            Ok(())
        }
    }

    impl Out for Rec {
        fn color(&mut self, c: Color) {
            let _ = match c {
                Color::Fg => self.0.write_str("{fg}"),
                Color::Ansi(n) => write!(self.0, "{{{n}}}"),
                Color::Seal => self.0.write_str("{seal}"),
            };
        }
    }

    /// The line as text, colours dropped.
    fn line(nanos: u64, tag: &str, args: fmt::Arguments, status: Option<Status>) -> String {
        let mut r = Rec(String::new());
        write_line(&mut r, nanos, tag, args, status);
        strip(&r.0)
    }

    fn strip(s: &str) -> String {
        let mut out = String::new();
        let mut in_mark = false;
        for c in s.chars() {
            match c {
                '{' => in_mark = true,
                '}' => in_mark = false,
                c if !in_mark => out.push(c),
                _ => {}
            }
        }
        out
    }

    fn prefix(nanos: u64) -> String {
        let mut s = String::new();
        format_prefix(nanos, &mut s).unwrap();
        s
    }

    // A panic reaches the screen however the log was left (`ktest::on_panic` fails a
    // should_panic test whose message was not drawn whole).

    ktest!(should_panic(expected = "panic with the log lock held here") panic_with_log_lock_held, {
        let _sink = SINK.lock();
        panic!("panic with the log lock held here");
    });

    /// Set by [`hold_log_lock`] once it holds the log lock.
    static HOLDING: AtomicBool = AtomicBool::new(false);

    /// Takes the log lock and spins with it (interrupts off) until the panic halts this core.
    fn hold_log_lock() {
        let _sink = SINK.lock();
        HOLDING.store(true, Ordering::SeqCst);
        loop {
            core::hint::spin_loop();
        }
    }

    ktest!(should_panic(expected = "panic with the log lock held elsewhere") panic_with_log_lock_held_elsewhere, {
        // Queued on another core than this one (read with interrupts off), so the holder does
        // not spin on the core this thread runs on. Should this thread move to the holder's
        // core later, an idle core steals it from there (the holder's core is busy).
        assert!(
            crate::arch::smp::cores() >= 2,
            "needs a second core for the holder"
        );
        let there = {
            let _irq = crate::sync::IrqOff::new();
            (crate::arch::percpu::index() + 1) % crate::arch::smp::cores()
        };
        crate::sched::spawn_kernel_on(there, hold_log_lock, "log-holder").expect("a thread");
        let begin = crate::time::nanos_since_boot();
        while !HOLDING.load(Ordering::SeqCst) {
            assert!(
                crate::time::nanos_since_boot().saturating_sub(begin) < 60_000_000_000,
                "the holder never took the log lock"
            );
            // The lock holder can be the timer owner. Do not depend on a
            // scheduled wakeup once that CPU has masked normal interrupts.
            core::hint::spin_loop();
        }
        panic!("panic with the log lock held elsewhere");
    });

    ktest!(should_panic(expected = "panic after the console was handed over") panic_after_console_handover, {
        // What a display manager's claim of the screen does (B8: the kept mapping stays).
        hand_over_screen();
        assert!(SINK.lock().console.is_none());
        panic!("panic after the console was handed over");
    });

    ktest!(invalid_framebuffer_is_none, {
        // The surface contract (`boot::Framebuffer::validate`): a framebuffer that breaks it is
        // no framebuffer to the kernel (serial only), as one of another depth is.
        use crate::boot::Framebuffer;
        let hhdm = crate::boot::hhdm_offset();
        let address = hhdm + 0x8000_0000;
        let good = Framebuffer::for_test(address, 1280, 800, 1280 * 4, [16, 8, 0]);
        assert!(good.validate());
        let kept = usable(&good, hhdm).expect("a good contract is kept");
        assert_eq!(
            (kept.phys, kept.size, kept.stride),
            (0x8000_0000, 1280 * 4 * 800, 1280)
        );
        for (what, fb) in [
            (
                "width past the stride",
                Framebuffer::for_test(address, 1281, 800, 1280 * 4, [16, 8, 0]),
            ),
            (
                "two equal shifts",
                Framebuffer::for_test(address, 1280, 800, 1280 * 4, [16, 16, 0]),
            ),
            (
                "a shift of 3",
                Framebuffer::for_test(address, 1280, 800, 1280 * 4, [16, 8, 3]),
            ),
            (
                "a shift past 24",
                Framebuffer::for_test(address, 1280, 800, 1280 * 4, [32, 8, 0]),
            ),
            (
                "no room inside the padding across",
                Framebuffer::for_test(
                    address,
                    2 * BOOT_LOG_PADDING_X_PX as u64,
                    800,
                    1280 * 4,
                    [16, 8, 0],
                ),
            ),
            (
                "no room inside the padding down",
                Framebuffer::for_test(
                    address,
                    1280,
                    2 * BOOT_LOG_PADDING_Y_PX as u64,
                    1280 * 4,
                    [16, 8, 0],
                ),
            ),
        ] {
            assert!(!fb.validate(), "{what}");
            assert!(usable(&fb, hhdm).is_none(), "{what}");
        }
        // Not 32 bits per pixel, or a pitch of part pixels: not kept either.
        let mut deep = Framebuffer::for_test(address, 1280, 800, 1280 * 4, [16, 8, 0]);
        deep.bpp = 24;
        assert!(usable(&deep, hhdm).is_none());
        let odd = Framebuffer::for_test(address, 1280, 800, 1280 * 4 + 2, [16, 8, 0]);
        assert!(usable(&odd, hhdm).is_none());
    });

    ktest!(capture_collects_lines, {
        let out = capture(|| {
            crate::klog::kinfo!(tag: "cap", "one {}", 1);
            crate::klog::kwarn!(tag: "cap", "two");
            crate::klog::kok!(tag: "cap", "three");
        });
        assert_eq!(out, "cap one 1\ncap two\ncap three\n");
    });

    ktest!(long_messages_wrap_at_160_characters, {
        assert_eq!(WRAP_CHARS, 160);
        // 401 characters; the first line break falls inside the run of two-byte 'é's.
        let msg = alloc::format!("{}{}", "é".repeat(170), "x".repeat(231));
        let out = capture(|| crate::klog::kinfo!(tag: "wrap", "{msg}"));
        let expected = alloc::format!(
            "wrap {}\nwrap {}{}\nwrap {}\n",
            "é".repeat(160),
            "é".repeat(10),
            "x".repeat(150),
            "x".repeat(81)
        );
        assert_eq!(out, expected);
        // An empty message is still one line.
        assert_eq!(capture(|| crate::klog::kinfo!(tag: "wrap", "")), "wrap \n");
    });

    ktest!(prefix_formats_zero, {
        assert_eq!(prefix(0), "  0.000");
    });

    ktest!(prefix_formats_milliseconds, {
        assert_eq!(prefix(1_234_567_890), "  1.234");
        assert_eq!(prefix(3_000_000), "  0.003");
        assert_eq!(prefix(12_345_999_999), " 12.345");
        assert_eq!(prefix(123_000_000_000), "123.000");
        // Past the column width the time grows rather than being cut.
        assert_eq!(prefix(1_000_000_000_000), "1000.000");
    });

    ktest!(line_pads_tag_and_omits_status, {
        assert_eq!(
            line(3_000_000, "mem", format_args!("{} MiB", 16), None),
            "  0.003  mem      16 MiB\n"
        );
        // A tag as wide as the column still gets its separating space.
        assert_eq!(
            line(0, "asm-test", format_args!("hi"), None),
            "  0.000  asm-test hi\n"
        );
    });

    ktest!(line_puts_status_at_fixed_column, {
        let l = line(3_000_000, "heap", format_args!("16 MiB"), Some(Status::Ok));
        assert_eq!(l.find("ok"), Some(STATUS_COL), "{l:?}");
        assert!(l.starts_with("  0.003  heap     16 MiB "), "{l:?}");
        assert!(l.ends_with(" ok\n"), "{l:?}");
        assert_eq!(l.len(), STATUS_COL + "ok\n".len());
        // The column counts characters (console cells), not bytes.
        let l = line(0, "cpu", format_args!("×·×"), Some(Status::Warn));
        assert_eq!(l.chars().position(|c| c == 'w'), Some(STATUS_COL), "{l:?}");
    });

    ktest!(line_status_after_long_message, {
        let msg = "x".repeat(60);
        let l = line(0, "drv", format_args!("{msg}"), Some(Status::Error));
        assert_eq!(l, alloc::format!("  0.000  drv      {msg}  error\n"));
        // A message ending one cell before the column still lines up.
        let msg = "y".repeat(STATUS_COL - 18 - 1);
        let l = line(0, "drv", format_args!("{msg}"), Some(Status::Ok));
        assert_eq!(l.find("ok"), Some(STATUS_COL), "{l:?}");
        // One ending at the column moves the status two spaces past it.
        let msg = "z".repeat(STATUS_COL - 18);
        let l = line(0, "drv", format_args!("{msg}"), Some(Status::Ok));
        assert_eq!(l.find("ok"), Some(STATUS_COL + 2), "{l:?}");
    });

    ktest!(line_colours, {
        let mut r = Rec(String::new());
        write_line(&mut r, 0, "t", format_args!("m"), Some(Status::Warn));
        assert_eq!(
            r.0,
            alloc::format!("{{8}}  0.000{{fg}}  t        m{:55}{{3}}warn{{fg}}\n", "")
        );
        for (status, color) in [(Status::Ok, "{2}ok"), (Status::Error, "{1}error")] {
            let mut r = Rec(String::new());
            write_line(&mut r, 0, "t", format_args!("m"), Some(status));
            assert!(r.0.contains(color), "{}", r.0);
        }
    });

    ktest!(debug_lines_stay_off_the_screen, {
        // A debug line goes to serial and the log ring, never to the screen; an info line is
        // drawn. Another core may draw a line meanwhile, so each is tried a few times.
        let cells = || SINK.lock().console.as_ref().map(TextConsole::cells_drawn);
        if cells().is_none() {
            return;
        }
        let drawn = |level: Level| {
            (0..10).all(|_| {
                let before = cells();
                log(level, "dbg", format_args!("seen on the screen?"));
                cells() != before
            })
        };
        assert!(!drawn(Level::Debug), "a debug line was drawn");
        assert!(drawn(Level::Info), "an info line was not drawn");
        let mut levels = alloc::vec::Vec::new();
        log_ring::last_records_unlocked(40, |r| {
            if r.tag == "dbg" {
                levels.push(r.level);
            }
        });
        assert!(levels.contains(&LOG_DEBUG) && levels.contains(&LOG_INFO));
    });

    ktest!(one_message_one_time, {
        // A message goes to the ring whole, cut at LOG_TEXT_MAX bytes (on a character
        // boundary), not at the screen's 160 characters, every record with its time.
        let msg = alloc::format!("{}{}", "a".repeat(439), "é".repeat(300));
        let from = log_ring::published();
        let out = capture(|| crate::klog::kinfo!(tag: "onetime", "{msg}"));
        assert_eq!(
            out.lines().count(),
            5,
            "739 characters, wrapped on the screen"
        );
        let mut pieces: alloc::vec::Vec<(u64, String)> = alloc::vec::Vec::new();
        log_ring::last_records_unlocked(64, |r| {
            if r.tag == "onetime" && r.pid == 0 && r.seq >= from {
                pieces.push((r.time_ns, String::from(r.text)));
            }
        });
        let texts: alloc::vec::Vec<usize> = pieces.iter().map(|(_, t)| t.len()).collect();
        assert_eq!(texts, [439, 440, 160], "records of at most 440 bytes");
        let whole: String = pieces.iter().map(|(_, t)| t.as_str()).collect();
        assert_eq!(whole, msg);
        assert!(
            pieces.iter().all(|(t, _)| *t == pieces[0].0),
            "one time for the message"
        );
        // A message of exactly LOG_TEXT_MAX bytes is one record.
        let msg = "b".repeat(LOG_TEXT_MAX);
        let from = log_ring::published();
        capture(|| crate::klog::kinfo!(tag: "onetime440", "{msg}"));
        let mut n = 0;
        log_ring::last_records_unlocked(16, |r| {
            n += usize::from(r.tag == "onetime440" && r.seq >= from)
        });
        assert_eq!(n, 1);
    });

    ktest!(forged_process_name_stays_one_line, {
        // `spawn` refuses such names; the tag is made safe again here, so a name that got
        // through could still neither start a second line nor pass for another tag.
        let name = "x\nkmain \u{1b}[2J\u{202e}fake";
        let out = capture(|| log_from(Level::Info, name, 77, 5, format_args!("text")));
        assert_eq!(out, "x\\x0akmain \\x1b[2J\\u{202e}fake text\n");
        let mut tags = alloc::vec::Vec::new();
        log_ring::last_records_unlocked(16, |r| {
            if (r.pid, r.app) == (77, 5) {
                tags.push(String::from(r.tag));
            }
        });
        assert_eq!(
            tags.last().map(String::as_str),
            Some("x\\x0akmain \\x1b[2J\\u{202e}fake")
        );
        // An escaped tag is still cut to LOG_TAG_MAX bytes, at a character.
        let out = capture(|| log_from(Level::Info, &"\n".repeat(20), 77, 6, format_args!("t")));
        assert_eq!(out, alloc::format!("{} t\n", "\\x0a".repeat(8)));
        let out = capture(|| log_from(Level::Info, "é\u{85}", 77, 6, format_args!("t")));
        assert_eq!(out, "é\\u{85} t\n");
    });

    ktest!(status_follows_level, {
        assert_eq!(Status::of(Level::Debug, false), None);
        assert_eq!(Status::of(Level::Info, false), None);
        assert_eq!(Status::of(Level::Info, true), Some(Status::Ok));
        assert_eq!(Status::of(Level::Warn, false), Some(Status::Warn));
        assert_eq!(Status::of(Level::Error, false), Some(Status::Error));
    });

    ktest!(banner_layout, {
        let mut r = Rec(String::new());
        write_banner(&mut r);
        assert_eq!(
            r.0,
            alloc::format!(
                "{{seal}}\u{25A0}{{fg}} Sumi {}  {{8}}{}{{fg}}\n\n",
                env!("CARGO_PKG_VERSION"),
                env!("SUMI_KERNEL_ARCH")
            )
        );
    });
}
