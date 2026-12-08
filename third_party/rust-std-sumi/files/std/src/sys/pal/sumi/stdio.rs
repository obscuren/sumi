//! Standard input, output and error: the streams the process was started with as `fd:0`,
//! `fd:1` and `fd:2` (consoles spec §11.2). A write writes what the stream has room for,
//! waiting while it is full; a read reads what is there, waiting while it is empty, and the
//! end (the writer gone) reads as 0 bytes. Without `fd:1` or `fd:2`, whole lines of output go
//! to the system log through `debug_log` at `LOG_INFO` (a service's output), and nowhere
//! without that either; without `fd:0`, input is empty. (Plan 7b Task 6 adds `fd:N` that are
//! file connections, and the exit on a reader that is gone.)

use sumi_sys::{
    Error, Handle, LOG_INFO, LOG_TEXT_MAX, SIG_PEER_CLOSED, SIG_READABLE, SIG_WRITABLE,
    WAIT_FOREVER,
};

use crate::cell::UnsafeCell;
use crate::io;
use crate::sys::pal::{error, startup};
use crate::sys::sync::Mutex;

pub struct Stdin;
pub struct Stdout;
pub struct Stderr;

impl Stdin {
    pub const fn new() -> Stdin {
        Stdin
    }
}

impl Stdout {
    pub const fn new() -> Stdout {
        Stdout
    }
}

impl Stderr {
    pub const fn new() -> Stderr {
        Stderr
    }
}

impl io::Read for Stdin {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match startup::std_handle(startup::STDIN) {
            Some(h) => read_stream(h, buf),
            None => Ok(0),
        }
    }
}

impl io::Write for Stdout {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        write(startup::STDOUT, &STDOUT_LINES, buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        STDOUT_LINES.flush(false);
        Ok(())
    }
}

impl io::Write for Stderr {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        write(startup::STDERR, &STDERR_LINES, buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        STDERR_LINES.flush(false);
        Ok(())
    }
}

pub const STDIN_BUF_SIZE: usize = crate::sys::io::DEFAULT_BUF_SIZE;

pub fn is_ebadf(err: &io::Error) -> bool {
    err.raw_os_error() == Some(Error::BadHandle as i32)
}

pub fn panic_output() -> Option<impl io::Write> {
    Some(Stderr::new())
}

/// Sends what stdout and stderr hold of an unfinished line to the log: at exit, and before an
/// abort (which may come while a lock is held: then that stream's rest is dropped).
pub fn flush_log_lines() {
    STDOUT_LINES.flush(true);
    STDERR_LINES.flush(true);
}

/// Reads from the stream `h`, waiting while it is empty; 0 at its end.
fn read_stream(h: Handle, buf: &mut [u8]) -> io::Result<usize> {
    if buf.is_empty() {
        return Ok(0);
    }
    loop {
        match sumi_sys::stream_read(h, buf) {
            Ok(n) => return Ok(n),
            Err(Error::ShouldWait) => wait(h, SIG_READABLE)?,
            Err(Error::PeerClosed) => return Ok(0),
            Err(e) => return Err(error(e)),
        }
    }
}

/// Writes to the stream `h` what it has room for (at least one byte), waiting while it is
/// full.
fn write_stream(h: Handle, buf: &[u8]) -> io::Result<usize> {
    if buf.is_empty() {
        return Ok(0);
    }
    loop {
        match sumi_sys::stream_write(h, buf) {
            Ok(n) => return Ok(n),
            Err(Error::ShouldWait) => wait(h, SIG_WRITABLE)?,
            Err(e) => return Err(error(e)),
        }
    }
}

/// Waits until the stream `h` asserts `signal` or its peer is gone.
fn wait(h: Handle, signal: u32) -> io::Result<()> {
    sumi_sys::wait_one(h, signal | SIG_PEER_CLOSED, WAIT_FOREVER)
        .map(|_| ())
        .map_err(error)
}

/// Writes `buf` to the stream `fd:<which>`, or else to the log a line at a time.
fn write(which: usize, lines: &LogLines, buf: &[u8]) -> io::Result<usize> {
    match startup::std_handle(which) {
        Some(h) => write_stream(h, buf),
        None => {
            lines.write(buf);
            Ok(buf.len())
        }
    }
}

/// The unfinished line of output bound for the log, for one stream.
struct LogLines {
    lock: Mutex,
    line: UnsafeCell<Line>,
}

struct Line {
    bytes: [u8; LOG_TEXT_MAX],
    len: usize,
}

// SAFETY: `line` is reached only under `lock` (`LogLines::with`), by one thread at a time on
// any core: the lock's Acquire pairs with the Release of its last unlock.
unsafe impl Sync for LogLines {}

static STDOUT_LINES: LogLines = LogLines::new();
static STDERR_LINES: LogLines = LogLines::new();

impl LogLines {
    const fn new() -> LogLines {
        LogLines {
            lock: Mutex::new(),
            line: UnsafeCell::new(Line {
                bytes: [0; LOG_TEXT_MAX],
                len: 0,
            }),
        }
    }

    /// Runs `f` on the line under the lock; does nothing if `try_only` and the lock is held.
    fn with(&self, try_only: bool, f: impl FnOnce(&mut Line)) {
        if try_only {
            if !self.lock.try_lock() {
                return;
            }
        } else {
            self.lock.lock();
        }
        // SAFETY: the lock is held, so this is the only reference.
        f(unsafe { &mut *self.line.get() });
        // SAFETY: this thread locked it above.
        unsafe { self.lock.unlock() };
    }

    /// Adds `buf` to the line, logging each line it finishes (and a line that fills the
    /// buffer, as a part of it).
    fn write(&self, buf: &[u8]) {
        self.with(false, |line| {
            for &b in buf {
                if b == b'\n' {
                    line.log();
                } else {
                    if line.len == line.bytes.len() {
                        line.log();
                    }
                    line.bytes[line.len] = b;
                    line.len += 1;
                }
            }
        });
    }

    /// Logs the unfinished line, if there is one.
    fn flush(&self, try_only: bool) {
        self.with(try_only, |line| {
            if line.len > 0 {
                line.log();
            }
        });
    }
}

impl Line {
    /// Logs the line (through `debug_log`, if the process has one) and empties it.
    fn log(&mut self) {
        if let Some(log) = startup::std_handle(startup::DEBUG_LOG) {
            let text = &self.bytes[..self.len];
            // A log that fails has nowhere to report to.
            let _ = sumi_sys::log_write_raw(
                log,
                u64::from(LOG_INFO),
                text.as_ptr().addr() as u64,
                text.len() as u64,
            );
        }
        self.len = 0;
    }
}
