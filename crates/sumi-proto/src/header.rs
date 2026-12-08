//! The message header, and the little-endian field codec every message is built from.
//!
//! Inside the crate, a `Writer` fills a caller's buffer and fails (with `Error::Invalid`'s
//! status) when it runs out of room, never writing past it; a `Reader` walks untrusted bytes:
//! every read checks the length first, and anything short is [`BAD_MESSAGE`].

use sumi_abi::Error;

use crate::{BAD_MESSAGE, OK, Status, from_error};

/// The size of the header that starts every message.
pub const HEADER_LEN: usize = 16;

/// The status of an encode into a buffer too small for the message.
const NO_ROOM: Status = from_error(Error::Invalid);

/// The 16 bytes that start every message: `txid`, `ordinal`, `status`, `flags`, each 4 bytes,
/// little-endian.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Header {
    /// Matches a reply to its request: nonzero in requests (set per call), copied into the
    /// reply; 0 in events.
    pub txid: u32,
    /// What the message is: one of the protocols' ordinals.
    pub ordinal: u32,
    /// [`OK`] in requests and events (but `OnOpen`); a reply's outcome.
    pub status: Status,
    /// Reserved: 0. A message decoder refuses anything else.
    pub flags: u32,
}

impl Header {
    /// The header of a request or event of `ordinal`: `txid` 0 (set later), status [`OK`].
    pub const fn new(ordinal: u32) -> Header {
        Header {
            txid: 0,
            ordinal,
            status: OK,
            flags: 0,
        }
    }

    /// The header of the reply to the request with this header: its `txid` and `ordinal`, and
    /// `status`. Encoded alone, it is the whole reply to a request that failed or that has no
    /// reply body.
    pub const fn reply(&self, status: Status) -> Header {
        Header {
            txid: self.txid,
            ordinal: self.ordinal,
            status,
            flags: 0,
        }
    }

    /// Writes the header to the start of `buf`; returns [`HEADER_LEN`].
    pub fn encode(&self, buf: &mut [u8]) -> Result<usize, Status> {
        let mut w = Writer::new(buf);
        w.header(self)?;
        Ok(w.len())
    }

    /// The header at the start of `buf` (whatever follows is the body, not read here).
    /// [`BAD_MESSAGE`] if `buf` is shorter than a header.
    pub fn decode(buf: &[u8]) -> Result<Header, Status> {
        Reader::new(buf).header()
    }
}

/// Sets the `txid` of the message in `msg` (its first four bytes). [`BAD_MESSAGE`] if `msg` is
/// shorter than a header.
pub fn set_txid(msg: &mut [u8], txid: u32) -> Result<(), Status> {
    if msg.len() < HEADER_LEN {
        return Err(BAD_MESSAGE);
    }
    msg[..4].copy_from_slice(&txid.to_le_bytes());
    Ok(())
}

/// Writes fields, little-endian, to the start of a buffer.
pub(crate) struct Writer<'b> {
    buf: &'b mut [u8],
    len: usize,
}

