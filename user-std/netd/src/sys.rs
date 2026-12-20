//! The seam between `netd`'s library and the kernel (milestone 2 plan, "The seam"): every
//! module that touches a handle calls [`Sys`], never the kernel. The program implements it over
//! `sumi_rt`; the host tests use [`Fake`].

use std::collections::{HashMap, VecDeque};

use sumi_abi::{Error, Handle};

/// The calls `netd`'s library makes on handles, and the clock.
pub trait Sys {
    /// Reads what the stream end `h` holds into `buf` (`ShouldWait` when empty, `PeerClosed`
    /// at end of input).
    fn stream_read(&mut self, h: Handle, buf: &mut [u8]) -> Result<usize, Error>;
    /// Writes as much of `bytes` as fits into the stream end `h` (`ShouldWait` when full,
    /// `PeerClosed` once its reader is gone).
    fn stream_write(&mut self, h: Handle, bytes: &[u8]) -> Result<usize, Error>;
    /// Queues one message, with `handles` moved along, on the channel `h`.
    fn channel_write(&mut self, h: Handle, bytes: &[u8], handles: &[Handle]) -> Result<(), Error>;
    /// Closes `h`.
    fn close(&mut self, h: Handle);
    /// The frame pool's bytes (the memory object lent to the driver, mapped by `netd`).
    fn pool(&mut self) -> &mut [u8];
    /// Monotonic nanoseconds.
    fn now(&self) -> u64;
}

/// A [`Sys`] for host tests: streams are byte queues with a capacity, channel writes are
/// recorded, and the clock is set by hand.
#[derive(Debug, Default)]
pub struct Fake {
    /// Each stream end's bytes waiting to be read (for a read end) or written so far (for a
    /// write end), and its capacity.
    pub streams: HashMap<u64, (VecDeque<u8>, usize)>,
    /// Stream ends whose peer is gone.
    pub peer_closed: Vec<u64>,
    /// Channels whose queue is full (`ShouldWait`) or whose job has no room (`NoMemory`).
    pub channel_refusal: HashMap<u64, Error>,
    /// Every message queued, in order: the channel, the bytes and the handles.
    pub sent: Vec<(u64, Vec<u8>, Vec<u64>)>,
    /// Handles closed, in order.
    pub closed: Vec<u64>,
    /// The frame pool.
    pub pool: Vec<u8>,
    /// The clock.
    pub now: u64,
}

impl Sys for Fake {
    fn stream_read(&mut self, h: Handle, buf: &mut [u8]) -> Result<usize, Error> {
        let closed = self.peer_closed.contains(&h.0);
        let (bytes, _) = self.streams.get_mut(&h.0).ok_or(Error::BadHandle)?;
        if bytes.is_empty() {
            return Err(if closed {
                Error::PeerClosed
            } else {
                Error::ShouldWait
            });
        }
        let n = buf.len().min(bytes.len());
        for (dst, src) in buf.iter_mut().zip(bytes.drain(..n)) {
            *dst = src;
        }
        Ok(n)
    }

    fn stream_write(&mut self, h: Handle, bytes: &[u8]) -> Result<usize, Error> {
        if self.peer_closed.contains(&h.0) {
            return Err(Error::PeerClosed);
        }
        let (held, capacity) = self.streams.get_mut(&h.0).ok_or(Error::BadHandle)?;
        let room = capacity.saturating_sub(held.len());
        if room == 0 && !bytes.is_empty() {
            return Err(Error::ShouldWait);
        }
        let n = room.min(bytes.len());
        held.extend(&bytes[..n]);
        Ok(n)
    }

    fn channel_write(&mut self, h: Handle, bytes: &[u8], handles: &[Handle]) -> Result<(), Error> {
        if let Some(&e) = self.channel_refusal.get(&h.0) {
            return Err(e);
        }
        self.sent
            .push((h.0, bytes.to_vec(), handles.iter().map(|h| h.0).collect()));
        Ok(())
    }

    fn close(&mut self, h: Handle) {
        self.closed.push(h.0);
    }

    fn pool(&mut self) -> &mut [u8] {
        &mut self.pool
    }

    fn now(&self) -> u64 {
        self.now
    }
}
