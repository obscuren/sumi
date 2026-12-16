//! Exercises `vmo_freeze` (system call 77, phase 7.8 Task 3; invariants M15, M6, M14, H2)
//! through the system calls: a memory object frozen through the code authority is never
//! written again, by any handle or process, and the new handle it gives maps it executable.
//! Exits with 0 if every rule held, otherwise with the number of the first check that failed.
//! Its bootstrap names its part:
//!
//! - `gives` (the code authority) and `ctl` (a channel to the test): freezes an object of its
//!   own and reports the old handle and the new one, so that the test reads their rights in
//!   the handle table; waits for `end` ([`gives`], checks from 100).
//! - `order` (the code authority), `weak` (the authority without `CODE`), `slice` (a slice
//!   whose handle the test gave `WRITE`, which no call does), `mmio` (device memory whose
//!   handle the test gave `DUPLICATE`) and `fb` (the framebuffer's object, the same): every
//!   refusal in the order the call checks, each leaving the handle table as it was
//!   ([`order`], checks from 200).
//! - `busy` (the code authority) and `dma` (a DMA object): `Busy` while this process maps the
//!   object writable or a device holds it pinned, success once that is gone ([`busy`],
//!   checks from 300).
//! - `mapper` (an object) and `ctl`: another process's writable mapping, held until the test
//!   says `unmap` ([`mapper`], checks from 400).
//! - `never` (the code authority), `dma` and `ctl`: after the freeze, the old handle writes,
//!   maps writable and pins nothing; a read-only mapping made before still reads
//!   ([`never`], checks from 500). Says `frozen` on `ctl` once it has frozen the object it
//!   was given as `vmo`.
//! - `other` (an object, a duplicate the test made before anything froze it), `dma` and
//!   `ctl`: the same through that duplicate in this second process ([`other`], checks from
//!   600). Says `ready` once it has mapped the object read-only, then waits for `go`.
//! - `exec` (the code authority): the frozen handle maps executable and runs, a slice of it
//!   too; a slice made before the freeze never has `EXECUTE` ([`exec`], checks from 700).
//! - `charges` (the code authority) and `job` (its own, with `MANAGE`): the freeze charges
//!   the job nothing ([`charges`], checks from 800).
//! - `weak` alone, with `hardware` (the hardware authority): no code authority, another
//!   object in its place, the authority without `CODE`: refused, nothing frozen
//!   ([`authority`], checks from 900).
//! - `runs` (the code authority), `job` (its own, with `SPAWN`) and `self_elf` (this
//!   program's file in an object of its own): freezes its file and starts a copy of itself
//!   from the frozen handle, which exits with [`CHILD_EXIT`] ([`runs`], checks from 1000).
//!
//! A process with no handles at all is that copy: it exits with [`CHILD_EXIT`].
#![no_std]
#![no_main]

