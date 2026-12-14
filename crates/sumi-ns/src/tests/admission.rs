//! Host tests of the serving helper's open admission ([`Admission`], spec §10.2, §11.2): the
//! `on_behalf_of` trust gate, which app counts, and the per-app cap (hardening §4.6); and the
//! node connections whose `on_behalf_of` is trusted too (plan 7d Task 1: [`trusted`],
//! [`node_publication`]). The fixture's `stamp(pid)` puts each pid in an app of its own (the
//! app id is the pid); `stamp_in` puts several in one.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::vec;
use std::vec::Vec;

use sumi_abi::{Error, Stamp};
use sumi_proto::dir::{self, NODE, Open};
use sumi_proto::header::HEADER_LEN;
use sumi_proto::{BAD_MESSAGE, BAD_PATH, NOT_FOUND, Status, from_error, kind};

use crate::CONNECTIONS_PER_APP;
use crate::admission::{Admission, is_trusted_node, node_publication, serve_failure, trusted};
use crate::server::{Next, Op};

use super::handler::{open_msg, open_msg_mode, stamp, stamp_in};

const NSD: u64 = 10;
const CLIENT: u64 = 20;
const FORGED: u64 = 4242;

/// Admits `msg` (one handle) as `stamp`, accepting whatever passes as a file; what the handler
/// saw of `on_behalf_of` (`None` if it was not asked). `on_behalf_of` is trusted where it came
/// (`on_outgoing`), as on `outgoing` itself.
fn admit(
    a: &mut Admission,
    msg: &[u8],
    on_outgoing: bool,
    stamp: &Stamp,
) -> (Result<u64, Status>, Option<Option<u64>>) {
    admit_trusting(a, msg, on_outgoing, on_outgoing, stamp)
}

/// [`admit`] with `on_behalf_of` trusted or not apart from where the open came.
fn admit_trusting(
    a: &mut Admission,
    msg: &[u8],
    on_outgoing: bool,
    trusted: bool,
    stamp: &Stamp,
) -> (Result<u64, Status>, Option<Option<u64>>) {
    let seen = Cell::new(None);
    let result = a.open(msg, 1, on_outgoing, trusted, stamp, |open| {
        seen.set(Some(open.on_behalf_of.map(|s| s.pid)));
        Ok(kind::FILE)
    });
    (result.map(|(open, _)| open.app), seen.get())
}

#[test]
fn an_admitted_open_keeps_its_mode() {
    let mut a = Admission::new();
    let msg = open_msg_mode(dir::CREATE | dir::WRITE, 0o600, "new", None);
    let seen = Cell::new(0);
    let result = a.open(&msg, 1, false, false, &stamp(CLIENT), |open| {
        seen.set(open.mode);
        Ok(kind::FILE)
    });
    assert_eq!(result.map(|(open, _)| open.mode), Ok(0o600));
    assert_eq!(seen.get(), 0o600);
}

#[test]
fn an_open_on_outgoing_passes_the_stamp_nsd_forwarded() {
    let mut a = Admission::new();
    let msg = open_msg(0, "hello", Some(stamp(33)));
    let (pid, seen) = admit(&mut a, &msg, true, &stamp(NSD));
    assert_eq!(pid, Ok(33));
    assert_eq!(seen, Some(Some(33)));
    assert_eq!((a.count(33), a.count(NSD)), (1, 0));
    // An open on outgoing without one counts for its sender.
    let (pid, seen) = admit(&mut a, &open_msg(0, "hello", None), true, &stamp(NSD));
    assert_eq!((pid, seen), (Ok(NSD), Some(None)));
}

#[test]
fn a_forged_on_behalf_of_on_an_accepted_connection_is_dropped() {
    let mut a = Admission::new();
    let msg = open_msg(0, "hello", Some(stamp(FORGED)));
    let (pid, seen) = admit(&mut a, &msg, false, &stamp(CLIENT));
    assert_eq!(pid, Ok(CLIENT));
    assert_eq!(seen, Some(None));
    assert_eq!((a.count(CLIENT), a.count(FORGED)), (1, 0));
}

