//! A service's listen grants from its configuration (phase 11 networking spec §5.4, milestone 2
//! decision 5, invariant NET4): what `init` asks `netd` for on `/admin/net` for a node with
//! `net_listen`, how it judges each answer, and the start handles the grants go in.
//! Host-tested here; `sumi-rt`'s `supervise` makes the calls.
//!
//! **The flow.** A grant names the child's app, which is the id of the job made for it with
//! `JOB_NEW_APP` (its held job's, for a `keep_reserve` node); the kernel's `handle_info` tells
//! that id from the job handle (invariant H9). So for a node with `net_listen`, `init`, after
//! it made the child's job and before it spawns anything there:
//! 1. reads the app id with `handle_info(job).id`;
//! 2. opens `/admin/net` (once, kept), and sends one [`Grant`] `{ Listen { proto, port }, app }`
//!    per `net_listen` item, in the order written ([`grant_requests`]); each answer is judged
//!    by [`after_grant`];
//! 3. passes the grant channels as start handles named [`net_listen_name`]`(0)`, `(1)`, ...
//!    (`net_listen`, `net_listen:1`, ...), in config order.
//!
//! Step 2 waits at most [`GRANT_WAIT_NS`]. A step that fails, or a wait that runs out, fails
//! the start before the spawn: what was received is closed, nothing runs, and the restart
//! policy applies (a listening service never runs without its port). After a send or wait
//! that failed, the kept connection is closed too ([`keep_connection`]), so a reply that comes
//! late never waits on it (a reply to an earlier `txid` is dropped and its handles closed by
//! `sumi-rt`'s `wait_reply_with` in any case).
//!
//! Every start asks again, so a restart gets fresh grants: for a node without `keep_reserve`
//! for a new job and so a new app; for a `keep_reserve` node for the same app (the held job's),
//! as a new instance job below it. The old grant channels close with the old instance's
//! handles when it ends.
//!
//! The grants live only as long as `netd`'s ends of them: if `netd` restarts, a running
//! service's grants die with it (its listening sockets with them) and nothing grants them
//! again until the service itself restarts. So a listening service exits with a nonzero code
//! when its grant's other end closes (ruling R6 of 21 December 2026): it adds each grant to
//! its port with `SIG_PEER_CLOSED` (`sumi_net::grant_gone` tells it without waiting), and its
//! restart policy (`on-crash` or `always`) starts it again, so this module's flow asks for
//! fresh grants. `init` never re-grants a running service; `init` restarting the services that
//! depend on a restarted one is a later design talk.
//!
//! (Replaced on 2026-12-20, by the owner's ruling that added `handle_info`: the first build
//! read the app with `process_info` after the spawn and wrote every grant on one start
//! channel as one message, killing the child if that failed.)

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use sumi_abi::{Error, SPAWN_NAME_MAX};
use sumi_config::{NET_LISTEN_MAX, Node};
use sumi_proto::header::HEADER_LEN;
use sumi_proto::net::{Action, Grant};
use sumi_proto::{BAD_MESSAGE, OK, Status, from_error};

/// The name of a service's first listen grant's start handle; later ones are
/// [`net_listen_name`]'s.
pub const NET_LISTEN_HANDLE: &str = "net_listen";

/// The name of the start handle that carries the listen grant for item `i` (from 0) of a
/// node's `net_listen`: [`NET_LISTEN_HANDLE`] for the first, `net_listen:1`, `net_listen:2`,
/// ... for the rest, so a service with one port finds it under the plain name.
pub fn net_listen_name(i: usize) -> String {
    if i == 0 {
        String::from(NET_LISTEN_HANDLE)
    } else {
        format!("{NET_LISTEN_HANDLE}:{i}")
    }
}

/// The longest encoded [`Grant`] for a listen action: the header, the action's tag, the
/// protocol, the port and the app.
pub const LISTEN_GRANT_LEN: usize = HEADER_LEN + 1 + 1 + 2 + 8;

/// How long `init` waits for a service's grants, before its spawn: opening `/admin/net` and
/// the answers to every `Grant` together (as `sumi-rt`'s `STORAGE_WAIT_NS` bounds the storage
/// steps). 10 s: `netd`, a second-stage service started earlier, answers at once once it
/// serves; past the bound something is wrong and the start fails.
pub const GRANT_WAIT_NS: u64 = 10_000_000_000;

// The longest name, `net_listen:7`, fits a start handle's name.
const _: () =
    assert!(NET_LISTEN_HANDLE.len() + ":7".len() <= SPAWN_NAME_MAX && NET_LISTEN_MAX <= 10);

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
    /// The start fails with this status: nothing is spawned, what was received is closed, and
    /// the restart policy applies.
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

/// Whether `init` keeps its `/admin/net` connection after one `Grant`'s `answer` (as for
/// [`after_grant`]): only when a reply came, refusal or not. After a send or wait that failed
/// (`PEER_CLOSED`, `TIMED_OUT` at the deadline, ...) it is closed, and the next start opens it
/// again: a reply still on its way never waits there.
pub fn keep_connection(answer: Result<(Status, usize), Status>) -> bool {
    answer.is_ok()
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

    /// Only a reply keeps the connection: after a send or wait that failed (a wait that ran
    /// out included) it is closed, so a late reply never waits on it for the next start.
    #[test]
    fn only_a_reply_keeps_the_connection() {
        assert!(keep_connection(Ok((OK, 1))));
        assert!(keep_connection(Ok((BUSY, 0))));
        assert!(keep_connection(Ok((OK, 2))));
        assert!(!keep_connection(Err(from_error(Error::TimedOut))));
        assert!(!keep_connection(Err(from_error(Error::PeerClosed))));
        assert!(!keep_connection(Err(from_error(Error::NoMemory))));
    }

    /// The start handles' names, in config order: the plain name first, then `:1` to `:7`,
    /// all distinct and within a start handle name's length.
    #[test]
    fn grant_handles_are_named_in_order() {
        let names: Vec<String> = (0..NET_LISTEN_MAX).map(net_listen_name).collect();
        assert_eq!(
            names,
            [
                "net_listen",
                "net_listen:1",
                "net_listen:2",
                "net_listen:3",
                "net_listen:4",
                "net_listen:5",
                "net_listen:6",
                "net_listen:7"
            ]
        );
        assert!(names.iter().all(|n| n.len() <= SPAWN_NAME_MAX));
        assert_eq!(net_listen_name(0), NET_LISTEN_HANDLE);
        // `std::net` finds them.
        let found = |n: &String| sumi_proto::net::is_listen_grant_name(n.as_bytes());
        assert!(names.iter().all(found));
    }
}
