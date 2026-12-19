//! The boot decision's guest half (KuraFS 6J-5; the decision itself is
//! `sumi_supervise::boot`, host-tested): loading the rescue stage, asking `dispd` for the
//! Shift answer and `kurafsd` for its storage report, and probing that the block driver drained
//! a stopped storage service. Each ask is bounded and serves `/boot` while it waits
//! (`Ctx::wait`), as the storage steps do. Guest-only: nothing here has run in a guest yet.
//!
//! Lines (tag `init`): `rescue.conf:<line>: <reason>` (the rescue stage does not load: no
//! rescue this boot); `boot: Shift <held|not held|no keyboard|no answer>`; `boot: storage
//! <class>` (`no answer` when none came).

use sumi_bootfs::Tree;
use sumi_config::{RAW_DISK, Rescue, STARTUP_KEY_NODE, STORAGE_NODE};
use sumi_proto::header::{HEADER_LEN, Header};
use sumi_proto::screen::startup::{StartupKey, StartupShift};
use sumi_proto::storage::{StartupState, StorageReport};
use sumi_proto::{OK, Status};
use sumi_rt::supervise::{self, Ctx, REQUEST_NS};
use sumi_rt::{Handle, clock_get, deadline_after, debug_format, handle_close};
use sumi_supervise::boot::{
    Asked, Asking, Probe, SHIFT_WAIT_NS, STORAGE_WAIT_NS, Storage, probe_of, storage_of, try_of,
};

use crate::system::pause;

/// The rescue stage in the ramdisk (`etc/rescue.conf`, [`sumi_config::RESCUE_CONFIG`]),
/// checked with the first stage whose text is `first`. `None` without one (nothing logged:
/// the test images carry none) or when it does not load (logged).
pub fn load(tree: &Tree, first: &str, log: Handle) -> Option<Rescue> {
    let data = tree
        .lookup(Tree::root(), "etc/rescue.conf")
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

/// Asks `path` with the bare request `encode` writes until `wait` runs out, decoding each
/// reply with `decode` (`None` for an answer that says "not yet"); `None` when no answer came.
fn ask<T>(
    ctx: &Ctx,
    path: &str,
    wait: u64,
    encode: impl Fn(&mut [u8]) -> Result<usize, Status>,
    decode: impl Fn(&[u8]) -> Option<Option<T>>,
) -> Option<T> {
    let asking = Asking::new(clock_get(), wait);
    loop {
        let mut request = [0u8; HEADER_LEN];
        let n = encode(&mut request).ok()?;
        let mut reply = [0u8; HEADER_LEN + 32];
        let got = match supervise::ask_in_view(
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
        };
        match asking.after(clock_get(), got) {
            Asked::Got(t) => return Some(t),
            Asked::GaveUp => return None,
            Asked::Again(at) => pause(ctx, at),
        }
    }
}

/// `dispd`'s Shift answer (`STARTUP_KEY` on [`STARTUP_KEY_NODE`]), or `None` when none came
/// within [`SHIFT_WAIT_NS`]. Logs `boot: Shift <word>`.
pub fn ask_shift(ctx: &Ctx) -> Option<StartupShift> {
    let answer = ask(
        ctx,
        STARTUP_KEY_NODE,
        SHIFT_WAIT_NS,
        |b| StartupKey.encode(b),
        |r| StartupShift::decode(r).ok().map(Some),
    );
    ctx.log(format_args!(
        "boot: Shift {}",
        answer.map_or("no answer", StartupShift::word)
    ));
    answer
}

/// The storage report of the `kurafsd` that serves [`STORAGE_NODE`] now (`STARTUP_STATE`), or
/// `None` when none came within [`STORAGE_WAIT_NS`] (`Pending` waits). Logs `boot: storage
/// <class>` (`which` names the service: `normal` or `rescue`).
pub fn ask_storage(ctx: &Ctx, which: &str) -> Option<Storage> {
    let storage = ask(
        ctx,
        STORAGE_NODE,
        STORAGE_WAIT_NS,
        |b| StartupState.encode(b),
        |r| StorageReport::decode(r).ok().map(storage_of),
    );
    match storage {
        Some(s) => ctx.log(format_args!("boot: {which} storage {s:?}")),
        None => ctx.log(format_args!("boot: {which} storage: no answer")),
    }
    storage
}

/// One probe of the raw disk: an open without `WRITE`, closed at once. `sumi-blk` admits it
/// only with no writer left (open, or closing with requests in flight), so an admitted probe
/// is the driver's confirmation that the stopped storage service drained (owner ruling Q6).
pub fn probe(ctx: &Ctx) -> Probe {
    match supervise::open_in_view(ctx, RAW_DISK, deadline_after(REQUEST_NS)) {
        Ok(conn) => {
            let _ = handle_close(conn);
            Probe::Admitted
        }
        Err(status) => probe_of(status),
    }
}
