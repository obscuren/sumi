//! The file protocol (spec §10.5), spoken by a connection to a file (`/boot`'s files,
//! `ramfsd`'s, the system image's under `/sys`). Replies carry their request's ordinal. The
//! write side ([`Write`], [`SetSize`], [`Sync`]; plan 7d Task 3) is answered on a connection
//! opened with `dir::WRITE`; a read-only server answers `UNSUPPORTED`. [`SetTimes`] (phase
//! 7.6) sets the time of the last change; its server decides who may. [`GetSlice`] (phase 7.7)
//! is answered only by a server whose files are frozen memory objects it can share (`kurafsd`,
//! on `sys`; phase 10 stage 4);
//! [`GetSnapshot`] (phase 7.8) only by a server that holds the code authority and checks the
//! file's execute bit (`ramfsd`). [`Replace`] swaps the whole contents in one step, if the file
//! still has the version that the caller read.

pub mod replace;
pub use replace::{REPLACE, Replace, ReplaceReply};

use crate::header::{Body, Header, Reader, Writer, codec, empty_message};
use crate::{BAD_MESSAGE, MODE_BITS, Status, kind};

/// [`Stat`] and its reply [`StatReply`].
pub const STAT: u32 = 0x10;
/// [`Read`] and its reply [`ReadReply`].
pub const READ: u32 = 0x11;
/// [`GetVmo`] and its reply [`GetVmoReply`].
pub const GET_VMO: u32 = 0x12;
/// [`Write`] and its reply [`WriteReply`].
pub const WRITE: u32 = 0x13;
/// [`SetSize`].
pub const SET_SIZE: u32 = 0x14;
/// [`Sync`].
pub const SYNC: u32 = 0x15;
/// [`GetSlice`] and its reply [`GetSliceReply`].
pub const GET_SLICE: u32 = 0x16;
/// [`GetSnapshot`] and its reply [`GetSnapshotReply`].
pub const GET_SNAPSHOT: u32 = 0x17;
/// [`SetTimes`] (phase 7.6).
pub const SET_TIMES: u32 = 0x18;

/// The most bytes one [`Read`] returns.
pub const READ_MAX: usize = 32 << 10;
/// The most bytes one [`Write`] carries.
pub const WRITE_MAX: usize = 32 << 10;

empty_message!(
    /// Asks for the node's size, kind, owner, mode, time and ids (a file's; `ramfsd` and
    /// `/boot` answer it on a directory connection too). Answered by [`StatReply`].
    Stat = STAT
);

/// The reply to [`Stat`]. A server with no owners or times (`/boot`) sends zeros for them.
///
/// **The ids** (phase 7.7): two opens give the same `(service_id, file_id)` pair exactly
/// when they reach the same file, by whatever names (`/bin/x` and `/sys/bin/x`, or two names
/// of one file in the system image). A C program tells files apart by them (`st_dev`,
/// `st_ino`): musl's run-time linker loads a library once however it is named.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StatReply {
    /// In bytes.
    pub size: u64,
    /// A [`kind`].
    pub kind: u32,
    /// The owner.
    pub uid: u32,
    /// The group.
    pub gid: u32,
    /// Bits of [`MODE_BITS`](crate::MODE_BITS).
    pub mode: u16,
    /// The last change of its contents, in nanoseconds since 1970 (0: unknown).
    pub mtime_ns: u64,
    /// Which file of its service it is: the same for every name of one file, different for
    /// any two files of one service.
    pub file_id: u64,
    /// Which service answers: a number each file server draws at random when it starts,
    /// never 0 (0: a server that gives no ids, as the namespace service's own directories).
    pub service_id: u64,
}

