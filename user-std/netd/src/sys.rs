//! The seam between `netd`'s library and the kernel (milestone 2 plan, "The seam"): every
//! module that touches a handle calls [`Sys`], never the kernel. The program implements it over
//! `sumi_rt`; the host tests use [`Fake`].

use std::collections::{HashMap, HashSet, VecDeque};

use sumi_abi::{Error, Handle, HandleInfo, StreamInfo};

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
    /// Makes a frame pool of `bytes` bytes: a fresh memory object, returned as `netd`'s own
    /// handle (`READ | WRITE`) and a duplicate to lend to the driver (`READ | WRITE |
    /// TRANSFER`). The pool is read and written through [`Sys::pool_read`] and
    /// [`Sys::pool_write`], never mapped: closing `netd`'s handle after the driver is gone
    /// leaves it nothing of the old pool (spec §5.1, "Restart").
    fn pool_create(&mut self, bytes: u64) -> Result<(Handle, Handle), Error>;
    /// Reads `buf.len()` bytes of the pool `pool` at `at`.
    fn pool_read(&mut self, pool: Handle, at: u64, buf: &mut [u8]) -> Result<(), Error>;
    /// Writes `bytes` into the pool `pool` at `at`.
    fn pool_write(&mut self, pool: Handle, at: u64, bytes: &[u8]) -> Result<(), Error>;
    /// Monotonic nanoseconds.
    fn now(&self) -> u64;
    /// The oldest message queued on the channel end `h`, whatever its size, and the handles
    /// it carried (now `netd`'s). Never blocks: `ShouldWait` if none is queued, `PeerClosed`
    /// once the peer is gone and everything it wrote has been read.
    fn channel_read(&mut self, h: Handle) -> Result<(Vec<u8>, Vec<Handle>), Error>;
    /// What the stream end `h` is (the kernel's `stream_info`, invariant C7): `WrongType` for
    /// anything but a stream end.
    fn stream_info(&mut self, h: Handle) -> Result<StreamInfo, Error>;
    /// What the handle `h` is (the kernel's `handle_info`, invariant H9): its kind, rights, id
    /// and, for one end of a pair, the other end's id. `netd` asks it of the handle a `Bind`
    /// shows (is it a listen grant's client end?) and of a grant's server end as it is served.
    fn handle_info(&mut self, h: Handle) -> Result<HandleInfo, Error>;
    /// Asks for one packet with `key` on `netd`'s port once `h` asserts any of `signals`
    /// (`wait_async`: one-shot, cancelled when `h` is closed).
    fn watch(&mut self, h: Handle, signals: u32, key: u64) -> Result<(), Error>;
    /// Whether `h`'s peer is gone, without waiting (a handle that cannot be asked counts as
    /// gone).
    fn peer_closed(&mut self, h: Handle) -> bool;
}

