//! The file protocol (spec §10.5), spoken by a connection to a file (`/boot`'s files,
//! `ramfsd`'s). Replies carry their request's ordinal. The write side ([`Write`],
//! [`SetSize`], [`Sync`]; plan 7d Task 3) is answered on a connection opened with
//! `dir::WRITE`; a read-only server answers `UNSUPPORTED`.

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

/// The most bytes one [`Read`] returns.
pub const READ_MAX: usize = 32 << 10;
/// The most bytes one [`Write`] carries.
pub const WRITE_MAX: usize = 32 << 10;

empty_message!(
    /// Asks for the node's size, kind, owner, mode and time (a file's; `ramfsd` answers it on
    /// a directory connection too). Answered by [`StatReply`].
    Stat = STAT
);

/// The reply to [`Stat`]. A server with no owners or times (`/boot`) sends zeros for them.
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
        w.u64(self.mtime_ns)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let (size, kind) = (r.u64()?, r.u32()?);
        let (uid, gid, mode, mtime_ns) = (r.u32()?, r.u32()?, r.u16()?, r.u64()?);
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
        })
    }
}

impl StatReply {
    /// The bytes its encoding takes: a header and 30 bytes.
    pub const LEN: usize = crate::HEADER_LEN + 30;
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

empty_message!(
    /// Asks that what was written be kept (a file system in RAM keeps it already: answered
    /// `OK` at once). Answered by a bare status header.
    Sync = SYNC
);