impl<'a> Body<'a> for StatReply {
    const ORDINAL: u32 = STAT;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if !kind::valid(self.kind) || self.mode & !MODE_BITS != 0 {
            return Err(BAD_MESSAGE);
        }
        w.u64(self.size)?;
        w.u32(self.kind)?;
        w.u32(self.uid)?;
        w.u32(self.gid)?;
        w.u16(self.mode)?;
        w.u64(self.mtime_ns)?;
        w.u64(self.file_id)?;
        w.u64(self.service_id)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let (size, kind) = (r.u64()?, r.u32()?);
        let (uid, gid, mode, mtime_ns) = (r.u32()?, r.u32()?, r.u16()?, r.u64()?);
        let (file_id, service_id) = (r.u64()?, r.u64()?);
        if !kind::valid(kind) || mode & !MODE_BITS != 0 {
            return Err(BAD_MESSAGE);
        }
        Ok(StatReply {
            size,
            kind,
            uid,
            gid,
            mode,
            mtime_ns,
            file_id,
            service_id,
        })
    }
}

impl StatReply {
    /// The bytes its encoding takes: a header and 46 bytes. A reply of any other length does
    /// not decode (every program of an image is built together, so none speaks the 30 bytes
    /// the reply had before the ids).
    pub const LEN: usize = crate::HEADER_LEN + 46;
}

codec!(StatReply);

/// Reads up to `len` (at most [`READ_MAX`]) bytes at `offset`. Answered by [`ReadReply`]
/// (fewer bytes at the end of the file).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Read {
    pub offset: u64,
    pub len: u32,
}

impl<'a> Body<'a> for Read {
    const ORDINAL: u32 = READ;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u64(self.offset)?;
        w.u32(self.len)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(Read {
            offset: r.u64()?,
            len: r.u32()?,
        })
    }
}

codec!(Read);

/// The reply to [`Read`]: the bytes read, at most [`READ_MAX`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadReply<'a> {
    pub bytes: &'a [u8],
}

impl<'a> Body<'a> for ReadReply<'a> {
    const ORDINAL: u32 = READ;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.blob(self.bytes, READ_MAX)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(ReadReply {
            bytes: r.blob(READ_MAX)?,
        })
    }
}

codec!(ReadReply<'a>);

empty_message!(
    /// Asks for a new memory object holding a copy of the file. Carries one handle: a
    /// **quota** the object is created against. Answered by [`GetVmoReply`].
    GetVmo = GET_VMO
);

impl GetVmo {
    /// The handles it carries: the quota.
    pub const HANDLES: usize = 1;
}

/// The reply to [`GetVmo`]: the file's size. Carries one handle: the memory object (its size
/// rounded up to pages; not writable).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GetVmoReply {
    pub size: u64,
}

impl GetVmoReply {
    /// The handles it carries: the memory object.
    pub const HANDLES: usize = 1;
}

impl<'a> Body<'a> for GetVmoReply {
    const ORDINAL: u32 = GET_VMO;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u64(self.size)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(GetVmoReply { size: r.u64()? })
    }
}

codec!(GetVmoReply);

/// Writes `bytes` (at most [`WRITE_MAX`]) at `offset`, past the end too (the gap reads as
/// zeros). Answered by [`WriteReply`]; a write the server has no room for is `NO_SPACE`, and
/// writes nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Write<'a> {
    pub offset: u64,
    pub bytes: &'a [u8],
}

impl Write<'_> {
    /// The bytes its encoding takes: a header, the offset, the length and the bytes.
    pub fn encoded_len(&self) -> usize {
        crate::HEADER_LEN + 12 + self.bytes.len()
    }
}

impl<'a> Body<'a> for Write<'a> {
    const ORDINAL: u32 = WRITE;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u64(self.offset)?;
        w.blob(self.bytes, WRITE_MAX)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(Write {
            offset: r.u64()?,
            bytes: r.blob(WRITE_MAX)?,
        })
    }
}

codec!(Write<'a>);

/// The reply to [`Write`]: how many bytes were written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WriteReply {
    pub written: u32,
}

impl<'a> Body<'a> for WriteReply {
    const ORDINAL: u32 = WRITE;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u32(self.written)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(WriteReply { written: r.u32()? })
    }
}

codec!(WriteReply);

/// Makes the file `size` bytes long: cut, or grown with zeros. Answered by a bare status
/// header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetSize {
    pub size: u64,
}

impl<'a> Body<'a> for SetSize {
    const ORDINAL: u32 = SET_SIZE;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u64(self.size)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(SetSize { size: r.u64()? })
    }
}

