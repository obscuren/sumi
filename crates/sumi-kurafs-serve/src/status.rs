//! The status of every library error (K8: whatever a disk holds becomes an answer, never a
//! panic).

use sumi_kurafs::Error;
use sumi_proto::{
    BAD_PATH, EXISTS, IO, NO_SPACE, NOT_DIR, NOT_EMPTY, NOT_FOUND, Status, from_error,
};

/// The status a library error answers:
/// - `NotFound`, `Exists`, `NotDir`, `NotEmpty`: the statuses of the same names;
/// - `Busy` maps to the kernel's `Busy` status.
/// - `InvalidName`: `BAD_PATH` (a name Kura cannot hold, such as `.versions`);
/// - `NoSpace`, `TooBig`: `NO_SPACE`; `ReadOnly`: `ACCESS_DENIED`;
/// - `IsDir` and `Invalid`: the kernel's `Invalid`, what `sumi-ramfs` answers for the same
///   call (a file renamed over a directory, a directory into itself, a directory read,
///   written or cut);
/// - `Damaged`, `Disk`, `Failed`: `IO`.
pub fn status(e: Error) -> Status {
    match e {
        Error::NotFound => NOT_FOUND,
        Error::Exists => EXISTS,
        Error::NotDir => NOT_DIR,
        Error::NotEmpty => NOT_EMPTY,
        Error::Busy => from_error(sumi_abi::Error::Busy),
        Error::InvalidName => BAD_PATH,
        Error::NoSpace | Error::TooBig => NO_SPACE,
        Error::ReadOnly => from_error(sumi_abi::Error::AccessDenied),
        Error::IsDir | Error::Invalid => from_error(sumi_abi::Error::Invalid),
        Error::Damaged(_) | Error::Disk(_) | Error::Failed => IO,
    }
}
