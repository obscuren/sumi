//! The system call handlers (numbers and errors from `sumi-abi`).

use core::fmt;

use sumi_abi::{DEBUG_WRITE_MAX, Error, SYS_DEBUG_WRITE, SYS_EXIT, SYS_YIELD};

use super::usercopy::copy_from_user;
use crate::klog::{self, Level};
use crate::sched;

/// Runs system call `nr` with `args` (rdi, rsi, rdx, r10, r8, r9) and returns the value for
/// RAX: ≥ 0 on success, a negative [`Error`] otherwise. Called with interrupts disabled.
pub fn dispatch(nr: u64, args: [u64; 6]) -> i64 {
    let result = match nr {
        SYS_DEBUG_WRITE => debug_write(args[0], args[1]),
        SYS_EXIT => sched::exit(args[0] as i64),
        SYS_YIELD => {
            sched::yield_now();
            Ok(0)
        }
        _ => Err(Error::BadSyscall),
    };
    match result {
        // Results are small (at most DEBUG_WRITE_MAX), so they stay non-negative.
        Ok(value) => value as i64,
        Err(e) => e as i64,
    }
}

/// `debug_write(ptr, len)`: logs the bytes at `ptr` at Info level, tagged with the process
/// name. Invalid UTF-8 is shown as U+FFFD. Returns `len`.
fn debug_write(ptr: u64, len: u64) -> Result<u64, Error> {
    if len > DEBUG_WRITE_MAX as u64 {
        return Err(Error::Invalid);
    }
    let mut buf = [0u8; DEBUG_WRITE_MAX];
    let text = &mut buf[..len as usize];
    copy_from_user(text, ptr)?;
    // `copy_from_user` succeeded, so this is a user thread.
    let process = sched::current_process().ok_or(Error::Fault)?;
    klog::log(Level::Info, process.name, format_args!("{}", Lossy(text)));
    Ok(len)
}

/// Displays bytes as UTF-8, replacing each invalid sequence with U+FFFD.
struct Lossy<'a>(&'a [u8]);

impl fmt::Display for Lossy<'_> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        for chunk in self.0.utf8_chunks() {
            f.write_str(chunk.valid())?;
            if !chunk.invalid().is_empty() {
                f.write_str("\u{FFFD}")?;
            }
        }
        Ok(())
    }
}

#[cfg(feature = "ktest")]
mod tests {
    use alloc::string::ToString;

    use super::*;
    use crate::ktest::ktest;

    ktest!(syscall_errors, {
        assert_eq!(dispatch(0, [0; 6]), Error::BadSyscall as i64);
        assert_eq!(dispatch(999, [0; 6]), Error::BadSyscall as i64);
        let too_long = DEBUG_WRITE_MAX as u64 + 1;
        assert_eq!(
            dispatch(SYS_DEBUG_WRITE, [0x40_0000, too_long, 0, 0, 0, 0]),
            Error::Invalid as i64
        );
        // From a kernel thread there is no user memory to read.
        assert_eq!(
            dispatch(SYS_DEBUG_WRITE, [0x40_0000, 1, 0, 0, 0, 0]),
            Error::Fault as i64
        );
    });

    ktest!(lossy_replaces_invalid_utf8, {
        assert_eq!(Lossy(b"ok").to_string(), "ok");
        assert_eq!(Lossy(b"a\xffb\xe2\x82").to_string(), "a\u{FFFD}b\u{FFFD}");
    });
}
