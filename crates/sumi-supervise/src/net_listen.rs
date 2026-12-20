//! A service's listen grants from its configuration (phase 11 networking spec §5.4, milestone 2
//! decision 5, invariant NET4): what `init` asks `netd` for on `/admin/net` for a node with
//! `net_listen`, how it judges each answer, and the one message that hands the grants over.
//! Host-tested here; `sumi-rt`'s `supervise` makes the calls, `sumi-net`'s `listen_grants` is
//! the child's side.
//!
//! **The flow.** A grant names the child's app, which is the id of the child's new job, and no
//! system call gives a job's id from its handle: the app is readable only through
//! `process_info(job, pid)` once the child is spawned. So for a node with `net_listen`, `init`:
//! 1. before the spawn, creates a channel and passes one end as the start handle
//!    [`NET_LISTEN_HANDLE`] (exactly one, whatever the number of ports);
//! 2. after the spawn, reads the child's app, opens `/admin/net` (once, kept), and sends one
//!    [`Grant`] `{ Listen { proto, port }, app }` per `net_listen` item, in the order written
//!    ([`grant_requests`]); each answer is judged by [`after_grant`];
//! 3. writes every grant handle to its end as **one** message ([`encode_grants`]), in config
//!    order, and closes its end.
//!
//! The whole of step 2 waits at most [`GRANT_WAIT_NS`]. A step that fails, or a wait that runs
//! out, fails the start: `init` kills the child's job, and the restart policy applies (a
//! listening service never runs without its port). A restart is a new job and a new app, so
//! it gets fresh grants; the old grant connections die with the old job's handles.

use alloc::vec::Vec;

use sumi_abi::{Error, MSG_MAX_HANDLES};
use sumi_config::{NET_LISTEN_MAX, Node};
use sumi_proto::header::HEADER_LEN;
use sumi_proto::net::{Action, Grant};
use sumi_proto::{BAD_MESSAGE, OK, Status, from_error};

/// The name of the start handle carrying a service's listen grants: the child's end of a
/// channel on which `init` writes one message ([`encode_grants`]).
pub const NET_LISTEN_HANDLE: &str = "net_listen";

/// The longest encoded [`Grant`] for a listen action: the header, the action's tag, the
/// protocol, the port and the app.
pub const LISTEN_GRANT_LEN: usize = HEADER_LEN + 1 + 1 + 2 + 8;

/// How long `init` waits for a service's grants, from its spawn: opening `/admin/net` and the
/// answers to every `Grant` together (as `sumi-rt`'s `STORAGE_WAIT_NS` bounds the storage
/// steps). 10 s: `netd`, a second-stage service started earlier, answers at once once it
/// serves; past the bound something is wrong and the start fails.
pub const GRANT_WAIT_NS: u64 = 10_000_000_000;

/// The length of the grants message: one byte, the number of grants.
pub const GRANTS_MESSAGE_LEN: usize = 1;

// The message's handles fit one channel message.
const _: () = assert!(NET_LISTEN_MAX <= MSG_MAX_HANDLES && NET_LISTEN_MAX <= u8::MAX as usize);

/// The encoded listen [`Grant`]s for `node`'s `net_listen`, for the child's `app`: exactly one
/// per item, in the order written (header `txid` 0, which the sender sets); none for a node
/// without `net_listen`. `Err` only if a grant does not encode (it always does: a listen
/// action has no variable part).
pub fn grant_requests(node: &Node, app: u64) -> Result<Vec<Vec<u8>>, Status> {
    node.net_listen
        .iter()
        .map(|&(proto, port)| {
            let mut buf = [0u8; LISTEN_GRANT_LEN];
            let grant = Grant {
                action: Action::Listen { proto, port },
                app,
            };
            let n = grant.encode(&mut buf)?;
            Ok(buf[..n].to_vec())
        })
        .collect()
}

/// `netd`'s answer to one listen grant request: its header's status and how many handles came
/// with it. `Ok` only for `OK` with exactly [`Grant::REPLY_HANDLES`] handle (the grant
/// channel); any other status is the answer, and `OK` with another count is `BAD_MESSAGE`
/// (the caller closes whatever came).
pub fn grant_reply(status: Status, handles: usize) -> Result<(), Status> {
    match status {
        OK if handles == Grant::REPLY_HANDLES => Ok(()),
        OK => Err(BAD_MESSAGE),
        status => Err(status),
    }
}