codec!(SetSize);

/// [`SetTimes::mtime_ns`] that asks for the server's own time now (phase 7.6; Linux's
/// `UTIME_NOW`): the one time a writer that does not own the file may set, on a connection
/// opened with `dir::WRITE`. Any other time is the owner's to set.
pub const SET_TIMES_NOW: u64 = u64::MAX;

/// Sets the file's time of the last change (`StatReply::mtime_ns`, phase 7.6): nanoseconds
/// since 1970, or [`SET_TIMES_NOW`]. Sumi keeps no access times, so there is none to set.
/// Answered by a bare status header; a server that keeps no times answers `UNSUPPORTED`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetTimes {
    pub mtime_ns: u64,
}

impl<'a> Body<'a> for SetTimes {
    const ORDINAL: u32 = SET_TIMES;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u64(self.mtime_ns)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(SetTimes { mtime_ns: r.u64()? })
    }
}

codec!(SetTimes);

empty_message!(
    /// Asks that what was written be kept (a file system in RAM keeps it already: answered
    /// `OK` at once). Answered by a bare status header.
    Sync = SYNC
);

empty_message!(
    /// Asks for the memory object behind the file itself, nothing copied (phase 7.7): no
    /// quota goes with it. Answered by [`GetSliceReply`] by a server that shares its files as
    /// frozen memory objects (`kurafsd`, on the sealed volume `sys`); every other file server
    /// answers `UNSUPPORTED`, and the asker falls back to [`GetVmo`].
    GetSlice = GET_SLICE
);

impl GetSlice {
    /// The handles it carries: none.
    pub const HANDLES: usize = 0;
}

/// The reply to [`GetSlice`]: the file's size in bytes. Carries one handle, a slice of the
/// server's object holding the file from its first byte, rounded up to pages (the bytes
/// after the file's end are zeros), with `READ | MAP | EXECUTE | DUPLICATE | TRANSFER` and
/// never `WRITE`; or **no handle** for an empty file (`size` 0: there is no object of no
/// pages).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GetSliceReply {
    pub size: u64,
}

impl GetSliceReply {
    /// The most handles it carries: the slice (none for an empty file).
    pub const HANDLES: usize = 1;
}

impl<'a> Body<'a> for GetSliceReply {
    const ORDINAL: u32 = GET_SLICE;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u64(self.size)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(GetSliceReply { size: r.u64()? })
    }
}

codec!(GetSliceReply);

empty_message!(
    /// Asks for a **snapshot** of the file (phase 7.8): a new memory object holding a copy of
    /// the file as it is at that moment, frozen (`vmo_freeze`), so that it can be run or
    /// mapped executable and is never written again. Carries one handle: a **quota** the
    /// object is created against, as [`GetVmo`]: the asker pays, for as long as the snapshot
    /// lives. Answered by [`GetSnapshotReply`] by a server that holds the code authority
    /// (`ramfsd`), on a connection that may read, only if the connection's identity has
    /// execute permission on the file (`ACCESS_DENIED` otherwise; no uid is special); every
    /// other server answers `UNSUPPORTED`. Each ask makes a new object: nothing is cached.
    GetSnapshot = GET_SNAPSHOT
);

impl GetSnapshot {
    /// The handles it carries: the quota.
    pub const HANDLES: usize = 1;
}

/// The reply to [`GetSnapshot`]: the file's size in bytes. Carries one handle, the frozen
/// copy (whole pages; the bytes after the file's end are zeros), with `READ | MAP | EXECUTE |
/// DUPLICATE | TRANSFER` and never `WRITE`, charged to the asker's quota; or **no handle**
/// for an empty file (`size` 0: there is no object of no pages).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GetSnapshotReply {
    pub size: u64,
}

impl GetSnapshotReply {
    /// The most handles it carries: the snapshot (none for an empty file).
    pub const HANDLES: usize = 1;
}

impl<'a> Body<'a> for GetSnapshotReply {
    const ORDINAL: u32 = GET_SNAPSHOT;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u64(self.size)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(GetSnapshotReply { size: r.u64()? })
    }
}

codec!(GetSnapshotReply);
