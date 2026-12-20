//! The early storage answers (6J-5b): while the start runs only `StartupState` on a storage
//! connection is served (`Pending`); the published nodes and the storage connections' other
//! requests are held, and every connection taken and request held goes to the handler that
//! serves next, in order.

use std::collections::BTreeMap;

use sumi_abi::MAX_GROUPS;
use sumi_kurafs::sim::SimDisk;
use sumi_kurafs::{FormatOptions, Owner, Pool, VolumeKind};
use sumi_kurafs_serve::Fs;
use sumi_proto::dir::{CREATE, NODE, WRITE};
use sumi_proto::header::HEADER_LEN;
use sumi_proto::storage::{NoPoolClass, OpenStorage, StartupState, StopCause};

use super::*;
use crate::open::At;
use crate::report::Unmounted;

const NOW: u64 = 1_700_000_000_000_000_000;

fn args(from: Option<u64>, conn: u64, path: &str, flags: u32) -> OpenArgs<'_> {
    OpenArgs {
        from,
        conn,
        path,
        flags,
        mode: 0,
        on_behalf_of: None,
    }
}

fn startup_state() -> Vec<u8> {
    let mut buf = vec![0u8; HEADER_LEN];
    let n = StartupState.encode(&mut buf).unwrap();
    buf.truncate(n);
    buf
}

fn header(msg: &[u8]) -> Header {
    Header::decode(msg).unwrap()
}

/// `init`'s stamp on its storage connection's open.
fn init_stamp() -> Stamp {
    Stamp {
        pid: 1,
        app: 1,
        uid: 0,
        gid: 0,
        ngroups: 0,
        groups: [0; MAX_GROUPS],
    }
}

/// A start with the supervisor's publish opens (1 `sys`, 2 `bin`, 3 `home`, 4 `admin`, 5
/// `control`, 6 `storage`) and `init`'s storage connection 7 on the storage node.
fn published() -> Starting<u32> {
    let mut s = Starting::new(false);
    for (conn, name, got) in [
        (1, "sys", kind::DIR),
        (2, "bin", kind::DIR),
        (3, "home", kind::DIR),
        (4, "admin", kind::SERVICE),
        (5, "control", kind::SERVICE),
        (6, "storage", kind::SERVICE),
    ] {
        assert_eq!(s.open(&args(None, conn, name, NODE)), Ok(got), "{name}");
    }
    let stamp = init_stamp();
    let storage = OpenArgs {
        on_behalf_of: Some(&stamp),
        ..args(Some(6), 7, "", 0)
    };
    assert_eq!(s.open(&storage), Ok(kind::SERVICE));
    s
}

/// An `OpenStorage` request on a storage connection (the payload a test keeps for it: `tag`).
fn open_storage() -> Vec<u8> {
    let mut open = vec![0u8; 64];
    let n = OpenStorage { name: "accountd" }.encode(&mut open).unwrap();
    open.truncate(n);
    open
}

