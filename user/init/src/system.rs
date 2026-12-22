//! The second stage of the service configuration (phase 10 stage 4, R93; Kura spec §8.3).
//!
//! The first stage, `/boot/etc/services.conf`, starts what the ramdisk holds; when it publishes
//! `/sys` (`kurafsd`, serving the sealed volume `sys`), `init` reads the second stage,
//! [`SYSTEM_CONFIG`], from it. Its services run from `/boot` or `/sys` (`supervise::program`
//! fetches a `/sys` program by `GetSlice`), and `init` supervises them as a second
//! [`Children`], on port keys from [`SYSTEM_CHILDREN_KEY`] up. The two stages are checked as
//! one configuration ([`sumi_config::two_stage`]); a stage-2 child's restarts and give-ups stay
//! within its own stage.
//!
//! `kurafsd` may still be opening its pool when the first stage's starts are done, and it reads
//! `/boot` as it starts: every wait here goes through `Ctx::wait`, so `init` serves `/boot`
//! meanwhile. A `NOT_FOUND` or `UNAVAILABLE` (not bound yet, restarting, or a `sys` without the
//! file) is tried again every [`RETRY_NS`] for at most [`SYSTEM_WAIT_NS`]; any other status
//! ends the wait at once, as the `IO` of a `kurafsd` with no Kura pool does (R96: no system,
//! and nothing waits for it). Without a second stage `init` logs
//! `no system on Kura (<status>); nothing more to start`. Without a rescue stage (the test
//! images) it goes on with the first stage; with one (KuraFS 6J-5) the boot decision falls back
//! to rescue, its cause from the last status (`sumi_supervise::boot::open_failure`, 6J-5b):
//! `NOT_FOUND` is no system, and so is `UNAVAILABLE` while `kurafsd` still runs (a pool that
//! serves no system, KuraFS 6L-2b: the one its record selects is missing or unusable, so its
//! `/sys` publish was refused and the mount is dead; a pool whose record names no default is
//! stopped at the storage report and never gets here); a storage service
//! that is gone, or did not serve otherwise (`IO`, a timeout, a closed peer), is a failed
//! storage service, and anything else (`ACCESS_DENIED`) a bad system configuration.
//!
//! Lines: `second stage: <n> services from /sys/etc/services.conf` (`n`: its direct children of
//! `init`); `no system on Kura (<status>); nothing more to start` (the file cannot be opened);
//! and a configuration error as the first stage's, `services.conf:<line>: <reason>` (or
//! `services.conf: /sys/etc/services.conf: <status>` for a file opened but not read, such as
//! one over 64 KiB), after which nothing of the second stage starts.

use alloc::vec::Vec;

use sumi_config::{Config, ROOT, SYS, SYSTEM_CONFIG};
use sumi_proto::{NOT_FOUND, Status, UNAVAILABLE};
use sumi_rt::supervise::{self, Children, Ctx, REQUEST_NS, StatusName};
use sumi_rt::{
    Handle, clock_get, deadline_after, debug_format, handle_close, timer_create, timer_set,
};
use sumi_supervise::boot::{SecondFailure, open_failure, read_failure};

use crate::CHILDREN_KEY;

/// How long `init` waits for [`SYSTEM_CONFIG`] once the first stage has started.
pub const SYSTEM_WAIT_NS: u64 = 30_000_000_000;
/// The second stage's port keys start here (its timer's is this one), far above the first
/// stage's ([`CHILDREN_KEY`]).
pub const SYSTEM_CHILDREN_KEY: u64 = CHILDREN_KEY + 0x1_0000;
/// How often a `NOT_FOUND` or `UNAVAILABLE` open is tried again.
const RETRY_NS: u64 = 50_000_000;
/// The largest second stage `init` reads (as `supervisor` reads a configuration).
const SYSTEM_CONFIG_MAX: usize = 64 << 10;

