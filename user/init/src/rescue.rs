//! The boot decision's asks (KuraFS 6J-5; the decision itself is `sumi_supervise::boot`,
//! host-tested, and its sequence `boot.rs`): loading the boot stages, asking `dispd` for the
//! Shift answer and `kurafsd` for its storage report, and probing that the block driver drained
//! a stopped storage service. Each ask is bounded, ends at once when the service it asks is not
//! running (6J-5b: its crash is not handled while `init` asks, so nothing would answer), and
//! serves `/boot` while it waits (`Ctx::wait`), as the storage steps do.
//!
//! Lines (tag `init`): `boot: explicit recovery` on a validated direct launch.
//! A `rescue.conf:<line>: <reason>` error disables rescue on an ordinary boot and
//! stops an explicit launch. `boot: Shift <held|not held|no keyboard>` or `boot: Shift no answer
//! (<why>)`; `boot: {normal|rescue} storage pending` (once, at the first `Pending`: `kurafsd`
//! is still opening the pool); `boot: {normal|rescue} storage <Class>` or `boot:
//! {normal|rescue} storage: no answer (<why>)`, `<why>` one of `GaveUp::word`'s.

use sumi_bootfs::{Skipped, Tree};
use sumi_config::boot::{Boot, Entry};
use sumi_config::{
    BOOT_CONFIG, RAW_DISK, RECOVERY_CONFIG, RESCUE_CONFIG, STARTUP_KEY_NODE, STORAGE_NODE,
};
use sumi_proto::header::{HEADER_LEN, Header};
use sumi_proto::screen::startup::{ShowRecoveryLog, StartupKey, StartupShift};
use sumi_proto::storage::{StartupState, StorageReport};
use sumi_proto::{OK, Status};
use sumi_rt::supervise::{self, Ctx, REQUEST_NS};
use sumi_rt::{Handle, clock_get, deadline_after, debug_format};
use sumi_supervise::boot::{
    Asked, Asking, GaveUp, PENDING_RENEW_NS, Probe, SHIFT_WAIT_NS, STORAGE_WAIT_NS, Storage, Try,
    idle_reply, probe_of, storage_of, try_of,
};

use crate::system::pause;

/// Resolve the three trusted names in the ramdisk itself, before starting
/// any configured node. A duplicate or unreadable entry must not make a
/// recovery request look absent. A malformed archive ends the walk early
/// (`Skipped` with an empty path), so its first stage is ambiguous too.
pub fn load<'a>(tree: &Tree<'a>, skipped: &[Skipped], log: Handle) -> Option<Boot<'a>> {
    let paths = [BOOT_CONFIG, RECOVERY_CONFIG, RESCUE_CONFIG]
        .map(|path| path.strip_prefix("/boot/").unwrap_or_default());
    if skipped
        .iter()
        .any(|s| s.path.is_empty() || paths.contains(&s.path.as_str()))
    {
        let _ = debug_format(log, format_args!("boot: ambiguous boot configuration"));
        return None;
    }
    let [normal, recovery, rescue] = paths.map(|path| {
        let node = tree.lookup(Tree::root(), path).ok()?;
        // A directory still occupies the name. An empty recovery graph
        // cannot pass the mandatory replacement checks.
        Some(tree.file(node).unwrap_or_default())
    });
    match sumi_config::boot::load(normal, recovery, rescue, |warning| {
        let _ = debug_format(log, format_args!("{warning}"));
    }) {
        Ok(boot) => {
            if boot.entry == Entry::ExplicitRecovery {
                let _ = debug_format(log, format_args!("boot: explicit recovery"));
            }
            Some(boot)
        }
        Err(e) => {
            let _ = debug_format(log, format_args!("{e}"));
            None
        }
    }
}