/// While starting, `StartupState` on a storage connection answers `Pending`; the published
/// nodes but the storage node are held (their opens wait in their channels), and a storage
/// connection's other requests are held, with every later one on it, so no client reaches a
/// volume, a file or a service's storage before the pool is open, and none is refused.
#[test]
fn a_start_answers_pending_and_holds_the_rest() {
    let mut s = published();
    let msg = startup_state();
    assert_eq!(
        s.request(7, &header(&msg), &msg, 0, || 0),
        Some(Answer::Report(StorageReport::Pending))
    );
    // A malformed one, or one with handles, is refused as with a pool.
    assert_eq!(
        s.request(7, &header(&msg), &msg, 1, || 0),
        Some(Answer::Status(sumi_proto::BAD_MESSAGE))
    );
    // The published nodes are held, the storage node and its connection are not.
    for conn in [1, 2, 3, 4, 5] {
        assert!(s.holds(conn), "{conn}");
    }
    for conn in [6, 7, 99] {
        assert!(!s.holds(conn), "{conn}");
    }
    // On a connection that is not a storage connection, nothing is served or held.
    for conn in [6, 99] {
        assert_eq!(
            s.request(conn, &header(&msg), &msg, 0, || 1),
            Some(Answer::Status(UNAVAILABLE)),
            "{conn}"
        );
    }
    // A service's storage is never opened while starting: the request is held, and so is
    // the report asked after it on the same connection (its order holds).
    let open = open_storage();
    assert_eq!(s.request(7, &header(&open), &open, 1, || 10), None);
    assert_eq!(s.request(7, &header(&msg), &msg, 0, || 11), None);
    // Opens that reach it below the storage node or a storage connection (only `init` could
    // send them) answer UNAVAILABLE; none comes below a held node.
    for (from, path, flags) in [(7, "", 0), (6, "x", 0), (7, "x", WRITE | CREATE)] {
        assert_eq!(
            s.open(&args(Some(from), 50, path, flags)),
            Err(UNAVAILABLE),
            "{from} {path:?}"
        );
    }
    // The storage connection opens read-only, as with a pool.
    assert!(s.open(&args(Some(6), 51, "", WRITE)).is_err());
    assert_eq!(s.open(&args(None, 52, "nothing", NODE)), Err(NOT_FOUND));
    assert_eq!(s.open(&args(None, 53, "sys", 0)), Err(NOT_FOUND));
    // Only accepted opens are recorded, in order; the held requests, in order.
    let (opens, held) = s.into_parts();
    assert_eq!(
        opens.iter().map(|o| o.conn).collect::<Vec<_>>(),
        [1, 2, 3, 4, 5, 6, 7]
    );
    assert_eq!(opens[6].on_behalf_of, Some(init_stamp()));
    assert_eq!(opens[6].from, Some(6));
    assert_eq!(held, [(7, 10), (7, 11)]);
}

/// At most `HELD_MAX` requests are held; one past that answers UNAVAILABLE (a start's storage
/// step asks again), and the ones held stay, in order.
#[test]
fn held_requests_are_bounded() {
    let mut s = published();
    let stamp = init_stamp();
    let second = OpenArgs {
        on_behalf_of: Some(&stamp),
        ..args(Some(6), 8, "", 0)
    };
    assert_eq!(s.open(&second), Ok(kind::SERVICE));
    let open = open_storage();
    for tag in 0..HELD_MAX as u32 {
        let conn = if tag % 2 == 0 { 7 } else { 8 };
        assert_eq!(s.request(conn, &header(&open), &open, 1, || tag), None);
    }
    assert_eq!(
        s.request(7, &header(&open), &open, 1, || 99),
        Some(Answer::Status(UNAVAILABLE))
    );
    // A report on a connection with nothing held is still answered at once.
    let third = OpenArgs {
        on_behalf_of: Some(&stamp),
        ..args(Some(6), 9, "", 0)
    };
    assert_eq!(s.open(&third), Ok(kind::SERVICE));
    let msg = startup_state();
    assert_eq!(
        s.request(9, &header(&msg), &msg, 0, || 99),
        Some(Answer::Report(StorageReport::Pending))
    );
    // One behind held requests, past the bound, answers UNAVAILABLE too.
    assert_eq!(
        s.request(7, &header(&msg), &msg, 0, || 99),
        Some(Answer::Status(UNAVAILABLE))
    );
    let (_, held) = s.into_parts();
    assert_eq!(
        held.iter().map(|(_, t)| *t).collect::<Vec<_>>(),
        (0..HELD_MAX as u32).collect::<Vec<_>>()
    );
}

/// The held requests go to the next handler in the order they came, but those of a
/// connection it refused (closed), which are dropped.
#[test]
fn held_requests_are_served_in_order() {
    let held = vec![(7, 'a'), (8, 'b'), (7, 'c'), (9, 'd'), (8, 'e')];
    assert_eq!(
        to_serve(held.clone(), &[]),
        held,
        "all of them, as they came"
    );
    assert_eq!(to_serve(held, &[8]), [(7, 'a'), (7, 'c'), (9, 'd')]);
}

/// Rescue mode publishes only the rescue nodes while starting, as after.
#[test]
fn a_rescue_start_takes_only_the_rescue_nodes() {
    let mut s = Starting::<u32>::new(true);
    for name in ["admin", "control"] {
        assert_eq!(s.open(&args(None, 1, name, NODE)), Err(NOT_FOUND), "{name}");
    }
    assert_eq!(s.open(&args(None, 2, "storage", NODE)), Ok(kind::SERVICE));
    assert_eq!(s.open(&args(Some(2), 3, "", 0)), Ok(kind::SERVICE));
    assert!(!s.holds(2) && !s.holds(3));
    let msg = startup_state();
    assert_eq!(
        s.request(3, &header(&msg), &msg, 0, || 0),
        Some(Answer::Report(StorageReport::Pending))
    );
}

