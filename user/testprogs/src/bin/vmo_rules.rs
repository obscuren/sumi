//! Exercises memory objects through the system calls, and `job_usage` through them. Its
//! bootstrap passes `debug_log` and `job`, its own job (with `MANAGE`). Exits with 0 if every
//! rule held, otherwise with the number of the first check that failed.
//!
//! What a mapping must refuse by faulting (touching a page after `vmo_unmap`, writing through
//! a read-only mapping) kills the process, so the kernel tests check those in programs of
//! their own.
#![no_std]
#![no_main]

use sumi_rt::{
    Error, Handle, MAP_EXEC, MAP_WRITE, bootstrap, channel_create, handle_close, handle_duplicate,
    job_usage, job_usage_raw, rights, touch_stack, vmo_create, vmo_map, vmo_read, vmo_read_raw,
    vmo_unmap, vmo_write, vmo_write_raw,
};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return $n;
        }
    };
}

/// Free user addresses for the mappings: below every zone a position-independent program
/// uses (its image is at 1 TiB or above, `sumi_abi::layout`).
const A: u64 = 0x1000_0000;
const B: u64 = 0x2000_0000;
const C: u64 = 0x3000_0000;

/// A kernel address: never user memory.
const KERNEL_PTR: u64 = 0xffff_8000_0000_0000;

/// The last page of user space: the next one is the first above it.
const LAST_USER_PAGE: u64 = 0x7fff_ffff_f000;