/// Reads and starts the second stage (see the module docs) when `first` (whose text is
/// `first_text`) publishes `/sys`; its children, started, for the loop to route their packets
/// to. `Ok(None)` when `first` does not publish `/sys` (nothing logged); why it did not start
/// otherwise (KuraFS 6J-5: the boot decision falls back to rescue on it): the file is not there
/// (`NoFile`), the storage service did not serve it (`StorageFailed`), it cannot be used
/// (`Unusable`), or no `Children` (`CannotSupervise`). `storage_alive` says, when the open
/// failed, whether the storage service still runs (`open_failure`).
pub fn second_stage(
    ctx: &Ctx,
    first: &Config,
    first_text: &str,
    log: Handle,
    hooks: &mut crate::graphical::Startup<impl supervise::Hooks>,
    storage_alive: impl Fn() -> bool,
) -> Result<Option<Children>, SecondFailure> {
    if !first.publishes(SYS) {
        return Ok(None);
    }
    let text = match read(ctx) {
        Ok(text) => text,
        Err(Failed::Open(status)) => {
            let _ = debug_format(
                log,
                format_args!(
                    "no system on Kura ({}); nothing more to start",
                    StatusName(status)
                ),
            );
            return Err(open_failure(status, storage_alive()));
        }
        Err(Failed::Read(status)) => {
            let _ = debug_format(
                log,
                format_args!("services.conf: {SYSTEM_CONFIG}: {}", StatusName(status)),
            );
            return Err(read_failure(status));
        }
    };
    let Ok(text) = core::str::from_utf8(&text) else {
        let _ = debug_format(
            log,
            format_args!("services.conf: {SYSTEM_CONFIG} is not UTF-8"),
        );
        return Err(SecondFailure::Unusable);
    };
    let second = match sumi_config::two_stage(first_text, text) {
        Ok((_, second)) => second,
        Err(e) => {
            let _ = debug_format(log, format_args!("services.conf:{e}"));
            return Err(SecondFailure::Unusable);
        }
    };
    let mut nodes: Vec<sumi_config::Node> = second.children_of(ROOT).cloned().collect();
    // Reading the second stage above requires a published system. Only
    // now is the boot latch final. Its trial tag describes this boot even
    // when the selector on disk changes later. A failed read must never
    // silently present an unmarked trial as a normal login.
    let mut bytes = [0; sumi_proto::storage::latch::LATCH_LEN];
    if let Some(latch) = hooks.latch {
        sumi_rt::vmo_read(latch, 0, &mut bytes).map_err(|_| SecondFailure::StorageFailed)?;
    }
    sumi_supervise::latch::mark_trial_login(&mut nodes, hooks.latch.map(|_| &bytes))?;
    let n = nodes.len();
    let mut children = match Children::new(nodes, false, SYSTEM_CHILDREN_KEY) {
        Ok(children) => children,
        Err(e) => {
            let _ = debug_format(
                log,
                format_args!("cannot supervise the second stage: {e:?}"),
            );
            return Err(SecondFailure::CannotSupervise);
        }
    };
    let _ = debug_format(
        log,
        format_args!("second stage: {n} services from {SYSTEM_CONFIG}"),
    );
    // `init` never escalates.
    let _ = children.start_with(ctx, hooks);
    Ok(Some(children))
}

/// Why [`SYSTEM_CONFIG`] could not be had.
enum Failed {
    /// It could not be opened: no system on Kura.
    Open(Status),
    /// It was opened but not read (larger than [`SYSTEM_CONFIG_MAX`], or its server failed):
    /// a configuration error.
    Read(Status),
}

/// [`SYSTEM_CONFIG`]'s bytes, waiting for it as the module docs say. Every wait for an answer
/// goes through `Ctx::wait` (ruling B6).
fn read(ctx: &Ctx) -> Result<Vec<u8>, Failed> {
    let deadline = deadline_after(SYSTEM_WAIT_NS);
    let conn = loop {
        match supervise::open_in_view(ctx, SYSTEM_CONFIG, deadline) {
            Err(status) if status == NOT_FOUND || status == UNAVAILABLE => {
                let next = clock_get().saturating_add(RETRY_NS);
                if next >= deadline {
                    return Err(Failed::Open(status));
                }
                pause(ctx, next);
            }
            result => break result.map_err(Failed::Open)?,
        }
    };
    let text =
        supervise::read_all_in_view(ctx, conn, SYSTEM_CONFIG_MAX, deadline_after(REQUEST_NS));
    let _ = handle_close(conn);
    text.map_err(Failed::Read)
}

/// Waits until `until` as `ctx` says (`init` serves `/boot` meanwhile), on a fresh timer that
/// is closed after, so that no watch is left on it; without `Ctx::wait` (or a timer), sleeps.
pub fn pause(ctx: &Ctx, until: u64) {
    if let (Some(wait), Ok(timer)) = (ctx.wait, timer_create()) {
        let set = timer_set(timer, until).is_ok();
        if set {
            // A timer is never readable: the wait ends at `until` (or early, on a packet of an
            // earlier wait; the caller tries again).
            let _ = wait(timer, sumi_rt::SIG_SIGNALED, until);
        }
        let _ = handle_close(timer);
        if set {
            return;
        }
    }
    supervise::sleep(until.saturating_sub(clock_get()));
}
