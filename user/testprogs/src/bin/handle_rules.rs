//! Exercises the handle table through the debug-log handle its bootstrap passes as
//! `debug_log`. Exits with 0 if every rule held, otherwise with the number of the first check
//! that failed.
#![no_std]
#![no_main]

use sumi_abi::{HANDLE_TABLE_MAX, Handle, rights};
use sumi_rt::{Error, bootstrap, debug_write, handle_close, handle_duplicate};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return $n;
        }
    };
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let Some(log) = bootstrap().take("debug_log") else {
        return 100;
    };
    // No handle, and values that can never name a slot.
    check!(1, debug_write(Handle(0), "x") == Err(Error::BadHandle));
    for bad in [
        0x1_0000,
        0x2000,
        4097,
        0x1fff_e000,
        0xffff_ffff,
        0x8000_0000_0000_0002,
        u64::MAX,
    ] {
        check!(2, debug_write(Handle(bad), "x") == Err(Error::BadHandle));
        check!(2, handle_close(Handle(bad)) == Err(Error::BadHandle));
    }
    // The initial handle works, and has the rights it was given.
    check!(3, debug_write(log, "handle_rules start") == Ok(()));

    // A duplicate with WRITE only writes, but cannot be duplicated again.
    let Ok(w) = handle_duplicate(log, rights::WRITE) else {
        return 4;
    };
    check!(4, w != log);
    check!(5, debug_write(w, "via duplicate") == Ok(()));
    check!(
        6,
        handle_duplicate(w, rights::WRITE) == Err(Error::AccessDenied)
    );
    // Rights never grow: INSPECT was not on the original.
    check!(
        7,
        handle_duplicate(log, rights::INSPECT) == Err(Error::AccessDenied)
    );
    check!(
        8,
        handle_duplicate(log, rights::WRITE | rights::INSPECT) == Err(Error::AccessDenied)
    );
    // A handle without WRITE cannot write.
    let Ok(d) = handle_duplicate(log, rights::DUPLICATE) else {
        return 9;
    };
    check!(9, debug_write(d, "no") == Err(Error::AccessDenied));

    // A closed handle is gone.
    check!(10, handle_close(w) == Ok(()));
    check!(11, debug_write(w, "x") == Err(Error::BadHandle));
    check!(11, handle_close(w) == Err(Error::BadHandle));
    check!(
        11,
        handle_duplicate(w, rights::WRITE) == Err(Error::BadHandle)
    );

    // stale_handle_after_slot_reuse: the slot of a closed handle is reused, and the old value
    // must not reach the new object.
    let Ok(a) = handle_duplicate(log, rights::WRITE) else {
        return 12;
    };
    check!(12, handle_close(a) == Ok(()));
    let Ok(b) = handle_duplicate(log, rights::WRITE) else {
        return 13;
    };
    check!(13, a.slot() == b.slot());
    check!(13, a != b);
    check!(14, debug_write(a, "stale") == Err(Error::BadHandle));
    check!(
        14,
        handle_duplicate(a, rights::WRITE) == Err(Error::BadHandle)
    );
    check!(14, handle_close(a) == Err(Error::BadHandle));
    check!(15, debug_write(b, "fresh") == Ok(()));

    // The table fills up: NoMemory, not a kill, and not a stale or wrong handle. Open now:
    // the debug log, d and b.
    let mut open = 3;
    let mut last = None;
    while open < HANDLE_TABLE_MAX + 2 {
        match handle_duplicate(log, rights::WRITE) {
            Ok(h) => {
                open += 1;
                last = Some(h);
            }
            Err(e) => {
                check!(16, e == Error::NoMemory);
                break;
            }
        }
    }
    check!(17, open == HANDLE_TABLE_MAX);
    check!(
        18,
        handle_duplicate(log, rights::WRITE) == Err(Error::NoMemory)
    );
    check!(19, debug_write(log, "table full") == Ok(()));
    // Closing one makes room again.
    let Some(last) = last else {
        return 20;
    };
    check!(20, handle_close(last) == Ok(()));
    check!(21, handle_duplicate(log, rights::WRITE).is_ok());
    0
}
