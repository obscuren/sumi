//! The storage report's serving (6J-4a): what a served pool reports, and how the no-pool and
//! stopped states answer opens and requests.

use sumi_proto::NOT_FOUND;
use sumi_proto::dir::{CREATE, NODE, WRITE};
use sumi_proto::header::HEADER_LEN;
use sumi_proto::storage::{NoPoolClass, OpenStorage};

use super::*;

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

fn request() -> Vec<u8> {
    let mut buf = vec![0u8; HEADER_LEN];
    let n = StartupState.encode(&mut buf).unwrap();
    buf.truncate(n);
    buf
}

fn header(msg: &[u8]) -> Header {
    Header::decode(msg).unwrap()
}

const STOPPED: StorageReport = StorageReport::Stopped(StopCause::Damaged);

/// A state with the storage node published as connection 1 and a storage connection 2 on it.
fn with_storage(report: StorageReport) -> Unmounted {
    let mut u = Unmounted::new(report);
    assert_eq!(u.open(&args(None, 1, "storage", NODE)), Ok(kind::SERVICE));
    assert_eq!(u.open(&args(Some(1), 2, "", 0)), Ok(kind::SERVICE));
    u
}

/// A served pool reports its shown state; one that refuses everything reports Failed.
#[test]
fn a_served_pool_reports_its_shown_state() {
    assert_eq!(
        mounted(PoolState::Healthy),
        StorageReport::Mounted(Mounted::Healthy)
    );
    assert_eq!(
        mounted(PoolState::Degraded),
        StorageReport::Mounted(Mounted::Degraded)
    );
    assert_eq!(
        mounted(PoolState::ReadOnly),
        StorageReport::Mounted(Mounted::ReadOnly)
    );
    for state in [PoolState::Stopped, PoolState::Unavailable] {
        assert_eq!(mounted(state), StorageReport::Stopped(StopCause::Failed));
    }
}

/// `StartupState` with no body and no handles answers the report; anything else is refused.
#[test]
fn startup_state_needs_a_bare_request() {
    let msg = request();
    assert_eq!(startup_state(&msg, 0, STOPPED), Ok(STOPPED));
    assert_eq!(startup_state(&msg, 1, STOPPED), Err(BAD_MESSAGE));
    let mut long = msg.clone();
    long.push(0);
    assert_eq!(startup_state(&long, 0, STOPPED), Err(BAD_MESSAGE));
    assert_eq!(startup_state(&msg[..4], 0, STOPPED), Err(BAD_MESSAGE));
}

/// Without a pool: the supervisor's publish opens are `no_pool_open`'s, and only the open of
/// `""` on the storage node makes a connection (refused with a write flag, as with a pool).
#[test]
fn only_the_storage_node_opens_a_connection() {
    let mut u = Unmounted::new(STOPPED);
    // The publish opens, as before.
    assert_eq!(u.open(&args(None, 1, "storage", NODE)), Ok(kind::SERVICE));
    assert_eq!(u.open(&args(None, 3, "home", NODE)), Ok(kind::DIR));
    assert_eq!(u.open(&args(None, 4, "admin", NODE)), Ok(kind::SERVICE));
    assert_eq!(u.open(&args(None, 5, "boot", NODE)), Err(NOT_FOUND));
    // Not a `NODE` open: refused even for the storage node's name.
    assert_eq!(u.open(&args(None, 6, "storage", 0)), Err(NOT_FOUND));
    // A storage connection on the storage node only.
    assert_eq!(u.open(&args(Some(1), 2, "", 0)), Ok(kind::SERVICE));
    assert_eq!(u.open(&args(Some(1), 7, "x", 0)), Err(IO));
    assert!(u.open(&args(Some(1), 7, "", WRITE)).is_err());
    assert!(u.open(&args(Some(1), 7, "", CREATE)).is_err());
    // Below any other node, a refused storage node, or on a storage connection: `IO`.
    assert_eq!(u.open(&args(Some(3), 7, "", 0)), Err(IO));
    assert_eq!(u.open(&args(Some(4), 7, "", 0)), Err(IO));
    assert_eq!(u.open(&args(Some(6), 7, "", 0)), Err(IO));
    assert_eq!(u.open(&args(Some(2), 7, "", 0)), Err(IO));
    assert_eq!(u.open(&args(Some(9), 7, "", 0)), Err(IO));
    // Only the node and its connection are kept.
    assert_eq!(u.at.len(), 2);
}

