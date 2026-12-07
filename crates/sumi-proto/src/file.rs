//! The file protocol (spec §10.5), spoken by a connection to a file (`/boot`'s files).
//! Replies carry their request's ordinal.

use crate::header::{Body, Header, Reader, Writer, codec, empty_message};
use crate::{BAD_MESSAGE, Status, kind};

/// [`Stat`] and its reply [`StatReply`].
pub const STAT: u32 = 0x10;
/// [`Read`] and its reply [`ReadReply`].
pub const READ: u32 = 0x11;
/// [`GetVmo`] and its reply [`GetVmoReply`].
pub const GET_VMO: u32 = 0x12;

/// The most bytes one [`Read`] returns.
pub const READ_MAX: usize = 32 << 10;

empty_message!(
    /// Asks for the file's size and kind. Answered by [`StatReply`].
    Stat = STAT
);

/// The reply to [`Stat`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatReply {
    /// In bytes.
    pub size: u64,
    /// A [`kind`].
    pub kind: u32,
}

impl<'a> Body<'a> for StatReply {
    const ORDINAL: u32 = STAT;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if !kind::valid(self.kind) {
            return Err(BAD_MESSAGE);
        }
        w.u64(self.size)?;
        w.u32(self.kind)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let (size, kind) = (r.u64()?, r.u32()?);
        if !kind::valid(kind) {
            return Err(BAD_MESSAGE);
        }
        Ok(StatReply { size, kind })
    }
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
