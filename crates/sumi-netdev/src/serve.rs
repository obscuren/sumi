//! The frame protocol over [`Nic`] (`sumi_proto::netdev`): a request's bytes and handles to a
//! reply, and the events waiting for the client, so the driver program only moves messages.

use alloc::collections::{BTreeSet, VecDeque};
use alloc::vec;
use alloc::vec::Vec;

use sumi_abi::Error;
use sumi_proto::header::{HEADER_LEN, Header, set_txid};
use sumi_proto::netdev::{self, AttachPool, GetInfo, Link, PostRx, Received, Sent, Transmit};
use sumi_proto::{BAD_MESSAGE, NOT_FOUND, Status, UNAVAILABLE, UNSUPPORTED, dir, from_error, kind};

use crate::{Event, Nic, Release};

/// The longest message of the protocol: a list of [`netdev::MAX_BATCH`] frames.
const MESSAGE_MAX: usize = HEADER_LEN + 1 + netdev::MAX_BATCH * 6;

fn status_reply(header: &Header, status: Status) -> Vec<u8> {
    let mut bytes = vec![0u8; HEADER_LEN];
    // A header always fits its own length.
    let _ = header.reply(status).encode(&mut bytes);
    bytes
}

/// The client's request `msg` with `handles` on connection `conn`: its reply (`None` for bytes
/// that are no request: the message is shed, with no reply, and the connection stays). `pin` pins a pool for the device. Every
/// handle not kept goes into `release`.
pub fn request<T>(
    nic: &mut Nic<'_, T>,
    conn: u64,
    msg: &[u8],
    handles: Vec<T>,
    pin: impl FnOnce(&T) -> Result<Vec<u64>, Status>,
    release: &mut Vec<Release<T>>,
) -> Option<Vec<u8>> {
    let close = |handles: Vec<T>, release: &mut Vec<Release<T>>| {
        release.extend(handles.into_iter().map(Release::Close));
    };
    // A request has a nonzero `txid` (0 marks events); anything else is shed like bytes that
    // are no message.
    let Ok(header) = Header::decode(msg).and_then(|h| match h.txid {
        0 => Err(BAD_MESSAGE),
        _ => Ok(h),
    }) else {
        close(handles, release);
        return None;
    };
    let status = |s: Status| Some(status_reply(&header, s));
    let ok = |r: Result<(), Status>| Some(status_reply(&header, r.err().unwrap_or(0)));
    if header.ordinal == netdev::ATTACH_POOL {
        let mut handles = handles;
        let (Ok(a), 1) = (AttachPool::decode(msg), handles.len()) else {
            close(handles, release);
            return status(BAD_MESSAGE);
        };
        let Some(vmo) = handles.pop() else {
            return status(BAD_MESSAGE);
        };
        return ok(nic.attach_pool(conn, vmo, a.slot_size, a.slots, pin, release));
    }
    // No other message carries handles.
    if !handles.is_empty() {
        close(handles, release);
        return status(BAD_MESSAGE);
    }
    match header.ordinal {
        netdev::GET_INFO => match GetInfo::decode(msg) {
            Ok(_) => {
                let mut bytes = vec![0u8; MESSAGE_MAX];
                match nic.info().encode(&mut bytes) {
                    Ok(n) => {
                        bytes.truncate(n);
                        let _ = set_txid(&mut bytes, header.txid);
                        Some(bytes)
                    }
                    Err(s) => status(s),
                }
            }
            Err(s) => status(s),
        },
        netdev::POST_RX => match PostRx::decode(msg) {
            Ok(p) => ok(nic.post_rx(conn, &p.slots)),
            Err(s) => status(s),
        },
        netdev::TRANSMIT => match Transmit::decode(msg) {
            Ok(t) => ok(nic.transmit(conn, &t.frames)),
            Err(s) => status(s),
        },
        _ => status(UNSUPPORTED),
    }
}

/// The node connections (`devd`'s publish of [`netdev::NODE`], through which a client
/// opens), apart from the one client [`Nic`] keeps.
#[derive(Default)]
pub struct Opens {
    nodes: BTreeSet<u64>,
}