/// A message as a fake channel holds it: bytes and handles.
pub type Message = (Vec<u8>, Vec<Handle>);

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
    /// The pools made, by `netd`'s handle: their bytes. A closed handle's pool is gone.
    pub pools: HashMap<u64, Vec<u8>>,
    /// Every pool made, in order: `netd`'s handle and the lent duplicate.
    pub pools_made: Vec<(u64, u64)>,
    /// Every pool access, in order: the handle read or written.
    pub pool_access: Vec<u64>,
    /// The next handle number [`Sys::pool_create`] gives (from 1000 when 0).
    pub next_handle: u64,
    /// The clock.
    pub now: u64,
    /// The messages waiting on each channel end, for [`Sys::channel_read`]; a channel end in
    /// `peer_closed` reads `PeerClosed` once its queue is empty.
    pub inbox: HashMap<u64, VecDeque<Message>>,
    /// What each stream end is, for [`Sys::stream_info`] (`WrongType` for any other handle).
    pub infos: HashMap<u64, StreamInfo>,
    /// Every watch asked for, in order: the handle, the signals and the key.
    pub watches: Vec<(u64, u32, u64)>,
    /// What each handle is, for [`Sys::handle_info`] (`BadHandle` for one not here, or closed).
    pub handle_infos: HashMap<u64, HandleInfo>,
    /// Handles `netd` no longer holds: closed, or moved away in a [`Sys::channel_write`]. A
    /// handle that comes back in a [`Sys::channel_read`] is held again.
    pub gone: HashSet<u64>,
    /// Every close of a handle `netd` no longer held (closed twice, or closed after it was
    /// sent): a bug the tests look for.
    pub double_closed: Vec<u64>,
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
        if self.peer_closed.contains(&h.0) {
            return Err(Error::PeerClosed);
        }
        if let Some(&e) = self.channel_refusal.get(&h.0) {
            return Err(e);
        }
        // As the kernel: a handle not held cannot be sent, and one sent is gone.
        if handles.iter().any(|x| self.gone.contains(&x.0)) {
            return Err(Error::BadHandle);
        }
        self.gone.extend(handles.iter().map(|x| x.0));
        self.sent
            .push((h.0, bytes.to_vec(), handles.iter().map(|h| h.0).collect()));
        Ok(())
    }

    fn close(&mut self, h: Handle) {
        if !self.gone.insert(h.0) {
            self.double_closed.push(h.0);
        }
        self.closed.push(h.0);
        self.pools.remove(&h.0);
    }

    fn pool_create(&mut self, bytes: u64) -> Result<(Handle, Handle), Error> {
        let size = usize::try_from(bytes).map_err(|_| Error::NoMemory)?;
        let own = self.next_handle.max(1000);
        self.next_handle = own + 2;
        self.pools.insert(own, vec![0; size]);
        self.pools_made.push((own, own + 1));
        Ok((Handle(own), Handle(own + 1)))
    }

    fn pool_read(&mut self, pool: Handle, at: u64, buf: &mut [u8]) -> Result<(), Error> {
        self.pool_access.push(pool.0);
        let bytes = self.pools.get(&pool.0).ok_or(Error::BadHandle)?;
        let at = usize::try_from(at).map_err(|_| Error::Invalid)?;
        let src = bytes
            .get(at..at.saturating_add(buf.len()))
            .ok_or(Error::Invalid)?;
        buf.copy_from_slice(src);
        Ok(())
    }

    fn pool_write(&mut self, pool: Handle, at: u64, bytes: &[u8]) -> Result<(), Error> {
        self.pool_access.push(pool.0);
        let held = self.pools.get_mut(&pool.0).ok_or(Error::BadHandle)?;
        let at = usize::try_from(at).map_err(|_| Error::Invalid)?;
        let dst = held
            .get_mut(at..at.saturating_add(bytes.len()))
            .ok_or(Error::Invalid)?;
        dst.copy_from_slice(bytes);
        Ok(())
    }

    fn now(&self) -> u64 {
        self.now
    }

    fn channel_read(&mut self, h: Handle) -> Result<(Vec<u8>, Vec<Handle>), Error> {
        if self.closed.contains(&h.0) {
            return Err(Error::BadHandle);
        }
        match self.inbox.get_mut(&h.0).and_then(|q| q.pop_front()) {
            Some(m) => {
                for x in &m.1 {
                    self.gone.remove(&x.0);
                }
                Ok(m)
            }
            None if self.peer_closed.contains(&h.0) => Err(Error::PeerClosed),
            None => Err(Error::ShouldWait),
        }
    }

    fn stream_info(&mut self, h: Handle) -> Result<StreamInfo, Error> {
        self.infos.get(&h.0).copied().ok_or(Error::WrongType)
    }

    fn handle_info(&mut self, h: Handle) -> Result<HandleInfo, Error> {
        if self.closed.contains(&h.0) {
            return Err(Error::BadHandle);
        }
        self.handle_infos.get(&h.0).copied().ok_or(Error::BadHandle)
    }

    fn watch(&mut self, h: Handle, signals: u32, key: u64) -> Result<(), Error> {
        if self.closed.contains(&h.0) {
            return Err(Error::BadHandle);
        }
        self.watches.push((h.0, signals, key));
        Ok(())
    }

    fn peer_closed(&mut self, h: Handle) -> bool {
        self.peer_closed.contains(&h.0) || self.closed.contains(&h.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The fake catches what the kernel would refuse or what would be a bug: a handle sent is
    /// no longer the sender's (sending or closing it again is caught), a handle closed twice
    /// is caught, and one that comes back in a read is held again.
    #[test]
    fn fake_moves_sent_handles_and_catches_double_closes() {
        let mut fake = Fake::default();
        let (ch, x, y) = (Handle(1), Handle(2), Handle(3));
        fake.channel_write(ch, b"m", &[x]).unwrap();
        assert_eq!(fake.channel_write(ch, b"m", &[x]), Err(Error::BadHandle));
        fake.close(x);
        assert_eq!(fake.double_closed, [2]);
        fake.close(y);
        fake.close(y);
        assert_eq!(fake.double_closed, [2, 3]);
        // `x` comes back (handed back in a reply): `netd` holds it again.
        fake.inbox
            .entry(ch.0)
            .or_default()
            .push_back((b"r".to_vec(), vec![x]));
        assert_eq!(fake.channel_read(ch).unwrap().1, [x]);
        fake.channel_write(ch, b"m", &[x]).unwrap();
        assert_eq!(fake.double_closed, [2, 3]);
    }
}
