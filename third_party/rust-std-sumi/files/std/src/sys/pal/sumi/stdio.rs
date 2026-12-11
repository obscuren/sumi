//! Standard input, output and error: what the process was started with as `fd:0`, `fd:1` and
//! `fd:2` (consoles spec §11.2), each a stream (`fd:N`) or a file connection (`fd:N:file`,
//! §11.4; the spawner says which by the name, plan 7b Task 6).
//!
//! - A stream is read and written as `stream.rs` does: waiting while it is empty or full, its
//!   end (the writer gone) read as 0 bytes. A write to the `fd:1` stream whose reader is gone
//!   ends the process at once, quietly, with [`EXIT_PIPE_CLOSED`] (141, Unix's exit on
//!   `SIGPIPE`; Review Focus 3), so `yes | head -1` ends as on Unix rather than panicking with
//!   "failed printing to stdout". On `fd:2` it is `BrokenPipe`.
//! - A file connection is read with the file protocol's `Read` at an offset kept here. Writing
//!   to one is `Unsupported`: plan 7d Task 3 gave `std::fs` its writes, not stdio (still open
//!   in the follow-ups). No starter in the tree gives an `fd:1:file` or `fd:2:file` (Fude
//!   pumps a redirection's file into a stream: `fude/src/sumi/launcher.rs`).
//! - Without `fd:1` or `fd:2`, whole lines of output go to the system log through `debug_log`
//!   at `LOG_INFO` (a service's output), and nowhere without that either; without `fd:0`,
//!   input is empty.

use sumi_sys::{Error, Handle, LOG_INFO, LOG_TEXT_MAX};

use crate::cell::UnsafeCell;
use crate::io;
use crate::sync::PoisonError;
use crate::sys::pal::{EXIT_PIPE_CLOSED, error, ns, startup, stream};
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
            Some(h) if startup::is_file(startup::STDIN) => read_file(h, buf),
            Some(h) => stream::read(h, buf),
            None => Ok(0),
        }
    }
}

/// Where the next read of a stdin that is a file connection starts, and the buffer its
/// replies are read into (made on the first read). The lock also makes the reads on the
/// connection one at a time.
static STDIN_FILE: crate::sync::Mutex<(u64, Vec<u8>)> = crate::sync::Mutex::new((0, Vec::new()));

/// Reads the file connection `h` at stdin's offset and moves the offset on.
fn read_file(h: Handle, buf: &mut [u8]) -> io::Result<usize> {
    let mut file = STDIN_FILE.lock().unwrap_or_else(PoisonError::into_inner);
    let (offset, scratch) = &mut *file;
    if scratch.is_empty() {
        scratch.try_reserve_exact(ns::READ_REPLY_MAX)?;
        scratch.resize(ns::READ_REPLY_MAX, 0);
    }
    let n = ns::read_at(h, *offset, buf, scratch)?;
    *offset += n as u64;
    Ok(n)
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

/// Writes `buf` to `fd:<which>`, or else to the log a line at a time.
fn write(which: usize, lines: &LogLines, buf: &[u8]) -> io::Result<usize> {
    match startup::std_handle(which) {
        Some(_) if startup::is_file(which) => Err(io::const_error!(
            io::ErrorKind::Unsupported,
            "writing to a file is not supported yet",
        )),
        Some(h) => match stream::write(h, buf) {
            Ok(n) => Ok(n),
            Err(Error::PeerClosed) if which == startup::STDOUT => {
                // Review Focus 3: the reader is gone, so the output has nowhere to go; end
                // quietly, as a Unix program on `SIGPIPE` (the log lines the program wrote to
                // stderr still go out).
                flush_log_lines();
                sumi_sys::exit(EXIT_PIPE_CLOSED)
            }
            Err(e) => Err(error(e)),
        },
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