/// A page of this program's own code: mapped by the loader, readable and not writable,
/// wherever the kernel placed the image.
fn own_code() -> u64 {
    (main as *const () as u64) & !0xfff
}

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
    // Rule E1 (docs/invariants.md): checks 83 and 85 count the job's frames exactly; the
    // stack is touched here, further than anything below reaches, so that no call between
    // two counts is charged a stack page (invariant M10).
    touch_stack(8 << 10);
    let mut boot = bootstrap();
    let (Some(log), Some(job)) = (boot.take("debug_log"), boot.take("job")) else {
        return 100;
    };
    // Sizes: 0 and an overflowing round-up are invalid; more than the job allows is NoMemory.
    check!(1, vmo_create(0) == Err(Error::Invalid));
    check!(2, vmo_create(u64::MAX) == Err(Error::Invalid));
    check!(3, vmo_create(1 << 60) == Err(Error::NoMemory));

    // Create, write, read back: 5000 bytes round up to two zeroed pages.
    let Ok(h) = vmo_create(5000) else {
        return 4;
    };
    let mut buf = [0xaau8; 16];
    check!(5, vmo_read(h, 8176, &mut buf) == Ok(()));
    check!(6, buf == [0; 16]);
    check!(7, vmo_write(h, 4090, b"across a page") == Ok(()));
    let mut back = [0u8; 13];
    check!(8, vmo_read(h, 4090, &mut back) == Ok(()));
    check!(9, &back == b"across a page");

    // Offsets and lengths stay inside the (rounded) size.
    check!(10, vmo_write(h, 8192, b"x") == Err(Error::Invalid));
    check!(11, vmo_write(h, 8190, b"xyz") == Err(Error::Invalid));
    check!(12, vmo_read(h, 8185, &mut buf) == Err(Error::Invalid));
    check!(
        13,
        vmo_read_raw(h, u64::MAX, buf.as_mut_ptr() as u64, 2) == Error::Invalid as i64
    );
    check!(14, vmo_write(h, 8192, b"") == Ok(()));
    // Bad memory is a fault, and nothing is written.
    check!(
        15,
        vmo_write_raw(h, 0, KERNEL_PTR, 8) == Error::Fault as i64
    );
    check!(16, vmo_read_raw(h, 0, KERNEL_PTR, 8) == Error::Fault as i64);
    check!(17, vmo_read_raw(h, 0, 0x1000, 8) == Error::Fault as i64);

    // Map read-write; writes through memory show in vmo_read, and vmo_write in memory.
    check!(20, vmo_map(h, A, MAP_WRITE) == Ok(A));
    check!(21, peek(A + 4090) == b'a');
    poke(A + 8191, 0x5a);
    let mut one = [0u8; 1];
    check!(22, vmo_read(h, 8191, &mut one) == Ok(()) && one[0] == 0x5a);
    check!(23, vmo_write(h, 0, b"Q") == Ok(()));
    check!(24, peek(A) == b'Q');
    // vmo_read can land in a writable mapping (here of the same object).
    check!(25, vmo_read(h, 4090, &mut back) == Ok(()));
    check!(
        26,
        vmo_read_raw(h, 4090, A + 100, 13) == 0 && peek(A + 100) == b'a'
    );

    // Rights: READ|MAP maps read-only, but not writable; EXECUTE is never granted.
    let Ok(ro) = handle_duplicate(h, rights::READ | rights::MAP) else {
        return 30;
    };
    check!(31, vmo_map(ro, B, MAP_WRITE) == Err(Error::AccessDenied));
    check!(32, vmo_map(h, B, MAP_EXEC) == Err(Error::AccessDenied));
    check!(33, vmo_map(ro, B, 0) == Ok(B));
    check!(34, peek(B) == b'Q' && peek(B + 8191) == 0x5a);
    // A read-only mapping is no destination for vmo_read.
    check!(35, vmo_read_raw(h, 0, B, 1) == Error::Fault as i64);
    check!(36, vmo_write(ro, 0, b"x") == Err(Error::AccessDenied));
    let Ok(no_map) = handle_duplicate(h, rights::READ | rights::WRITE) else {
        return 37;
    };
    check!(38, vmo_map(no_map, C, 0) == Err(Error::AccessDenied));
    // Every mapping is readable, so every mapping needs READ: MAP alone maps nothing, and
    // neither does MAP with WRITE.
    let Ok(map_only) = handle_duplicate(h, rights::MAP) else {
        return 91;
    };
    let Ok(map_write) = handle_duplicate(h, rights::MAP | rights::WRITE) else {
        return 92;
    };
    check!(93, vmo_map(map_only, C, 0) == Err(Error::AccessDenied));
    check!(
        94,
        vmo_map(map_only, C, MAP_WRITE) == Err(Error::AccessDenied)
    );
    check!(
        95,
        vmo_map(map_write, C, MAP_WRITE) == Err(Error::AccessDenied)
    );
    check!(96, vmo_map(map_write, C, 0) == Err(Error::AccessDenied));
    check!(
        97,
        handle_close(map_only) == Ok(()) && handle_close(map_write) == Ok(())
    );
    let Ok(write_only) = handle_duplicate(h, rights::WRITE) else {
        return 39;
    };
    check!(
        40,
        vmo_read(write_only, 0, &mut one) == Err(Error::AccessDenied)
    );
    check!(41, vmo_write(write_only, 1, b"W") == Ok(()));
    check!(42, peek(B + 1) == b'W');

    // Flags: W^X, and no unknown bits (both Invalid, whatever the rights).
    check!(
        43,
        vmo_map(h, C, MAP_WRITE | MAP_EXEC) == Err(Error::Invalid)
    );
    check!(
        44,
        vmo_map(ro, C, MAP_WRITE | MAP_EXEC) == Err(Error::Invalid)
    );
    check!(45, vmo_map(h, C, 4) == Err(Error::Invalid));

    // Addresses: kernel half or past the top is Fault, unaligned is Invalid.
    check!(46, vmo_map(h, KERNEL_PTR, 0) == Err(Error::Fault));
    check!(47, vmo_map(h, LAST_USER_PAGE, 0) == Err(Error::Fault));
    check!(48, vmo_map(h, !0xfff, 0) == Err(Error::Fault));
    check!(49, vmo_map(h, C + 1, 0) == Err(Error::Invalid));
    check!(50, vmo_map(h, C + 0x800, 0) == Err(Error::Invalid));

    // No mapping over another: the same start, a partial overlap, the program's own pages.
    check!(51, vmo_map(h, A, 0) == Err(Error::Invalid));
    check!(52, vmo_map(h, A + 0x1000, 0) == Err(Error::Invalid));
    check!(53, vmo_map(h, A - 0x1000, 0) == Err(Error::Invalid));
    check!(54, vmo_map(h, own_code(), 0) == Err(Error::Invalid));
    // Nothing of a refused mapping was left behind: the pages on either side of A are free.
    let Ok(small) = vmo_create(1) else {
        return 55;
    };
    check!(56, vmo_map(small, A + 0x2000, MAP_WRITE) == Ok(A + 0x2000));
    check!(57, vmo_map(small, A - 0x1000, 0) == Ok(A - 0x1000));

    // Wrong types.
    check!(58, vmo_read(log, 0, &mut one) == Err(Error::WrongType));
    let Ok((end, peer)) = channel_create() else {
        return 59;
    };
    check!(60, vmo_map(end, C, 0) == Err(Error::WrongType));
    check!(61, vmo_write(end, 0, b"x") == Err(Error::WrongType));
    check!(
        62,
        vmo_read(Handle(0x7ff), 0, &mut one) == Err(Error::BadHandle)
    );
    check!(63, vmo_map(Handle(0x7ff), C, 0) == Err(Error::BadHandle));

    // Unmapping takes only a mapping's start, and only a memory-object mapping.
    check!(64, vmo_unmap(A + 0x1000) == Err(Error::Invalid));
    check!(65, vmo_unmap(A + 1) == Err(Error::Invalid));
    check!(66, vmo_unmap(C) == Err(Error::Invalid));
    check!(67, vmo_unmap(own_code()) == Err(Error::Invalid));
    check!(68, vmo_unmap(KERNEL_PTR) == Err(Error::Invalid));
    check!(69, vmo_unmap(B) == Ok(()));
    check!(70, vmo_unmap(B) == Err(Error::Invalid));
    // The range is free again.
    check!(71, vmo_map(h, B, 0) == Ok(B));
    check!(72, peek(B) == b'Q');

    // A mapping outlives every handle to its object.
    for handle in [h, ro, no_map, write_only, small, end, peer] {
        check!(73, handle_close(handle) == Ok(()));
    }
    check!(74, peek(A) == b'Q' && peek(B + 1) == b'W');
    poke(A + 2, b'!');
    check!(75, peek(B + 2) == b'!');
    poke(A + 0x2000, 7);
    check!(76, peek(A - 0x1000) == 7);
    check!(77, vmo_unmap(A) == Ok(()));
    check!(78, peek(B + 2) == b'!');

    // job_usage: a two-page object made in this job shows in its usage as two frames, and
    // goes again once closed. Nothing else here takes frames meanwhile (handle tables are
    // kernel heap, and the stack, which is charged a page at a time as it is first touched,
    // goes no deeper in these calls than in the ones before).
    let Ok(before) = job_usage(job) else {
        return 80;
    };
    check!(81, before.processes == 1 && before.max_priority == 0);
    let Ok(two) = vmo_create(2 * 4096) else {
        return 82;
    };
    check!(
        83,
        job_usage(job).map(|u| u.frames) == Ok(before.frames + 2)
    );
    check!(84, handle_close(two) == Ok(()));
    check!(85, job_usage(job).map(|u| u.frames) == Ok(before.frames));
    // It needs MANAGE, a job, and writable memory for the result.
    let Ok(no_manage) = handle_duplicate(job, rights::SPAWN | rights::DUPLICATE) else {
        return 86;
    };
    check!(87, job_usage(no_manage) == Err(Error::AccessDenied));
    check!(88, job_usage(log) == Err(Error::WrongType));
    check!(89, job_usage_raw(job, KERNEL_PTR) == Error::Fault as i64);
    check!(90, job_usage_raw(job, own_code()) == Error::Fault as i64);
    0
}