/// Asks `path` with the bare request `encode` writes per `asking`, decoding each reply with
/// `decode` (`None` for a reply that does not decode, `Some(None)` for `Pending`), while
/// `alive` says its server runs; `pending` is called once, at the first `Pending`. The answer,
/// or why none came.
fn ask<T>(
    ctx: &Ctx,
    path: &str,
    mut asking: Asking,
    alive: impl Fn() -> bool,
    mut pending: impl FnMut(),
    encode: impl Fn(&mut [u8]) -> Result<usize, Status>,
    decode: impl Fn(&[u8]) -> Option<Option<T>>,
) -> Result<T, GaveUp> {
    loop {
        // A server that is not running is not asked (its exit waits for the loop).
        let got = if alive() {
            let mut request = [0u8; HEADER_LEN];
            let n = encode(&mut request).map_err(|_| GaveUp::Refused)?;
            let mut reply = [0u8; HEADER_LEN + 32];
            match supervise::ask_in_view(
                ctx,
                path,
                &mut request[..n],
                &mut reply,
                asking.deadline(),
            ) {
                Ok(len) => {
                    let bytes = &reply[..len];
                    match Header::decode(bytes) {
                        Ok(h) if h.status != OK => try_of(h.status, None),
                        Ok(_) => try_of(OK, decode(bytes)),
                        Err(_) => try_of(OK, None),
                    }
                }
                Err(status) => try_of(status, None),
            }
        } else {
            Try::NotYet
        };
        let was_pending = asking.pending();
        let next = asking.after(clock_get(), got, alive());
        if asking.pending() && !was_pending {
            pending();
        }
        match next {
            Asked::Got(t) => return Ok(t),
            Asked::GaveUp(why) => return Err(why),
            Asked::Again(at) => pause(ctx, at),
        }
    }
}

/// `dispd`'s Shift answer (`STARTUP_KEY` on [`STARTUP_KEY_NODE`]), or `None` when none came
/// within [`SHIFT_WAIT_NS`] or `dispd` is not running (`alive`). Logs `boot: Shift <word>`.
pub fn ask_shift(ctx: &Ctx, alive: impl Fn() -> bool) -> Option<StartupShift> {
    let answer = ask(
        ctx,
        STARTUP_KEY_NODE,
        Asking::new(clock_get(), SHIFT_WAIT_NS),
        alive,
        || {},
        |b| StartupKey.encode(b),
        |r| StartupShift::decode(r).ok().map(Some),
    );
    match answer {
        Ok(shift) => ctx.log(format_args!("boot: Shift {}", shift.word())),
        Err(why) => ctx.log(format_args!("boot: Shift no answer ({})", why.word())),
    }
    answer.ok()
}

/// The storage report of the `kurafsd` that serves [`STORAGE_NODE`] now (`STARTUP_STATE`), or
/// `None` when none came: [`STORAGE_WAIT_NS`] for the first answer, each `Pending` renewing
/// the wait by [`PENDING_RENEW_NS`] while `kurafsd` runs (`alive`); a `kurafsd` that is gone
/// ends it at once. Logs as the module docs say (`which` names the service: `normal` or
/// `rescue`).
pub fn ask_storage(ctx: &Ctx, which: &str, alive: impl Fn() -> bool) -> Option<Storage> {
    let storage = ask(
        ctx,
        STORAGE_NODE,
        Asking::renewing(clock_get(), STORAGE_WAIT_NS, PENDING_RENEW_NS),
        alive,
        || ctx.log(format_args!("boot: {which} storage pending")),
        |b| StartupState.encode(b),
        |r| StorageReport::decode(r).ok().map(storage_of),
    );
    match storage {
        Ok(s) => ctx.log(format_args!("boot: {which} storage {s:?}")),
        Err(why) => ctx.log(format_args!(
            "boot: {which} storage: no answer ({})",
            why.word()
        )),
    }
    storage.ok()
}

/// Probe as a reader, never a writer. After a rescan a second reader
/// can open while the first has I/O outstanding. Require the driver's
/// explicit confirmation that our probe is the sole, idle client.
pub fn probe(ctx: &Ctx, deadline: u64) -> Probe {
    let mut request = [0; HEADER_LEN];
    let mut reply = [0; HEADER_LEN];
    if sumi_proto::block::CheckIdle.encode(&mut request).is_err() {
        return Probe::Refused;
    }
    match supervise::ask_in_view(ctx, RAW_DISK, &mut request, &mut reply, deadline) {
        Ok(len) => idle_reply(&reply[..len]),
        Err(status) => probe_of(status),
    }
}

/// A stopped console can leave an empty foreground. Ask the display
/// service to show the explanation without granting power or restarting
/// any storage job. Failure here cannot change the teardown decision.
pub fn show_log(ctx: &Ctx) {
    let mut request = [0; HEADER_LEN];
    let mut reply = [0; HEADER_LEN];
    if ShowRecoveryLog.encode(&mut request).is_ok()
        && let Ok(len) = supervise::ask_in_view(
            ctx,
            STARTUP_KEY_NODE,
            &mut request,
            &mut reply,
            deadline_after(REQUEST_NS),
        )
        && ShowRecoveryLog::decode(&reply[..len]).is_ok()
    {
        ctx.log(format_args!("boot: recovery log selected"));
        return;
    }
    ctx.log(format_args!(
        "boot: cannot show recovery log, use Ctrl+Alt+F12"
    ));
}
