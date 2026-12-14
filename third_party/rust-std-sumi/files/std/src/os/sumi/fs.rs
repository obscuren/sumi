//! Sumi's additions to `std::fs` (plan 7d Task 3): a node's mode, owner, group and time, and
//! the mode of new directories; setting a file's time to the server's now (phase 7.6). Modes are Unix's `rwx` bits for the owner, the group and
//! others, and the sticky bit (`0o1000`); the servers keep nothing else (`sumi_proto::MODE_BITS`
//! is what the protocol carries), and other bits are dropped.

use crate::fs::{self, Permissions};
use crate::io;
use crate::sys::{AsInner, AsInnerMut, FromInner};

/// Sumi's additions to [`fs::Permissions`].
pub impl(self) trait PermissionsExt {
    /// The mode bits.
    fn mode(&self) -> u32;

    /// Sets the mode bits (only those of `0o7777`).
    fn set_mode(&mut self, mode: u32);

    /// Permissions of the mode `mode` (only its bits of `0o7777`).
    fn from_mode(mode: u32) -> Self;
}

impl PermissionsExt for Permissions {
    fn mode(&self) -> u32 {
        self.as_inner().mode()
    }

    fn set_mode(&mut self, mode: u32) {
        *self = Permissions::from_inner(FromInner::from_inner(mode));
    }

    fn from_mode(mode: u32) -> Permissions {
        Permissions::from_inner(FromInner::from_inner(mode))
    }
}

/// Sumi's additions to [`fs::Metadata`]: what the node's server keeps (a server without
/// owners or times, `/boot`, gives zeros).
pub impl(self) trait MetadataExt {
    /// The owner's uid.
    fn uid(&self) -> u32;

    /// The group's gid.
    fn gid(&self) -> u32;

    /// The mode bits.
    fn mode(&self) -> u32;

    /// The time of the last change of its contents, in nanoseconds since 1970 (0: none kept).
    fn mtime_ns(&self) -> u64;
}

impl MetadataExt for fs::Metadata {
    fn uid(&self) -> u32 {
        self.as_inner().uid()
    }

    fn gid(&self) -> u32 {
        self.as_inner().gid()
    }

    fn mode(&self) -> u32 {
        self.as_inner().mode()
    }

    fn mtime_ns(&self) -> u64 {
        self.as_inner().mtime_ns()
    }
}

/// Sumi's additions to [`fs::DirBuilder`].
pub impl(self) trait DirBuilderExt {
    /// The mode of the directories it makes (`0o755` unless set; only the bits of `0o7777`).
    fn mode(&mut self, mode: u32) -> &mut Self;
}

impl DirBuilderExt for fs::DirBuilder {
    fn mode(&mut self, mode: u32) -> &mut fs::DirBuilder {
        self.as_inner_mut().set_mode(mode);
        self
    }
}

/// Sumi's additions to [`fs::OpenOptions`].
pub impl(self) trait OpenOptionsExt {
    /// The mode of a file that `create` or `create_new` makes (`0o644` unless set; Sumi's
    /// `std` has no umask). It is sent with the open, so the file never exists with another
    /// mode. The server keeps only the permission bits (`0o777`), and ignores it for a file
    /// that is there already.
    fn mode(&mut self, mode: u32) -> &mut Self;
}

impl OpenOptionsExt for fs::OpenOptions {
    fn mode(&mut self, mode: u32) -> &mut fs::OpenOptions {
        self.as_inner_mut().mode(mode);
        self
    }
}

/// Sumi's additions to [`fs::File`] (phase 7.6).
pub impl(self) trait FileExt {
    /// Sets the file's time of the last change to the time now, as its server tells it
    /// (`sumi_proto::file::SET_TIMES_NOW`, Linux's `UTIME_NOW`): what `touch` does to a file
    /// that exists. Unlike any other time ([`fs::File::set_times`]), a writer that does not
    /// own the file may set this one, on a file opened for writing; the server decides. A
    /// server that keeps no times answers `Unsupported`.
    fn set_modified_now(&self) -> io::Result<()>;
}

impl FileExt for fs::File {
    fn set_modified_now(&self) -> io::Result<()> {
        self.as_inner().set_modified_now()
    }
}