/// What `init` does after one `Grant` on its kept `/admin/net` connection ([`after_grant`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GrantNext {
    /// The grant came: on to the next item.
    Done,
    /// The kept connection's server is gone (`netd` restarted since it was opened): close it,
    /// open `/admin/net` again and ask again, once per start.
    Reopen,
    /// The start fails with this status: the child's job is killed and the restart policy
    /// applies.
    Fail(Status),
}

/// Judges one `Grant`: `answer` is the reply's status and handle count ([`grant_reply`]), or
/// the status of a send or wait that failed (`PEER_CLOSED`, `TIMED_OUT` at the deadline).
/// `reopened`: the connection was opened during this start already (fresh, or reopened once),
/// so a gone server is a failure, not a stale connection. A refused grant (`BUSY`, `INVALID`,
/// `ACCESS_DENIED`, ...), a malformed reply and a wait that ran out all fail the start.
pub fn after_grant(answer: Result<(Status, usize), Status>, reopened: bool) -> GrantNext {
    match answer {
        Ok((status, handles)) => match grant_reply(status, handles) {
            Ok(()) => GrantNext::Done,
            Err(status) => GrantNext::Fail(status),
        },
        Err(status) if status == from_error(Error::PeerClosed) && !reopened => GrantNext::Reopen,
        Err(status) => GrantNext::Fail(status),
    }
}

/// The message on a service's [`NET_LISTEN_HANDLE`] channel that carries `count` grants:
/// [`GRANTS_MESSAGE_LEN`] byte, the count, sent with exactly `count` handles, the grants in
/// config order. `BAD_MESSAGE` for no grants (a node without `net_listen` gets no channel) or
/// more than [`NET_LISTEN_MAX`].
pub fn encode_grants(count: usize) -> Result<[u8; GRANTS_MESSAGE_LEN], Status> {
    match u8::try_from(count) {
        Ok(n) if (1..=NET_LISTEN_MAX).contains(&count) => Ok([n]),
        _ => Err(BAD_MESSAGE),
    }
}

