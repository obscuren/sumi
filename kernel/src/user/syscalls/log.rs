//! The system log's calls: `log_write` (and `debug_write`, which is it at `LOG_INFO`),
//! `log_reader_create` and `log_read` (invariants B10 and B11).

use sumi_abi::{DEBUG_WRITE_MAX, Error, LOG_READER_RIGHTS, rights};

use super::{Sanitized, handle_arg, lookup};
use crate::klog::{self, Level};
use crate::object::Object;
use crate::sched;
use crate::user::usercopy::{check_user_bounds, copy_from_user, copy_to_user};

/// A `log_write` level: `LOG_DEBUG` to `LOG_ERROR` (`LOG_OK` is the kernel's own); `Invalid`
/// otherwise.
fn level_arg(level: u64) -> Result<Level, Error> {
    match level {
        0 => Ok(Level::Debug),
        1 => Ok(Level::Info),
        2 => Ok(Level::Warn),
        3 => Ok(Level::Error),
        _ => Err(Error::Invalid),
    }
}

/// `log_write(h, level, ptr, len)`: logs the bytes at `ptr` at `level`, made safe for one line
/// by [`Sanitized`], tagged with the caller's process name and kept in the log ring with its
/// pid and app: the kernel fills those in, so no writer can pass for another. Returns `len`.
///
/// `h` must be a debug-log handle with `WRITE` (`BadHandle`, `WrongType`, `AccessDenied`),
/// checked first; then `level` (`Invalid`); then the range, as `debug_write` always did: one
/// that leaves user space is `Fault` whatever its length, a user range longer than
/// `DEBUG_WRITE_MAX` is `Invalid`, and one that is not readable user memory is `Fault`.
pub(super) fn log_write(h: u64, level: u64, ptr: u64, len: u64) -> Result<u64, Error> {
    let h = handle_arg(h)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    lookup(
        &process.handles.lock(),
        h,
        rights::WRITE,
        |object| match object {
            Object::DebugLog => Some(()),
            _ => None,
        },
    )?;
    let level = level_arg(level)?;
    check_user_bounds(ptr, len)?;
    if len > DEBUG_WRITE_MAX as u64 {
        return Err(Error::Invalid);
    }
    let mut buf = [0u8; DEBUG_WRITE_MAX];
    let text = &mut buf[..len as usize];
    copy_from_user(text, ptr)?;
    klog::log_from(
        level,
        &process.name,
        process.pid,
        process.job.app(),
        format_args!("{}", Sanitized(text)),
    );
    Ok(len)
}

/// `log_reader_create(source)`: makes a log reader (the kernel's, charged to no job: see
/// `object::log`'s "How many") from the log source `source` (which needs `READ`), and returns
/// its handle (with [`LOG_READER_RIGHTS`]). `NoMemory` if `LOG_READERS_MAX` readers are alive,
/// or the table is full and the job has no room to grow it.
pub(super) fn log_reader_create(source: u64) -> Result<u64, Error> {
    let h = handle_arg(source)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let source = lookup(
        &process.handles.lock(),
        h,
        rights::READ,
        |object| match object {
            Object::LogSource(source) => Some(source),
            _ => None,
        },
    )?;
    let reader = source.new_reader()?;
    // The table gets a clone, so a failed insert frees nothing under the lock.
    let h = process
        .handles
        .lock()
        .insert(Object::LogReader(reader.clone()), LOG_READER_RIGHTS);
    drop(reader);
    Ok(h?.0)
}

/// `log_read(reader, buf, len)`: copies the records `reader` (which needs `READ`) has not read
/// to `buf`, as many whole ones as fit in `len` bytes and were logged before the call began, and
/// moves the reader past them ([`LogReader::read`]); returns the bytes written. Errors, in
/// order, after the handle's: `Fault` if the range leaves user space; `Invalid` if `len` cannot
/// hold the next record (nothing is copied); `Fault` if a copy to `buf` faults, so an unwritable
/// buffer is only found out when there is a record to copy (with nothing new, 0). The reader does
/// not move on an error.
pub(super) fn log_read(reader: u64, buf: u64, len: u64) -> Result<u64, Error> {
    let h = handle_arg(reader)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let reader = lookup(
        &process.handles.lock(),
        h,
        rights::READ,
        |object| match object {
            Object::LogReader(reader) => Some(reader),
            _ => None,
        },
    )?;
    let result = check_user_bounds(buf, len).and_then(|()| {
        // Within user space, so it fits a `usize`.
        reader.read(len as usize, |at, bytes| {
            copy_to_user(buf + at as u64, bytes)
        })
    });
    // With no lock held: another thread may have closed `reader` meanwhile.
    drop(reader);
    result.map(|n| n as u64)
}

/// `log_panic_report(source, buf, len)`: copies the report the last boot kept when it ended in
/// a kernel panic (`panic_page::previous_report`, invariant B13) to `buf`; returns its length,
/// or 0 when there is none. `source` must be a log source with `READ` (`BadHandle`,
/// `WrongType`, `AccessDenied`), checked first; then `Invalid` if `len` is shorter than the
/// report; then `Fault` if `buf` is not writable user memory.
pub(super) fn log_panic_report(source: u64, buf: u64, len: u64) -> Result<u64, Error> {
    let h = handle_arg(source)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    lookup(
        &process.handles.lock(),
        h,
        rights::READ,
        |object| match object {
            Object::LogSource(_) => Some(()),
            _ => None,
        },
    )?;
    report_to_user(crate::panic_page::previous_report(), buf, len)
}

/// Copies `report` to the user buffer `buf` of `len` bytes, for [`log_panic_report`]: 0 when
/// there is no report, `Invalid` if it does not fit, `Fault` if `buf` is not writable.
fn report_to_user(report: Option<&str>, buf: u64, len: u64) -> Result<u64, Error> {
    let Some(text) = report else {
        return Ok(0);
    };
    if len < text.len() as u64 {
        return Err(Error::Invalid);
    }
    check_user_bounds(buf, text.len() as u64)?;
    copy_to_user(buf, text.as_bytes())?;
    Ok(text.len() as u64)
}

#[cfg(feature = "ktest")]
mod tests {
    use super::*;
    use crate::ktest::ktest;

    ktest!(panic_report_copy_checks_its_buffer, {
        assert_eq!(report_to_user(None, 0x1000, 0), Ok(0));
        assert_eq!(
            report_to_user(Some("report"), 0x1000, 5),
            Err(Error::Invalid)
        );
        // A kernel address is never user memory.
        assert_eq!(
            report_to_user(Some("report"), 0xFFFF_8000_0000_0000, 64),
            Err(Error::Fault)
        );
    });
}
