//! The system call handlers (numbers and errors from `sumi-abi`).

use core::fmt;

use sumi_abi::{DEBUG_WRITE_MAX, Error, SYS_DEBUG_WRITE, SYS_EXIT, SYS_YIELD};

use super::usercopy::{check_user_bounds, copy_from_user};
use crate::klog::{self, Level};
use crate::sched;

/// Test-only system call (ktest builds): returns 1 if the system call body runs with
/// interrupts enabled, else 0.
#[cfg(feature = "ktest")]
pub const SYS_TEST_IRQ_ENABLED: u64 = 0xFFFF_0001;

/// Runs system call `nr` with `args` (rdi, rsi, rdx, r10, r8, r9) and returns the value for
/// RAX: ≥ 0 on success, a negative [`Error`] otherwise. Called with interrupts enabled.
pub fn dispatch(nr: u64, args: [u64; 6]) -> i64 {
    let result = match nr {
        SYS_DEBUG_WRITE => debug_write(args[0], args[1]),
        SYS_EXIT => sched::exit(args[0] as i64),
        SYS_YIELD => {
            sched::yield_now();
            Ok(0)
        }
        #[cfg(feature = "ktest")]
        SYS_TEST_IRQ_ENABLED => Ok(x86_64::instructions::interrupts::are_enabled() as u64),
        _ => Err(Error::BadSyscall),
    };
    match result {
        // Results are small (at most DEBUG_WRITE_MAX), so they stay non-negative.
        Ok(value) => value as i64,
        Err(e) => e as i64,
    }
}

/// `debug_write(ptr, len)`: logs the bytes at `ptr` at Info level, tagged with the process
/// name, made safe for one log line by [`Sanitized`]. Returns `len`.
///
/// A range that leaves user space is `Fault` whatever its length; a user range longer than
/// `DEBUG_WRITE_MAX` is `Invalid`; a range that is not readable user memory is `Fault`.
fn debug_write(ptr: u64, len: u64) -> Result<u64, Error> {
    check_user_bounds(ptr, len)?;
    if len > DEBUG_WRITE_MAX as u64 {
        return Err(Error::Invalid);
    }
    let mut buf = [0u8; DEBUG_WRITE_MAX];
    let text = &mut buf[..len as usize];
    copy_from_user(text, ptr)?;
    let process = sched::current_process().ok_or(Error::Fault)?;
    klog::log(
        Level::Info,
        process.name,
        format_args!("{}", Sanitized(text)),
    );
    Ok(len)
}

/// Displays user bytes as text that cannot break out of its log line: each invalid UTF-8
/// sequence becomes U+FFFD, C0 control characters (including `\n`, `\r` and ESC) and DEL are
/// shown as `\xNN`, and C1 control characters as `\u{NN}`. So user text can neither start a
/// line of its own (forging a kernel message) nor send escape sequences to a terminal.
struct Sanitized<'a>(&'a [u8]);

impl fmt::Display for Sanitized<'_> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        for chunk in self.0.utf8_chunks() {
            let valid = chunk.valid();
            // Write runs of ordinary characters whole; escape each control character.
            let mut run = 0;
            for (i, c) in valid.char_indices() {
                if c.is_control() {
                    f.write_str(&valid[run..i])?;
                    match u8::try_from(c) {
                        Ok(b) if b < 0x80 => write!(f, "\\x{b:02x}")?,
                        _ => write!(f, "\\u{{{:x}}}", u32::from(c))?,
                    }
                    run = i + c.len_utf8();
                }
            }
            f.write_str(&valid[run..])?;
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
        // A range that leaves user space is a bad pointer whatever its length.
        for (ptr, len) in [
            (0xffff_8000_0000_0000, too_long),
            (0x7FFF_FFFF_F000, 0x2000),
            (u64::MAX - 8, 16),
        ] {
            assert_eq!(
                dispatch(SYS_DEBUG_WRITE, [ptr, len, 0, 0, 0, 0]),
                Error::Fault as i64,
                "ptr {ptr:#x}, len {len:#x}"
            );
        }
        // From a kernel thread there is no user memory to read.
        assert_eq!(
            dispatch(SYS_DEBUG_WRITE, [0x40_0000, 1, 0, 0, 0, 0]),
            Error::Fault as i64
        );
    });

    ktest!(sanitized_replaces_invalid_utf8, {
        assert_eq!(Sanitized(b"ok").to_string(), "ok");
        assert_eq!(
            Sanitized(b"a\xffb\xe2\x82").to_string(),
            "a\u{FFFD}b\u{FFFD}"
        );
    });

    ktest!(sanitized_escapes_control_characters, {
        assert_eq!(Sanitized(b"x\nkmain fake").to_string(), "x\\x0akmain fake");
        assert_eq!(
            Sanitized(b"\0\t\r\x1b[31mred\x7f").to_string(),
            "\\x00\\x09\\x0d\\x1b[31mred\\x7f"
        );
        // C1 controls (here U+009B, the 8-bit CSI) are escaped too; other text is kept.
        assert_eq!(
            Sanitized("\u{9b}31m é ✓".as_bytes()).to_string(),
            "\\u{9b}31m é ✓"
        );
    });
}
