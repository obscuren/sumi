//! Exercises memory-object slices (`vmo_slice`, system call 73) through the system calls: a
//! slice is a page range of another object, shares its pages, keeps it alive, never has more
//! rights than the handle it was made from and is never written, mapped writable or pinned
//! (invariant M12). Exits with 0 if every rule held, otherwise with the number of the first
//! check that failed. Its bootstrap names its part:
//!
//! - `rules` (its own job, with `MANAGE`): everything a program can check alone, in order:
//!   [`ranges`], [`reads`] of an object it makes, [`refusals`], [`flat_bytes`] and
//!   [`outlives`]. Logs `slice_rules: rules held` if `debug_log` is there.
//! - `ranges` (its own job, with `MANAGE`): the ranges and objects `vmo_slice` refuses
//!   ([`ranges`], checks from 100).
//! - `reads` (an object of four pages): a slice reads its own range of the parent's bytes
//!   and nothing past it ([`reads`], checks from 200).
//! - `ctl` (a channel to the test), `full` (an object, with `VMO_RIGHTS`), `exec` (another,
//!   with `VMO_FROZEN_RIGHTS`), `plain` (`READ | DUPLICATE`) and `nodup` (`READ | MAP`): a
//!   slice's rights ([`rights_part`], checks from 300). It reports the handles of the slices it
//!   made, so that the test reads their rights in the handle table, and waits for `end`.
//! - `forged` (a slice whose handle the test gave `WRITE`, which no system call does) and
//!   `dma` (a DMA object): the slice itself refuses what its rights would allow
//!   ([`written`], checks from 400).
//! - `ctl` and `flat` (an object of four pages): a slice of a slice ([`flat`], checks from
//!   500). It reports both handles and waits for `end`.
//! - `outlives` (its own job, with `MANAGE`): a slice keeps its parent, and its parent's
//!   frames, until its own last handle and mapping are gone ([`outlives`], checks from 600).
//! - `serve` (a channel to its client) and `ctl`: a server whose job the test kills while
//!   its client still holds a slice it made ([`serve`], checks from 700). It says `served`
//!   on `ctl` and waits there until it is killed.
//! - `client` (a channel to its server) and `ctl`: that server's client, which maps the slice
//!   and reads it before and after the server's end, then lets go of it a step at a time as
//!   the test says ([`client`], checks from 800).
#![no_std]
#![no_main]

use sumi_rt::{
    Error, Handle, MAP_EXEC, MAP_WRITE, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, bootstrap,
    channel_create, channel_read, channel_write, deadline_after, debug_write, dma_pin,
    handle_close, handle_duplicate, job_usage, rights, touch_stack, vmo_create,
    vmo_create_on_touch, vmo_map, vmo_read, vmo_slice, vmo_unmap, vmo_write, wait_one,
};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return $n;
        }
    };
}

const PAGE: u64 = 4096;

/// Free user addresses for the mappings: below every zone a position-independent program
/// uses (its image is at 1 TiB or above, `sumi_abi::layout`).
const A: u64 = 0x1000_0000;
const B: u64 = 0x2000_0000;
const C: u64 = 0x3000_0000;

/// How long a part waits for the test: long, for TCG.
const WAIT_NS: u64 = 30_000_000_000;

/// How far down the stack the program reaches (rule E1: touched before any count of the
/// job's frames).
const REACH: usize = 16 << 10;

fn peek(addr: u64) -> u8 {
    // SAFETY: callers pass an address inside a live readable mapping.
    unsafe { core::ptr::read_volatile(addr as *const u8) }
}

fn poke(addr: u64, value: u8) {
    // SAFETY: callers pass an address inside a live writable mapping.
    unsafe { core::ptr::write_volatile(addr as *mut u8, value) }
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    touch_stack(REACH);
    let mut boot = bootstrap();
    let log = boot.take("debug_log");
    if let Some(job) = boot.take("rules") {
        let failed = rules(job);
        if let (0, Some(log)) = (failed, log) {
            let _ = debug_write(log, "slice_rules: rules held\n");
        }
        return failed;
    }
    if boot.take("ranges").is_some() {
        return ranges();
    }
    if let Some(parent) = boot.take("reads") {
        return reads(parent);
    }
    if let Some(job) = boot.take("outlives") {
        return outlives(job);
    }
    if let Some(forged) = boot.take("forged") {
        let Some(dma) = boot.take("dma") else {
            return 2;
        };
        return written(forged, dma);
    }
    let Some(ctl) = boot.take("ctl") else {
        return 1;
    };
    if let Some(peer) = boot.take("serve") {
        return serve(ctl, peer);
    }
    if let Some(peer) = boot.take("client") {
        return client(ctl, peer);
    }
    if let Some(parent) = boot.take("flat") {
        return flat(ctl, parent);
    }
    let (Some(full), Some(exec), Some(plain), Some(nodup)) = (
        boot.take("full"),
        boot.take("exec"),
        boot.take("plain"),
        boot.take("nodup"),
    ) else {
        return 2;
    };
    rights_part(ctl, full, exec, plain, nodup)
}