impl<'b> Writer<'b> {
    pub(crate) fn new(buf: &'b mut [u8]) -> Writer<'b> {
        Writer { buf, len: 0 }
    }

    /// How many bytes have been written.
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    pub(crate) fn bytes(&mut self, bytes: &[u8]) -> Result<(), Status> {
        let end = self.len.checked_add(bytes.len()).ok_or(NO_ROOM)?;
        let dst = self.buf.get_mut(self.len..end).ok_or(NO_ROOM)?;
        dst.copy_from_slice(bytes);
        self.len = end;
        Ok(())
    }

    pub(crate) fn u8(&mut self, v: u8) -> Result<(), Status> {
        self.bytes(&[v])
    }

    pub(crate) fn u16(&mut self, v: u16) -> Result<(), Status> {
        self.bytes(&v.to_le_bytes())
    }

    pub(crate) fn u32(&mut self, v: u32) -> Result<(), Status> {
        self.bytes(&v.to_le_bytes())
    }

    pub(crate) fn i32(&mut self, v: i32) -> Result<(), Status> {
        self.bytes(&v.to_le_bytes())
    }

    pub(crate) fn i64(&mut self, v: i64) -> Result<(), Status> {
        self.bytes(&v.to_le_bytes())
    }

    pub(crate) fn u64(&mut self, v: u64) -> Result<(), Status> {
        self.bytes(&v.to_le_bytes())
    }

    pub(crate) fn bool(&mut self, v: bool) -> Result<(), Status> {
        self.u8(u8::from(v))
    }

    /// A string of at most `max` (≤ 255) bytes: a one-byte length, then the bytes.
    pub(crate) fn str8(&mut self, s: &str, max: usize) -> Result<(), Status> {
        let len = u8::try_from(s.len()).map_err(|_| BAD_MESSAGE)?;
        if s.len() > max {
            return Err(BAD_MESSAGE);
        }
        self.u8(len)?;
        self.bytes(s.as_bytes())
    }

    /// A string of at most `max` (≤ 65 535) bytes: a two-byte length, then the bytes.
    pub(crate) fn str16(&mut self, s: &str, max: usize) -> Result<(), Status> {
        let len = u16::try_from(s.len()).map_err(|_| BAD_MESSAGE)?;
        if s.len() > max {
            return Err(BAD_MESSAGE);
        }
        self.u16(len)?;
        self.bytes(s.as_bytes())
    }

    /// Bytes, at most `max`: a four-byte length, then the bytes.
    pub(crate) fn blob(&mut self, bytes: &[u8], max: usize) -> Result<(), Status> {
        let len = u32::try_from(bytes.len()).map_err(|_| BAD_MESSAGE)?;
        if bytes.len() > max {
            return Err(BAD_MESSAGE);
        }
        self.u32(len)?;
        self.bytes(bytes)
    }

    pub(crate) fn header(&mut self, h: &Header) -> Result<(), Status> {
        self.u32(h.txid)?;
        self.u32(h.ordinal)?;
        self.i32(h.status)?;
        self.u32(h.flags)
    }
}

/// Reads fields, little-endian, from untrusted bytes: anything short is [`BAD_MESSAGE`].
pub(crate) struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(buf: &'a [u8]) -> Reader<'a> {
        Reader { buf, pos: 0 }
    }

    /// The next `n` bytes.
    pub(crate) fn take(&mut self, n: usize) -> Result<&'a [u8], Status> {
        let end = self.pos.checked_add(n).ok_or(BAD_MESSAGE)?;
        let bytes = self.buf.get(self.pos..end).ok_or(BAD_MESSAGE)?;
        self.pos = end;
        Ok(bytes)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], Status> {
        <[u8; N]>::try_from(self.take(N)?).map_err(|_| BAD_MESSAGE)
    }

    pub(crate) fn u8(&mut self) -> Result<u8, Status> {
        Ok(self.array::<1>()?[0])
    }

    pub(crate) fn u16(&mut self) -> Result<u16, Status> {
        self.array().map(u16::from_le_bytes)
    }

    pub(crate) fn u32(&mut self) -> Result<u32, Status> {
        self.array().map(u32::from_le_bytes)
    }

    pub(crate) fn i32(&mut self) -> Result<i32, Status> {
        self.array().map(i32::from_le_bytes)
    }

    pub(crate) fn i64(&mut self) -> Result<i64, Status> {
        self.array().map(i64::from_le_bytes)
    }

    pub(crate) fn u64(&mut self) -> Result<u64, Status> {
        self.array().map(u64::from_le_bytes)
    }

    /// A boolean: 0 or 1, anything else is [`BAD_MESSAGE`].
    pub(crate) fn bool(&mut self) -> Result<bool, Status> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(BAD_MESSAGE),
        }
    }

    /// A string written by [`Writer::str8`]: at most `max` bytes of UTF-8.
    pub(crate) fn str8(&mut self, max: usize) -> Result<&'a str, Status> {
        let len = usize::from(self.u8()?);
        self.utf8(len, max)
    }

    /// A string written by [`Writer::str16`]: at most `max` bytes of UTF-8.
    pub(crate) fn str16(&mut self, max: usize) -> Result<&'a str, Status> {
        let len = usize::from(self.u16()?);
        self.utf8(len, max)
    }

    fn utf8(&mut self, len: usize, max: usize) -> Result<&'a str, Status> {
        if len > max {
            return Err(BAD_MESSAGE);
        }
        core::str::from_utf8(self.take(len)?).map_err(|_| BAD_MESSAGE)
    }

    /// Bytes written by [`Writer::blob`]: at most `max`.
    pub(crate) fn blob(&mut self, max: usize) -> Result<&'a [u8], Status> {
        let len = usize::try_from(self.u32()?).map_err(|_| BAD_MESSAGE)?;
        if len > max {
            return Err(BAD_MESSAGE);
        }
        self.take(len)
    }

    pub(crate) fn header(&mut self) -> Result<Header, Status> {
        Ok(Header {
            txid: self.u32()?,
            ordinal: self.u32()?,
            status: self.i32()?,
            flags: self.u32()?,
        })
    }

    /// The end of a message: no bytes may be left over.
    pub(crate) fn end(&self) -> Result<(), Status> {
        if self.pos == self.buf.len() {
            Ok(())
        } else {
            Err(BAD_MESSAGE)
        }
    }
}

