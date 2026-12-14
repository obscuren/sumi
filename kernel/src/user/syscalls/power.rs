//! The power system call: `system_power(authority, op)` (shutdown spec §7.2, invariant O1).
//!
//! Only the power authority with `POWER` turns the machine off or restarts it, and the kernel
//! gives that handle to init alone. On success the call never returns: the authority's
//! [`PowerAuthority::power_off`] and [`PowerAuthority::restart`] log, turn interrupts off,
//! stop every other core and then act.

use sumi_abi::{Error, POWER_OFF, RESTART, rights};

use super::{handle_arg, lookup};
use crate::object::Object;
use crate::object::authority::PowerAuthority;
use crate::object::handle::HandleTable;
use crate::sched;

/// What `system_power` was asked to do, once every check passed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    PowerOff,
    Restart,
}

/// The checks of `system_power(h, op)` against `table`, in the ABI's order: `BadHandle`,
/// `WrongType` unless `h` names the power authority, `AccessDenied` without `POWER`, then
/// `Invalid` for an `op` other than `POWER_OFF` and `RESTART`. Acts on nothing.
fn checked(table: &HandleTable, h: u64, op: u64) -> Result<(&'static PowerAuthority, Op), Error> {
    let authority = lookup(
        table,
        handle_arg(h)?,
        rights::POWER,
        |object| match object {
            Object::PowerAuthority(authority) => Some(authority),
            _ => None,
        },
    )?;
    let op = match op {
        POWER_OFF => Op::PowerOff,
        RESTART => Op::Restart,
        _ => return Err(Error::Invalid),
    };
    Ok((authority, op))
}

/// `system_power(authority, op)`: powers the machine off (`POWER_OFF`) or restarts it
/// (`RESTART`) through the power authority. Returns only an error ([`checked`]); on success it
/// does not return.
pub(super) fn system_power(h: u64, op: u64) -> Result<u64, Error> {
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let (authority, op) = checked(&process.handles.lock(), h, op)?;
    // Nothing is held from here on: no lock, and no reference the machine's end would leak.
    drop(process);
    match op {
        Op::PowerOff => authority.power_off(),
        Op::Restart => authority.restart(),
    }
}

#[cfg(feature = "ktest")]
mod tests {
    use sumi_abi::{Handle, SYS_SYSTEM_POWER};

    use super::*;
    use crate::ktest::ktest;
    use crate::object::channel::{self, END_RIGHTS};
    use crate::object::job::Job;
    use crate::user::syscalls::dispatch;
    use crate::user::test_hooks;

    // Each refusal comes back as its error, and nothing is turned off: a wrong handle type, a
    // handle without `POWER`, an unknown `op`. (A call that passed every check would not return:
    // the checks are run here without acting.)
    ktest!(system_power_refuses, {
        let mut table = HandleTable::new(&Job::root());
        let (end, _peer) = channel::create(&Job::root()).expect("room for a channel");
        let chan = table
            .insert(Object::Channel(end), END_RIGHTS)
            .expect("room");
        let (object, full_rights) = test_hooks::power_authority();
        let full = table.insert(object, full_rights).expect("room");
        let (object, _) = test_hooks::power_authority();
        let weak = table.insert(object, rights::READ).expect("room");
        let refused = |h: Handle, op: u64| checked(&table, h.0, op).map(|(_, op)| op);
        assert_eq!(refused(chan, POWER_OFF), Err(Error::WrongType));
        assert_eq!(refused(chan, 3), Err(Error::WrongType), "the type first");
        assert_eq!(refused(weak, POWER_OFF), Err(Error::AccessDenied));
        assert_eq!(refused(weak, RESTART), Err(Error::AccessDenied));
        assert_eq!(
            refused(weak, 3),
            Err(Error::AccessDenied),
            "the rights next"
        );
        for op in [0, 3, u64::MAX] {
            assert_eq!(refused(full, op), Err(Error::Invalid), "op {op}");
        }
        assert_eq!(refused(Handle(0x7777), POWER_OFF), Err(Error::BadHandle));
        // The checks pass with `POWER` and a known op (not acted on here).
        assert_eq!(refused(full, POWER_OFF), Ok(Op::PowerOff));
        assert_eq!(refused(full, RESTART), Ok(Op::Restart));
        // A kernel thread has no handles at all.
        assert_eq!(
            dispatch(SYS_SYSTEM_POWER, [1, POWER_OFF, 0, 0, 0, 0]),
            Error::BadHandle as i64
        );
    });
}