/// Everything a program can check alone.
fn rules(job: Handle) -> i64 {
    let failed = ranges();
    if failed != 0 {
        return failed;
    }
    // An object of its own, each page filled with a byte of its own.
    let Ok(parent) = vmo_create(4 * PAGE) else {
        return 10;
    };
    for page in 0..4u64 {
        check!(
            11,
            vmo_write(parent, page * PAGE, &[0x10 + page as u8; PAGE as usize]) == Ok(())
        );
    }
    let failed = reads(parent);
    if failed != 0 {
        return failed;
    }
    let failed = refusals(parent);
    if failed != 0 {
        return failed;
    }
    let failed = flat_bytes(parent);
    if failed != 0 {
        return failed;
    }
    check!(12, handle_close(parent) == Ok(()));
    outlives(job)
}

/// The ranges and objects `vmo_slice` refuses, and the order of its checks.
fn ranges() -> i64 {
    let Ok(v) = vmo_create(4 * PAGE) else {
        return 100;
    };
    let top = !(PAGE - 1);
    // Not whole pages.
    check!(101, vmo_slice(v, 1, PAGE) == Err(Error::Invalid));
    check!(102, vmo_slice(v, 0, PAGE + 1) == Err(Error::Invalid));
    check!(103, vmo_slice(v, PAGE - 1, 1) == Err(Error::Invalid));
    // Empty.
    check!(104, vmo_slice(v, 0, 0) == Err(Error::Invalid));
    check!(105, vmo_slice(v, PAGE, 0) == Err(Error::Invalid));
    // Outside the object: starting at its end, running past it, wrapping round.
    check!(106, vmo_slice(v, 4 * PAGE, PAGE) == Err(Error::Invalid));
    check!(107, vmo_slice(v, 3 * PAGE, 2 * PAGE) == Err(Error::Invalid));
    check!(108, vmo_slice(v, 0, 5 * PAGE) == Err(Error::Invalid));
    check!(109, vmo_slice(v, top, PAGE) == Err(Error::Invalid));
    check!(110, vmo_slice(v, PAGE, top) == Err(Error::Invalid));
    check!(111, vmo_slice(v, top, top) == Err(Error::Invalid));
    // The whole object and its last page are ranges.
    let (Ok(whole), Ok(last)) = (vmo_slice(v, 0, 4 * PAGE), vmo_slice(v, 3 * PAGE, PAGE)) else {
        return 112;
    };
    // The same of a slice: its own size counts, not its parent's.
    check!(113, vmo_slice(last, PAGE, PAGE) == Err(Error::Invalid));
    check!(114, vmo_slice(last, 0, 2 * PAGE) == Err(Error::Invalid));
    check!(115, vmo_slice(last, 0, 0) == Err(Error::Invalid));
    check!(116, vmo_slice(last, 8, PAGE) == Err(Error::Invalid));
    // A fill-on-touch object is never sliced, with a page there or without.
    let Ok(touch) = vmo_create_on_touch(4 * PAGE) else {
        return 117;
    };
    check!(118, vmo_slice(touch, 0, PAGE) == Err(Error::Invalid));
    check!(119, vmo_write(touch, 0, b"x") == Ok(()));
    check!(120, vmo_slice(touch, 0, PAGE) == Err(Error::Invalid));
    check!(121, vmo_slice(touch, 0, 4 * PAGE) == Err(Error::Invalid));
    // The handle is checked first: no handle, not a memory object, no DUPLICATE (a slice is a
    // second handle to the same pages), each also with a range that would be refused.
    check!(
        122,
        vmo_slice(Handle(0x7ff), 0, PAGE) == Err(Error::BadHandle)
    );
    check!(123, vmo_slice(Handle(0x7ff), 1, 0) == Err(Error::BadHandle));
    let Ok((end, other)) = channel_create() else {
        return 124;
    };
    check!(125, vmo_slice(end, 0, PAGE) == Err(Error::WrongType));
    let Ok(nodup) = handle_duplicate(v, rights::READ | rights::MAP | rights::WRITE) else {
        return 126;
    };
    check!(127, vmo_slice(nodup, 0, PAGE) == Err(Error::AccessDenied));
    check!(128, vmo_slice(nodup, 1, 0) == Err(Error::AccessDenied));
    // A closed handle names nothing.
    check!(129, handle_close(whole) == Ok(()));
    check!(130, vmo_slice(whole, 0, PAGE) == Err(Error::BadHandle));
    for h in [v, last, touch, end, other, nodup] {
        check!(131, handle_close(h) == Ok(()));
    }
    0
}

