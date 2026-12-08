//! Host tests of the serving helper's open admission ([`Admission`], spec §10.2, §11.2): the
//! `on_behalf_of` trust gate, which app counts, and the per-app cap (hardening §4.6). The
//! fixture's `stamp(pid)` puts each pid in an app of its own (the app id is the pid);
//! `stamp_in` puts several in one.

use std::cell::Cell;
use std::vec;
use std::vec::Vec;

use sumi_abi::{Error, Stamp};
use sumi_proto::dir::NODE;
use sumi_proto::header::HEADER_LEN;
use sumi_proto::{BAD_MESSAGE, BAD_PATH, NOT_FOUND, Status, from_error, kind};

use crate::CONNECTIONS_PER_APP;
use crate::admission::{Admission, serve_failure};
use crate::server::{Next, Op};

use super::handler::{open_msg, stamp, stamp_in};

const NSD: u64 = 10;
const CLIENT: u64 = 20;
const FORGED: u64 = 4242;

/// Admits `msg` (one handle) as `stamp`, accepting whatever passes as a file; what the handler
/// saw of `on_behalf_of` (`None` if it was not asked).
fn admit(
    a: &mut Admission,
    msg: &[u8],
    on_outgoing: bool,
    stamp: &Stamp,
) -> (Result<u64, Status>, Option<Option<u64>>) {
    let seen = Cell::new(None);
    let result = a.open(msg, 1, on_outgoing, stamp, |open| {
        seen.set(Some(open.on_behalf_of.map(|s| s.pid)));
        Ok(kind::FILE)
    });
    (result.map(|(open, _)| open.app), seen.get())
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
    let result = a.open(&msg, 1, false, &stamp(CLIENT), |_| {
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
    let result = a.open(&msg, 1, true, &stamp(NSD), |open| {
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
        let result = a.open(&msg, 1, false, &stamp(CLIENT), |_| Err(NOT_FOUND));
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
        let result = a.open(&msg, handles, true, &stamp(CLIENT), |_| {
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