/// Review fix round 1: a node connection is for binding (spec §10.4, §11), and only the
/// supervisor holding a service's `outgoing` may ask for one there. On an accepted connection
/// any client could, so a `NODE` open is `ACCESS_DENIED` before the handler is asked and
/// counts for nothing.
#[test]
fn a_node_open_is_admitted_only_on_outgoing() {
    let mut a = Admission::new();
    let msg = open_msg(NODE, "kbd", None);
    let asked = Cell::new(false);
    let result = a.open(&msg, 1, false, false, &stamp(CLIENT), |_| {
        asked.set(true);
        Ok(kind::DIR)
    });
    assert_eq!(result.err(), Some(from_error(Error::AccessDenied)));
    assert!(!asked.get());
    assert_eq!(a.count(CLIENT), 0);
    // Also with a forged on_behalf_of and with an empty path (a node connection's own node).
    for msg in [
        open_msg(NODE, "kbd", Some(stamp(NSD))),
        open_msg(NODE, "", None),
    ] {
        let (result, seen) = admit(&mut a, &msg, false, &stamp(CLIENT));
        assert_eq!(result, Err(from_error(Error::AccessDenied)));
        assert_eq!(seen, None);
    }
    // On outgoing the handler sees it, flags and all.
    let flags = Cell::new(None);
    let result = a.open(&msg, 1, true, true, &stamp(NSD), |open| {
        flags.set(Some(open.flags));
        Ok(kind::DIR)
    });
    assert_eq!(result.map(|(open, k)| (open.app, k)), Ok((NSD, kind::DIR)));
    assert_eq!(flags.get(), Some(NODE));
    // A plain open on an accepted connection still passes.
    assert_eq!(
        admit(&mut a, &open_msg(0, "kbd", None), false, &stamp(CLIENT)).0,
        Ok(CLIENT)
    );
}

/// Plan 7d Task 1 (ruling K1): whether `on_behalf_of` is trusted is the caller's flag, apart
/// from where the open came. Trusted, the handler sees it and it counts for its app; not
/// trusted, it is dropped and the stamp's app counts. `NODE` still needs `outgoing` itself:
/// trust on a node connection does not let that connection open another node.
#[test]
fn admission_trusts_given_flag() {
    let mut a = Admission::new();
    let forwarded = open_msg(0, "", Some(stamp(33)));
    // On a node connection nsd alone holds: trusted, not `outgoing`.
    let (app, seen) = admit_trusting(&mut a, &forwarded, false, true, &stamp(NSD));
    assert_eq!((app, seen), (Ok(33), Some(Some(33))));
    assert_eq!((a.count(33), a.count(NSD)), (1, 0));
    // The same open on a connection that is not trusted.
    let (app, seen) = admit_trusting(&mut a, &forwarded, false, false, &stamp(CLIENT));
    assert_eq!((app, seen), (Ok(CLIENT), Some(None)));
    assert_eq!((a.count(33), a.count(CLIENT)), (1, 1));
    // `outgoing` with the flag off drops it too (the flag decides, not the place).
    let (app, seen) = admit_trusting(&mut a, &forwarded, true, false, &stamp(NSD));
    assert_eq!((app, seen), (Ok(NSD), Some(None)));
    // A `NODE` open on a trusted node connection is still refused before the handler.
    for msg in [
        open_msg(NODE, "admin", Some(stamp(33))),
        open_msg(NODE, "", None),
    ] {
        let (result, seen) = admit_trusting(&mut a, &msg, false, true, &stamp(NSD));
        assert_eq!((result, seen), (Err(from_error(Error::AccessDenied)), None));
    }
    assert_eq!((a.count(33), a.count(NSD)), (1, 1));
}

/// A connection accepted from a `NODE` open that arrived on `outgoing` is a node connection
/// whose other end only `nsd` holds: `on_behalf_of` on the opens it carries is trusted, as on
/// `outgoing` itself.
#[test]
fn node_conn_from_outgoing_trusted() {
    let mut nodes = BTreeSet::new();
    assert!(is_trusted_node(None, NODE));
    nodes.insert(5);
    assert!(trusted(Some(5), &nodes));
    assert!(trusted(None, &nodes));
    // Once it closes, its key is no longer one.
    nodes.remove(&5);
    assert!(!trusted(Some(5), &nodes));
}

/// A `NODE` open that came on a connection the service accepted (never admitted, N4; and if
/// it were, not from `outgoing`) makes no trusted connection, nor does one on a node
/// connection.
#[test]
fn node_conn_from_client_not_trusted() {
    let mut nodes = BTreeSet::new();
    nodes.insert(5);
    assert!(!is_trusted_node(Some(7), NODE));
    assert!(!is_trusted_node(Some(5), NODE));
    assert!(!trusted(Some(7), &nodes));
    assert!(!trusted(Some(6), &nodes));
}

/// A plain open on `outgoing` (a service's own path) makes an ordinary connection: anyone the
/// namespace lets open the path holds its client end, so it is not trusted.
#[test]
fn plain_conn_not_trusted() {
    let nodes = BTreeSet::new();
    assert!(!is_trusted_node(None, 0));
    assert!(!is_trusted_node(Some(7), 0));
    assert!(!trusted(Some(8), &nodes));
}