/// A slice of `parent` (four pages) reads its own range of the parent's bytes and nothing
/// past it; mapped, it is its own size.
fn reads(parent: Handle) -> i64 {
    // Pages 1 and 2.
    let Ok(slice) = vmo_slice(parent, PAGE, 2 * PAGE) else {
        return 200;
    };
    let mut ours = [0u8; 64];
    let mut theirs = [0u8; 64];
    // The same bytes as the parent's at the slice's offset: at its start, across its page
    // boundary, at its end.
    for (n, at) in [0, PAGE - 32, 2 * PAGE - 64].into_iter().enumerate() {
        check!(201 + n as i64, vmo_read(slice, at, &mut ours) == Ok(()));
        check!(
            204 + n as i64,
            vmo_read(parent, PAGE + at, &mut theirs) == Ok(())
        );
        check!(207 + n as i64, ours == theirs);
    }
    // And not the parent's first page (the pages differ: the test and `rules` fill each
    // with a byte of its own).
    check!(210, vmo_read(slice, 0, &mut ours) == Ok(()));
    check!(211, vmo_read(parent, 0, &mut theirs) == Ok(()));
    check!(212, ours != theirs);
    // Past the slice is `Invalid`, though the parent has a page there.
    check!(
        213,
        vmo_read(slice, 2 * PAGE, &mut ours[..1]) == Err(Error::Invalid)
    );
    check!(
        214,
        vmo_read(slice, 2 * PAGE - 32, &mut ours) == Err(Error::Invalid)
    );
    check!(
        215,
        vmo_read(slice, 3 * PAGE, &mut ours[..1]) == Err(Error::Invalid)
    );
    check!(
        216,
        vmo_read(slice, u64::MAX, &mut ours) == Err(Error::Invalid)
    );
    check!(217, vmo_read(slice, 2 * PAGE - 1, &mut ours[..1]) == Ok(()));
    // Mapped: two pages, the parent's second and third.
    check!(218, vmo_map(slice, A, 0) == Ok(A));
    check!(219, vmo_read(parent, PAGE, &mut theirs[..1]) == Ok(()));
    check!(220, peek(A) == theirs[0]);
    check!(
        221,
        vmo_read(parent, 3 * PAGE - 1, &mut theirs[..1]) == Ok(())
    );
    check!(222, peek(A + 2 * PAGE - 1) == theirs[0]);
    // The mapping ends there: the next page is free for another one.
    let Ok(next) = vmo_create(PAGE) else {
        return 223;
    };
    check!(224, vmo_map(next, A + 2 * PAGE, 0) == Ok(A + 2 * PAGE));
    check!(225, vmo_map(next, A + PAGE, 0) == Err(Error::Invalid));
    check!(226, vmo_unmap(A + 2 * PAGE) == Ok(()));
    // `vmo_unmap` takes the mapping whole, by its start.
    check!(227, vmo_unmap(A + PAGE) == Err(Error::Invalid));
    check!(228, vmo_unmap(A) == Ok(()));
    check!(229, handle_close(next) == Ok(()));
    check!(230, handle_close(slice) == Ok(()));
    0
}