/// On a storage connection `StartupState` answers the report, for the no-pool and the stopped
/// states alike; every other request there, and every request elsewhere, answers `IO`.
#[test]
fn the_report_is_answered_on_a_storage_connection_only() {
    for report in [
        StorageReport::NoPool(NoPoolClass::Blank),
        StorageReport::Stopped(StopCause::ActiveGuard),
    ] {
        let u = with_storage(report);
        let msg = request();
        let h = header(&msg);
        assert_eq!(u.request(2, &h, &msg, 0), Answer::Report(report));
        // A malformed request, or one with a handle.
        assert_eq!(u.request(2, &h, &msg, 1), Answer::Status(BAD_MESSAGE));
        let mut long = msg.clone();
        long.push(1);
        assert_eq!(u.request(2, &h, &long, 0), Answer::Status(BAD_MESSAGE));
        // The storage requests have no pool to open.
        let mut buf = vec![0u8; 64];
        let n = OpenStorage { name: "accountd" }.encode(&mut buf).unwrap();
        let open = &buf[..n];
        assert_eq!(u.request(2, &header(open), open, 1), Answer::Status(IO));
        // The node itself, another connection, or an unknown one.
        for conn in [1, 3, 99] {
            assert_eq!(u.request(conn, &h, &msg, 0), Answer::Status(IO), "{conn}");
        }
    }
}

/// A closed connection is forgotten: its key, reused, is no storage connection.
#[test]
fn a_closed_connection_is_forgotten() {
    let mut u = with_storage(STOPPED);
    let msg = request();
    let h = header(&msg);
    u.closed(2);
    assert_eq!(u.request(2, &h, &msg, 0), Answer::Status(IO));
    u.closed(1);
    assert_eq!(u.open(&args(Some(1), 2, "", 0)), Err(IO));
    assert!(u.at.is_empty());
}

/// A missing GPT can expose one service to rescued. It never gives
/// the console a directory, a block device or an installation grant.
#[test]
fn only_blank_rescue_exposes_the_installation_endpoint() {
    use sumi_proto::rescue::{RESCUE_GID, RESCUE_UID};
    let who = sumi_abi::Stamp {
        pid: 3,
        app: 5,
        uid: RESCUE_UID,
        gid: RESCUE_GID,
        ..Default::default()
    };
    let blank = StorageReport::NoPool(NoPoolClass::Blank);
    for (mut u, allowed) in [
        (Unmounted::new(blank), false),
        (Unmounted::rescue(STOPPED), false),
        (
            Unmounted::rescue(StorageReport::NoPool(NoPoolClass::NoPartition)),
            false,
        ),
        (Unmounted::rescue(blank), true),
    ] {
        assert_eq!(u.open(&args(None, 1, "sys", NODE)), Ok(kind::DIR));
        let mut q = args(Some(1), 2, sumi_proto::kura::rescue::blank::NODE, 0);
        assert_eq!(u.open(&q), Err(IO));
        q.on_behalf_of = Some(&who);
        q.flags = WRITE;
        assert_eq!(u.open(&q), Err(IO));
        q.flags = 0;
        assert_eq!(
            u.open(&q),
            if allowed { Ok(kind::SERVICE) } else { Err(IO) }
        );
        assert_eq!(u.installer(2), allowed);
        assert_eq!(u.open(&args(Some(2), 3, "", 0)), Err(IO));
        u.closed(2);
        assert!(!u.installer(2));
    }
}
