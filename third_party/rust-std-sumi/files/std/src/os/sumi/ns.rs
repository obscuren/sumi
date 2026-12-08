//! Opening paths through `std`'s own namespace client, the one `std::fs` uses: a path is
//! resolved against the working directory (`..` never goes on the wire) and opened from the
//! root of the process's view, the start-up `ns` connection, which `std` keeps.

use crate::io;
use crate::os::sumi::handle::OwnedHandle;
use crate::sys::ns as imp;

/// Opens `path` (relative to the working directory, or absolute) with the `Open` flags `flags`
/// (0, or `sumi_proto::dir::NODE`); the new connection, speaking the node's protocol. Errors
/// as `std::fs`'s: `NotFound`, `NotADirectory`, `InvalidInput` (a path Sumi's rules refuse),
/// `PermissionDenied`, …; `NotFound` too if the process has no namespace.
pub fn open(path: &str, flags: u32) -> io::Result<OwnedHandle> {
    let path = imp::resolve(path.as_bytes())?;
    imp::open_flags(&path, flags).map(|(conn, _)| OwnedHandle::from_inner(conn))
}

/// A new connection to the root of the process's view (`Open("", 0)`): one a program may hand
/// to a child or keep for its own requests.
pub fn fresh_root() -> io::Result<OwnedHandle> {
    imp::fresh_root().map(OwnedHandle::from_inner)
}