/// What a slice of `parent` (four pages, a handle with `VMO_RIGHTS`) refuses, as a program
/// sees it: its handle has no `WRITE` and no `EXECUTE`, and no duplicate can add them.
fn refusals(parent: Handle) -> i64 {
    let Ok(slice) = vmo_slice(parent, 0, 2 * PAGE) else {
        return 40;
    };
    check!(41, vmo_write(slice, 0, b"x") == Err(Error::AccessDenied));
    check!(42, vmo_map(slice, A, MAP_WRITE) == Err(Error::AccessDenied));
    check!(43, vmo_map(slice, A, MAP_EXEC) == Err(Error::AccessDenied));
    check!(
        44,
        vmo_map(slice, A, MAP_WRITE | MAP_EXEC) == Err(Error::Invalid)
    );
    check!(
        45,
        handle_duplicate(slice, rights::READ | rights::WRITE) == Err(Error::AccessDenied)
    );
    check!(
        46,
        handle_duplicate(slice, rights::READ | rights::EXECUTE) == Err(Error::AccessDenied)
    );
    // What it has: READ, MAP, DUPLICATE and TRANSFER.
    let Ok(same) = handle_duplicate(
        slice,
        rights::READ | rights::MAP | rights::DUPLICATE | rights::TRANSFER,
    ) else {
        return 47;
    };
    // The pages are the parent's: what the parent's holder writes, the slice reads, through
    // a mapping too.
    check!(48, vmo_map(slice, A, 0) == Ok(A));
    let before = peek(A + PAGE + 7);
    check!(49, vmo_write(parent, PAGE + 7, &[!before]) == Ok(()));
    check!(50, peek(A + PAGE + 7) == !before);
    check!(51, vmo_map(parent, B, MAP_WRITE) == Ok(B));
    poke(B + 9, 0xa5);
    check!(52, peek(A + 9) == 0xa5);
    let mut one = [0u8; 1];
    check!(53, vmo_read(same, 9, &mut one) == Ok(()) && one[0] == 0xa5);
    // Put the parent's bytes back as they were.
    check!(54, vmo_write(parent, PAGE + 7, &[before]) == Ok(()));
    check!(55, vmo_write(parent, 9, &[0x10]) == Ok(()));
    check!(56, vmo_unmap(B) == Ok(()));
    check!(57, vmo_unmap(A) == Ok(()));
    // A slice of a handle with fewer rights has fewer: no MAP, then no READ.
    let Ok(no_map) = handle_duplicate(parent, rights::READ | rights::DUPLICATE) else {
        return 58;
    };
    let Ok(slice_no_map) = vmo_slice(no_map, 0, PAGE) else {
        return 59;
    };
    check!(60, vmo_map(slice_no_map, A, 0) == Err(Error::AccessDenied));
    check!(61, vmo_read(slice_no_map, 0, &mut one) == Ok(()));
    check!(
        62,
        handle_duplicate(slice_no_map, rights::MAP) == Err(Error::AccessDenied)
    );
    let Ok(dup_only) = handle_duplicate(parent, rights::DUPLICATE) else {
        return 63;
    };
    let Ok(slice_dup_only) = vmo_slice(dup_only, 0, PAGE) else {
        return 64;
    };
    check!(
        65,
        vmo_read(slice_dup_only, 0, &mut one) == Err(Error::AccessDenied)
    );
    for h in [slice, same, no_map, slice_no_map, dup_only, slice_dup_only] {
        check!(66, handle_close(h) == Ok(()));
    }
    0
}

/// A slice of a slice of `parent` (four pages) is a range of `parent`: its bytes are the
/// parent's at both offsets added, and it lives on when the slice it was made from is gone.
fn flat_bytes(parent: Handle) -> i64 {
    // Pages 1..4, then page 1 of that: the parent's page 2.
    let Ok(outer) = vmo_slice(parent, PAGE, 3 * PAGE) else {
        return 70;
    };
    let Ok(inner) = vmo_slice(outer, PAGE, PAGE) else {
        return 71;
    };
    check!(72, handle_close(outer) == Ok(()));
    let mut ours = [0u8; 32];
    let mut theirs = [0u8; 32];
    check!(73, vmo_read(inner, PAGE - 32, &mut ours) == Ok(()));
    check!(74, vmo_read(parent, 3 * PAGE - 32, &mut theirs) == Ok(()));
    check!(75, ours == theirs);
    check!(
        76,
        vmo_read(inner, PAGE, &mut ours[..1]) == Err(Error::Invalid)
    );
    check!(77, handle_close(inner) == Ok(()));
    0
}

