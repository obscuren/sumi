//! The descriptor table (Review Focus 2, invariant P5): `open` takes the lowest free number, and
//! a number is free again only once its handle is closed, never while a call still uses it.

use sumi_abi::Handle;
use sumi_posix::errno::{EBADF, EMFILE};
use sumi_posix::fd::{End, Fd, File, MAX_FDS, Shared, Table};

fn stream(h: u64) -> Fd {
    Fd::Stream(Handle(h), End::Writer)
}

fn file(h: u64) -> Fd {
    Fd::File(File::new(Handle(h), true, false, false))
}

/// A table with 0, 1 and 2 taken, as `_start` leaves it.
fn started() -> Table {
    let mut t = Table::new();
    for h in [10, 11, 12] {
        t.insert(stream(h)).unwrap();
    }
    t
}

#[test]
fn close_then_open_reuses_lowest() {
    let mut t = started();
    assert_eq!(t.insert(file(20)), Ok(3));
    assert_eq!(t.insert(file(21)), Ok(4));
    assert_eq!(t.insert(file(22)), Ok(5));
    let mut closed = Vec::new();
    assert_eq!(t.close(4, |h| closed.push(h)), Ok(()));
    assert_eq!(closed, [Handle(21)]);
    assert_eq!(t.close(3, |h| closed.push(h)), Ok(()));
    // The lowest free number, not the last freed.
    assert_eq!(t.insert(file(23)), Ok(3));
    assert_eq!(t.insert(file(24)), Ok(4));
    assert_eq!(t.insert(file(25)), Ok(6));
    // Standard descriptors are numbers like any other.
    assert_eq!(t.close(1, |h| closed.push(h)), Ok(()));
    assert_eq!(t.insert(file(26)), Ok(1));
    assert_eq!(t.get(1).map(Fd::handles), Some([Some(Handle(26)), None]));
}

#[test]
fn no_handle_reuse_while_in_use() {
    let mut t = started();
    assert_eq!(t.insert(file(20)), Ok(3));
    // A read on 3 is under way (another thread, in time).
    let in_use = t.begin(3).unwrap();
    assert_eq!(in_use.handles(), [Some(Handle(20)), None]);
    let mut closed = Vec::new();
    // Closing it now succeeds, but the handle stays open for the read...
    assert_eq!(t.close(3, |h| closed.push(h)), Ok(()));
    assert!(closed.is_empty());
    // ...and its number is not handed out: an open now cannot reach the read's handle.
    assert_eq!(t.insert(file(21)), Ok(4));
    // Nothing new may start on 3, and a second close is EBADF.
    assert_eq!(t.begin(3).err(), Some(EBADF));
    assert_eq!(t.close(3, |h| closed.push(h)), Err(EBADF));
    // The read ends: then the handle is closed, then the number is free.
    t.end(3, |h| closed.push(h));
    assert_eq!(closed, [Handle(20)]);
    assert_eq!(t.insert(file(22)), Ok(3));
    // The end of a use of a live descriptor closes nothing.
    let _ = t.begin(4).unwrap();
    t.end(4, |h| closed.push(h));
    assert_eq!(closed, [Handle(20)]);
    assert_eq!(t.get(4).map(Fd::handles), Some([Some(Handle(21)), None]));
}

#[test]
fn bad_numbers_are_ebadf() {
    let mut t = started();
    for n in [-1, 3, 1000, i32::MAX] {
        assert_eq!(t.begin(n).err(), Some(EBADF), "{n}");
        assert_eq!(t.close(n, |_| panic!("closed")), Err(EBADF), "{n}");
    }
}

#[test]
fn the_table_has_a_limit() {
    let mut t = Table::new();
    for n in 0..MAX_FDS {
        assert_eq!(t.insert(file(n as u64 + 1)), Ok(n as i32));
    }
    assert_eq!(t.insert(file(5000)), Err(EMFILE));
}

#[test]
fn updates_reach_only_live_descriptors() {
    let mut t = started();
    t.insert(file(20)).unwrap();
    t.update(3, |fd| {
        if let Fd::File(f) = fd {
            f.offset = 7;
        }
    });
    assert!(matches!(t.get(3), Some(Fd::File(f)) if f.offset == 7));
    let _ = t.begin(3).unwrap();
    t.close(3, |_| {}).unwrap();
    // Closing: no change lands on the old descriptor.
    t.update(3, |_| panic!("updated a closed descriptor"));
    t.end(3, |_| {});
}

/// `_start` puts each standard descriptor at its own number, even when one before it is
/// missing (a program started without stdin still writes to 1).
#[test]
fn standard_descriptors_keep_their_numbers() {
    let mut t = Table::new();
    assert_eq!(t.insert_at(1, stream(11)), Ok(()));
    assert_eq!(t.insert_at(2, stream(12)), Ok(()));
    assert_eq!(t.insert_at(2, stream(13)), Err(EBADF));
    assert_eq!(t.insert_at(-1, stream(13)), Err(EBADF));
    assert_eq!(t.insert_at(MAX_FDS as i32, stream(13)), Err(EBADF));
    assert_eq!(t.get(1).map(Fd::handles), Some([Some(Handle(11)), None]));
    // The missing 0 is the lowest free number.
    assert_eq!(t.insert(file(20)), Ok(0));
    assert_eq!(t.insert(file(21)), Ok(3));
}

/// Phase 7.7 Task 7: a file descriptor that was asked for its file's object (`mmap`) holds
/// two handles, and both are closed with it, at once or when the last call on it ends;
/// `/dev/null` holds none.
#[test]
fn a_files_object_is_closed_with_the_descriptor() {
    let mut t = started();
    assert_eq!(t.insert(file(20)), Ok(3));
    t.update(3, |fd| {
        if let Fd::File(f) = fd {
            f.shared = Shared::Object(Handle(40), 8192);
        }
    });
    assert_eq!(
        t.get(3).map(Fd::handles),
        Some([Some(Handle(20)), Some(Handle(40))])
    );
    let mut closed = Vec::new();
    assert_eq!(t.close(3, |h| closed.push(h)), Ok(()));
    assert_eq!(closed, [Handle(20), Handle(40)]);
    // While a call uses it, both wait for the call's end.
    assert_eq!(t.insert(file(21)), Ok(3));
    t.update(3, |fd| {
        if let Fd::File(f) = fd {
            f.shared = Shared::Object(Handle(41), 4096);
        }
    });
    t.begin(3).unwrap();
    closed.clear();
    assert_eq!(t.close(3, |h| closed.push(h)), Ok(()));
    assert!(closed.is_empty());
    t.end(3, |h| closed.push(h));
    assert_eq!(closed, [Handle(21), Handle(41)]);
    // A server that shares nothing, or an empty file: only the connection.
    for shared in [Shared::No, Shared::Empty, Shared::Unasked] {
        assert_eq!(t.insert(file(22)), Ok(3));
        t.update(3, |fd| {
            if let Fd::File(f) = fd {
                f.shared = shared;
            }
        });
        closed.clear();
        assert_eq!(t.close(3, |h| closed.push(h)), Ok(()));
        assert_eq!(closed, [Handle(22)]);
    }
    // `/dev/null` has nothing to close, and its number is free at once.
    assert_eq!(t.insert(Fd::Null), Ok(3));
    assert_eq!(t.get(3).map(Fd::handles), Some([None, None]));
    closed.clear();
    assert_eq!(t.close(3, |h| closed.push(h)), Ok(()));
    assert!(closed.is_empty());
    assert_eq!(t.insert(file(23)), Ok(3));
}