/// A message's body and its ordinal; [`encode`] and [`decode`] add the header.
pub(crate) trait Body<'a>: Sized {
    /// The ordinal in the message's header.
    const ORDINAL: u32;

    /// The status its header carries ([`OK`] for all but `OnOpen`).
    fn status(&self) -> Status {
        OK
    }

    /// Writes the body, refusing ([`BAD_MESSAGE`]) whatever [`Body::read`] would refuse.
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status>;

    /// Reads the body of a message with `header` (its ordinal and flags already checked).
    fn read(header: &Header, r: &mut Reader<'a>) -> Result<Self, Status>;
}

/// Writes the message `msg` to the start of `buf` (header `txid` 0); returns its length.
pub(crate) fn encode<'a, B: Body<'a>>(msg: &B, buf: &mut [u8]) -> Result<usize, Status> {
    let mut w = Writer::new(buf);
    w.header(&Header {
        status: msg.status(),
        ..Header::new(B::ORDINAL)
    })?;
    msg.write(&mut w)?;
    Ok(w.len())
}

/// The message in `buf`: its header must have `B`'s ordinal and no flags, and its body must
/// fill the rest of `buf` exactly.
pub(crate) fn decode<'a, B: Body<'a>>(buf: &'a [u8]) -> Result<B, Status> {
    let mut r = Reader::new(buf);
    let header = r.header()?;
    if header.ordinal != B::ORDINAL || header.flags != 0 {
        return Err(BAD_MESSAGE);
    }
    let msg = B::read(&header, &mut r)?;
    r.end()?;
    Ok(msg)
}

/// The public `encode` and `decode` of a message type that implements [`Body`].
macro_rules! codec {
    ($ty:ident) => {
        impl $ty {
            /// Writes the whole message (header `txid` 0) to the start of `buf`; returns its
            /// length.
            pub fn encode(&self, buf: &mut [u8]) -> Result<usize, $crate::Status> {
                $crate::header::encode(self, buf)
            }

            /// The message in `buf` (the whole of it); [`BAD_MESSAGE`](crate::BAD_MESSAGE) if
            /// it is anything else.
            pub fn decode(buf: &[u8]) -> Result<Self, $crate::Status> {
                $crate::header::decode(buf)
            }
        }
    };
    ($ty:ident<$lt:lifetime>) => {
        impl<$lt> $ty<$lt> {
            /// Writes the whole message (header `txid` 0) to the start of `buf`; returns its
            /// length.
            pub fn encode(&self, buf: &mut [u8]) -> Result<usize, $crate::Status> {
                $crate::header::encode(self, buf)
            }

            /// The message in `buf` (the whole of it), borrowing from it;
            /// [`BAD_MESSAGE`](crate::BAD_MESSAGE) if it is anything else.
            pub fn decode(buf: &$lt [u8]) -> Result<Self, $crate::Status> {
                $crate::header::decode(buf)
            }
        }
    };
}
pub(crate) use codec;

/// A message with no body, its [`Body`] and its codec.
macro_rules! empty_message {
    ($(#[$doc:meta])* $ty:ident = $ordinal:expr) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        pub struct $ty;

        impl<'a> $crate::header::Body<'a> for $ty {
            const ORDINAL: u32 = $ordinal;

            fn write(
                &self,
                _: &mut $crate::header::Writer<'_>,
            ) -> Result<(), $crate::Status> {
                Ok(())
            }

            fn read(
                _: &$crate::header::Header,
                _: &mut $crate::header::Reader<'a>,
            ) -> Result<Self, $crate::Status> {
                Ok($ty)
            }
        }

        $crate::header::codec!($ty);
    };
}
pub(crate) use empty_message;