/// A slice's rights: those of the handle it was made from, among `VMO_SLICE_RIGHTS`. The
/// test reads the rights of the reported handles in this process's handle table.
fn rights_part(ctl: Handle, full: Handle, exec: Handle, plain: Handle, nodup: Handle) -> i64 {
    let Ok(of_full) = vmo_slice(full, 0, PAGE) else {
        return 300;
    };
    let Ok(of_exec) = vmo_slice(exec, PAGE, PAGE) else {
        return 301;
    };
    let Ok(of_plain) = vmo_slice(plain, 0, PAGE) else {
        return 302;
    };
    // Without DUPLICATE on the parent there is no slice.
    check!(303, vmo_slice(nodup, 0, PAGE) == Err(Error::AccessDenied));
    // A slice of a slice has no more than the slice.
    let Ok(of_of_exec) = vmo_slice(of_exec, 0, PAGE) else {
        return 304;
    };
    let Ok(of_of_full) = vmo_slice(of_full, 0, PAGE) else {
        return 305;
    };
    // A narrowed duplicate of the executable one, sliced: no EXECUTE comes back.
    let Ok(narrow) = handle_duplicate(exec, rights::READ | rights::MAP | rights::DUPLICATE) else {
        return 306;
    };
    let Ok(of_narrow) = vmo_slice(narrow, 0, PAGE) else {
        return 307;
    };
    // None has WRITE, whatever its parent's handle had; EXECUTE only from EXECUTE.
    for (n, h) in [
        of_full, of_exec, of_plain, of_of_exec, of_of_full, of_narrow,
    ]
    .into_iter()
    .enumerate()
    {
        check!(
            310 + n as i64,
            vmo_write(h, 0, b"x") == Err(Error::AccessDenied)
        );
        check!(
            320 + n as i64,
            handle_duplicate(h, rights::WRITE) == Err(Error::AccessDenied)
        );
    }
    for (n, h) in [of_full, of_plain, of_of_full, of_narrow]
        .into_iter()
        .enumerate()
    {
        check!(
            330 + n as i64,
            handle_duplicate(h, rights::EXECUTE) == Err(Error::AccessDenied)
        );
    }
    check!(
        340,
        vmo_map(of_full, A, MAP_EXEC) == Err(Error::AccessDenied)
    );
    check!(
        341,
        vmo_map(of_narrow, A, MAP_EXEC) == Err(Error::AccessDenied)
    );
    check!(342, vmo_map(of_plain, A, 0) == Err(Error::AccessDenied));
    // The slices of the executable object map executable, and never writable.
    check!(343, vmo_map(of_exec, A, MAP_EXEC) == Ok(A));
    check!(344, vmo_map(of_of_exec, B, MAP_EXEC) == Ok(B));
    check!(345, peek(A) == peek(B));
    check!(
        346,
        vmo_map(of_exec, C, MAP_WRITE) == Err(Error::AccessDenied)
    );
    check!(347, vmo_unmap(A) == Ok(()));
    check!(348, vmo_unmap(B) == Ok(()));
    let mut report = [0u8; 8 + 6 * 8];
    report[..8].copy_from_slice(b"handles\0");
    for (slot, h) in report[8..].as_chunks_mut::<8>().0.iter_mut().zip([
        of_full, of_exec, of_plain, of_of_exec, of_of_full, of_narrow,
    ]) {
        *slot = h.0.to_le_bytes();
    }
    check!(350, channel_write(ctl, &report, &[]) == Ok(()));
    check!(351, next_is(ctl, b"end"));
    0
}

/// A slice refuses a write, a writable mapping and a pin by itself: `forged` is a slice's
/// handle with `WRITE`, which only the test can make.
fn written(forged: Handle, dma: Handle) -> i64 {
    check!(400, vmo_write(forged, 0, b"x") == Err(Error::Invalid));
    check!(401, vmo_write(forged, 0, b"") == Err(Error::Invalid));
    check!(402, vmo_map(forged, A, MAP_WRITE) == Err(Error::Invalid));
    let mut frames = [0u64; 4];
    check!(
        403,
        dma_pin(dma, forged, &mut frames) == Err(Error::Invalid)
    );
    // No frame's address came out with the refusal.
    check!(404, frames == [0; 4]);
    // Reading it and mapping it read-only are fine.
    let mut one = [0u8; 1];
    check!(405, vmo_read(forged, 0, &mut one) == Ok(()));
    check!(406, vmo_map(forged, A, 0) == Ok(A));
    check!(407, peek(A) == one[0]);
    // A slice of it is a slice like any other: its handle has no WRITE.
    let Ok(again) = vmo_slice(forged, 0, PAGE) else {
        return 408;
    };
    check!(409, vmo_write(again, 0, b"x") == Err(Error::AccessDenied));
    check!(410, vmo_unmap(A) == Ok(()));
    0
}

