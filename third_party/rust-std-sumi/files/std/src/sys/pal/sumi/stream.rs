//! Reading and writing a stream end (consoles spec §11.3), for `stdio`'s `fd:N` streams and
//! for pipes (`pipe.rs`): a read reads what is there, waiting while the stream is empty, and
//! the end (the writer gone) reads as 0 bytes; a write writes what the stream has room for (at
//! least one byte), waiting while it is full, and a reader that is gone is `PeerClosed`
//! (`BrokenPipe`).

use sumi_sys::{Error, Handle, SIG_PEER_CLOSED, SIG_READABLE, SIG_WRITABLE, WAIT_FOREVER};

use crate::io;
use crate::sys::pal::error;

/// Reads from the stream `h` into `buf`, waiting while it is empty; 0 at its end.
pub(crate) fn read(h: Handle, buf: &mut [u8]) -> io::Result<usize> {
    if buf.is_empty() {
        return Ok(0);
    }
    loop {
        match sumi_sys::stream_read(h, buf) {
            Ok(n) => return Ok(n),
            Err(Error::ShouldWait) => wait(h, SIG_READABLE)?,
            Err(Error::PeerClosed) => return Ok(0),
            Err(e) => return Err(error(e)),
        }
    }
}

/// Writes to the stream `h` what it has room for (at least one byte), waiting while it is
/// full. `Err(Error::PeerClosed)` once the reader is gone.
pub(crate) fn write(h: Handle, buf: &[u8]) -> Result<usize, Error> {
    if buf.is_empty() {
        return Ok(0);
    }
    loop {
        match sumi_sys::stream_write(h, buf) {
            Err(Error::ShouldWait) => {
                sumi_sys::wait_one(h, SIG_WRITABLE | SIG_PEER_CLOSED, WAIT_FOREVER)?;
            }
            result => return result,
        }
    }
}

/// Waits until the stream `h` asserts `signal` or its peer is gone.
fn wait(h: Handle, signal: u32) -> io::Result<()> {
    sumi_sys::wait_one(h, signal | SIG_PEER_CLOSED, WAIT_FOREVER)
        .map(|_| ())
        .map_err(error)
}
