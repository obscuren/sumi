//! The frame protocol (phase 11 networking spec §5.1), on the one connection to `/dev/net0`
//! (the node [`NODE`] of a network driver such as `virtio-net`). Its only client is `netd`
//! (a test program in a configuration without `netd`); a second open is `BUSY`.
//!
//! Frames live in a **pool**: one memory object the client lends with [`AttachPool`] (one
//! handle, `READ | WRITE`), made of `slots` fixed-size slots of `slot_size` bytes, which the
//! driver pins for DMA (it never maps it). Each slot starts with 12 bytes of room for the
//! device's `virtio_net_hdr`, followed by the Ethernet frame; a [`Frame`]'s `len` counts the
//! frame alone. The client zeroes those 12 bytes before it sends [`Transmit`]; on receive the
//! device writes them. A slot belongs to exactly one side at a time: the client gives
//! slots away with [`PostRx`] (empty, for receiving) and [`Transmit`] (filled), and gets them
//! back in [`Received`] and [`Sent`].
//!
//! [`AttachPool`], [`PostRx`] and [`Transmit`] are requests answered by a bare status header
//! (accepted or refused, nothing changed when refused). [`Received`], [`Sent`] and [`Link`] are
//! events (`txid` 0). The decoders check only the form; slot indices and lengths are the
//! driver's to check against the pool.

use alloc::vec::Vec;

use crate::header::{Body, Header, Reader, Writer, codec, empty_message};
use crate::{BAD_MESSAGE, Status};

/// The node a network driver publishes (`publish = net:/dev/net0`).
pub const NODE: &str = "net";

/// [`GetInfo`] and its reply [`Info`].
pub const GET_INFO: u32 = 0x1600;
/// [`AttachPool`].
pub const ATTACH_POOL: u32 = 0x1601;
/// [`PostRx`].
pub const POST_RX: u32 = 0x1602;
/// [`Transmit`].
pub const TRANSMIT: u32 = 0x1603;
/// [`Received`] (an event).
pub const RECEIVED: u32 = 0x1610;
/// [`Sent`] (an event).
pub const SENT: u32 = 0x1611;
/// [`Link`] (an event).
pub const LINK: u32 = 0x1612;

/// The most entries in one list message.
pub const MAX_BATCH: usize = 64;

empty_message!(
    /// Asks for the device's address, link and counters. Answered by [`Info`].
    GetInfo = GET_INFO
);

/// The reply to [`GetInfo`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Info {
    pub mac: [u8; 6],
    /// The largest IP packet a frame carries (1500).
    pub mtu: u16,
    pub link_up: bool,
    /// Frames delivered to the client, frames the device sent, and frames the driver dropped
    /// (too short, too long, or naming no slot in flight), since the driver started.
    pub rx_frames: u64,
    pub tx_frames: u64,
    pub rx_dropped: u64,
}

impl<'a> Body<'a> for Info {
    const ORDINAL: u32 = GET_INFO;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.bytes(&self.mac)?;
        w.u16(self.mtu)?;
        w.bool(self.link_up)?;
        w.u64(self.rx_frames)?;
        w.u64(self.tx_frames)?;
        w.u64(self.rx_dropped)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let mut mac = [0; 6];
        mac.copy_from_slice(r.take(6)?);
        Ok(Info {
            mac,
            mtu: r.u16()?,
            link_up: r.bool()?,
            rx_frames: r.u64()?,
            tx_frames: r.u64()?,
            rx_dropped: r.u64()?,
        })
    }
}

codec!(Info);

/// Lends the pool: the memory object it carries holds `slots` slots of `slot_size` bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttachPool {
    pub slot_size: u32,
    pub slots: u32,
}

impl AttachPool {
    /// The handles it carries: the pool's memory object.
    pub const HANDLES: usize = 1;
}