/// A slice of a slice: the test looks at both objects through the reported handles, then
/// has the first slice closed and reads through the second.
fn flat(ctl: Handle, parent: Handle) -> i64 {
    // Pages 1..4 of the parent, then pages 1..3 of that: the parent's 2..4.
    let Ok(outer) = vmo_slice(parent, PAGE, 3 * PAGE) else {
        return 500;
    };
    let Ok(inner) = vmo_slice(outer, PAGE, 2 * PAGE) else {
        return 501;
    };
    let mut report = [0u8; 8 + 2 * 8];
    report[..8].copy_from_slice(b"handles\0");
    report[8..16].copy_from_slice(&outer.0.to_le_bytes());
    report[16..].copy_from_slice(&inner.0.to_le_bytes());
    check!(502, channel_write(ctl, &report, &[]) == Ok(()));
    check!(503, next_is(ctl, b"close"));
    // Without the slice it was made from, and without the parent's handle.
    check!(504, handle_close(outer) == Ok(()));
    check!(505, handle_close(parent) == Ok(()));
    let mut ours = [0u8; 2];
    check!(506, vmo_read(inner, PAGE - 1, &mut ours) == Ok(()));
    // The test filled page `p` of the parent with `0x10 + p`: pages 2 and 3 here.
    check!(507, ours == [0x12, 0x13]);
    check!(
        508,
        vmo_read(inner, 2 * PAGE, &mut ours[..1]) == Err(Error::Invalid)
    );
    check!(509, channel_write(ctl, b"closed", &[]) == Ok(()));
    check!(510, next_is(ctl, b"end"));
    0
}

/// A slice keeps its parent alive, and the parent's frames charged, until the slice's own
/// last handle and last mapping are gone. `job` is this process's own job.
fn outlives(job: Handle) -> i64 {
    let frames = |job| job_usage(job).map(|usage| usage.frames);
    // A page table for the mappings below, made before the first count.
    let Ok(warm) = vmo_create(PAGE) else {
        return 600;
    };
    check!(601, vmo_map(warm, A, 0) == Ok(A));
    check!(602, vmo_unmap(A) == Ok(()));
    check!(603, handle_close(warm) == Ok(()));
    let Ok(base) = frames(job) else {
        return 604;
    };
    let Ok(parent) = vmo_create(8 * PAGE) else {
        return 605;
    };
    check!(606, frames(job) == Ok(base + 8));
    for page in 0..8u64 {
        check!(
            607,
            vmo_write(parent, page * PAGE, &[0x60 + page as u8]) == Ok(())
        );
    }
    // A slice costs no frame.
    let Ok(slice) = vmo_slice(parent, 2 * PAGE, 3 * PAGE) else {
        return 608;
    };
    check!(609, frames(job) == Ok(base + 8));
    // The parent's last handle goes: the slice still reads its bytes, and all eight frames
    // stay (the parent lives whole, not only the slice's pages).
    check!(610, handle_close(parent) == Ok(()));
    let mut one = [0u8; 1];
    for page in 0..3u64 {
        check!(611, vmo_read(slice, page * PAGE, &mut one) == Ok(()));
        check!(612, one[0] == 0x62 + page as u8);
    }
    check!(613, frames(job) == Ok(base + 8));
    // Mapped, then its last handle closed: the mapping keeps it.
    check!(614, vmo_map(slice, A, 0) == Ok(A));
    check!(615, handle_close(slice) == Ok(()));
    check!(616, peek(A) == 0x62 && peek(A + 2 * PAGE) == 0x64);
    check!(617, frames(job) == Ok(base + 8));
    // The mapping goes: so does the parent, with its frames.
    check!(618, vmo_unmap(A) == Ok(()));
    check!(619, frames(job) == Ok(base));
    0
}

/// The bytes [`serve`] fills page `p` of its object with.
const SERVED: u8 = 0x70;

