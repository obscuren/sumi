//! The wall clock's system calls: `wall_clock_get()` and `wall_clock_set(authority, ns)` (phase
//! 12 part A, spec §4.1).
//!
//! Anyone reads the time. Only the clock authority with `SET_CLOCK` sets it, never a user id
//! (invariant N10): root without the authority is refused like anyone else. The value itself,
//! and what it means, is in [`crate::object::authority`].

use sumi_abi::{Error, rights};

use super::{handle_arg, lookup};
use crate::object::Object;
use crate::object::authority::{self, ClockAuthority};
use crate::object::handle::HandleTable;
use crate::{sched, time};

/// `wall_clock_get()`: nanoseconds since 1970 (UTC), or 0 when the system has no date;
/// `ShouldWait` while nobody has said. It needs no handle: reading the time grants nothing.
pub(super) fn wall_clock_get() -> Result<u64, Error> {
    authority::wall_clock()
}

/// The clock authority `h` names in `table`, if it may set the clock: `BadHandle`, `WrongType`
/// unless it is the clock authority, `AccessDenied` without `SET_CLOCK`.
fn setter(table: &HandleTable, h: u64) -> Result<&'static ClockAuthority, Error> {
    lookup(
        table,
        handle_arg(h)?,
        rights::SET_CLOCK,
        |object| match object {
            Object::ClockAuthority(authority) => Some(authority),
            _ => None,
        },
    )
}

/// `wall_clock_set(authority, ns)`: makes the wall time now `ns`, or says that there is no date
/// (`ns` 0). The handle's errors first ([`setter`]), then `Invalid` for a time that cannot be
/// ([`ClockAuthority::set`]); the time is then as it was.
pub(super) fn wall_clock_set(h: u64, ns: u64) -> Result<u64, Error> {
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let authority = setter(&process.handles.lock(), h)?;
    authority.set(ns, time::nanos_since_boot())?;
    Ok(0)
}

#[cfg(feature = "ktest")]
mod tests {
    use sumi_abi::{Handle, SYS_WALL_CLOCK_GET, SYS_WALL_CLOCK_SET};

    use super::*;
    use crate::ktest::ktest;
    use crate::object::authority::wall_hooks;
    use crate::object::channel::{self, END_RIGHTS};
    use crate::object::job::Job;
    use crate::user::syscalls::dispatch;
    use crate::user::test_hooks;

    /// 1 January 2026, 00:00 UTC.
    const DATE: u64 = 1_767_225_600_000_000_000;

    fn get() -> i64 {
        dispatch(SYS_WALL_CLOCK_GET, [0; 6])
    }

    /// Sets the clock to `ns` and checks that a reading is `ns` and the time that passed.
    fn set_and_read(ns: u64) {
        let before = time::nanos_since_boot();
        authority::clock_authority()
            .set(ns, time::nanos_since_boot())
            .expect("a time after boot");
        let read = get();
        let passed = time::nanos_since_boot() - before;
        assert!(
            read >= ns as i64 && read as u64 <= ns + passed,
            "read {read} after setting {ns}, {passed} ns passed"
        );
    }

    // What a reading is in each of the three states, and that a set clock follows a later
    // setting, either way.
    ktest!(wall_clock_states, {
        let was = wall_hooks::raw();
        wall_hooks::put(wall_hooks::NOT_YET);
        assert_eq!(get(), Error::ShouldWait as i64, "nobody has said yet");
        set_and_read(DATE);
        // It runs on by itself.
        let first = get();
        assert!(get() >= first, "the clock went back");
        // No date: an answer, not a wait.
        let clock = authority::clock_authority();
        assert_eq!(clock.set(0, time::nanos_since_boot()), Ok(()));
        assert_eq!(get(), 0, "no date");
        // A date after "no date", then an earlier one.
        set_and_read(DATE + 3_600_000_000_000);
        set_and_read(DATE);
        // The last time there is: the reading is held there, and never reads as an error.
        assert_eq!(clock.set(i64::MAX as u64, time::nanos_since_boot()), Ok(()));
        assert_eq!(get(), i64::MAX, "held at the end");
        wall_hooks::put(was);
    });

    // Each refusal comes back as its error, in the ABI's order, and leaves the time as it was.
    ktest!(wall_clock_set_refuses, {
        let was = wall_hooks::raw();
        let mut table = HandleTable::new(&Job::root());
        let (end, _peer) = channel::create(&Job::root()).expect("room for a channel");
        let chan = table
            .insert(Object::Channel(end), END_RIGHTS)
            .expect("room");
        let (object, full_rights) = test_hooks::clock_authority();
        let full = table.insert(object, full_rights).expect("room");
        let (object, _) = test_hooks::clock_authority();
        let weak = table
            .insert(object, full_rights & !rights::SET_CLOCK)
            .expect("room");
        let (object, _) = test_hooks::clock_authority();
        let closed = table.insert(object, full_rights).expect("room");
        drop(table.remove(closed).expect("it was open"));
        let set_at = |h: Handle, ns: u64, now: u64| {
            setter(&table, h.0).and_then(|authority| authority.set(ns, now))
        };
        // From each state: a refusal turns neither "not yet" nor "no date" into the other.
        for held in [wall_hooks::NOT_YET, 0, DATE] {
            wall_hooks::put(held);
            let now = time::nanos_since_boot();
            let refused = |h: Handle, ns: u64, error: Error, why: &str| {
                assert_eq!(set_at(h, ns, now), Err(error), "{why}, ns {ns}");
                assert_eq!(wall_hooks::raw(), held, "{why}, ns {ns}: the time moved");
            };
            // The handle first, whatever the time.
            for ns in [DATE, 0, u64::MAX] {
                refused(closed, ns, Error::BadHandle, "a closed handle");
                refused(chan, ns, Error::WrongType, "a channel");
                refused(weak, ns, Error::AccessDenied, "without SET_CLOCK");
            }
            for ns in [1, now, i64::MAX as u64 + 1, u64::MAX] {
                refused(full, ns, Error::Invalid, "a time that cannot be");
            }
        }
        // The first time that can be, through the same handle.
        let now = time::nanos_since_boot();
        assert_eq!(set_at(full, now + 1, now), Ok(()));
        assert_eq!(wall_hooks::raw(), 1);
        // A kernel thread has no handles at all.
        assert_eq!(
            dispatch(SYS_WALL_CLOCK_SET, [1, DATE, 0, 0, 0, 0]),
            Error::BadHandle as i64
        );
        assert_eq!(wall_hooks::raw(), 1);
        wall_hooks::put(was);
    });
}
