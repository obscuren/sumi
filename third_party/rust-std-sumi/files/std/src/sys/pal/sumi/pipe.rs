//! Anonymous pipes (`std::io::pipe`, and `Stdio::piped()` in `std::process`): the two ends of a
//! kernel stream (consoles spec §11.3), read and written as `stream.rs` does. The reader gets
//! the end of input once every writer (every duplicate of the write end) is gone; a write
//! whose reader is gone is `BrokenPipe`.

use crate::fmt;
use crate::io::{self, BorrowedCursor, IoSlice, IoSliceMut};
use crate::sys::pal::handle::{self, OwnedHandle};
use crate::sys::pal::{error, stream};

/// One end of a stream.
pub struct Pipe(OwnedHandle);

/// A new stream: its read end and its write end. Both ends hold every right (they are the
/// two ends of one object); each side uses only its own direction.
pub fn pipe() -> io::Result<(Pipe, Pipe)> {
    let (reader, writer) = sumi_sys::stream_create().map_err(error)?;
    Ok((
        Pipe(OwnedHandle::from_raw(reader.0)),
        Pipe(OwnedHandle::from_raw(writer.0)),
    ))
}

impl Pipe {
    /// The stream end, which the caller owns from now on.
    pub(crate) fn into_handle(self) -> OwnedHandle {
        self.0
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        handle::duplicate(self.0.sys()).map(Pipe).map_err(error)
    }

    pub fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        stream::read(self.0.sys(), buf)
    }

    pub fn read_buf(&self, cursor: BorrowedCursor<'_, u8>) -> io::Result<()> {
        io::default_read_buf(|buf| self.read(buf), cursor)
    }

    pub fn read_vectored(&self, bufs: &mut [IoSliceMut<'_>]) -> io::Result<usize> {
        io::default_read_vectored(|buf| self.read(buf), bufs)
    }

    pub fn is_read_vectored(&self) -> bool {
        false
    }

    /// Reads until the end of input (every writer gone).
    pub fn read_to_end(&self, buf: &mut Vec<u8>) -> io::Result<usize> {
        let start = buf.len();
        let mut chunk = [0u8; 4096];
        loop {
            match self.read(&mut chunk)? {
                0 => return Ok(buf.len() - start),
                n => {
                    buf.try_reserve(n)?;
                    buf.extend_from_slice(&chunk[..n]);
                }
            }
        }
    }

    pub fn write(&self, buf: &[u8]) -> io::Result<usize> {
        stream::write(self.0.sys(), buf).map_err(error)
    }

    pub fn write_vectored(&self, bufs: &[IoSlice<'_>]) -> io::Result<usize> {
        io::default_write_vectored(|buf| self.write(buf), bufs)
    }

    pub fn is_write_vectored(&self) -> bool {
        false
    }
}

impl fmt::Debug for Pipe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Pipe").field(&self.0.raw()).finish()
    }
}
