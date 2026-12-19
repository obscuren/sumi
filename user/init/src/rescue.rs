//! The boot decision's asks (KuraFS 6J-5; the decision itself is `sumi_supervise::boot`,
//! host-tested, and its sequence `boot.rs`): loading the rescue stage, asking `dispd` for the
//! Shift answer and `kurafsd` for its storage report, and probing that the block driver drained
//! a stopped storage service. Each ask is bounded, ends at once when the service it asks is not
//! running (6J-5b: its crash is not handled while `init` asks, so nothing would answer), and
//! serves `/boot` while it waits (`Ctx::wait`), as the storage steps do. Guest-only: nothing
//! here has run in a guest yet.
//!
//! Lines (tag `init`): `rescue.conf:<line>: <reason>` (the rescue stage does not load: no
//! rescue this boot); `boot: Shift <held|not held|no keyboard>` or `boot: Shift no answer
//! (<why>)`; `boot: {normal|rescue} storage pending` (once, at the first `Pending`: `kurafsd`
//! is still opening the pool); `boot: {normal|rescue} storage <Class>` or `boot:
//! {normal|rescue} storage: no answer (<why>)`, `<why>` one of `GaveUp::word`'s.

use sumi_bootfs::Tree;
use sumi_config::{BOOT, RAW_DISK, RESCUE_CONFIG, Rescue, STARTUP_KEY_NODE, STORAGE_NODE};
use sumi_proto::header::{HEADER_LEN, Header};
use sumi_proto::screen::startup::{StartupKey, StartupShift};
use sumi_proto::storage::{StartupState, StorageReport};
use sumi_proto::{OK, Status};
use sumi_rt::supervise::{self, Ctx, REQUEST_NS};
use sumi_rt::{Handle, clock_get, deadline_after, debug_format, handle_close};
use sumi_supervise::boot::{
    Asked, Asking, GaveUp, PENDING_RENEW_NS, Probe, SHIFT_WAIT_NS, STORAGE_WAIT_NS, Storage, Try,
    probe_of, storage_of, try_of,
};

use crate::system::pause;

/// The rescue stage in the ramdisk ([`RESCUE_CONFIG`], `etc/rescue.conf` below `/boot`),
/// checked with the first stage whose text is `first`. `None` without one (nothing logged:
/// the test images carry none) or when it does not load (logged).
pub fn load(tree: &Tree, first: &str, log: Handle) -> Option<Rescue> {
    // The ramdisk's own path of it: below `/boot`, without the leading `/boot/`.
    let path = RESCUE_CONFIG
        .strip_prefix(BOOT)
        .and_then(|p| p.strip_prefix('/'))?;
    let data = tree
        .lookup(Tree::root(), path)
        .ok()
        .and_then(|n| tree.file(n))?;
    let Ok(text) = core::str::from_utf8(data) else {
        let _ = debug_format(log, format_args!("rescue.conf: not UTF-8"));
        return None;
    };
    match sumi_config::rescue_stage(first, text) {
        Ok(rescue) => Some(rescue),
        Err(e) => {
            let _ = debug_format(log, format_args!("rescue.conf:{e}"));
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

/// One probe of the raw disk: an open without `WRITE`, closed at once. `sumi-blk` admits it
/// only with no writer left (open, or closing with requests in flight), so an admitted probe
/// is the driver's confirmation that the stopped storage service drained (owner ruling Q6).
/// `NOT_FOUND` is no device; `BUSY` and `UNAVAILABLE` are probed again (`probe_of`).
pub fn probe(ctx: &Ctx) -> Probe {
    match supervise::open_in_view(ctx, RAW_DISK, deadline_after(REQUEST_NS)) {
        Ok(conn) => {
            let _ = handle_close(conn);
            Probe::Admitted
        }
        Err(status) => probe_of(status),
    }
}
