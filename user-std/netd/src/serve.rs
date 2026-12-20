//! What `netd` answers on a connection to `/svc/net` (phase 11 spec §5.4; invariant NET5),
//! and the one rule both its server and its socket table go by: only a request is answered.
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
use sumi_proto::net::{GetStatus, STATUS};
use sumi_proto::{BAD_MESSAGE, OK, UNSUPPORTED};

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

/// The answer to `msg` on a plain `/svc/net` connection, other than `Socket` (which the
/// program hands to [`crate::sockets::Table::open`]): `GetStatus` gets the status of every
/// interface; anything else `UNSUPPORTED`. `None` for a message that is not a request
/// ([`is_request`]) or has no header.
pub fn plain(stack: &Stack, msg: &[u8], now: u64) -> Option<Vec<u8>> {
    let header = Header::decode(msg).ok()?;
    if !is_request(&header) {
        return None;
    }
    Some(match header.ordinal {
        STATUS if GetStatus::decode(msg).is_ok() => {
            let mut bytes = vec![0u8; 2048];
            match stack.status(now).encode(&mut bytes) {
                Ok(n) => {
                    bytes.truncate(n);
                    let _ = set_txid(&mut bytes, header.txid);
                    bytes
                }
                Err(s) => status_reply(&header, s),
            }
        }
        STATUS => status_reply(&header, BAD_MESSAGE),
        _ => status_reply(&header, UNSUPPORTED),
    })
}

#[cfg(test)]
mod tests {
    use sumi_proto::dir::OnOpen;
    use sumi_proto::kind;

    use super::*;
    use crate::conf::parse;

    /// Two plain connections joined by the client (one's client end handed as the server end
    /// of another open): what one answers the other reads. Starting from `first`, the number
    /// of messages written before the exchange stops (at most `cap`).
    fn exchange(first: Vec<u8>, cap: usize) -> usize {
        let stack = Stack::new(&parse("").unwrap(), 1, 0);
        let mut msg = first;
        let mut written = 0;
        while written < cap {
            let Some(answer) = plain(&stack, &msg, 0) else {
                break;
            };
            written += 1;
            msg = answer;
        }
        written
    }

    /// Blocker 1 of the Task 7 review, between two plain connections: the `OnOpen` event the
    /// server writes on a connection whose server end is another connection's client end is
    /// not answered, and a `GetStatus` read back ends after its reply's `BAD_MESSAGE`.
    #[test]
    fn plain_connections_joined_never_loop() {
        let mut on_open = vec![0u8; 64];
        let n = OnOpen {
            status: OK,
            kind: kind::SERVICE,
        }
        .encode(&mut on_open)
        .unwrap();
        on_open.truncate(n);
        assert_eq!(exchange(on_open, 100), 0);
        let mut refused = vec![0u8; 64];
        let n = OnOpen {
            status: UNSUPPORTED,
            kind: 0,
        }
        .encode(&mut refused)
        .unwrap();
        refused.truncate(n);
        assert_eq!(exchange(refused, 100), 0);
        let mut get = vec![0u8; 64];
        let n = GetStatus.encode(&mut get).unwrap();
        get.truncate(n);
        set_txid(&mut get, 9).unwrap();
        // The status reply, then `BAD_MESSAGE` (a reply is no `GetStatus`), then nothing.
        assert_eq!(exchange(get, 100), 2);
    }
}
