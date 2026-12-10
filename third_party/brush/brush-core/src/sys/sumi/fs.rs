//! Filesystem utilities for Sumi: `std::fs` over Sumi's file servers.

use std::path::PathBuf;

pub use crate::sys::stubs::fs::*;
/// A file's owner, group and mode, as its server keeps them (`/boot` keeps none: zeros).
pub(crate) use std::os::sumi::fs::MetadataExt;

/// The mode bits Sumi keeps beside `rwx`.
const SETUID: u32 = 0o4000;
const SETGID: u32 = 0o2000;
const STICKY: u32 = 0o1000;

/// Whether `path` exists with any of the mode bits `bits`.
fn has_mode_bits(path: &std::path::Path, bits: u32) -> bool {
    path.metadata().is_ok_and(|m| m.mode() & bits != 0)
}

// Permissions are the file servers' to check when a file is opened; `/boot` keeps no modes,
// so its programs would look unrunnable by them. As for WASI, a path must exist.
impl crate::sys::fs::PathExt for std::path::Path {
    fn readable(&self) -> bool {
        self.exists()
    }

    fn writable(&self) -> bool {
        self.exists()
    }

    fn executable(&self) -> bool {
        self.exists()
    }

    fn exists_and_is_block_device(&self) -> bool {
        false
    }

    fn exists_and_is_char_device(&self) -> bool {
        false
    }

    fn exists_and_is_fifo(&self) -> bool {
        false
    }

    fn exists_and_is_socket(&self) -> bool {
        false
    }

    fn exists_and_is_setgid(&self) -> bool {
        has_mode_bits(self, SETGID)
    }

    fn exists_and_is_setuid(&self) -> bool {
        has_mode_bits(self, SETUID)
    }

    fn exists_and_is_sticky_bit(&self) -> bool {
        has_mode_bits(self, STICKY)
    }

    fn get_device_and_inode(&self) -> Result<(u64, u64), crate::error::Error> {
        Ok((0, 0))
    }
}

/// Splits a PATH-like value into individual paths.
pub fn split_paths<T: AsRef<std::ffi::OsStr> + ?Sized>(s: &T) -> std::env::SplitPaths<'_> {
    std::env::split_paths(s)
}

/// Where programs are when `PATH` is not set: Sumi's are in `/bin`, the system image's
/// programs (`/sys/bin`).
pub(crate) fn get_default_executable_search_paths() -> Vec<PathBuf> {
    vec![PathBuf::from("/bin")]
}

/// `/dev/null` for Sumi, which has no such device: reads are at their end at once, and
/// writes are dropped.
#[derive(Clone, Copy)]
struct NullStream;

impl std::io::Read for NullStream {
    fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
        Ok(0)
    }
}

impl std::io::Write for NullStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl crate::openfiles::Stream for NullStream {
    fn clone_box(&self) -> Box<dyn crate::openfiles::Stream> {
        Box::new(*self)
    }
}

/// Opens a null `OpenFile`.
#[allow(
    clippy::unnecessary_wraps,
    reason = "matches the signature of the platforms that open an OS file"
)]
pub(crate) fn open_null() -> Result<crate::openfiles::OpenFile, crate::error::Error> {
    Ok(crate::openfiles::OpenFile::Stream(Box::new(NullStream)))
}

/// Opens `/dev/null` as the null stream; any other path is the file servers'.
pub(crate) fn try_open_special_open_file(
    path: &std::path::Path,
) -> Option<Result<crate::openfiles::OpenFile, std::io::Error>> {
    (path == std::path::Path::new("/dev/null"))
        .then(|| Ok(crate::openfiles::OpenFile::Stream(Box::new(NullStream))))
}
