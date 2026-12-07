//! The test keeper's protocol (`selftest` only, spec §15.3): a service that keeps a client's
//! bytes in memory charged to the client's quota.

use crate::header::{Body, Header, Reader, Writer, codec, empty_message};
use crate::{HEADER_LEN, Status};

/// [`Keep`] (answered by a bare status header).
pub const KEEP: u32 = 0x700;
/// [`HowMuch`] and its reply [`HowMuchReply`].
pub const HOW_MUCH: u32 = 0x701;

/// The most bytes a [`Keep`] carries: what fits in a channel message.
pub const KEEP_MAX: usize = sumi_abi::MSG_MAX_BYTES - HEADER_LEN - 4;

/// Keep `bytes` until the connection closes, in a memory object created against the quota it
/// carries (one handle). Answered by a bare status header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Keep<'a> {
    pub bytes: &'a [u8],
}

impl Keep<'_> {
    /// The handles it carries: the quota.
    pub const HANDLES: usize = 1;
}

impl<'a> Body<'a> for Keep<'a> {
    const ORDINAL: u32 = KEEP;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.blob(self.bytes, KEEP_MAX)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(Keep {
            bytes: r.blob(KEEP_MAX)?,
        })
    }
}

codec!(Keep<'a>);

empty_message!(
    /// Asks how many pages the keeper holds for this connection. Answered by [`HowMuchReply`].
    HowMuch = HOW_MUCH
);

/// The reply to [`HowMuch`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HowMuchReply {
    pub pages: u64,
}

impl<'a> Body<'a> for HowMuchReply {
    const ORDINAL: u32 = HOW_MUCH;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u64(self.pages)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(HowMuchReply { pages: r.u64()? })
    }
}

codec!(HowMuchReply);