impl<'a> Body<'a> for AttachPool {
    const ORDINAL: u32 = ATTACH_POOL;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u32(self.slot_size)?;
        w.u32(self.slots)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(AttachPool {
            slot_size: r.u32()?,
            slots: r.u32()?,
        })
    }
}

codec!(AttachPool);

/// One frame in a slot: `len` bytes of Ethernet frame after the slot's 12 header bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    pub slot: u32,
    pub len: u16,
}

/// Writes a count of 1 to [`MAX_BATCH`] (one byte) or refuses.
fn write_count(w: &mut Writer<'_>, n: usize) -> Result<(), Status> {
    if !(1..=MAX_BATCH).contains(&n) {
        return Err(BAD_MESSAGE);
    }
    // At most 64: fits.
    w.u8(n as u8)
}

/// Reads a count of 1 to [`MAX_BATCH`] or refuses.
fn read_count(r: &mut Reader<'_>) -> Result<usize, Status> {
    let n = usize::from(r.u8()?);
    if !(1..=MAX_BATCH).contains(&n) {
        return Err(BAD_MESSAGE);
    }
    Ok(n)
}

fn write_slots(w: &mut Writer<'_>, slots: &[u32]) -> Result<(), Status> {
    write_count(w, slots.len())?;
    slots.iter().try_for_each(|&s| w.u32(s))
}

fn read_slots(r: &mut Reader<'_>) -> Result<Vec<u32>, Status> {
    let n = read_count(r)?;
    (0..n).map(|_| r.u32()).collect()
}

fn write_frames(w: &mut Writer<'_>, frames: &[Frame]) -> Result<(), Status> {
    write_count(w, frames.len())?;
    frames.iter().try_for_each(|f| {
        w.u32(f.slot)?;
        w.u16(f.len)
    })
}

fn read_frames(r: &mut Reader<'_>) -> Result<Vec<Frame>, Status> {
    let n = read_count(r)?;
    (0..n)
        .map(|_| {
            Ok(Frame {
                slot: r.u32()?,
                len: r.u16()?,
            })
        })
        .collect()
}

/// Gives the driver 1 to [`MAX_BATCH`] empty slots to receive into.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PostRx {
    pub slots: Vec<u32>,
}

impl<'a> Body<'a> for PostRx {
    const ORDINAL: u32 = POST_RX;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        write_slots(w, &self.slots)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(PostRx {
            slots: read_slots(r)?,
        })
    }
}

codec!(PostRx);

/// Sends 1 to [`MAX_BATCH`] frames, each in its slot after the 12 header bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transmit {
    pub frames: Vec<Frame>,
}

impl<'a> Body<'a> for Transmit {
    const ORDINAL: u32 = TRANSMIT;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        write_frames(w, &self.frames)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(Transmit {
            frames: read_frames(r)?,
        })
    }
}

codec!(Transmit);

/// 1 to [`MAX_BATCH`] received frames, oldest first; each slot is the client's again. A frame
/// may be as long as its slot less the 12-byte header (2036 bytes in 2048-byte slots), which is
/// more than the 1514 bytes a transmit may carry: the device wrote it, and the client checks it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Received {
    pub frames: Vec<Frame>,
}

impl<'a> Body<'a> for Received {
    const ORDINAL: u32 = RECEIVED;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        write_frames(w, &self.frames)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(Received {
            frames: read_frames(r)?,
        })
    }
}

codec!(Received);

/// 1 to [`MAX_BATCH`] slots whose frames the device has sent; each is the client's again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sent {
    pub slots: Vec<u32>,
}

impl<'a> Body<'a> for Sent {
    const ORDINAL: u32 = SENT;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        write_slots(w, &self.slots)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(Sent {
            slots: read_slots(r)?,
        })
    }
}

codec!(Sent);

/// The link went up or down.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Link {
    pub up: bool,
}

impl<'a> Body<'a> for Link {
    const ORDINAL: u32 = LINK;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.bool(self.up)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(Link { up: r.bool()? })
    }
}

codec!(Link);