/// A server: makes an object of four pages (page `p` filled with `SERVED + p`) and two slices
/// of it, pages 1..3 and 2..4, hands the first to its client on `peer` and keeps the object
/// and the second. Says `served` on `ctl`, then waits there: the test kills its job. Never
/// ends 0 by itself (it ends 706 if the test sends anything, or nothing within its wait).
fn serve(ctl: Handle, peer: Handle) -> i64 {
    let Ok(parent) = vmo_create(4 * PAGE) else {
        return 700;
    };
    for page in 0..4u64 {
        check!(
            701,
            vmo_write(parent, page * PAGE, &[SERVED + page as u8; PAGE as usize]) == Ok(())
        );
    }
    let Ok(first) = vmo_slice(parent, PAGE, 2 * PAGE) else {
        return 702;
    };
    let Ok(_second) = vmo_slice(parent, 2 * PAGE, 2 * PAGE) else {
        return 703;
    };
    check!(704, channel_write(peer, b"slice", &[first]) == Ok(()));
    check!(705, channel_write(ctl, b"served", &[]) == Ok(()));
    // Holds the object and the second slice until its job is killed.
    let _ = next_is(ctl, b"never");
    706
}

/// Whether the two pages mapped at `A` and the slice `slice` both read as [`serve`]'s pages 1
/// and 2: at each page's first and last byte, and across the boundary between them.
fn reads_served(slice: Handle) -> bool {
    let mut two = [0u8; 2];
    let first = SERVED + 1;
    let second = SERVED + 2;
    vmo_read(slice, PAGE - 1, &mut two) == Ok(())
        && two == [first, second]
        && vmo_read(slice, 0, &mut two[..1]) == Ok(())
        && two[0] == first
        && vmo_read(slice, 2 * PAGE - 1, &mut two[..1]) == Ok(())
        && two[0] == second
        && vmo_read(slice, 2 * PAGE, &mut two[..1]) == Err(Error::Invalid)
        && peek(A) == first
        && peek(A + PAGE - 1) == first
        && peek(A + PAGE) == second
        && peek(A + 2 * PAGE - 1) == second
}

/// A client of [`serve`]: takes the slice from `peer`, maps it read-only at `A` and reads it,
/// says `mapped`; at `read` (the server's job is gone by then) reads it again through both and
/// says `read`; at `close` closes its handle and reads through the mapping, `closed`; at
/// `unmap` unmaps it, `unmapped`; and ends at `end`.
fn client(ctl: Handle, peer: Handle) -> i64 {
    let mut buf = [0u8; 16];
    let mut handles = [Handle(0); 1];
    let mut info = MsgInfo::default();
    let taken = loop {
        match channel_read(peer, &mut buf, &mut handles, &mut info) {
            Err(Error::ShouldWait) => {
                if wait_one(peer, SIG_READABLE, deadline_after(WAIT_NS)).is_err() {
                    return 800;
                }
            }
            other => break other,
        }
    };
    check!(801, taken == Ok(()));
    check!(
        802,
        &buf[..info.bytes as usize] == b"slice" && info.handles == 1
    );
    let slice = handles[0];
    check!(803, vmo_map(slice, A, 0) == Ok(A));
    check!(804, reads_served(slice));
    check!(805, channel_write(ctl, b"mapped", &[]) == Ok(()));
    check!(806, next_is(ctl, b"read"));
    check!(807, reads_served(slice));
    check!(808, channel_write(ctl, b"read", &[]) == Ok(()));
    check!(809, next_is(ctl, b"close"));
    check!(810, handle_close(slice) == Ok(()));
    check!(
        811,
        peek(A) == SERVED + 1 && peek(A + 2 * PAGE - 1) == SERVED + 2
    );
    check!(812, channel_write(ctl, b"closed", &[]) == Ok(()));
    check!(813, next_is(ctl, b"unmap"));
    check!(814, vmo_unmap(A) == Ok(()));
    check!(815, channel_write(ctl, b"unmapped", &[]) == Ok(()));
    check!(816, next_is(ctl, b"end"));
    0
}

/// Whether the test's next step on `ctl` is `expected` (a bounded wait).
fn next_is(ctl: Handle, expected: &[u8]) -> bool {
    let mut buf = [0u8; 16];
    let mut info = MsgInfo::default();
    loop {
        match channel_read(ctl, &mut buf, &mut [], &mut info) {
            Ok(()) => return &buf[..info.bytes as usize] == expected,
            Err(Error::ShouldWait) => {
                if wait_one(ctl, SIG_READABLE | SIG_PEER_CLOSED, deadline_after(WAIT_NS)).is_err() {
                    return false;
                }
            }
            Err(_) => return false,
        }
    }
}
