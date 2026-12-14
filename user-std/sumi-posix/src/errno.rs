//! Linux's `errno` values (x86_64, as musl's `bits/errno.h` has them; checked against that
//! header by the host test `errno_values_match_linux`), and the errno of a Sumi status.
//!
//! A system call answers `-errno` (Linux's convention, which musl turns into `errno`).

use sumi_abi::Error;
use sumi_proto::Status;

/// A positive Linux `errno` value.
pub type Errno = i32;

pub const EPERM: Errno = 1;
pub const ENOENT: Errno = 2;
pub const EINTR: Errno = 4;
pub const EIO: Errno = 5;
pub const ENXIO: Errno = 6;
pub const EBADF: Errno = 9;
pub const EAGAIN: Errno = 11;
pub const ENOMEM: Errno = 12;
pub const EACCES: Errno = 13;
pub const EFAULT: Errno = 14;
pub const EBUSY: Errno = 16;
pub const EEXIST: Errno = 17;
pub const EXDEV: Errno = 18;
pub const ENODEV: Errno = 19;
pub const ENOTDIR: Errno = 20;
pub const EISDIR: Errno = 21;
pub const EINVAL: Errno = 22;
pub const EMFILE: Errno = 24;
pub const ENOTTY: Errno = 25;
pub const ENOSPC: Errno = 28;
pub const ESPIPE: Errno = 29;
pub const EPIPE: Errno = 32;
pub const ERANGE: Errno = 34;
pub const ENAMETOOLONG: Errno = 36;
pub const ENOSYS: Errno = 38;
pub const ENOTEMPTY: Errno = 39;
pub const ENOTSUP: Errno = 95;
pub const ETIMEDOUT: Errno = 110;
pub const ECANCELED: Errno = 125;

/// Every value above, by its C name (for the check against musl's header).
pub const ALL: &[(&str, Errno)] = &[
    ("EPERM", EPERM),
    ("ENOENT", ENOENT),
    ("EINTR", EINTR),
    ("EIO", EIO),
    ("ENXIO", ENXIO),
    ("EBADF", EBADF),
    ("EAGAIN", EAGAIN),
    ("ENOMEM", ENOMEM),
    ("EACCES", EACCES),
    ("EFAULT", EFAULT),
    ("EBUSY", EBUSY),
    ("EEXIST", EEXIST),
    ("EXDEV", EXDEV),
    ("ENODEV", ENODEV),
    ("ENOTDIR", ENOTDIR),
    ("EISDIR", EISDIR),
    ("EINVAL", EINVAL),
    ("EMFILE", EMFILE),
    ("ENOTTY", ENOTTY),
    ("ENOSPC", ENOSPC),
    ("ESPIPE", ESPIPE),
    ("EPIPE", EPIPE),
    ("ERANGE", ERANGE),
    ("ENAMETOOLONG", ENAMETOOLONG),
    ("ENOSYS", ENOSYS),
    ("ENOTEMPTY", ENOTEMPTY),
    ("EOPNOTSUPP", ENOTSUP),
    ("ETIMEDOUT", ETIMEDOUT),
    ("ECANCELED", ECANCELED),
];

/// The errno of a kernel error.
pub const fn from_error(e: Error) -> Errno {
    match e {
        Error::Fault => EFAULT,
        Error::Invalid => EINVAL,
        Error::BadHandle | Error::WrongType => EBADF,
        Error::AccessDenied => EACCES,
        Error::NoMemory => ENOMEM,
        Error::ShouldWait => EAGAIN,
        Error::PeerClosed => EPIPE,
        Error::TimedOut => ETIMEDOUT,
        Error::Busy => EBUSY,
        Error::BadSyscall => ENOSYS,
        _ => EIO,
    }
}

/// The errno of a protocol status (`sumi_proto`'s, or a kernel error's passed through), as
/// `std` on Sumi maps them to `io::ErrorKind`s: `NOT_FOUND` → `ENOENT`, `NOT_DIR` →
/// `ENOTDIR`, `BAD_PATH` → `EINVAL`, `UNSUPPORTED` → `ENOTSUP` (a rename across servers is
/// `EXDEV`: the caller says so), `CROSS_DEVICE` → `EXDEV`, `BUSY` → `EBUSY`, `NO_SPACE` → `ENOSPC`, `EXISTS` →
/// `EEXIST`, `NOT_EMPTY` → `ENOTEMPTY`, `CANCELLED` → `ECANCELED`, a kernel error as
/// [`from_error`]; anything else (`UNAVAILABLE`, `IO`, `BAD_MESSAGE`, an unknown status) `EIO`.
pub fn from_status(status: Status) -> Errno {
    match status {
        sumi_proto::NOT_FOUND => ENOENT,
        sumi_proto::NOT_DIR => ENOTDIR,
        sumi_proto::BAD_PATH => EINVAL,
        sumi_proto::UNSUPPORTED => ENOTSUP,
        sumi_proto::BUSY => EBUSY,
        sumi_proto::NO_SPACE => ENOSPC,
        sumi_proto::EXISTS => EEXIST,
        sumi_proto::NOT_EMPTY => ENOTEMPTY,
        sumi_proto::CROSS_DEVICE => EXDEV,
        sumi_proto::CANCELLED => ECANCELED,
        s => match Error::from_code(i64::from(s)) {
            Some(e) => from_error(e),
            None => EIO,
        },
    }
}