/// How many grants a message on the [`NET_LISTEN_HANDLE`] channel carries, from its bytes and
/// the number of handles that came with it: the count, if the bytes are exactly
/// [`encode_grants`]'s and the handles match it; `BAD_MESSAGE` otherwise (the reader closes
/// whatever came).
pub fn decode_grants(bytes: &[u8], handles: usize) -> Result<usize, Status> {
    match bytes {
        &[n] if usize::from(n) == handles && (1..=NET_LISTEN_MAX).contains(&handles) => Ok(handles),
        _ => Err(BAD_MESSAGE),
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use sumi_config::Proto;
    use sumi_proto::header::Header;
    use sumi_proto::net::GRANT;
    use sumi_proto::{BUSY, UNAVAILABLE};

    use super::*;

    fn node(net_listen: &[(Proto, u16)]) -> Node {
        Node {
            name: "svc".into(),
            net_listen: net_listen.to_vec(),
            ..Node::default()
        }
    }

    /// The grant request is encoded exactly once per configured port, with the child's app id,
    /// in order.
    #[test]
    fn one_grant_request_per_port_in_order() {
        let items = [(Proto::Tcp, 22), (Proto::Udp, 53), (Proto::Tcp, 7070)];
        let requests = grant_requests(&node(&items), 0x1234_5678_9abc).unwrap();
        assert_eq!(requests.len(), items.len());
        for (request, &(proto, port)) in requests.iter().zip(&items) {
            let header = Header::decode(request).unwrap();
            assert_eq!(header.ordinal, GRANT);
            assert_eq!(header.txid, 0);
            assert!(request.len() <= LISTEN_GRANT_LEN);
            assert_eq!(
                Grant::decode(request).unwrap(),
                Grant {
                    action: Action::Listen { proto, port },
                    app: 0x1234_5678_9abc,
                }
            );
        }
        assert!(grant_requests(&node(&[]), 7).unwrap().is_empty());
        // Another app: the same actions, that app.
        let again = grant_requests(&node(&items), 9).unwrap();
        assert!(again.iter().all(|r| Grant::decode(r).unwrap().app == 9));
    }

    #[test]
    fn a_grant_reply_is_ok_with_one_handle_only() {
        assert_eq!(grant_reply(OK, 1), Ok(()));
        assert_eq!(grant_reply(OK, 0), Err(BAD_MESSAGE));
        assert_eq!(grant_reply(OK, 2), Err(BAD_MESSAGE));
        assert_eq!(grant_reply(BUSY, 0), Err(BUSY));
        assert_eq!(grant_reply(UNAVAILABLE, 1), Err(UNAVAILABLE));
    }

    #[test]
    fn requests_fit_the_buffer() {
        let items = vec![(Proto::Udp, 65535); 1];
        let r = grant_requests(&node(&items), u64::MAX).unwrap();
        assert_eq!(r[0].len(), LISTEN_GRANT_LEN);
    }

    /// A refused or absent grant fails the start; a gone server is asked again once, on a
    /// connection opened again, and only if the kept one was opened before this start.
    #[test]
    fn a_refused_or_absent_grant_fails_the_start() {
        let gone = from_error(Error::PeerClosed);
        let late = from_error(Error::TimedOut);
        let denied = from_error(Error::AccessDenied);
        assert_eq!(after_grant(Ok((OK, 1)), false), GrantNext::Done);
        assert_eq!(after_grant(Ok((OK, 1)), true), GrantNext::Done);
        assert_eq!(
            after_grant(Ok((OK, 0)), false),
            GrantNext::Fail(BAD_MESSAGE)
        );
        assert_eq!(after_grant(Ok((OK, 2)), true), GrantNext::Fail(BAD_MESSAGE));
        assert_eq!(after_grant(Ok((BUSY, 0)), false), GrantNext::Fail(BUSY));
        assert_eq!(after_grant(Ok((denied, 0)), false), GrantNext::Fail(denied));
        assert_eq!(after_grant(Ok((gone, 0)), false), GrantNext::Fail(gone));
        assert_eq!(after_grant(Err(gone), false), GrantNext::Reopen);
        assert_eq!(after_grant(Err(gone), true), GrantNext::Fail(gone));
        assert_eq!(after_grant(Err(late), false), GrantNext::Fail(late));
        assert_eq!(after_grant(Err(late), true), GrantNext::Fail(late));
    }

    /// The grants message: one byte, the count, with exactly that many handles; none and more
    /// than the most a `net_listen` lists are refused both ways.
    #[test]
    fn grants_message_round_trips() {
        for count in 1..=NET_LISTEN_MAX {
            let bytes = encode_grants(count).unwrap();
            assert_eq!(bytes.len(), GRANTS_MESSAGE_LEN);
            assert_eq!(decode_grants(&bytes, count), Ok(count));
            // The handles must match the count.
            assert_eq!(decode_grants(&bytes, count - 1), Err(BAD_MESSAGE));
            assert_eq!(decode_grants(&bytes, count + 1), Err(BAD_MESSAGE));
        }
        assert_eq!(encode_grants(0), Err(BAD_MESSAGE));
        assert_eq!(encode_grants(NET_LISTEN_MAX + 1), Err(BAD_MESSAGE));
        assert_eq!(encode_grants(256), Err(BAD_MESSAGE));
        assert_eq!(decode_grants(&[0], 0), Err(BAD_MESSAGE));
        let nine = u8::try_from(NET_LISTEN_MAX + 1).unwrap();
        assert_eq!(decode_grants(&[nine], NET_LISTEN_MAX + 1), Err(BAD_MESSAGE));
        assert_eq!(decode_grants(&[], 0), Err(BAD_MESSAGE));
        assert_eq!(decode_grants(&[1, 0], 1), Err(BAD_MESSAGE));
        assert_eq!(decode_grants(&[2, 0], 2), Err(BAD_MESSAGE));
    }

    /// `sumi-net`'s child side reads exactly what [`encode_grants`] writes, with the same most.
    #[test]
    fn the_child_side_agrees() {
        assert_eq!(sumi_net::LISTEN_GRANTS_MAX, NET_LISTEN_MAX);
        assert_eq!(sumi_net::LISTEN_GRANTS_HANDLE, NET_LISTEN_HANDLE);
        for count in 0..=NET_LISTEN_MAX + 1 {
            let ours = encode_grants(count).ok();
            match ours {
                Some(bytes) => {
                    assert_eq!(sumi_net::decode_listen_grants(&bytes, count), Ok(count));
                }
                None => {
                    let n = u8::try_from(count).unwrap();
                    assert!(sumi_net::decode_listen_grants(&[n], count).is_err());
                }
            }
        }
    }
}
