//! `io::Error`'s raw OS errors on Sumi: a kernel error's code (−1 to −12, `sumi_abi::Error`).
//! There is no `errno`: every system call returns its error.
//!
//! An error's text is its name (`AccessDenied (os error -5)`), except `NoMemory`, which reads
//! `not enough memory (os error -6)` (phase 7.6, pre-flight A14): what a person meets when a
//! start is refused by a job's cap (`Job::charge`), as for a server's `NO_MEMORY` answer
//! (`ns::status_error`).

use sumi_sys::Error;

use crate::{fmt, io};

pub fn errno() -> io::RawOsError {
    0
}

pub fn is_interrupted(_code: io::RawOsError) -> bool {
    // Sumi has no signals: nothing interrupts a call.
    false
}

pub fn decode_error_kind(code: io::RawOsError) -> io::ErrorKind {
    use io::ErrorKind::*;
    match Error::from_code(i64::from(code)) {
        Some(Error::BadSyscall) => Unsupported,
        Some(Error::Fault | Error::Invalid | Error::WrongType) => InvalidInput,
        Some(Error::BadHandle) => InvalidInput,
        Some(Error::AccessDenied) => PermissionDenied,
        Some(Error::NoMemory) => OutOfMemory,
        Some(Error::ShouldWait) => WouldBlock,
        Some(Error::PeerClosed) => BrokenPipe,
        Some(Error::TimedOut) => TimedOut,
        Some(Error::Busy) => ResourceBusy,
        Some(Error::ValueChanged) | None => Uncategorized,
    }
}

pub fn format_error(code: io::RawOsError, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match Error::from_code(i64::from(code)) {
        Some(Error::NoMemory) => f.write_str("not enough memory"),
        Some(e) => fmt::Debug::fmt(&e, f),
        None => write!(f, "unknown error {code}"),
    }
}