impl Opens {
    /// An open (as `sumi_rt::serve::OpenRequest` gives it): on `outgoing` (`from` `None`) only
    /// the node itself with `dir::NODE`; through a node connection only `""` without it, which
    /// makes `conn` the client (`BUSY` while there is one). The kind to answer.
    pub fn open<T>(
        &mut self,
        nic: &mut Nic<'_, T>,
        from: Option<u64>,
        conn: u64,
        path: &str,
        flags: u32,
    ) -> Result<u32, Status> {
        match from {
            None if path == netdev::NODE => {
                if flags & dir::NODE == 0 {
                    return Err(UNSUPPORTED);
                }
                self.nodes.insert(conn);
                Ok(kind::SERVICE)
            }
            None => Err(NOT_FOUND),
            Some(from) if self.nodes.contains(&from) => {
                if !path.is_empty() {
                    return Err(NOT_FOUND);
                }
                if flags & dir::NODE != 0 {
                    return Err(from_error(Error::AccessDenied));
                }
                nic.open(conn)?;
                Ok(kind::SERVICE)
            }
            Some(_) => Err(UNAVAILABLE),
        }
    }

    /// The connection `conn` is gone: a node connection is forgotten; for the client, the
    /// caller then calls [`Nic::closed`].
    pub fn closed(&mut self, conn: u64) {
        self.nodes.remove(&conn);
    }
}

/// The message an event is sent as (`txid` 0).
pub fn event_message(event: &Event) -> Vec<u8> {
    let mut bytes = vec![0u8; MESSAGE_MAX];
    let n = match event {
        Event::Received(frames) => Received {
            frames: frames.clone(),
        }
        .encode(&mut bytes),
        Event::Sent(slots) => Sent {
            slots: slots.clone(),
        }
        .encode(&mut bytes),
        Event::Link(up) => Link { up: *up }.encode(&mut bytes),
    };
    // `Nic` makes batches of 1 to MAX_BATCH entries, which fit.
    bytes.truncate(n.unwrap_or(0));
    bytes
}

/// Events waiting for the client, sent in order. One that the channel cannot take yet (its
/// queue full, `ShouldWait` or `NoMemory`) stays first and is tried again later: a `Received`
/// or `Sent` carries slots the client must get back, so none is dropped while the client is
/// there. The queue is bounded by the pool and one `Link`: a slot is in at most one event,
/// since it is the client's again (and can come back through the device) only once its event
/// was sent and handed to [`Nic::delivered`](crate::Nic::delivered).
#[derive(Default)]
pub struct Outbox {
    waiting: VecDeque<Event>,
}

impl Outbox {
    /// Adds `events` after those already waiting. A `Link` replaces a waiting one (only the
    /// last state matters).
    pub fn push(&mut self, events: &mut Vec<Event>) {
        for e in events.drain(..) {
            if let Event::Link(_) = e {
                self.waiting.retain(|w| !matches!(w, Event::Link(_)));
            }
            self.waiting.push_back(e);
        }
    }

    /// Sends what it can with `send`, handing each event sent to `delivered` (for
    /// [`Nic::delivered`](crate::Nic::delivered)); true if nothing is left waiting. On
    /// `PeerClosed` (the client gone) everything is forgotten: the close gives the slots back.
    pub fn flush(
        &mut self,
        mut send: impl FnMut(&[u8]) -> Result<(), Error>,
        mut delivered: impl FnMut(&Event),
    ) -> bool {
        while let Some(e) = self.waiting.front() {
            match send(&event_message(e)) {
                Ok(()) => {
                    delivered(e);
                    self.waiting.pop_front();
                }
                Err(Error::PeerClosed) => {
                    self.waiting.clear();
                    return true;
                }
                // Anything else (`ShouldWait`, `NoMemory`, a failing channel) keeps the event
                // first; the queue stays within its bound, since no slot it carries can come
                // back until it is sent.
                Err(_) => return false,
            }
        }
        true
    }

    /// Forgets every waiting event (the client closed).
    pub fn clear(&mut self) {
        self.waiting.clear();
    }

    pub fn len(&self) -> usize {
        self.waiting.len()
    }

    pub fn is_empty(&self) -> bool {
        self.waiting.is_empty()
    }
}