use sumi_rt::{
    Error, Handle, MAP_EXEC, MAP_REPLACE, MAP_WRITE, MsgInfo, SIG_EXITED, SIG_PEER_CLOSED,
    SIG_READABLE, STATUS_EXITED, VMO_FROZEN_RIGHTS, bootstrap, channel_read, channel_write,
    deadline_after, debug_write, dma_pin, dma_unpin, handle_close, handle_duplicate, job_usage,
    port_create, process_status, rights, spawn, touch_stack, vm_protect, vm_unmap, vmo_create,
    vmo_create_on_touch, vmo_freeze, vmo_map, vmo_map_range, vmo_read, vmo_slice, vmo_unmap,
    vmo_write, wait_one,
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
const D: u64 = 0x4000_0000;

/// How long a part waits for the test: long, for TCG.
const WAIT_NS: u64 = 30_000_000_000;

/// How far down the stack the program reaches (rule E1: touched before any count of the
/// job's frames).
const REACH: usize = 16 << 10;

/// What the copy [`runs`] starts exits with.
const CHILD_EXIT: i64 = 77;

/// `ret`: the one instruction the executable checks run.
#[cfg(target_arch = "x86_64")]
const RET: &[u8] = &[0xc3];
#[cfg(target_arch = "aarch64")]
const RET: &[u8] = &0xd65f03c0u32.to_le_bytes();

fn peek(addr: u64) -> u8 {
    // SAFETY: callers pass an address inside a live readable mapping.
    unsafe { core::ptr::read_volatile(addr as *const u8) }
}

fn poke(addr: u64, value: u8) {
    // SAFETY: callers pass an address inside a live writable mapping.
    unsafe { core::ptr::write_volatile(addr as *mut u8, value) }
}

/// Calls the code at `addr`: a `ret` in a live executable mapping.
fn call(addr: u64) {
    // SAFETY: callers pass the address of a `ret` instruction in a live executable mapping,
    // which returns at once and touches nothing.
    let f: extern "C" fn() = unsafe { core::mem::transmute(addr as *const ()) };
    f();
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    touch_stack(REACH);
    let mut boot = bootstrap();
    let log = boot.take("debug_log");
    let code = boot.take("code");
    let failed = part(&mut boot, code);
    if let (0, Some(log)) = (failed, log) {
        let _ = debug_write(log, "freeze_rules: rules held\n");
    }
    failed
}

/// Runs the part the bootstrap names.
fn part(boot: &mut sumi_rt::Bootstrap, code: Option<Handle>) -> i64 {
    let ctl = boot.take("ctl");
    let dma = boot.take("dma");
    match code {
        Some(code) => {
            if boot.take("gives").is_some() {
                return ctl.map_or(2, |ctl| gives(code, ctl));
            }
            if let (Some(weak), Some(slice), Some(mmio), Some(fb)) = (
                boot.take("weak"),
                boot.take("slice"),
                boot.take("mmio"),
                boot.take("fb"),
            ) {
                return order(code, weak, slice, mmio, fb);
            }
            if boot.take("busy").is_some() {
                return dma.map_or(2, |dma| busy(code, dma));
            }
            if let (Some(vmo), Some(ctl), Some(dma)) = (boot.take("never"), ctl, dma) {
                return never(code, vmo, dma, ctl);
            }
            if boot.take("exec").is_some() {
                return exec(code);
            }
            if let Some(job) = boot.take("charges") {
                return charges(code, job);
            }
            if let (Some(job), Some(elf)) = (boot.take("runs"), boot.take("self_elf")) {
                return runs(code, job, elf);
            }
            3
        }
        None => {
            if let (Some(vmo), Some(ctl)) = (boot.take("mapper"), ctl) {
                return mapper(vmo, ctl);
            }
            if let (Some(vmo), Some(ctl), Some(dma)) = (boot.take("other"), ctl, dma) {
                return other(vmo, dma, ctl);
            }
            if let (Some(weak), Some(hardware)) = (boot.take("weak"), boot.take("hardware")) {
                return authority(weak, hardware);
            }
            // No handles at all: the copy `runs` started from a frozen object.
            if ctl.is_none() && dma.is_none() {
                return CHILD_EXIT;
            }
            4
        }
    }
}

/// Whether the next message on `ctl` is `expected`, waiting for it.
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

/// A new object of `pages` pages, page `p` filled with the byte `0x10 + p`.
fn filled(pages: u64) -> Result<Handle, Error> {
    let vmo = vmo_create(pages * PAGE)?;
    for page in 0..pages {
        vmo_write(vmo, page * PAGE, &[0x10 + page as u8; PAGE as usize])?;
    }
    Ok(vmo)
}

/// Whether `vmo` is still written as any object is: a write goes through and reads back,
/// and it maps writable (and is unmapped again). What a refused freeze must leave.
fn still_writable(vmo: Handle) -> bool {
    let mut back = [0u8; 1];
    vmo_write(vmo, 1, &[0x5a]).is_ok()
        && vmo_read(vmo, 1, &mut back).is_ok()
        && back[0] == 0x5a
        && vmo_map(vmo, D, MAP_WRITE) == Ok(D)
        && vmo_unmap(D).is_ok()
}

/// The slot the next new handle takes: a handle made and closed at once. A call that leaves
/// the table as it was leaves the same slot at the head of the free list.
fn next_slot(code: Handle) -> u64 {
    match handle_duplicate(code, rights::DUPLICATE) {
        Ok(h) => {
            let _ = handle_close(h);
            h.0 & 0xffff
        }
        Err(_) => u64::MAX,
    }
}

/// `gives`: the freeze returns a second handle; the first stays and still reads.
fn gives(code: Handle, ctl: Handle) -> i64 {
    let Ok(vmo) = filled(2) else {
        return 100;
    };
    let Ok(frozen) = vmo_freeze(code, vmo) else {
        return 101;
    };
    check!(102, frozen != vmo);
    // Both name the object: both read its bytes.
    let (mut a, mut b) = ([0u8; 8], [0u8; 8]);
    check!(103, vmo_read(vmo, PAGE, &mut a) == Ok(()));
    check!(104, vmo_read(frozen, PAGE, &mut b) == Ok(()));
    check!(105, a == [0x11; 8] && a == b);
    // A second freeze of the same object, through either handle: one freeze, one new
    // handle (the frozen handle has no WRITE, so it is refused by its rights first).
    check!(106, vmo_freeze(code, vmo) == Err(Error::Invalid));
    check!(107, vmo_freeze(code, frozen) == Err(Error::AccessDenied));
    let mut report = [0u8; 8 + 2 * 8];
    report[..8].copy_from_slice(b"handles\0");
    report[8..16].copy_from_slice(&vmo.0.to_le_bytes());
    report[16..].copy_from_slice(&frozen.0.to_le_bytes());
    check!(108, channel_write(ctl, &report, &[]) == Ok(()));
    check!(109, next_is(ctl, b"end"));
    0
}

/// `order`: each refusal, in the order of the checks; a handle that fails two checks gets
/// the earlier one's error; none changes the handle table or freezes anything.
fn order(code: Handle, weak: Handle, slice: Handle, mmio: Handle, fb: Handle) -> i64 {
    let (Ok(target), Ok(port), Ok(on_touch), Ok(done)) = (
        filled(2),
        port_create(),
        vmo_create_on_touch(2 * PAGE),
        filled(1),
    ) else {
        return 200;
    };
    let Ok(_) = vmo_freeze(code, done) else {
        return 201;
    };
    // `target` without each of the rights the call asks; a true slice (no WRITE).
    let (Ok(no_read), Ok(no_write), Ok(no_dup), Ok(true_slice)) = (
        handle_duplicate(target, rights::WRITE | rights::MAP | rights::DUPLICATE),
        handle_duplicate(target, rights::READ | rights::MAP | rights::DUPLICATE),
        handle_duplicate(target, rights::READ | rights::WRITE | rights::MAP),
        vmo_slice(target, 0, PAGE),
    ) else {
        return 202;
    };
    // A handle value that names nothing.
    let bad = Handle(0x7fff_0000_0abc);
    let busy = {
        let Ok(v) = filled(1) else {
            return 203;
        };
        check!(204, vmo_map(v, C, MAP_WRITE) == Ok(C));
        v
    };
    let slot = next_slot(code);
    check!(205, slot != u64::MAX);
    let cases: [(Handle, Handle, Error); 25] = [
        // 1. `code`, whatever `vmo` is.
        (bad, bad, Error::BadHandle),
        (bad, target, Error::BadHandle),
        (target, bad, Error::WrongType),
        (port, target, Error::WrongType),
        (target, target, Error::WrongType),
        (weak, bad, Error::AccessDenied),
        (weak, target, Error::AccessDenied),
        (weak, done, Error::AccessDenied),
        // 2. `vmo`, whatever its object is.
        (code, bad, Error::BadHandle),
        (code, port, Error::WrongType),
        (code, code, Error::WrongType),
        (code, no_read, Error::AccessDenied),
        (code, no_write, Error::AccessDenied),
        (code, no_dup, Error::AccessDenied),
        (code, true_slice, Error::AccessDenied),
        // 3. The object: a slice (forged WRITE), fill-on-touch, device memory, the
        // framebuffer, frozen already. Before room and before busy.
        (code, slice, Error::Invalid),
        (code, on_touch, Error::Invalid),
        (code, mmio, Error::Invalid),
        (code, fb, Error::Invalid),
        (code, done, Error::Invalid),
        // 5. Busy: mapped writable here.
        (code, busy, Error::Busy),
        // Again, so that a refusal changed nothing for the next try.
        (weak, busy, Error::AccessDenied),
        (code, busy, Error::Busy),
        (code, on_touch, Error::Invalid),
        (code, done, Error::Invalid),
    ];
    for (i, (c, v, want)) in cases.into_iter().enumerate() {
        check!(210 + i as i64, vmo_freeze(c, v) == Err(want));
        check!(240 + i as i64, next_slot(code) == slot);
    }
    // The fill-on-touch object mapped writable is still `Invalid`: the object before busy.
    check!(266, vmo_map(on_touch, B, MAP_WRITE) == Ok(B));
    check!(267, vmo_freeze(code, on_touch) == Err(Error::Invalid));
    check!(268, vmo_unmap(B) == Ok(()));
    // Nothing was frozen: `target` and the fill-on-touch object are written as before.
    check!(270, still_writable(target));
    check!(271, still_writable(on_touch));

    // 4. Room: with the handle table full, `NoMemory` for an object that would freeze and for
    // one that is busy (room before busy), and still `Invalid` for one that is frozen or
    // fill-on-touch (the object before room). Nothing is frozen.
    let mut extra = None;
    loop {
        match handle_duplicate(code, rights::DUPLICATE) {
            Ok(h) => extra = Some(h),
            Err(Error::NoMemory) => break,
            Err(_) => return 280,
        }
    }
    let Some(extra) = extra else {
        return 281;
    };
    check!(282, vmo_freeze(code, target) == Err(Error::NoMemory));
    check!(283, vmo_freeze(code, busy) == Err(Error::NoMemory));
    check!(284, vmo_freeze(code, done) == Err(Error::Invalid));
    check!(285, vmo_freeze(code, on_touch) == Err(Error::Invalid));
    check!(286, vmo_freeze(weak, target) == Err(Error::AccessDenied));
    // Still full: no refusal took a slot or gave one back.
    check!(
        287,
        handle_duplicate(code, rights::DUPLICATE) == Err(Error::NoMemory)
    );
    check!(288, vmo_write(target, 1, &[0x5a]) == Ok(()));
    // One slot free: the freeze goes through, into it.
    check!(289, handle_close(extra) == Ok(()));
    check!(290, vmo_freeze(code, target).is_ok());
    check!(291, vmo_write(target, 1, &[0x5a]) == Err(Error::Invalid));
    check!(
        292,
        handle_duplicate(code, rights::DUPLICATE) == Err(Error::NoMemory)
    );
    0
}

/// `busy`: `Busy` while this process maps the object writable (whole, or a range of it) or a
/// device holds it pinned; it freezes once that is gone. A mapping `vm_protect` made
/// read-only no longer counts.
fn busy(code: Handle, dma: Handle) -> i64 {
    // A writable mapping of the whole object.
    let Ok(v) = filled(2) else {
        return 300;
    };
    check!(301, vmo_map(v, A, MAP_WRITE) == Ok(A));
    poke(A, 0x21);
    check!(302, vmo_freeze(code, v) == Err(Error::Busy));
    // A read-only mapping beside it does not change that.
    check!(303, vmo_map(v, B, 0) == Ok(B));
    check!(304, vmo_freeze(code, v) == Err(Error::Busy));
    check!(305, vmo_unmap(A) == Ok(()));
    check!(306, vmo_freeze(code, v).is_ok());
    // The read-only mapping still reads what was written.
    check!(307, peek(B) == 0x21);
    check!(308, vmo_unmap(B) == Ok(()));

    // A writable range of it, then the same range made read-only.
    let Ok(w) = filled(2) else {
        return 310;
    };
    check!(311, vmo_map_range(w, C, PAGE, PAGE, MAP_WRITE) == Ok(()));
    check!(312, vmo_freeze(code, w) == Err(Error::Busy));
    check!(313, vm_protect(C, PAGE) == Ok(()));
    check!(314, vmo_freeze(code, w).is_ok());
    check!(315, peek(C) == 0x11);
    check!(316, vm_unmap(C, PAGE) == Ok(()));

    // A writable range replaced by a read-only one.
    let Ok(r) = filled(1) else {
        return 320;
    };
    check!(321, vmo_map_range(r, C, 0, PAGE, MAP_WRITE) == Ok(()));
    check!(322, vmo_freeze(code, r) == Err(Error::Busy));
    check!(323, vmo_map_range(r, C, 0, PAGE, MAP_REPLACE) == Ok(()));
    check!(324, vmo_freeze(code, r).is_ok());
    check!(325, vm_unmap(C, PAGE) == Ok(()));

    // Pinned for a device.
    let Ok(p) = filled(2) else {
        return 330;
    };
    let mut out = [0u64; 2];
    check!(331, dma_pin(dma, p, &mut out) == Ok(2));
    check!(332, vmo_freeze(code, p) == Err(Error::Busy));
    check!(333, dma_unpin(dma, p) == Ok(()));
    check!(334, vmo_freeze(code, p).is_ok());
    0
}

/// `mapper`: holds a writable mapping of `vmo` in this second process until the test says
/// `unmap`.
fn mapper(vmo: Handle, ctl: Handle) -> i64 {
    check!(400, vmo_map(vmo, A, MAP_WRITE) == Ok(A));
    poke(A, 0x44);
    check!(401, channel_write(ctl, b"mapped", &[]) == Ok(()));
    check!(402, next_is(ctl, b"unmap"));
    check!(403, vmo_unmap(A) == Ok(()));
    check!(404, channel_write(ctl, b"unmapped", &[]) == Ok(()));
    check!(405, next_is(ctl, b"end"));
    0
}

/// What a frozen object refuses through `vmo`, a handle to it that has `WRITE`, `MAP` and
/// `READ`, and `dma`; a read-only mapping of it at `ro`, made before the freeze, still reads
/// `first`. Checks from `n`. The pin is tried first on an object of this process's own of
/// the same size, which it pins (pre-flight A6): so a refused pin is the frozen object's
/// refusal, never the arguments'.
fn refuses(vmo: Handle, dma: Handle, ro: u64, first: u8, n: i64) -> i64 {
    check!(n, vmo_write(vmo, 0, b"x") == Err(Error::Invalid));
    check!(n + 1, vmo_write(vmo, 0, b"") == Err(Error::Invalid));
    check!(n + 2, vmo_map(vmo, A, MAP_WRITE) == Err(Error::Invalid));
    check!(
        n + 3,
        vmo_map_range(vmo, A, 0, PAGE, MAP_WRITE) == Err(Error::Invalid)
    );
    check!(
        n + 4,
        vmo_map_range(vmo, A, PAGE, PAGE, MAP_WRITE | MAP_REPLACE) == Err(Error::Invalid)
    );
    // Over the read-only mapping itself: refused, and the old page stays mapped.
    check!(
        n + 5,
        vmo_map_range(vmo, ro, 0, PAGE, MAP_WRITE | MAP_REPLACE) == Err(Error::Invalid)
    );
    check!(n + 6, peek(ro) == first);
    let Ok(plain) = filled(2) else {
        return n + 7;
    };
    let mut out = [0u64; 2];
    check!(n + 8, dma_pin(dma, plain, &mut out) == Ok(2));
    check!(n + 9, out[0] != 0 && out[1] != 0);
    check!(n + 10, dma_unpin(dma, plain) == Ok(()));
    out = [0; 2];
    check!(n + 11, dma_pin(dma, vmo, &mut out) == Err(Error::Invalid));
    check!(n + 12, out == [0, 0]);
    // What a refusal leaves: still read-only and readable, readable through the kernel.
    let mut back = [0u8; 4];
    check!(n + 13, vmo_read(vmo, 0, &mut back) == Ok(()));
    check!(n + 14, back == [first; 4]);
    check!(n + 15, peek(ro) == first && peek(ro + PAGE) == first + 1);
    // A read-only mapping is still fine, whole or a range.
    check!(n + 16, vmo_map(vmo, A, 0) == Ok(A));
    check!(n + 17, peek(A) == first);
    check!(n + 18, vmo_unmap(A) == Ok(()));
    0
}

/// `never`: maps `vmo` read-only, freezes it, says `frozen`; then the old handle refuses
/// every write ([`refuses`]) and the new one has no `WRITE` to try.
fn never(code: Handle, vmo: Handle, dma: Handle, ctl: Handle) -> i64 {
    check!(500, vmo_map(vmo, B, 0) == Ok(B));
    let first = peek(B);
    let Ok(frozen) = vmo_freeze(code, vmo) else {
        return 501;
    };
    check!(502, channel_write(ctl, b"frozen", &[]) == Ok(()));
    let failed = refuses(vmo, dma, B, first, 510);
    if failed != 0 {
        return failed;
    }
    check!(540, vmo_write(frozen, 0, b"x") == Err(Error::AccessDenied));
    check!(
        541,
        vmo_map(frozen, A, MAP_WRITE) == Err(Error::AccessDenied)
    );
    check!(
        542,
        handle_duplicate(frozen, rights::WRITE) == Err(Error::AccessDenied)
    );
    check!(
        543,
        dma_pin(dma, frozen, &mut [0u64; 2]) == Err(Error::AccessDenied)
    );
    check!(544, vmo_unmap(B) == Ok(()));
    0
}

/// `other`: maps its duplicate (taken before the freeze) read-only, says `ready`, waits for
/// `go` (the object is frozen by then), then finds every write refused ([`refuses`]).
fn other(vmo: Handle, dma: Handle, ctl: Handle) -> i64 {
    check!(600, vmo_map(vmo, B, 0) == Ok(B));
    let first = peek(B);
    check!(601, channel_write(ctl, b"ready", &[]) == Ok(()));
    check!(602, next_is(ctl, b"go"));
    let failed = refuses(vmo, dma, B, first, 610);
    if failed != 0 {
        return failed;
    }
    check!(640, vmo_unmap(B) == Ok(()));
    0
}

/// `exec`: the frozen handle maps executable and the code there runs, a slice of it too; a
/// slice made from the writable handle before the freeze has no `EXECUTE`, and never gets it.
fn exec(code: Handle) -> i64 {
    let Ok(vmo) = filled(2) else {
        return 700;
    };
    check!(701, vmo_write(vmo, 0, RET) == Ok(()));
    check!(702, vmo_write(vmo, PAGE, RET) == Ok(()));
    let Ok(before) = vmo_slice(vmo, PAGE, PAGE) else {
        return 703;
    };
    check!(
        704,
        vmo_map(before, A, MAP_EXEC) == Err(Error::AccessDenied)
    );
    let Ok(frozen) = vmo_freeze(code, vmo) else {
        return 705;
    };
    // The frozen handle maps executable; the code runs.
    check!(706, vmo_map(frozen, A, MAP_EXEC) == Ok(A));
    call(A);
    call(A + PAGE);
    // The old handle still has no EXECUTE, nor the slice made before: neither gains anything.
    check!(707, vmo_map(vmo, B, MAP_EXEC) == Err(Error::AccessDenied));
    check!(
        708,
        vmo_map(before, B, MAP_EXEC) == Err(Error::AccessDenied)
    );
    check!(
        709,
        handle_duplicate(before, rights::EXECUTE) == Err(Error::AccessDenied)
    );
    check!(
        710,
        handle_duplicate(vmo, rights::EXECUTE) == Err(Error::AccessDenied)
    );
    // A slice of the frozen handle has EXECUTE (and never WRITE); it maps executable beside
    // the whole object's mapping, and runs.
    let Ok(after) = vmo_slice(frozen, PAGE, PAGE) else {
        return 711;
    };
    check!(712, vmo_map(after, B, MAP_EXEC) == Ok(B));
    call(B);
    check!(
        713,
        handle_duplicate(after, rights::WRITE) == Err(Error::AccessDenied)
    );
    // The slice made before is the same pages: it reads them, mapped read-only.
    check!(714, vmo_map(before, C, 0) == Ok(C));
    check!(715, peek(C) == RET[0]);
    // A duplicate of the frozen handle, narrowed, keeps what it keeps; widened, refused.
    let Ok(dup) = handle_duplicate(frozen, VMO_FROZEN_RIGHTS) else {
        return 716;
    };
    check!(717, vmo_map(dup, D, MAP_EXEC) == Ok(D));
    call(D);
    check!(
        718,
        handle_duplicate(frozen, VMO_FROZEN_RIGHTS | rights::WRITE) == Err(Error::AccessDenied)
    );
    for at in [A, B, C, D] {
        check!(719, vmo_unmap(at) == Ok(()));
    }
    0
}

/// `charges`: the freeze charges the job no frame and no kernel byte (a free slot in the
/// handle table first, so that the new handle grows nothing).
fn charges(code: Handle, job: Handle) -> i64 {
    let Ok(vmo) = filled(4) else {
        return 800;
    };
    // A slot made and freed: the new handle goes there, and the table does not grow.
    let Ok(spare) = handle_duplicate(code, rights::DUPLICATE) else {
        return 801;
    };
    check!(802, handle_close(spare) == Ok(()));
    let Ok(before) = job_usage(job) else {
        return 803;
    };
    let Ok(frozen) = vmo_freeze(code, vmo) else {
        return 804;
    };
    let Ok(after) = job_usage(job) else {
        return 805;
    };
    check!(806, after.frames == before.frames);
    check!(807, after.kernel_bytes == before.kernel_bytes);
    // Closing the old handle frees nothing either: the new one holds the object.
    check!(808, handle_close(vmo) == Ok(()));
    let Ok(closed) = job_usage(job) else {
        return 809;
    };
    check!(810, closed.frames == before.frames);
    // The last handle gone, the object is: its four frames leave the job.
    check!(811, handle_close(frozen) == Ok(()));
    let Ok(gone) = job_usage(job) else {
        return 812;
    };
    check!(813, gone.frames + 4 == before.frames);
    0
}

/// `authority`: with no code authority, nothing freezes: no handle, another object in its
/// place (the hardware authority, a memory object, a port), the authority without `CODE`
/// (and no duplicate of it gains `CODE`).
fn authority(weak: Handle, hardware: Handle) -> i64 {
    let (Ok(vmo), Ok(port)) = (filled(1), port_create()) else {
        return 900;
    };
    check!(901, vmo_freeze(Handle(0), vmo) == Err(Error::BadHandle));
    check!(902, vmo_freeze(hardware, vmo) == Err(Error::WrongType));
    check!(903, vmo_freeze(vmo, vmo) == Err(Error::WrongType));
    check!(904, vmo_freeze(port, vmo) == Err(Error::WrongType));
    check!(905, vmo_freeze(weak, vmo) == Err(Error::AccessDenied));
    check!(
        906,
        handle_duplicate(weak, rights::CODE) == Err(Error::AccessDenied)
    );
    check!(
        907,
        handle_duplicate(weak, rights::CODE | rights::DUPLICATE) == Err(Error::AccessDenied)
    );
    // Nothing was frozen: it is written and mapped writable, and not executable.
    check!(908, still_writable(vmo));
    check!(909, vmo_map(vmo, A, MAP_EXEC) == Err(Error::AccessDenied));
    0
}

/// `runs`: freezes this program's own file and starts a copy of itself from the frozen
/// handle, with no handles; the copy exits with [`CHILD_EXIT`].
fn runs(code: Handle, job: Handle, elf: Handle) -> i64 {
    let Ok(frozen) = vmo_freeze(code, elf) else {
        return 1000;
    };
    let Ok((_, child)) = spawn(job, frozen, None, &[], &[], "freeze_child", None, &[]) else {
        return 1001;
    };
    check!(
        1002,
        wait_one(child, SIG_EXITED, deadline_after(WAIT_NS)).is_ok()
    );
    let Ok(status) = process_status(child) else {
        return 1003;
    };
    check!(
        1004,
        status.state == STATUS_EXITED && status.code == CHILD_EXIT
    );
    check!(1005, handle_close(child) == Ok(()));
    0
}