/// The supervisor's half of the trust (`supervise::publish_node`): the `NODE` open it writes
/// on the service's `outgoing` carries the new connection's server end and nothing else, and
/// the client end goes only in the bind to `nsd`, so nobody but `nsd` keeps it.
#[test]
fn publish_node_moves_client() {
    const CLIENT_END: u64 = 101;
    const SERVER_END: u64 = 202;
    let p = node_publication("admin", CLIENT_END, SERVER_END).unwrap();
    assert_eq!(p.open_handles, [SERVER_END]);
    assert_eq!(p.bind_handles, [CLIENT_END]);
    assert!(!p.open_handles.contains(&CLIENT_END));
    assert!(!p.bind_handles.contains(&SERVER_END));
    let open = Open::decode(&p.open).unwrap();
    assert_eq!(
        (open.flags, open.path, open.on_behalf_of),
        (NODE, "admin", None)
    );
    // A name no open can carry is an error, and the caller keeps both ends to close.
    let long = "x".repeat(70_000);
    assert!(node_publication(&long, CLIENT_END, SERVER_END).is_err());
}

#[test]
fn the_per_app_cap_refuses_the_65th() {
    let mut a = Admission::new();
    let msg = open_msg(0, "hello", Some(stamp(33)));
    for _ in 0..CONNECTIONS_PER_APP {
        assert_eq!(admit(&mut a, &msg, true, &stamp(NSD)).0, Ok(33));
    }
    // The 65th is refused before the handler is asked.
    let (app, seen) = admit(&mut a, &msg, true, &stamp(NSD));
    assert_eq!((app, seen), (Err(from_error(Error::NoMemory)), None));
    // Others are not affected.
    assert_eq!(admit(&mut a, &msg, false, &stamp(CLIENT)).0, Ok(CLIENT));
    // A connection that closes (or whose OnOpen could not be written) makes room.
    a.closed(33);
    assert_eq!(a.count(33), CONNECTIONS_PER_APP - 1);
    assert_eq!(admit(&mut a, &msg, true, &stamp(NSD)).0, Ok(33));
}

/// A service may allow more than [`CONNECTIONS_PER_APP`] (phase 10 stage 3, item 7: `kurafsd`
/// allows 256): 256 opens of one app are admitted, the 257th is refused with the cap's status
/// before the handler is asked, and another app is still admitted.
#[test]
fn a_cap_of_256() {
    let mut a = Admission::with_cap(256);
    let msg = open_msg(0, "note", Some(stamp(33)));
    for _ in 0..256 {
        assert_eq!(admit(&mut a, &msg, true, &stamp(NSD)).0, Ok(33));
    }
    assert_eq!(a.count(33), 256);
    let (app, seen) = admit(&mut a, &msg, true, &stamp(NSD));
    assert_eq!((app, seen), (Err(from_error(Error::NoMemory)), None));
    assert_eq!(admit(&mut a, &msg, false, &stamp(CLIENT)).0, Ok(CLIENT));
}

/// `Admission::new` keeps [`CONNECTIONS_PER_APP`] (64): `ramfsd` and every other service are
/// unchanged.
#[test]
fn new_keeps_64() {
    for mut a in [Admission::new(), Admission::default()] {
        let msg = open_msg(0, "hello", None);
        for _ in 0..64 {
            assert_eq!(admit(&mut a, &msg, false, &stamp(CLIENT)).0, Ok(CLIENT));
        }
        let refused = admit(&mut a, &msg, false, &stamp(CLIENT)).0;
        assert_eq!(refused, Err(from_error(Error::NoMemory)));
        assert_eq!(a.count(CLIENT), CONNECTIONS_PER_APP);
    }
}

/// Hardening §4.6: the allowance is the app's, not each process's. Two processes of app 7
/// share 64 connections, whichever sends the 65th, and whether they open on an accepted
/// connection or `nsd` forwards for them on `outgoing`; app 8 is not affected.
#[test]
fn one_app_gets_one_allowance() {
    let mut a = Admission::new();
    let plain = open_msg(0, "hello", None);
    for i in 0..CONNECTIONS_PER_APP as u64 {
        let pid = 10 + i % 2;
        assert_eq!(admit(&mut a, &plain, false, &stamp_in(pid, 7)).0, Ok(7));
    }
    assert_eq!(a.count(7), CONNECTIONS_PER_APP);
    let no_memory = Err(from_error(Error::NoMemory));
    for pid in [10, 11] {
        assert_eq!(
            admit(&mut a, &plain, false, &stamp_in(pid, 7)),
            (no_memory, None)
        );
        let forwarded = open_msg(0, "hello", Some(stamp_in(pid, 7)));
        assert_eq!(
            admit(&mut a, &forwarded, true, &stamp(NSD)),
            (no_memory, None)
        );
    }
    // Another app has its own allowance.
    assert_eq!(admit(&mut a, &plain, false, &stamp_in(12, 8)).0, Ok(8));
    assert_eq!(admit(&mut a, &plain, false, &stamp_in(10, 8)).0, Ok(8));
    assert_eq!((a.count(7), a.count(8)), (CONNECTIONS_PER_APP, 2));
    // A connection of either process closing makes room for both.
    a.closed(7);
    assert_eq!(admit(&mut a, &plain, false, &stamp_in(11, 7)).0, Ok(7));
    assert_eq!(
        admit(&mut a, &plain, false, &stamp_in(10, 7)),
        (no_memory, None)
    );
}

