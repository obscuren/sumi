//! The block protocol (spec §13.5), on a connection to `/dev/blk0`. Requests are asynchronous:
//! replies come in completion order, matched by `txid`. [`READ`] and [`WRITE`] share [`Io`];
//! [`DetachVmo`], [`Io`], [`Flush`], [`GetId`] and [`CheckIdle`] return a bare status header.

use crate::header::{Body, Header, Reader, Writer, codec, empty_message};
use crate::{BAD_MESSAGE, Status};

/// [`GetInfo`] and its reply [`Info`].
pub const GET_INFO: u32 = 0x300;
/// [`AttachVmo`] and its reply [`Attached`].
pub const ATTACH_VMO: u32 = 0x301;
/// [`DetachVmo`].
pub const DETACH_VMO: u32 = 0x302;
/// [`Io`]: read sectors into an attached object.
pub const READ: u32 = 0x303;
/// [`Io`]: write sectors from an attached object.
pub const WRITE: u32 = 0x304;
/// [`Flush`].
pub const FLUSH: u32 = 0x305;
/// [`CheckIdle`] v1 (7B). The ordinal fixes the version. The request
/// and reply are each exactly one 16-byte header with no handles.
/// An older driver answers `UNSUPPORTED`. That reply, cancellation or
/// a missed deadline leaves the drain unconfirmed. There is no state
/// to release on cancellation. See `sumi_supervise::boot::idle_reply`
/// for the separate status and transaction checks on replies.
pub const CHECK_IDLE: u32 = 0x306;

/// Read the VirtIO device identifier into an existing attachment (v1).
/// No handles or sector I/O. Old drivers return `UNSUPPORTED`. Only an
/// exact completion permits the caller to interpret the returned bytes.
pub const GET_ID: u32 = 0x307;
/// Size of the fixed VirtIO block serial field, including any padding.
pub const ID_BYTES: usize = 20;

/// One little-endian u32 attachment ID. Success is a bare status header.
/// The driver writes only bytes 0..20 of the attachment, as for a read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GetId {
    pub id: u32,
}

impl<'a> Body<'a> for GetId {
    const ORDINAL: u32 = GET_ID;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u32(self.id)
    }
    fn read(header: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        if header.status != crate::OK || header.txid == 0 {
            return Err(BAD_MESSAGE);
        }
        Ok(Self { id: r.u32()? })
    }
}
codec!(GetId);

/// The most sectors one [`Io`] moves (64 KiB).
pub const MAX_SECTORS_PER_IO: u32 = 128;

empty_message!(
    /// Asks for the disk's geometry. Answered by [`Info`].
    GetInfo = GET_INFO
);

empty_message!(
    /// Ask whether the calling reader is the only client and has no
    /// attached objects or outstanding requests. A closing client with
    /// unfinished I/O counts. `OK` is a point-in-time observation only.
    /// `BUSY` means retry. No handles, I/O, reservation or write grant.
    CheckIdle = CHECK_IDLE
);

/// The reply to [`GetInfo`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Info {
    pub sectors: u64,
    pub sector_size: u32,
    pub read_only: bool,
    /// The medium generation (KuraFS 6K-1, invariant D17): the driver's monotonic clock when it
    /// brought the device up, moved on (to the clock, or one more when the clock has not
    /// moved) at every medium change the driver saw. It only grows within a boot, across
    /// restarts of the driver too, and a driver that moves it ends every client first, so a
    /// connection only ever sees one value. Equal values prove only that the driver saw no
    /// change: virtio-blk signals none but a configuration change.
    pub generation: u64,
}

impl<'a> Body<'a> for Info {
    const ORDINAL: u32 = GET_INFO;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u64(self.sectors)?;
        w.u32(self.sector_size)?;
        w.bool(self.read_only)?;
        w.u64(self.generation)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(Info {
            sectors: r.u64()?,
            sector_size: r.u32()?,
            read_only: r.bool()?,
            generation: r.u64()?,
        })
    }
}

codec!(Info);

empty_message!(
    /// Attaches the memory object it carries (one handle, with `READ | WRITE`): the driver
    /// pins it for DMA. Answered by [`Attached`].
    AttachVmo = ATTACH_VMO
);

impl AttachVmo {
    /// The handles it carries: the memory object.
    pub const HANDLES: usize = 1;
}

/// The reply to [`AttachVmo`]: the id [`Io`] names the object by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Attached {
    pub id: u32,
}

impl<'a> Body<'a> for Attached {
    const ORDINAL: u32 = ATTACH_VMO;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u32(self.id)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(Attached { id: r.u32()? })
    }
}

codec!(Attached);

/// Detaches (unpins) the object attached as `id`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DetachVmo {
    pub id: u32,
}

impl<'a> Body<'a> for DetachVmo {
    const ORDINAL: u32 = DETACH_VMO;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u32(self.id)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(DetachVmo { id: r.u32()? })
    }
}

codec!(DetachVmo);

/// A [`READ`] or [`WRITE`] of `count` sectors (1 to [`MAX_SECTORS_PER_IO`]) from `sector`,
/// into or out of the attached object `id` at byte `offset` (a multiple of 512, with
/// `offset + count × 512` inside the object). The ranges are the driver's to check
/// (`Invalid`); the decoder checks only the form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Io {
    pub id: u32,
    pub offset: u64,
    pub sector: u64,
    pub count: u32,
}

impl Io {
    /// Writes the whole message, a [`READ`] or a [`WRITE`] as `ordinal` says (anything else is
    /// [`BAD_MESSAGE`]), header `txid` 0, to the start of `buf`; returns its length.
    pub fn encode(&self, ordinal: u32, buf: &mut [u8]) -> Result<usize, Status> {
        if ordinal != READ && ordinal != WRITE {
            return Err(BAD_MESSAGE);
        }
        let mut w = Writer::new(buf);
        w.header(&Header::new(ordinal))?;
        w.u32(self.id)?;
        w.u32(self.count)?;
        w.u64(self.offset)?;
        w.u64(self.sector)?;
        Ok(w.len())
    }

    /// The [`READ`] or [`WRITE`] in `buf` (the whole of it; its header says which);
    /// [`BAD_MESSAGE`] if it is anything else.
    pub fn decode(buf: &[u8]) -> Result<Io, Status> {
        let mut r = Reader::new(buf);
        let header = r.header()?;
        if (header.ordinal != READ && header.ordinal != WRITE) || header.flags != 0 {
            return Err(BAD_MESSAGE);
        }
        let (id, count) = (r.u32()?, r.u32()?);
        let (offset, sector) = (r.u64()?, r.u64()?);
        r.end()?;
        Ok(Io {
            id,
            offset,
            sector,
            count,
        })
    }
}

empty_message!(
    /// Flushes the disk's write cache.
    Flush = FLUSH
);
