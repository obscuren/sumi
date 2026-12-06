//! Kernel log: timestamped, styled lines on serial (ANSI colors) and the framebuffer console.
//!
//! The log never allocates, so it works before the heap exists. Serial and framebuffer output
//! share one [`IrqSpinLock`].

use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, Ordering};

use sumi_fbcon::{PixelFormat, Surface, TextConsole};
use sumi_style::{ACCENT, BG, CONSOLE_MARGIN_PX, DIM, ERROR, FG, Rgb, WARN};

use crate::arch::x86_64::serial;
use crate::sync::IrqSpinLock;

// Debug/Error are used by later phases.
#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    Debug,
    Info,
    Warn,
    Error,
}

impl Level {
    fn color(self) -> Rgb {
        match self {
            Level::Debug | Level::Info => ACCENT,
            Level::Warn => WARN,
            Level::Error => ERROR,
        }
    }
}

struct Sink {
    console: Option<TextConsole<'static>>,
    /// While `capture` runs: every line logged, as `<tag> <message>\n`.
    #[cfg(feature = "ktest")]
    capture: Option<alloc::string::String>,
}

static INITIALIZED: AtomicBool = AtomicBool::new(false);

static SINK: IrqSpinLock<Sink> = IrqSpinLock::new(Sink {
    console: None,
    #[cfg(feature = "ktest")]
    capture: None,
});

/// Writes `[    1.234567] ` (seconds right-aligned to 5, microseconds to 6 digits).
pub fn format_prefix(nanos: u64, out: &mut impl fmt::Write) -> fmt::Result {
    write!(
        out,
        "[{:>5}.{:06}] ",
        nanos / 1_000_000_000,
        nanos % 1_000_000_000 / 1_000
    )
}

/// Sets up the framebuffer console (when a supported framebuffer exists) and warns once if there
/// is none. Call after `serial::init` and `time::init`. Must be called once; a second call is a
/// no-op (it would otherwise alias the framebuffer with a second `&'static mut`).
pub fn init() {
    if INITIALIZED.swap(true, Ordering::SeqCst) {
        return;
    }
    let fb = crate::boot::framebuffer();
    let console = fb.and_then(|fb| {
        let ok = fb.bpp == 32
            && fb.red_mask_size == 8
            && fb.green_mask_size == 8
            && fb.blue_mask_size == 8
            && fb.pitch % 4 == 0;
        if !ok {
            return None;
        }
        debug_assert!(fb.address as usize % 4 == 0);
        let stride = (fb.pitch / 4) as usize;
        let height = fb.height as usize;
        // SAFETY: Limine maps `pitch * height` bytes at `address` (writable, in the HHDM) for the
        // lifetime of the kernel; `init` runs at most once (INITIALIZED guard), so this is the only
        // mutable view of it, owned by the SINK lock from here on.
        let pixels =
            unsafe { core::slice::from_raw_parts_mut(fb.address as *mut u32, stride * height) };
        let format = PixelFormat {
            red_shift: fb.red_mask_shift,
            green_shift: fb.green_mask_shift,
            blue_shift: fb.blue_mask_shift,
        };
        // Paint the whole screen (not just the console area) so the margin is BG, not firmware black.
        let bg = (BG.0 as u32) << format.red_shift
            | (BG.1 as u32) << format.green_shift
            | (BG.2 as u32) << format.blue_shift;
        let width = fb.width as usize;
        for row in pixels.chunks_exact_mut(stride).take(height) {
            row[..width].fill(bg);
        }
        Some(TextConsole::new(
            Surface {
                pixels,
                width,
                height,
                stride,
                format,
            },
            CONSOLE_MARGIN_PX,
            FG,
            BG,
        ))
    });
    let have_console = console.is_some();
    SINK.lock().console = console;
    if !have_console {
        log(
            Level::Warn,
            module_path!(),
            format_args!("no usable 32-bpp framebuffer; logging to serial only"),
        );
    }
}

fn ansi(out: &mut impl fmt::Write, c: Rgb) {
    let _ = write!(out, "\x1b[38;2;{};{};{}m", c.0, c.1, c.2);
}

/// Logs one line. `module` may be a full module path; only its last segment is shown.
pub fn log(level: Level, module: &str, args: fmt::Arguments) {
    let tag = module.rsplit("::").next().unwrap_or(module);
    let nanos = crate::time::nanos_since_boot();
    let mut sink = SINK.lock();
    let mut ser = serial::Writer;

    ansi(&mut ser, DIM);
    let _ = format_prefix(nanos, &mut ser);
    ansi(&mut ser, level.color());
    let _ = write!(ser, "{tag}");
    let _ = ser.write_str("\x1b[0m ");
    let _ = ser.write_fmt(args);
    let _ = ser.write_str("\n");

    if let Some(con) = sink.console.as_mut() {
        con.set_fg(DIM);
        let _ = format_prefix(nanos, con);
        con.set_fg(level.color());
        let _ = write!(con, "{tag}");
        con.set_fg(FG);
        let _ = con.write_str(" ");
        let _ = con.write_fmt(args);
        let _ = con.write_str("\n");
    }

    #[cfg(feature = "ktest")]
    if let Some(buf) = sink.capture.as_mut() {
        let _ = writeln!(buf, "{tag} {args}");
    }
}

/// Runs `f` and returns every line logged meanwhile (by any thread), each as
/// `<tag> <message>\n`, without timestamps or colors. Not reentrant.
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

/// Prints a panic message on the framebuffer in `ERROR`. Never blocks: if the log lock is held
/// (the panic happened while logging) the framebuffer is skipped.
pub fn panic_print(args: fmt::Arguments) {
    if let Some(mut sink) = SINK.try_lock()
        && let Some(con) = sink.console.as_mut()
    {
        con.set_fg(ERROR);
        let _ = con.write_fmt(args);
        let _ = con.write_str("\n");
    }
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
#[allow(unused_macros)]
macro_rules! kwarn {
    ($($arg:tt)*) => { $crate::klog::klog!($crate::klog::Level::Warn, $($arg)*) };
}
#[allow(unused_macros)]
macro_rules! kerror {
    ($($arg:tt)*) => { $crate::klog::klog!($crate::klog::Level::Error, $($arg)*) };
}
#[allow(unused_imports)]
pub(crate) use {kdebug, kerror, kinfo, klog, kwarn};

#[cfg(feature = "ktest")]
mod tests {
    use super::*;
    use crate::ktest::ktest;

    struct Buf {
        data: [u8; 32],
        len: usize,
    }

    impl core::fmt::Write for Buf {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            let b = s.as_bytes();
            self.data[self.len..self.len + b.len()].copy_from_slice(b);
            self.len += b.len();
            Ok(())
        }
    }

    fn prefix(nanos: u64) -> Buf {
        let mut b = Buf {
            data: [0; 32],
            len: 0,
        };
        format_prefix(nanos, &mut b).unwrap();
        b
    }

    ktest!(capture_collects_lines, {
        let out = capture(|| {
            crate::klog::kinfo!(tag: "cap", "one {}", 1);
            crate::klog::kwarn!(tag: "cap", "two");
        });
        assert_eq!(out, "cap one 1\ncap two\n");
    });

    ktest!(prefix_formats_zero, {
        let b = prefix(0);
        assert_eq!(&b.data[..b.len], b"[    0.000000] ");
    });

    ktest!(prefix_formats_seconds, {
        let b = prefix(1_234_567_890);
        assert_eq!(&b.data[..b.len], b"[    1.234567] ");
    });
}