/// A connection the service hands out itself ([`Admission::adopt`]) counts for its app like an
/// admitted open, up to the same cap, and is given back the same way.
#[test]
fn adopted_connections_share_the_allowance() {
    let mut a = Admission::new();
    let plain = open_msg(0, "hello", None);
    for _ in 0..CONNECTIONS_PER_APP - 1 {
        assert!(a.adopt(7));
    }
    assert_eq!(admit(&mut a, &plain, false, &stamp_in(10, 7)).0, Ok(7));
    assert!(!a.adopt(7));
    assert_eq!(a.count(7), CONNECTIONS_PER_APP);
    assert!(a.adopt(8));
    a.closed(7);
    assert!(a.adopt(7));
    assert!(!a.adopt(7));
}

#[test]
fn a_refused_open_counts_for_nothing() {
    let mut a = Admission::new();
    let msg = open_msg(0, "nothing", None);
    for _ in 0..2 * CONNECTIONS_PER_APP {
        let result = a.open(&msg, 1, false, false, &stamp(CLIENT), |_| Err(NOT_FOUND));
        assert_eq!(result.err(), Some(NOT_FOUND));
    }
    assert_eq!(a.count(CLIENT), 0);
    // Malformed opens: bad paths, bad bytes, the wrong number of handles.
    let mut unknown_flag = open_msg(0, "a", None);
    unknown_flag[HEADER_LEN] = 0x80;
    let bad: Vec<(Vec<u8>, usize, Status)> = vec![
        (open_msg(0, "/abs", None), 1, BAD_PATH),
        (open_msg(0, "a/../b", None), 1, BAD_PATH),
        (open_msg(0, "a//b", None), 1, BAD_PATH),
        (unknown_flag, 1, BAD_MESSAGE),
        (open_msg(0, "a", None)[..10].to_vec(), 1, BAD_MESSAGE),
        (open_msg(0, "a", None), 2, BAD_MESSAGE),
    ];
    for (msg, handles, want) in bad {
        let asked = Cell::new(false);
        let result = a.open(&msg, handles, true, true, &stamp(CLIENT), |_| {
            asked.set(true);
            Ok(kind::FILE)
        });
        assert_eq!(result.err(), Some(want), "{msg:02x?}");
        assert!(!asked.get());
    }
    assert_eq!(a.count(CLIENT), 0);
}

/// Carried item 6: only `PEER_CLOSED` ends `outgoing`; the service's own trouble stalls a
/// channel (never closes it); a client that cannot take its reply is shed.
#[test]
fn serve_failures() {
    let errors = [
        Error::NoMemory,
        Error::Invalid,
        Error::BadHandle,
        Error::AccessDenied,
        Error::ShouldWait,
        Error::TimedOut,
        Error::PeerClosed,
    ];
    for op in [Op::Read, Op::Write, Op::Watch] {
        for e in errors {
            let outgoing = serve_failure(op, true, e);
            if e == Error::PeerClosed {
                assert_eq!(outgoing, Next::Shed, "{op:?} {e:?}");
            } else {
                assert_ne!(outgoing, Next::Shed, "outgoing closed on {op:?} {e:?}");
            }
        }
    }
    assert_eq!(serve_failure(Op::Read, true, Error::NoMemory), Next::Stall);
    assert_eq!(serve_failure(Op::Read, false, Error::NoMemory), Next::Stall);
    assert_eq!(
        serve_failure(Op::Watch, false, Error::NoMemory),
        Next::Stall
    );
    assert_eq!(
        serve_failure(Op::Read, false, Error::ShouldWait),
        Next::Carry
    );
    assert_eq!(
        serve_failure(Op::Read, false, Error::PeerClosed),
        Next::Shed
    );
    assert_eq!(
        serve_failure(Op::Write, false, Error::ShouldWait),
        Next::Shed
    );
    assert_eq!(serve_failure(Op::Write, false, Error::NoMemory), Next::Shed);
}