/// A connection that closed while starting is not offered again, and its held requests are
/// dropped.
#[test]
fn a_closed_connection_is_forgotten() {
    let mut s = published();
    let open = open_storage();
    assert_eq!(s.request(7, &header(&open), &open, 1, || 1), None);
    s.closed(7);
    s.closed(2);
    assert!(!s.holds(2));
    let msg = startup_state();
    assert_eq!(
        s.request(7, &header(&msg), &msg, 0, || 2),
        Some(Answer::Status(UNAVAILABLE))
    );
    let (opens, held) = s.into_parts();
    assert_eq!(
        opens.iter().map(|o| o.conn).collect::<Vec<_>>(),
        [1, 3, 4, 5, 6]
    );
    assert!(held.is_empty());
}

/// The start ends without a pool: every connection goes to the no-pool or stopped state, whose
/// storage connection then answers the report.
#[test]
fn the_connections_go_to_the_no_pool_state() {
    for report in [
        StorageReport::NoPool(NoPoolClass::Blank),
        StorageReport::Stopped(StopCause::ActiveGuard),
    ] {
        let opens = published().into_parts().0;
        let mut next = Unmounted::new(report);
        let refused = replay(&opens, |o| next.open(o));
        assert_eq!(refused, Vec::<u64>::new(), "{report:?}");
        let msg = startup_state();
        assert_eq!(
            next.request(7, &header(&msg), &msg, 0),
            Answer::Report(report)
        );
    }
    // Rescue's no-pool state takes the rescue nodes alone.
    let mut s = Starting::<u32>::new(true);
    assert_eq!(s.open(&args(None, 1, "storage", NODE)), Ok(kind::SERVICE));
    assert_eq!(s.open(&args(None, 2, "sys", NODE)), Ok(kind::DIR));
    let mut next = Unmounted::rescue(StorageReport::NoPool(NoPoolClass::Blank));
    assert!(replay(&s.into_parts().0, |o| next.open(o)).is_empty());
}

/// A fresh pool with only `home/root`: no `sys` volume, so no `bin` either.
fn fs() -> Fs<SimDisk> {
    let opts = FormatOptions {
        pool_uuid: [1; 16],
        device_uuid: [2; 16],
        install_uuid: [0x49; 16],
        now_ns: NOW,
    };
    let mut pool = Pool::format(SimDisk::new(64 << 20), &opts).unwrap();
    let owner = Owner {
        uid: 0,
        gid: 0,
        mode: 0o700,
    };
    pool.create_volume("home/root", [3; 16], VolumeKind::File, owner, NOW)
        .unwrap();
    pool.commit(NOW).unwrap();
    Fs::new(pool, [1; 16], || Ok([4; 16]))
}

/// The start ends with a pool: the served handler takes each connection as if it had come
/// now, the storage connection opened while starting included; one it does not serve (`sys`
/// and `bin` on a pool without them) is handed back to be closed.
#[test]
fn the_connections_go_to_the_pool() {
    let opens = published().into_parts().0;
    let mut fs = fs();
    let mut conns = BTreeMap::new();
    let refused = replay(&opens, |o| {
        crate::open::open(&mut fs, &mut conns, o, || NOW)
    });
    assert_eq!(refused, [1, 2]);
    assert_eq!(conns[&6].at, At::StorageNode);
    assert_eq!(conns[&7].at, At::Storage);
    assert_eq!(conns[&4].at, At::AdminNode);
    assert_eq!(conns[&5].at, At::ControlNode);
    assert!(!conns.contains_key(&1) && !conns.contains_key(&2));
    // Below a taken node, opens work as ever: the homes node's root is there.
    let stamp = init_stamp();
    let below = OpenArgs {
        on_behalf_of: Some(&stamp),
        ..args(Some(3), 8, "root", 0)
    };
    assert!(crate::open::open(&mut fs, &mut conns, &below, || NOW).is_ok());
}
