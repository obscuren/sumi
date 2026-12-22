//! The one rule `netd`'s connections ([`crate::conns`]) and its socket table go by: only a
//! request is answered (phase 11 spec §5.4; invariant NET5); and the status reply.
//!
//! **Only a request is answered** ([`is_request`]). `netd` never checks what kind of object a
//! client hands it as a socket's control channel or an open's server end: it only ever writes
//! its own replies and events there. A client can therefore join two of `netd`'s own ends (a
//! plain connection's client end handed as a socket's control channel, or as the server end of
//! another open), so that what `netd` writes on one it reads back on the other. A reply keeps
//! its request's ordinal and a bare status reply has an empty body, so a reply read back can
//! decode as a request; answering it would start an exchange with itself that never ends. A
//! message whose `txid` is 0 (an event) or whose status is not `OK` (a reply) is therefore
//! never answered, and its handles are closed: every reply `netd` writes to a request that was
//! itself a reply would have a status other than `OK` or decode as no request, so the exchange
//! ends within a hop or two.

use sumi_proto::header::{HEADER_LEN, Header, set_txid};
use sumi_proto::net::{Failed, GetStatus, StatusReply};
use sumi_proto::{BAD_MESSAGE, OK, UNAVAILABLE};

use crate::configure::{Outcome, Settings};
use crate::iface::Stack;

/// Whether a message with `header` is a request (module docs): a nonzero `txid` and status
/// `OK`. Anything else is not answered.
pub fn is_request(header: &Header) -> bool {
    header.txid != 0 && header.status == OK
}

/// A bare status reply to the request with `header`.
pub fn status_reply(header: &Header, status: sumi_proto::Status) -> Vec<u8> {
    let mut b = vec![0u8; HEADER_LEN];
    let _ = header.reply(status).encode(&mut b);
    b
}

/// The reply to a `Configure` or `Save` with `header` as [`crate::configure`] decided it: a
/// bare status, or `UNAVAILABLE` with the reason (`Failed`, on the request's ordinal);
/// [`Outcome::Restart`] is `OK` (the program then exits).
pub fn outcome_reply(header: &Header, outcome: &Outcome) -> Vec<u8> {
    let reason = match outcome {
        Outcome::Status(status) => return status_reply(header, *status),
        Outcome::Restart => return status_reply(header, OK),
        Outcome::Failed(reason) => reason,
    };
    let mut bytes = vec![0u8; HEADER_LEN + 1 + reason.len()];
    match (Failed {
        reason: reason.clone(),
    })
    .encode(header.ordinal, UNAVAILABLE, &mut bytes)
    {
        Ok(n) => {
            bytes.truncate(n);
            let _ = set_txid(&mut bytes, header.txid);
            bytes
        }
        // No such request, or a reason too long: `configure` makes neither.
        Err(_) => {
            debug_assert!(false, "no Failed for {:#x}: {reason}", header.ordinal);
            status_reply(header, UNAVAILABLE)
        }
    }
}

/// The reply to the `GetStatus` request `msg` with `header` (any connection may ask,
/// [`crate::conns`]): the status of every interface and how the running settings stand
/// against `/etc/net.conf`, or `BAD_MESSAGE` if it is no `GetStatus`.
pub fn get_status(
    stack: &Stack,
    settings: &Settings,
    header: &Header,
    msg: &[u8],
    now: u64,
) -> Vec<u8> {
    if GetStatus::decode(msg).is_err() {
        return status_reply(header, BAD_MESSAGE);
    }
    let reply = StatusReply {
        interfaces: stack.interfaces(now),
        file: settings.file_state(),
        answer_ping: settings.running().answer_ping(),
    };
    let mut bytes = vec![0u8; 2048];
    match reply.encode(&mut bytes) {
        Ok(n) => {
            bytes.truncate(n);
            let _ = set_txid(&mut bytes, header.txid);
            bytes
        }
        Err(s) => status_reply(header, s),
    }
}
