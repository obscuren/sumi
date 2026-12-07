//! The echo protocol (the `echo` service): [`Echo`] is answered by an [`Echo`] with the same
//! bytes.

use crate::header::{Body, Header, Reader, Writer, codec};
use crate::{HEADER_LEN, Status};

/// [`Echo`], request and reply.
pub const ECHO: u32 = 0x600;

/// The most bytes an [`Echo`] carries: what fits in a channel message.
pub const ECHO_MAX: usize = sumi_abi::MSG_MAX_BYTES - HEADER_LEN - 4;

/// Bytes to send back (request), or the bytes sent (reply).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Echo<'a> {
    pub bytes: &'a [u8],
}

impl<'a> Body<'a> for Echo<'a> {
    const ORDINAL: u32 = ECHO;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.blob(self.bytes, ECHO_MAX)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(Echo {
            bytes: r.blob(ECHO_MAX)?,
        })
    }
}

codec!(Echo<'a>);
