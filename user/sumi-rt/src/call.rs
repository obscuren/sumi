//! [`call`]: send a request on a channel and wait for its reply (spec §10.2).

use alloc::vec;
use core::sync::atomic::{AtomicU32, Ordering};

use sumi_abi::{MSG_MAX_BYTES, MSG_MAX_HANDLES};
use sumi_proto::header::{HEADER_LEN, Header, set_txid};

use crate::{
    Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, WAIT_FOREVER, channel_read,
    channel_write, clock_get, handle_close, wait_one,
};

/// The next `txid` [`call`] hands out (0 is skipped: it marks events).
static NEXT_TXID: AtomicU32 = AtomicU32::new(1);

/// A `txid` no other call of this process has in flight: a per-process counter, never 0.
fn fresh_txid() -> u32 {
    loop {
        // Relaxed: only uniqueness matters, which the atomic increment gives on any core.
        let txid = NEXT_TXID.fetch_add(1, Ordering::Relaxed);
        if txid != 0 {
            return txid;
        }
    }
}

/// Whether `msg` is the reply to the request with `txid`.
fn is_reply(msg: &[u8], txid: u32) -> bool {
    Header::decode(msg).is_ok_and(|h| h.txid == txid)
}

fn close_all(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

/// Sends `request` (a whole protocol message) with `handles` on the channel end `ch`, and
/// waits until its reply arrives or the clock reaches `deadline_ns` (`TimedOut`; as for
/// [`wait_one`]). The reply's bytes go to the start of `reply`, its handles (now this
/// process's) to the start of `reply_handles`, and its sizes and stamp to the returned info.
///
/// - `call` writes a fresh `txid` (a per-process counter, never 0) into the request's header
///   (`request[0..4]`). `Invalid`, before anything is sent, if `request` or `reply` is
///   shorter than a header (no reply could fit). A reply is the first
///   message with that `txid`. Anything else read meanwhile (a late reply to an earlier call
///   that timed out, an event) is discarded and its handles closed; the deadline is checked
///   after each, so a channel that never runs dry still times out.
/// - If the write fails (`PeerClosed`, `ShouldWait` for a full queue, …), its error is
///   returned and the handles stay with the caller; once it succeeds they are the server's.
/// - `PeerClosed` if the server closes its end before replying.
/// - A message larger than `reply` (or with more handles than `reply_handles`) is read into a
///   buffer of its own (the heap) and discarded like any other; if it was the reply, `call`
///   returns `Invalid`.
///
/// **One thread at a time may call on a channel** (pre-flight ruling F31): a second caller
/// would read the first's reply, discard it as stale, and leave the first to time out.
///
/// The one event a request-reply connection carries, its `OnOpen`, is consumed by `ns::open`
/// before the connection is handed out, so `call` never meets it. A client with several
/// requests in flight (the block protocol) does not use `call`: it reads the replies itself
/// and matches them to its requests by `txid`.
pub fn call(
    ch: Handle,
    request: &mut [u8],
    handles: &[Handle],
    reply: &mut [u8],
    reply_handles: &mut [Handle],
    deadline_ns: u64,
) -> Result<MsgInfo, Error> {
    if reply.len() < HEADER_LEN {
        return Err(Error::Invalid);
    }
    let txid = send(ch, request, handles)?;
    wait_reply(ch, txid, reply, reply_handles, deadline_ns)
}

/// [`call`]'s first half: writes `request` with a fresh `txid` and `handles` on `ch`; returns
/// the `txid`. On an error nothing was sent and the handles are still the caller's.
pub(crate) fn send(ch: Handle, request: &mut [u8], handles: &[Handle]) -> Result<u32, Error> {
    let txid = fresh_txid();
    set_txid(request, txid).map_err(|_| Error::Invalid)?;
    channel_write(ch, request, handles)?;
    Ok(txid)
}

/// [`call`]'s second half: waits for the reply to the request with `txid` (as `call` does).
/// `reply` must hold at least a header.
pub(crate) fn wait_reply(
    ch: Handle,
    txid: u32,
    reply: &mut [u8],
    reply_handles: &mut [Handle],
    deadline_ns: u64,
) -> Result<MsgInfo, Error> {
    wait_reply_with(
        ch,
        txid,
        reply,
        reply_handles,
        deadline_ns,
        |h, deadline| wait_one(h, SIG_READABLE | SIG_PEER_CLOSED, deadline).map(drop),
    )
}

/// [`wait_reply`], each wait `wait(ch, deadline_ns)`'s, which may return early (the channel is
/// read again): a supervisor that serves something itself while it waits
/// (`supervise::Ctx::wait`) passes its own.
pub(crate) fn wait_reply_with(
    ch: Handle,
    txid: u32,
    reply: &mut [u8],
    reply_handles: &mut [Handle],
    deadline_ns: u64,
    wait: impl Fn(Handle, u64) -> Result<(), Error>,
) -> Result<MsgInfo, Error> {
    loop {
        let mut info = MsgInfo::default();
        match channel_read(ch, reply, reply_handles, &mut info) {
            Ok(()) => {
                let bytes = (info.bytes as usize).min(reply.len());
                if is_reply(&reply[..bytes], txid) {
                    return Ok(info);
                }
                let count = (info.handles as usize).min(reply_handles.len());
                close_all(&reply_handles[..count]);
                check_deadline(deadline_ns)?;
            }
            Err(Error::ShouldWait) => wait(ch, deadline_ns)?,
            Err(Error::Invalid)
                if info.bytes as usize > reply.len()
                    || info.handles as usize > reply_handles.len() =>
            {
                if discard_oversized(ch, &info, txid)? {
                    return Err(Error::Invalid);
                }
                check_deadline(deadline_ns)?;
            }
            Err(e) => return Err(e),
        }
    }
}

/// `TimedOut` if the clock has reached `deadline_ns` (never for [`WAIT_FOREVER`]).
fn check_deadline(deadline_ns: u64) -> Result<(), Error> {
    if deadline_ns != WAIT_FOREVER && clock_get() >= deadline_ns {
        Err(Error::TimedOut)
    } else {
        Ok(())
    }
}

/// Reads and discards the message at the head of `ch`'s queue, which `info` says is too large
/// for the caller's buffers, closing its handles; whether it was the reply to `txid`.
fn discard_oversized(ch: Handle, info: &MsgInfo, txid: u32) -> Result<bool, Error> {
    let mut bytes = vec![0u8; (info.bytes as usize).min(MSG_MAX_BYTES)];
    let mut handles = [Handle(0); MSG_MAX_HANDLES];
    let mut read = MsgInfo::default();
    channel_read(ch, &mut bytes, &mut handles, &mut read)?;
    close_all(&handles[..(read.handles as usize).min(MSG_MAX_HANDLES)]);
    let len = (read.bytes as usize).min(bytes.len());
    Ok(is_reply(&bytes[..len], txid))
}
