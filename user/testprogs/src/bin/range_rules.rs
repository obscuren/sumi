//! Exercises mappings by page range through the system calls (phase 7.7; invariants M13 and
//! M14): `vmo_map_range` (74, with `MAP_REPLACE`), `vm_unmap` (75) and `vm_protect` (76). A
//! range call maps, unmaps or write-protects whole pages of what a program mapped itself;
//! it never touches a page the program was loaded with, never part of a fill-on-touch
//! mapping, and protection only goes down. Exits with 0 if every rule held, otherwise with
//! the number of the first check that failed. Its bootstrap names its part (`debug_log` is
//! optional everywhere):
//!
//! - `places`, with `ctl` (a channel to the test) and `six` (an object of six pages, page
//!   `p` filled with `0x10 + p`): three pages of it at a chosen address ([`places`], checks
//!   from 1). It says `mapped` and waits for `end`, so that the test reads the page tables.
//! - `refusals`: every `Invalid` and `AccessDenied` of `vmo_map_range`, and the order of its
//!   checks ([`refusals`], from 100).
//! - `replace` (its own job, with `MANAGE`): `MAP_REPLACE` ([`replace`], from 200).
//! - `loaded`: no range call takes a page the program was loaded with ([`loaded`], from 300).
//! - `unmap` (its own job, with `MANAGE`): `vm_unmap` cuts mappings ([`unmap`], from 400).
//!   Its last step touches an unmapped page: it logs `range_rules: unmap held` and is then
//!   killed by the page fault at `A + PAGE`. An exit with 499 means the touch went through.
//! - `unmap_refusals`: what `vm_unmap` refuses ([`unmap_refusals`], from 500).
//! - `protect`: `vm_protect` ([`protect`], from 600). Its last step writes a protected page:
//!   it logs `range_rules: protect held` and is then killed by the page fault at
//!   `A + 2 * PAGE`. An exit with 699 means the write went through.
//! - `execute`, with `ctl` and `code` (an object the test gave `EXECUTE`, each page a
//!   function that returns `42 + page`): an executable page stays executable under
//!   `vm_protect` ([`execute`], from 700).
//! - `counting`, with `ctl` and `obj` (an object of two pages): a record made read-only no
//!   longer counts as a writable mapping ([`counting`], from 800). The test reads the counts
//!   between its steps.
//! - `shared`, with `ctl`, `slice` (a slice of the system image, with its rights) and
//!   `forged` (the same slice through a handle the test gave `WRITE`): a shared page is
//!   never writable ([`shared`], from 900).
//! - `on_touch`: a fill-on-touch mapping is never cut ([`on_touch`], from 1000).
//! - `loader`, with `ctl` and `code`: the records the test makes as the loader would (a
//!   read-only one at [`L`], an executable one at [`LX`]) are the loader's pages to every
//!   call ([`loader`], from 1100).
//! - `own_text`, with `ctl` and `code`: the program itself was loaded from a file of an
//!   image, so its code and its read-only data are the file's own pages, shared; no call
//!   unmaps, replaces or changes them ([`own_text`], from 1200). It tells the test where a
//!   page of each is.
//! - `spawns`, with `ctl`, `job` and `elf` (and `interp`, if the test gives one): starts
//!   `elf` in `job` as a child, with `interp` as its run-time linker, says `spawned` and
//!   waits for `end`, so that the test sees what the child was loaded with; then kills it
//!   ([`spawns`], from 1300). A spawn that fails ends the part with 1390 plus the error's
//!   number; a spawn under a bad name must fail first, with `Invalid`, whatever the handles
//!   (check 1300: the name is checked before `EXECUTE`).
#![no_std]
#![no_main]

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU64, Ordering};

use sumi_rt::{
    Error, Handle, MAP_EXEC, MAP_REPLACE, MAP_WRITE, MsgInfo, SIG_EXITED, SIG_PEER_CLOSED,
    SIG_READABLE, bootstrap, channel_create, channel_read, channel_write, deadline_after,
    debug_write, handle_close, handle_duplicate, job_usage, process_kill, rights, spawn,
    touch_stack, vm_give_back, vm_protect, vm_unmap, vmo_create, vmo_create_on_touch, vmo_map,
    vmo_map_range, vmo_read, vmo_read_raw, vmo_slice, vmo_unmap, vmo_write, vmo_write_raw,
    wait_one,
};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return $n;
        }
    };
}

const PAGE: u64 = 4096;
/// The end of user space (`sumi_elf::USER_TOP`): the last page ends here.
const USER_TOP: u64 = 0x0000_8000_0000_0000;
/// The start of the kernel half.
const KERNEL: u64 = 0xffff_8000_0000_0000;
/// The last page-aligned value: a range from it, or of that length, wraps round.
const WRAP: u64 = !(PAGE - 1);

/// Free user addresses for the mappings: below every zone a position-independent program
/// uses (its image is at 1 TiB or above, `sumi_abi::layout`), each the start of a 2 MiB
/// range of its own.
const A: u64 = 0x1000_0000;
const B: u64 = 0x2000_0000;
const C: u64 = 0x3000_0000;
/// Where the test of [`loader`] puts its read-only record (two pages) and its executable
/// one (one page).
const L: u64 = 0x5000_0000;
const LX: u64 = 0x6000_0000;

/// How long a part waits for the test: long, for TCG.
const WAIT_NS: u64 = 30_000_000_000;

/// How far down the stack the program reaches (rule E1: touched before any count of the
/// job's frames).
const REACH: usize = 16 << 10;

const INVALID: Result<(), Error> = Err(Error::Invalid);
const DENIED: Result<(), Error> = Err(Error::AccessDenied);

/// A page of the program's own writable data: one the loader made, alone on its page.
#[repr(C, align(4096))]
struct OwnPage(UnsafeCell<[u8; PAGE as usize]>);

// SAFETY: one thread, and every access goes through `peek` and `poke` (volatile, no
// reference kept).
unsafe impl Sync for OwnPage {}

/// Not zero, so that it lies in the file's data and the loader maps it writable.
static OWN: OwnPage = OwnPage(UnsafeCell::new([0x5a; PAGE as usize]));

/// The address of [`OWN`]: page aligned.
fn own_page() -> u64 {
    OWN.0.get() as u64
}

/// A page of the program's own code.
fn text_page() -> u64 {
    (main as *const () as u64) & !(PAGE - 1)
}

/// Read-only data of the program's own: bytes of the file that nothing relocates, so they
/// lie in its first, read-only segment.
static CONSTANT: [u8; 16] = *b"range_rules data";

/// The page [`CONSTANT`] lies in.
fn constant_page() -> u64 {
    (core::hint::black_box(&CONSTANT) as *const [u8; 16] as u64) & !(PAGE - 1)
}

/// The handle of a one-page object the probes copy through.
static PROBE: AtomicU64 = AtomicU64::new(0);

fn probe() -> Handle {
    Handle(PROBE.load(Ordering::Relaxed))
}

fn peek(addr: u64) -> u8 {
    // SAFETY: callers pass an address inside a live readable mapping (or mean to fault).
    unsafe { core::ptr::read_volatile(addr as *const u8) }
}

fn poke(addr: u64, value: u8) {
    // SAFETY: callers pass an address inside a live writable mapping (or mean to fault).
    unsafe { core::ptr::write_volatile(addr as *mut u8, value) }
}

/// Whether the byte at `addr` is mapped readable: a system call's copy from there goes
/// through (`Fault` if it is not; never a kill, as a touch would be).
fn readable(addr: u64) -> bool {
    vmo_write_raw(probe(), 0, addr, 1) == 0
}

/// Whether nothing is mapped at `addr`: the copy fails with `Fault`, exactly.
fn unmapped(addr: u64) -> bool {
    vmo_write_raw(probe(), 0, addr, 1) == Error::Fault as i64
}

/// Whether the byte at `addr` is mapped writable: a system call's copy to there goes through.
/// It writes back the byte that is there, so nothing changes.
fn writable(addr: u64) -> bool {
    vmo_write_raw(probe(), 0, addr, 1) == 0 && vmo_read_raw(probe(), 0, addr, 1) == 0
}

/// Whether the page at `addr` is mapped read-only: readable, and a copy to it is `Fault`.
fn read_only(addr: u64) -> bool {
    readable(addr) && vmo_read_raw(probe(), 0, addr, 1) == Error::Fault as i64
}

/// Calls the function at `addr` (the test's code pages: `mov eax, n; ret`).
fn call(addr: u64) -> u32 {
    // SAFETY: the callers pass the start of a page mapped executable that holds a whole
    // function of this type, which touches no memory.
    let f: extern "C" fn() -> u32 = unsafe { core::mem::transmute(addr as usize) };
    f()
}

/// Code the program has not run before the range calls: it still runs after them.
#[inline(never)]
fn still_runs(n: u64) -> u64 {
    core::hint::black_box(n) * 3 + 1
}

/// A memory object of `pages` pages, page `p` filled with `first + p`.
fn marked(pages: u64, first: u8) -> Option<Handle> {
    let h = vmo_create(pages * PAGE).ok()?;
    for page in 0..pages {
        vmo_write(h, page * PAGE, &[first + page as u8; PAGE as usize]).ok()?;
    }
    Some(h)
}

/// The frames the job `job` is charged.
fn frames(job: Handle) -> Result<u64, Error> {
    job_usage(job).map(|usage| usage.frames)
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    touch_stack(REACH);
    let mut boot = bootstrap();
    let log = boot.take("debug_log");
    let Ok(page) = vmo_create(PAGE) else {
        return 3;
    };
    PROBE.store(page.0, Ordering::Relaxed);
    let ctl = boot.take("ctl");
    if boot.take("refusals").is_some() {
        return refusals();
    }
    if let Some(job) = boot.take("replace") {
        return replace(job);
    }
    if boot.take("loaded").is_some() {
        return loaded();
    }
    if let Some(job) = boot.take("unmap") {
        return unmap(job, log);
    }
    if boot.take("unmap_refusals").is_some() {
        return unmap_refusals();
    }
    if boot.take("protect").is_some() {
        return protect(log);
    }
    if boot.take("on_touch").is_some() {
        return on_touch();
    }
    let Some(ctl) = ctl else {
        return 1;
    };
    if boot.take("places").is_some() {
        let Some(six) = boot.take("six") else {
            return 2;
        };
        return places(ctl, six);
    }
    if boot.take("execute").is_some() {
        let Some(code) = boot.take("code") else {
            return 2;
        };
        return execute(ctl, code);
    }
    if boot.take("counting").is_some() {
        let Some(obj) = boot.take("obj") else {
            return 2;
        };
        return counting(ctl, obj);
    }
    if boot.take("shared").is_some() {
        let (Some(slice), Some(forged)) = (boot.take("slice"), boot.take("forged")) else {
            return 2;
        };
        return shared(ctl, slice, forged);
    }
    if boot.take("loader").is_some() {
        let Some(code) = boot.take("code") else {
            return 2;
        };
        return loader(ctl, code);
    }
    if boot.take("own_text").is_some() {
        let Some(code) = boot.take("code") else {
            return 2;
        };
        return own_text(ctl, code);
    }
    if boot.take("spawns").is_some() {
        let (Some(job), Some(elf)) = (boot.take("job"), boot.take("elf")) else {
            return 2;
        };
        return spawns(ctl, job, elf, boot.take("interp"));
    }
    1
}

/// Three pages of `six` (six pages, page `p` filled with `0x10 + p`) at a chosen address:
/// they read the right bytes, and the pages before and after stay unmapped.
fn places(ctl: Handle, six: Handle) -> i64 {
    // Pages 2, 3 and 4, from the second page of the range at `A`.
    check!(
        1,
        vmo_map_range(six, A + PAGE, 2 * PAGE, 3 * PAGE, 0) == Ok(())
    );
    for i in 0..3u64 {
        let at = A + PAGE + i * PAGE;
        check!(2, peek(at) == 0x12 + i as u8);
        check!(3, peek(at + PAGE - 1) == 0x12 + i as u8);
        check!(4, read_only(at));
    }
    check!(5, unmapped(A));
    check!(6, unmapped(A + 4 * PAGE));
    // The object's last page a second time, elsewhere and writable: two mappings of one
    // object, each with its own pages and its own access.
    check!(
        7,
        vmo_map_range(six, B, 5 * PAGE, PAGE, MAP_WRITE) == Ok(())
    );
    check!(8, peek(B) == 0x15 && writable(B));
    poke(B + 1, 0xb7);
    let mut one = [0u8; 1];
    check!(
        9,
        vmo_read(six, 5 * PAGE + 1, &mut one) == Ok(()) && one[0] == 0xb7
    );
    check!(10, unmapped(B + PAGE) && unmapped(B - PAGE));
    // A page in the middle of the object at the last page of user space.
    check!(
        11,
        vmo_map_range(six, USER_TOP - PAGE, 3 * PAGE, PAGE, 0) == Ok(())
    );
    check!(12, peek(USER_TOP - 1) == 0x13);
    check!(13, channel_write(ctl, b"mapped", &[]) == Ok(()));
    check!(14, next_is(ctl, b"end"));
    check!(15, vm_unmap(USER_TOP - PAGE, PAGE) == Ok(()));
    check!(16, vm_unmap(B, PAGE) == Ok(()));
    check!(17, vm_unmap(A, 8 * PAGE) == Ok(()));
    check!(18, unmapped(A + PAGE) && unmapped(A + 3 * PAGE));
    // A writable page next to read-only ones that `vmo_map` put there, in the page table
    // that call made: the new page is written, the others are not (the write reaches the
    // object, and is read through the read-only mapping).
    check!(19, vmo_map(six, C, 0) == Ok(C));
    check!(
        20,
        vmo_map_range(six, C + 8 * PAGE, 0, PAGE, MAP_WRITE) == Ok(())
    );
    poke(C + 8 * PAGE + 2, 0xc9);
    check!(21, peek(C + 2) == 0xc9 && read_only(C));
    check!(22, vm_unmap(C, 9 * PAGE) == Ok(()));
    0
}

/// What `vmo_map_range` refuses, and the order of its checks: the handle, the flags, the
/// rights, the range, then what is at the addresses.
fn refusals() -> i64 {
    let Some(v) = marked(4, 0x10) else {
        return 100;
    };
    // Not whole pages, or empty.
    check!(101, vmo_map_range(v, A + 1, 0, PAGE, 0) == INVALID);
    check!(102, vmo_map_range(v, A, 1, PAGE, 0) == INVALID);
    check!(103, vmo_map_range(v, A, 0, PAGE + 1, 0) == INVALID);
    check!(104, vmo_map_range(v, A, 0, 1, 0) == INVALID);
    check!(105, vmo_map_range(v, A, 0, 0, 0) == INVALID);
    check!(106, vmo_map_range(v, A, PAGE, 0, MAP_REPLACE) == INVALID);
    // Outside user space: at its end, across it, wrapping round, in the kernel half.
    check!(107, vmo_map_range(v, USER_TOP, 0, PAGE, 0) == INVALID);
    check!(
        108,
        vmo_map_range(v, USER_TOP - PAGE, 0, 2 * PAGE, 0) == INVALID
    );
    check!(109, vmo_map_range(v, WRAP, 0, PAGE, 0) == INVALID);
    check!(
        110,
        vmo_map_range(v, KERNEL, 0, PAGE, MAP_REPLACE) == INVALID
    );
    // Outside the object: at its end, across it, wrapping round.
    check!(111, vmo_map_range(v, A, 4 * PAGE, PAGE, 0) == INVALID);
    check!(112, vmo_map_range(v, A, 3 * PAGE, 2 * PAGE, 0) == INVALID);
    check!(113, vmo_map_range(v, A, 0, 5 * PAGE, 0) == INVALID);
    check!(114, vmo_map_range(v, A, WRAP, PAGE, 0) == INVALID);
    check!(115, vmo_map_range(v, A, PAGE, WRAP, 0) == INVALID);
    // The flags: never writable and executable, no unknown bit.
    check!(
        116,
        vmo_map_range(v, A, 0, PAGE, MAP_WRITE | MAP_EXEC) == INVALID
    );
    check!(
        117,
        vmo_map_range(v, A, 0, PAGE, MAP_WRITE | MAP_EXEC | MAP_REPLACE) == INVALID
    );
    check!(118, vmo_map_range(v, A, 0, PAGE, 8) == INVALID);
    check!(119, vmo_map_range(v, A, 0, PAGE, 1 << 63) == INVALID);
    check!(
        120,
        vmo_map_range(v, A, 0, PAGE, MAP_REPLACE | 16) == INVALID
    );
    // The old call knows no `MAP_REPLACE`.
    check!(121, vmo_map(v, A, MAP_REPLACE) == Err(Error::Invalid));
    check!(
        122,
        vmo_map(v, A, MAP_REPLACE | MAP_WRITE) == Err(Error::Invalid)
    );
    // None of that mapped anything.
    check!(123, unmapped(A) && unmapped(A + PAGE));

    // The rights `vmo_map` asks: MAP, plus WRITE for `MAP_WRITE` and EXECUTE for `MAP_EXEC`.
    let Ok(no_map) = handle_duplicate(v, rights::READ | rights::WRITE) else {
        return 124;
    };
    let Ok(no_write) = handle_duplicate(v, rights::READ | rights::MAP) else {
        return 125;
    };
    check!(126, vmo_map_range(no_map, A, 0, PAGE, 0) == DENIED);
    check!(127, vmo_map_range(no_map, A, 0, PAGE, MAP_WRITE) == DENIED);
    check!(
        128,
        vmo_map_range(no_write, A, 0, PAGE, MAP_WRITE) == DENIED
    );
    check!(
        129,
        vmo_map_range(no_write, A, 0, PAGE, MAP_WRITE | MAP_REPLACE) == DENIED
    );
    check!(130, vmo_map_range(v, A, 0, PAGE, MAP_EXEC) == DENIED);
    check!(131, vmo_map_range(no_write, A, 0, PAGE, MAP_EXEC) == DENIED);
    // Every mapping is readable, so every mapping needs READ: MAP alone maps nothing, and
    // neither does MAP with WRITE, with `MAP_REPLACE` or without.
    let Ok(map_only) = handle_duplicate(v, rights::MAP) else {
        return 172;
    };
    let Ok(map_write) = handle_duplicate(v, rights::MAP | rights::WRITE) else {
        return 173;
    };
    check!(174, vmo_map_range(map_only, A, 0, PAGE, 0) == DENIED);
    check!(
        175,
        vmo_map_range(map_only, A, 0, PAGE, MAP_REPLACE) == DENIED
    );
    check!(
        176,
        vmo_map_range(map_write, A, 0, PAGE, MAP_WRITE) == DENIED
    );
    check!(177, vmo_map_range(map_write, A, PAGE, PAGE, 0) == DENIED);
    check!(178, vmo_map(map_only, A, 0) == Err(Error::AccessDenied));
    check!(179, unmapped(A));
    // The flags come before the rights, the rights before the range.
    check!(
        132,
        vmo_map_range(no_map, A, 0, PAGE, MAP_WRITE | MAP_EXEC) == INVALID
    );
    check!(133, vmo_map_range(no_map, A + 1, 0, 0, 0) == DENIED);
    check!(
        134,
        vmo_map_range(no_write, A, 9 * PAGE, PAGE, MAP_WRITE) == DENIED
    );
    // The handle comes first of all.
    let bad = Err(Error::BadHandle);
    check!(135, vmo_map_range(Handle(0x7ff), A, 0, PAGE, 0) == bad);
    check!(136, vmo_map_range(Handle(0x7ff), A + 1, 0, 0, 99) == bad);
    let Ok((end, other)) = channel_create() else {
        return 137;
    };
    check!(
        138,
        vmo_map_range(end, A, 0, PAGE, 0) == Err(Error::WrongType)
    );
    check!(
        139,
        vmo_map_range(end, A, 0, PAGE, 99) == Err(Error::WrongType)
    );
    // With READ and MAP, and no more, the pages read.
    check!(140, vmo_map_range(no_write, A, PAGE, PAGE, 0) == Ok(()));
    check!(141, peek(A) == 0x11 && read_only(A));
    check!(142, vm_unmap(A, PAGE) == Ok(()));

    // A slice: its own size is the object, and its handle has no WRITE.
    let Ok(slice) = vmo_slice(v, PAGE, 2 * PAGE) else {
        return 143;
    };
    check!(144, vmo_map_range(slice, A, 2 * PAGE, PAGE, 0) == INVALID);
    check!(145, vmo_map_range(slice, A, PAGE, 2 * PAGE, 0) == INVALID);
    check!(146, vmo_map_range(slice, A, 0, PAGE, MAP_WRITE) == DENIED);
    check!(147, vmo_map_range(slice, A, PAGE, PAGE, 0) == Ok(()));
    // The slice's second page is the object's third.
    check!(148, peek(A) == 0x12);
    check!(149, vm_unmap(A, PAGE) == Ok(()));

    // A fill-on-touch object is mapped whole or not at all, and never executable.
    let Ok(touch) = vmo_create_on_touch(4 * PAGE) else {
        return 150;
    };
    check!(151, vmo_map_range(touch, A, 0, PAGE, 0) == INVALID);
    check!(
        152,
        vmo_map_range(touch, A, PAGE, 3 * PAGE, MAP_WRITE) == INVALID
    );
    check!(
        153,
        vmo_map_range(touch, A, 0, 4 * PAGE, MAP_EXEC) == INVALID
    );
    check!(
        154,
        vmo_map_range(touch, A, 0, 4 * PAGE, MAP_WRITE) == Ok(())
    );
    poke(A + PAGE, 0x41);
    // Its whole range is taken, touched or not: nothing maps over it without `MAP_REPLACE`.
    check!(155, vmo_map_range(v, A + 2 * PAGE, 0, PAGE, 0) == INVALID);
    check!(156, vmo_map_range(v, A + PAGE, 0, PAGE, 0) == INVALID);
    check!(157, vmo_map_range(v, A - PAGE, 0, 2 * PAGE, 0) == INVALID);
    check!(
        158,
        vmo_map_range(v, A + 3 * PAGE, 0, 2 * PAGE, 0) == INVALID
    );
    // The refused ranges left nothing behind next to it.
    check!(159, unmapped(A - PAGE) && unmapped(A + 4 * PAGE));
    check!(160, vm_unmap(A, 4 * PAGE) == Ok(()));

    // Over an ordinary mapping without `MAP_REPLACE`: any page of it.
    check!(161, vmo_map_range(v, A, 0, 2 * PAGE, MAP_WRITE) == Ok(()));
    check!(162, vmo_map_range(v, A + PAGE, 0, PAGE, 0) == INVALID);
    check!(163, vmo_map_range(v, A - PAGE, 0, 2 * PAGE, 0) == INVALID);
    check!(164, vmo_map_range(v, A + PAGE, 0, 2 * PAGE, 0) == INVALID);
    check!(165, vmo_map(v, A - 3 * PAGE, 0) == Err(Error::Invalid));
    check!(166, unmapped(A - PAGE) && unmapped(A + 2 * PAGE));
    check!(167, peek(A) == 0x10 && peek(A + PAGE) == 0x11);
    // Over a page the program was loaded with: its code, its data.
    check!(168, vmo_map_range(v, text_page(), 0, PAGE, 0) == INVALID);
    check!(169, vmo_map_range(v, own_page(), 0, PAGE, 0) == INVALID);
    check!(170, vm_unmap(A, 2 * PAGE) == Ok(()));
    for h in [
        v, no_map, no_write, map_only, map_write, end, other, slice, touch,
    ] {
        check!(171, handle_close(h) == Ok(()));
    }
    0
}

/// `MAP_REPLACE`: a range of one object's mapping is replaced by another object's pages in
/// one step; the neighbours stay, and the first object goes, with its frames, when its last
/// page does. `job` is this process's own job.
fn replace(job: Handle) -> i64 {
    // The page table of the range at `A`, made before the first count.
    let Ok(warm) = vmo_create(PAGE) else {
        return 200;
    };
    check!(201, vmo_map(warm, A, 0) == Ok(A) && vmo_unmap(A) == Ok(()));
    check!(202, handle_close(warm) == Ok(()));
    let Ok(base) = frames(job) else {
        return 203;
    };
    let (Some(x), Some(y)) = (marked(3, 0x20), marked(3, 0x30)) else {
        return 204;
    };
    check!(205, frames(job) == Ok(base + 6));
    check!(206, vmo_map(x, A, MAP_WRITE) == Ok(A));
    // Only its mapping holds `x` now.
    check!(207, handle_close(x) == Ok(()));
    // Without the flag a mapped page is in the way.
    check!(208, vmo_map_range(y, A + PAGE, PAGE, PAGE, 0) == INVALID);
    check!(209, peek(A + PAGE) == 0x21);
    // The middle page becomes `y`'s second page.
    check!(
        210,
        vmo_map_range(y, A + PAGE, PAGE, PAGE, MAP_REPLACE) == Ok(())
    );
    check!(
        211,
        peek(A) == 0x20 && peek(A + PAGE) == 0x31 && peek(A + 2 * PAGE) == 0x22
    );
    check!(
        212,
        peek(A + 2 * PAGE - 1) == 0x31 && peek(A + PAGE - 1) == 0x20
    );
    // Each part keeps its own access: `x`'s ends writable, the new page read-only.
    check!(
        213,
        writable(A) && read_only(A + PAGE) && writable(A + 2 * PAGE)
    );
    check!(214, frames(job) == Ok(base + 6));
    // The first page becomes `y`'s first, writable this time: `x` lives by its last page.
    check!(
        215,
        vmo_map_range(y, A, 0, PAGE, MAP_REPLACE | MAP_WRITE) == Ok(())
    );
    poke(A, 0x77);
    let mut one = [0u8; 1];
    check!(216, vmo_read(y, 0, &mut one) == Ok(()) && one[0] == 0x77);
    check!(217, peek(A + 2 * PAGE) == 0x22);
    check!(218, frames(job) == Ok(base + 6));
    // Its last page replaced: `x` is gone, and its three frames with it.
    check!(
        219,
        vmo_map_range(y, A + 2 * PAGE, 2 * PAGE, PAGE, MAP_REPLACE) == Ok(())
    );
    check!(220, peek(A + 2 * PAGE) == 0x32);
    check!(221, frames(job) == Ok(base + 3));
    // Over addresses that hold nothing the flag changes nothing: the pages are mapped.
    check!(
        222,
        vmo_map_range(y, A + 3 * PAGE, 0, PAGE, MAP_REPLACE) == Ok(())
    );
    check!(223, peek(A + 3 * PAGE) == 0x77);
    // One call over three mappings, a hole and free addresses.
    check!(224, vm_unmap(A + PAGE, PAGE) == Ok(()));
    let Some(z) = marked(6, 0x40) else {
        return 225;
    };
    check!(
        226,
        vmo_map_range(z, A, 0, 6 * PAGE, MAP_REPLACE | MAP_WRITE) == Ok(())
    );
    for page in 0..6u64 {
        check!(227, peek(A + page * PAGE) == 0x40 + page as u8);
    }
    check!(228, frames(job) == Ok(base + 9));
    // Inside one mapping: its head and its tail stay, each with its own pages.
    check!(
        229,
        vmo_map_range(y, A + 2 * PAGE, 0, 2 * PAGE, MAP_REPLACE) == Ok(())
    );
    check!(230, peek(A + PAGE) == 0x41 && peek(A + 2 * PAGE) == 0x77);
    check!(
        231,
        peek(A + 3 * PAGE) == 0x31 && peek(A + 4 * PAGE) == 0x44
    );
    check!(232, peek(A + 5 * PAGE) == 0x45 && writable(A + 5 * PAGE));
    // `z` lives by its two parts once its handle is closed, then by one, then not.
    check!(233, handle_close(z) == Ok(()));
    check!(234, frames(job) == Ok(base + 9));
    check!(235, vm_unmap(A, 2 * PAGE) == Ok(()));
    check!(236, frames(job) == Ok(base + 9));
    // The tail is a mapping that starts at `A + 4 * PAGE`: the old call takes it whole.
    check!(237, vmo_unmap(A + 5 * PAGE) == Err(Error::Invalid));
    check!(238, vmo_unmap(A + 4 * PAGE) == Ok(()));
    check!(239, frames(job) == Ok(base + 3));
    check!(240, unmapped(A + 4 * PAGE) && unmapped(A + 5 * PAGE));
    check!(
        241,
        peek(A + 2 * PAGE) == 0x77 && peek(A + 3 * PAGE) == 0x31
    );
    check!(242, vm_unmap(A + 2 * PAGE, 2 * PAGE) == Ok(()));
    check!(243, handle_close(y) == Ok(()));
    check!(244, frames(job) == Ok(base));
    0
}

/// Review Focus 4: a range call never takes a page the program was loaded with, with
/// `MAP_REPLACE` or without, and the program still runs.
fn loaded() -> i64 {
    let (text, data) = (text_page(), own_page());
    let Some(v) = marked(2, 0x30) else {
        return 300;
    };
    // The program's own code.
    check!(301, vmo_map_range(v, text, 0, PAGE, MAP_REPLACE) == INVALID);
    check!(
        302,
        vmo_map_range(v, text, 0, PAGE, MAP_REPLACE | MAP_WRITE) == INVALID
    );
    check!(303, vmo_map_range(v, text, 0, PAGE, 0) == INVALID);
    check!(
        304,
        vmo_map_range(v, text - PAGE, 0, 2 * PAGE, MAP_REPLACE) == INVALID
    );
    // Its data.
    check!(305, vmo_map_range(v, data, 0, PAGE, MAP_REPLACE) == INVALID);
    check!(
        306,
        vmo_map_range(v, data, 0, PAGE, MAP_REPLACE | MAP_WRITE) == INVALID
    );
    check!(
        307,
        vmo_map_range(v, data - PAGE, 0, 2 * PAGE, MAP_REPLACE | MAP_WRITE) == INVALID
    );
    // Nothing changed: the data is there, and still the program's to write.
    check!(308, peek(data) == 0x5a && peek(data + PAGE - 1) == 0x5a);
    poke(data, 0x5b);
    check!(309, peek(data) == 0x5b);
    // Nor are they unmapped, by either call.
    check!(310, vm_unmap(text, PAGE) == INVALID);
    check!(311, vm_unmap(data, PAGE) == INVALID);
    check!(312, vmo_unmap(text) == Err(Error::Invalid));
    check!(313, vmo_unmap(data) == Err(Error::Invalid));
    // A range that holds a mapping of the program's own and, further up, what it was loaded
    // with: refused whole, the mapping untouched.
    check!(314, vmo_map_range(v, A, 0, 2 * PAGE, MAP_WRITE) == Ok(()));
    check!(315, vm_unmap(A, USER_TOP - A) == INVALID);
    check!(316, vm_unmap(PAGE, USER_TOP - PAGE) == INVALID);
    check!(
        317,
        peek(A) == 0x30 && peek(A + PAGE) == 0x31 && writable(A)
    );
    // The main stack is the loader's too (and fill-on-touch): no part of it.
    let local = 0u8;
    let stack = ((&raw const local) as u64) & !(PAGE - 1);
    check!(318, vm_unmap(stack, PAGE) == INVALID);
    check!(
        319,
        vmo_map_range(v, stack, 0, PAGE, MAP_REPLACE | MAP_WRITE) == INVALID
    );
    check!(320, core::hint::black_box(local) == 0);
    // The program still runs: code it has not run yet, and its data.
    check!(321, still_runs(7) == 22);
    check!(322, peek(data) == 0x5b);
    check!(323, vm_unmap(A, 2 * PAGE) == Ok(()));
    check!(324, handle_close(v) == Ok(()));
    0
}

/// `vm_unmap` cuts mappings: the pages of the range go, what is left of each mapping stays
/// with its own pages, and the object lives until its last page is gone. `job` is this
/// process's own job. It ends in a touch of an unmapped page, which must kill it.
fn unmap(job: Handle, log: Option<Handle>) -> i64 {
    let Ok(warm) = vmo_create(PAGE) else {
        return 400;
    };
    // The page tables of every range used below, made before the first count.
    for at in [A, B, USER_TOP - PAGE] {
        check!(
            401,
            vmo_map(warm, at, 0) == Ok(at) && vmo_unmap(at) == Ok(())
        );
    }
    check!(402, handle_close(warm) == Ok(()));
    let Ok(base) = frames(job) else {
        return 403;
    };
    let Some(v) = marked(6, 0x10) else {
        return 404;
    };
    check!(405, vmo_map(v, A, MAP_WRITE) == Ok(A));
    check!(406, handle_close(v) == Ok(()));
    check!(407, frames(job) == Ok(base + 6));
    // The middle third.
    check!(408, vm_unmap(A + 2 * PAGE, 2 * PAGE) == Ok(()));
    check!(409, peek(A) == 0x10 && peek(A + 2 * PAGE - 1) == 0x11);
    check!(
        410,
        peek(A + 4 * PAGE) == 0x14 && peek(A + 6 * PAGE - 1) == 0x15
    );
    check!(411, unmapped(A + 2 * PAGE) && unmapped(A + 3 * PAGE));
    // Both ends are still the object's pages, writable.
    poke(A + 5 * PAGE + 1, 0xee);
    check!(412, peek(A + 5 * PAGE + 1) == 0xee && writable(A + PAGE));
    // Again, and where nothing ever was: no error.
    check!(413, vm_unmap(A + 2 * PAGE, 2 * PAGE) == Ok(()));
    check!(414, vm_unmap(A + 3 * PAGE, PAGE) == Ok(()));
    check!(415, vm_unmap(B, 16 * PAGE) == Ok(()));
    check!(416, vm_unmap(C, 1 << 30) == Ok(()));
    // The object is whole while one of its pages is mapped.
    check!(417, frames(job) == Ok(base + 6));
    // The old call takes a part by its start, and knows no other address.
    check!(418, vmo_unmap(A + 2 * PAGE) == Err(Error::Invalid));
    check!(419, vmo_unmap(A + PAGE) == Err(Error::Invalid));
    check!(420, vmo_unmap(A + 5 * PAGE) == Err(Error::Invalid));
    // A range over the end of one part, the hole and the start of the other.
    check!(421, vm_unmap(A + PAGE, 4 * PAGE) == Ok(()));
    check!(422, peek(A) == 0x10 && peek(A + 5 * PAGE) == 0x15);
    check!(423, unmapped(A + PAGE) && unmapped(A + 4 * PAGE));
    check!(424, frames(job) == Ok(base + 6));
    // The hole takes a new mapping, without `MAP_REPLACE`.
    let Some(w) = marked(1, 0x50) else {
        return 425;
    };
    check!(426, vmo_map_range(w, A + 2 * PAGE, 0, PAGE, 0) == Ok(()));
    check!(427, peek(A + 2 * PAGE) == 0x50 && peek(A) == 0x10);
    check!(428, frames(job) == Ok(base + 7));
    // Three mappings and the holes between them in one call: the first object goes.
    check!(429, vm_unmap(A, 6 * PAGE) == Ok(()));
    for page in 0..6u64 {
        check!(430, unmapped(A + page * PAGE));
    }
    check!(431, frames(job) == Ok(base + 1));
    // All of a fill-on-touch mapping goes by `vm_unmap`, with what was touched of it.
    let Ok(touch) = vmo_create_on_touch(4 * PAGE) else {
        return 432;
    };
    check!(433, vmo_map(touch, B, MAP_WRITE) == Ok(B));
    poke(B + PAGE, 0x61);
    check!(434, frames(job) == Ok(base + 2));
    check!(435, vm_unmap(B, 4 * PAGE) == Ok(()));
    check!(436, unmapped(B + PAGE) && handle_close(touch) == Ok(()));
    check!(437, frames(job) == Ok(base + 1));
    // The last page of user space.
    check!(
        438,
        vmo_map_range(w, USER_TOP - PAGE, 0, PAGE, MAP_WRITE) == Ok(())
    );
    poke(USER_TOP - 1, 0x71);
    check!(439, vm_unmap(USER_TOP - PAGE, PAGE) == Ok(()));
    check!(440, unmapped(USER_TOP - PAGE));
    check!(441, handle_close(w) == Ok(()));
    check!(442, frames(job) == Ok(base));
    // A touch of an unmapped page is a fault: the middle page of three.
    let Some(last) = marked(3, 0x70) else {
        return 443;
    };
    check!(444, vmo_map(last, A, 0) == Ok(A));
    check!(445, vm_unmap(A + PAGE, PAGE) == Ok(()));
    check!(446, peek(A) == 0x70 && peek(A + 2 * PAGE) == 0x72);
    if let Some(log) = log {
        let _ = debug_write(log, "range_rules: unmap held\n");
    }
    let _ = core::hint::black_box(peek(A + PAGE));
    499
}

/// What `vm_unmap` refuses, with nothing changed.
fn unmap_refusals() -> i64 {
    let Some(v) = marked(2, 0x10) else {
        return 500;
    };
    check!(501, vmo_map(v, A, MAP_WRITE) == Ok(A));
    // Not whole pages, or empty.
    check!(502, vm_unmap(A + 1, PAGE) == INVALID);
    check!(503, vm_unmap(A, PAGE + 1) == INVALID);
    check!(504, vm_unmap(A, 1) == INVALID);
    check!(505, vm_unmap(A, 0) == INVALID);
    // Outside user space.
    check!(506, vm_unmap(USER_TOP, PAGE) == INVALID);
    check!(507, vm_unmap(USER_TOP - PAGE, 2 * PAGE) == INVALID);
    check!(508, vm_unmap(WRAP, PAGE) == INVALID);
    check!(509, vm_unmap(A, WRAP) == INVALID);
    check!(510, vm_unmap(KERNEL, PAGE) == INVALID);
    check!(511, vm_unmap(A, USER_TOP) == INVALID);
    check!(512, peek(A) == 0x10 && peek(A + PAGE) == 0x11);
    // A page the loader made: the program's code, its data.
    check!(513, vm_unmap(text_page(), PAGE) == INVALID);
    check!(514, vm_unmap(own_page(), PAGE) == INVALID);
    check!(515, vm_unmap(own_page() - PAGE, 3 * PAGE) == INVALID);
    check!(516, peek(own_page()) == 0x5a);
    // Part of a fill-on-touch mapping, touched or not; all of it is fine.
    let Ok(touch) = vmo_create_on_touch(4 * PAGE) else {
        return 517;
    };
    check!(518, vmo_map(touch, B, MAP_WRITE) == Ok(B));
    poke(B + PAGE, 0x41);
    check!(519, vm_unmap(B, PAGE) == INVALID);
    check!(520, vm_unmap(B + PAGE, 2 * PAGE) == INVALID);
    check!(521, vm_unmap(B + 3 * PAGE, 2 * PAGE) == INVALID);
    check!(522, vm_unmap(B - PAGE, 2 * PAGE) == INVALID);
    check!(523, peek(B + PAGE) == 0x41);
    // A range that holds a whole mapping and then part of a fill-on-touch one: refused
    // whole, the first mapping untouched.
    check!(524, vm_unmap(A, B + PAGE - A) == INVALID);
    check!(
        525,
        peek(A) == 0x10 && peek(A + PAGE) == 0x11 && writable(A)
    );
    // The thread's own stack is one.
    let local = 0u8;
    let stack = ((&raw const local) as u64) & !(PAGE - 1);
    check!(526, vm_unmap(stack, PAGE) == INVALID);
    check!(527, core::hint::black_box(local) == 0);
    // With the pages around it, the fill-on-touch mapping goes whole.
    check!(528, vm_unmap(B - PAGE, 6 * PAGE) == Ok(()));
    check!(529, unmapped(B + PAGE));
    check!(530, vm_unmap(A, 2 * PAGE) == Ok(()));
    check!(
        531,
        handle_close(v) == Ok(()) && handle_close(touch) == Ok(())
    );
    0
}

/// `vm_protect`: a page loses write for good and keeps read; nothing gives write back but a
/// new mapping, and never over a page the loader made. It ends in a write to a protected
/// page, which must kill it.
fn protect(log: Option<Handle>) -> i64 {
    let Some(v) = marked(3, 0x60) else {
        return 600;
    };
    check!(601, vmo_map(v, A, MAP_WRITE) == Ok(A));
    // Refused, with nothing changed: not whole pages, empty, outside user space.
    check!(602, vm_protect(A + 1, PAGE) == INVALID);
    check!(603, vm_protect(A, PAGE + 1) == INVALID);
    check!(604, vm_protect(A, 0) == INVALID);
    check!(605, vm_protect(USER_TOP, PAGE) == INVALID);
    check!(606, vm_protect(USER_TOP - PAGE, 2 * PAGE) == INVALID);
    check!(607, vm_protect(WRAP, PAGE) == INVALID);
    check!(608, vm_protect(A, WRAP) == INVALID);
    check!(609, vm_protect(KERNEL, PAGE) == INVALID);
    // A page of the range that is not mapped: after the mapping, before it, nothing at all.
    check!(610, vm_protect(A, 4 * PAGE) == INVALID);
    check!(611, vm_protect(A - PAGE, 2 * PAGE) == INVALID);
    check!(612, vm_protect(B, PAGE) == INVALID);
    check!(613, vm_protect(A, USER_TOP - A) == INVALID);
    check!(
        614,
        writable(A) && writable(A + PAGE) && writable(A + 2 * PAGE)
    );
    // A fill-on-touch mapping, part of it or all, touched or not.
    let Ok(touch) = vmo_create_on_touch(2 * PAGE) else {
        return 615;
    };
    check!(616, vmo_map(touch, B, MAP_WRITE) == Ok(B));
    check!(617, vm_protect(B, PAGE) == INVALID);
    poke(B, 0x41);
    check!(618, vm_protect(B, PAGE) == INVALID);
    check!(619, vm_protect(B, 2 * PAGE) == INVALID);
    check!(620, writable(B));
    let local = 0u8;
    let stack = ((&raw const local) as u64) & !(PAGE - 1);
    check!(621, vm_protect(stack, PAGE) == INVALID);
    check!(622, core::hint::black_box(local) == 0);
    check!(623, vmo_unmap(B) == Ok(()) && handle_close(touch) == Ok(()));

    // The middle page: it reads, and is written no more; its neighbours are.
    poke(A + PAGE, 0x99);
    check!(624, vm_protect(A + PAGE, PAGE) == Ok(()));
    check!(625, peek(A + PAGE) == 0x99 && read_only(A + PAGE));
    check!(626, writable(A) && writable(A + 2 * PAGE));
    // Again: nothing to do.
    check!(627, vm_protect(A + PAGE, PAGE) == Ok(()));
    check!(628, read_only(A + PAGE));
    // The page is still the object's: what its handle writes, the page reads.
    check!(629, vmo_write(v, PAGE, &[0x9a]) == Ok(()));
    check!(630, peek(A + PAGE) == 0x9a);
    // A range over writable, read-only and writable pages.
    check!(631, vm_protect(A, 3 * PAGE) == Ok(()));
    check!(
        632,
        read_only(A) && read_only(A + PAGE) && read_only(A + 2 * PAGE)
    );
    check!(633, peek(A) == 0x60 && peek(A + 2 * PAGE) == 0x62);

    // No way back. The old call maps nothing over a mapped page; a new mapping of the
    // object needs WRITE on its handle; with it, it is a new mapping, and allowed.
    check!(634, vmo_map(v, A, MAP_WRITE) == Err(Error::Invalid));
    let Ok(no_write) = handle_duplicate(v, rights::READ | rights::MAP) else {
        return 635;
    };
    check!(
        636,
        vmo_map_range(no_write, A, 0, PAGE, MAP_REPLACE | MAP_WRITE) == DENIED
    );
    check!(637, read_only(A));
    check!(
        638,
        vmo_map_range(v, A, 0, PAGE, MAP_REPLACE | MAP_WRITE) == Ok(())
    );
    check!(639, writable(A) && read_only(A + PAGE));
    poke(A, 0x61);
    check!(640, peek(A) == 0x61);

    // A page the loader made: the program's own data loses write, and nothing maps over it.
    let data = own_page();
    check!(641, peek(data) == 0x5a && writable(data));
    check!(642, vm_protect(data, PAGE) == Ok(()));
    check!(643, peek(data) == 0x5a && read_only(data));
    check!(
        644,
        vmo_map_range(v, data, 0, PAGE, MAP_REPLACE | MAP_WRITE) == INVALID
    );
    check!(645, vm_unmap(data, PAGE) == INVALID);
    check!(646, vmo_unmap(data) == Err(Error::Invalid));
    check!(647, peek(data) == 0x5a && read_only(data));
    // The program's code has no write to lose: 0, and it still runs.
    check!(648, vm_protect(text_page(), PAGE) == Ok(()));
    check!(649, still_runs(5) == 16);
    // A read-only mapping likewise.
    check!(650, vmo_map_range(no_write, B, 0, PAGE, 0) == Ok(()));
    check!(651, vm_protect(B, PAGE) == Ok(()) && read_only(B));
    check!(
        652,
        vm_unmap(B, PAGE) == Ok(()) && handle_close(no_write) == Ok(())
    );

    // A write to a protected page is a fault: the third page.
    check!(653, read_only(A + 2 * PAGE));
    if let Some(log) = log {
        let _ = debug_write(log, "range_rules: protect held\n");
    }
    poke(A + 2 * PAGE, 1);
    699
}

/// An executable page stays executable under `vm_protect` (it has no write to lose).
/// `code` has `EXECUTE`; each of its two pages is a function that returns `42 + page`.
fn execute(ctl: Handle, code: Handle) -> i64 {
    check!(700, vmo_map_range(code, A, 0, PAGE, MAP_EXEC) == Ok(()));
    check!(701, call(A) == 42);
    check!(702, vm_protect(A, PAGE) == Ok(()));
    check!(703, call(A) == 42);
    check!(704, read_only(A));
    // The second page beside it, read-only: one call over an executable and a read-only
    // page.
    check!(705, vmo_map_range(code, A + PAGE, PAGE, PAGE, 0) == Ok(()));
    check!(706, vm_protect(A, 2 * PAGE) == Ok(()));
    check!(707, call(A) == 42 && read_only(A + PAGE));
    // The second page executable elsewhere, protected at once.
    check!(708, vmo_map_range(code, B, PAGE, PAGE, MAP_EXEC) == Ok(()));
    check!(709, vm_protect(B, PAGE) == Ok(()));
    check!(710, call(B) == 43);
    // Never writable: the handle has no WRITE, with or without `MAP_REPLACE`.
    check!(
        711,
        vmo_map_range(code, A, 0, PAGE, MAP_REPLACE | MAP_WRITE) == DENIED
    );
    check!(712, call(A) == 42);
    // Nor executable without READ: EXECUTE and MAP alone map nothing.
    let Ok(no_read) = handle_duplicate(code, rights::MAP | rights::EXECUTE) else {
        return 716;
    };
    check!(717, vmo_map_range(no_read, C, 0, PAGE, MAP_EXEC) == DENIED);
    check!(
        718,
        vmo_map(no_read, C, MAP_EXEC) == Err(Error::AccessDenied)
    );
    check!(719, unmapped(C) && handle_close(no_read) == Ok(()));
    check!(713, channel_write(ctl, b"protected", &[]) == Ok(()));
    check!(714, next_is(ctl, b"end"));
    check!(
        715,
        vm_unmap(A, 2 * PAGE) == Ok(()) && vm_unmap(B, PAGE) == Ok(())
    );
    0
}

/// A record made read-only stops counting as a writable mapping of its object; the test
/// reads the object's counts between the steps. The object still cannot be mapped
/// executable: its handle has no `EXECUTE`, and nothing adds it.
fn counting(ctl: Handle, obj: Handle) -> i64 {
    let step = |n: i64, said: &[u8]| -> i64 {
        check!(n, channel_write(ctl, said, &[]) == Ok(()));
        check!(n + 1, next_is(ctl, b"go"));
        0
    };
    check!(800, vmo_map_range(obj, A, 0, 2 * PAGE, MAP_WRITE) == Ok(()));
    let failed = step(801, b"mapped");
    check!(failed, failed == 0);
    // Half of it: the other half still counts.
    check!(803, vm_protect(A, PAGE) == Ok(()));
    let failed = step(804, b"half");
    check!(failed, failed == 0);
    check!(806, vm_protect(A + PAGE, PAGE) == Ok(()));
    let failed = step(807, b"all");
    check!(failed, failed == 0);
    check!(809, vmo_map(obj, B, MAP_EXEC) == Err(Error::AccessDenied));
    check!(810, vmo_map_range(obj, B, 0, PAGE, MAP_EXEC) == DENIED);
    check!(
        811,
        handle_duplicate(obj, rights::MAP | rights::EXECUTE) == Err(Error::AccessDenied)
    );
    check!(812, unmapped(B));
    // Writable again elsewhere: a new mapping, counted again.
    check!(813, vmo_map_range(obj, B, PAGE, PAGE, MAP_WRITE) == Ok(()));
    let failed = step(814, b"again");
    check!(failed, failed == 0);
    check!(816, vm_unmap(B, PAGE) == Ok(()));
    check!(817, vm_unmap(A, 2 * PAGE) == Ok(()));
    check!(818, channel_write(ctl, b"gone", &[]) == Ok(()));
    check!(819, next_is(ctl, b"end"));
    0
}

/// A page shared from the system image is never writable: `slice` has the image's rights
/// (no `WRITE`), `forged` is the same slice through a handle with `WRITE`, which only the
/// test can make; `vm_protect` on its mapping is 0 and changes nothing. Two processes run
/// this at once on one slice.
fn shared(ctl: Handle, slice: Handle, forged: Handle) -> i64 {
    check!(900, vmo_map_range(slice, A, 0, PAGE, 0) == Ok(()));
    let first = peek(A);
    check!(901, channel_write(ctl, b"mapped", &[]) == Ok(()));
    check!(902, next_is(ctl, b"go"));
    // By its rights.
    check!(903, vmo_map_range(slice, B, 0, PAGE, MAP_WRITE) == DENIED);
    check!(
        904,
        vmo_map(slice, B, MAP_WRITE) == Err(Error::AccessDenied)
    );
    check!(
        905,
        vmo_map_range(slice, A, 0, PAGE, MAP_REPLACE | MAP_WRITE) == DENIED
    );
    // And by itself, whatever the handle says.
    check!(906, vmo_map_range(forged, B, 0, PAGE, MAP_WRITE) == INVALID);
    check!(
        907,
        vmo_map_range(forged, A, 0, PAGE, MAP_REPLACE | MAP_WRITE) == INVALID
    );
    check!(908, vmo_map(forged, B, MAP_WRITE) == Err(Error::Invalid));
    check!(909, unmapped(B));
    // The refused replace left the mapping as it was.
    check!(910, peek(A) == first && read_only(A));
    check!(911, vm_protect(A, PAGE) == Ok(()));
    check!(912, peek(A) == first && read_only(A));
    check!(913, channel_write(ctl, b"protected", &[]) == Ok(()));
    check!(914, next_is(ctl, b"go"));
    // Executable beside it, and protected: still never writable.
    check!(915, vmo_map_range(slice, B, 0, PAGE, MAP_EXEC) == Ok(()));
    check!(916, vm_protect(B, PAGE) == Ok(()));
    check!(917, peek(B) == first && read_only(B));
    check!(918, channel_write(ctl, b"executable", &[]) == Ok(()));
    check!(919, next_is(ctl, b"end"));
    0
}

/// A fill-on-touch object is mapped whole or not at all, and no range call cuts a mapping
/// of one (so the fill and give-back rules of M8 stay as they are): part of one is
/// `Invalid` for all three calls, with nothing changed. All of one is unmapped or replaced
/// like any mapping; `vm_protect` never takes one.
fn on_touch() -> i64 {
    let Ok(touch) = vmo_create_on_touch(4 * PAGE) else {
        return 1000;
    };
    // Part of the object.
    check!(1001, vmo_map_range(touch, A, 0, PAGE, 0) == INVALID);
    check!(
        1002,
        vmo_map_range(touch, A, PAGE, 3 * PAGE, MAP_WRITE) == INVALID
    );
    check!(
        1003,
        vmo_map_range(touch, A, 0, 2 * PAGE, MAP_REPLACE) == INVALID
    );
    check!(1004, unmapped(A));
    // All of it.
    check!(
        1005,
        vmo_map_range(touch, A, 0, 4 * PAGE, MAP_WRITE) == Ok(())
    );
    poke(A + PAGE, 0x41);
    // No call inside the mapping: a touched page, an untouched one, either end, across an
    // end.
    check!(1006, vm_unmap(A + PAGE, PAGE) == INVALID);
    check!(1007, vm_unmap(A, PAGE) == INVALID);
    check!(1008, vm_unmap(A + 2 * PAGE, 2 * PAGE) == INVALID);
    check!(1009, vm_unmap(A - PAGE, 2 * PAGE) == INVALID);
    check!(1010, vm_unmap(A + 3 * PAGE, 2 * PAGE) == INVALID);
    check!(1011, vm_protect(A + PAGE, PAGE) == INVALID);
    check!(1012, vm_protect(A, 4 * PAGE) == INVALID);
    check!(1013, vm_protect(A + 3 * PAGE, PAGE) == INVALID);
    let Some(v) = marked(2, 0x30) else {
        return 1014;
    };
    check!(
        1015,
        vmo_map_range(v, A + PAGE, 0, PAGE, MAP_REPLACE) == INVALID
    );
    check!(
        1016,
        vmo_map_range(v, A + 3 * PAGE, 0, 2 * PAGE, MAP_REPLACE) == INVALID
    );
    check!(
        1017,
        vmo_map_range(v, A - PAGE, 0, 2 * PAGE, MAP_REPLACE | MAP_WRITE) == INVALID
    );
    // Nothing changed: the touched page, an untouched one (it fills), the addresses around.
    check!(1018, peek(A + PAGE) == 0x41);
    poke(A + 3 * PAGE, 0x43);
    check!(1019, peek(A + 3 * PAGE) == 0x43 && peek(A) == 0);
    check!(1020, unmapped(A - PAGE) && unmapped(A + 4 * PAGE));
    // The main stack is such a mapping.
    let local = 0u8;
    let stack = ((&raw const local) as u64) & !(PAGE - 1);
    check!(1021, vm_unmap(stack, PAGE) == INVALID);
    check!(1022, vm_protect(stack, PAGE) == INVALID);
    check!(
        1023,
        vmo_map_range(v, stack, 0, PAGE, MAP_REPLACE | MAP_WRITE) == INVALID
    );
    check!(1024, core::hint::black_box(local) == 0);
    // A give-back works as before.
    check!(1025, vm_give_back(A + PAGE, PAGE) == Ok(()));
    check!(1026, peek(A + PAGE) == 0 && peek(A + 3 * PAGE) == 0x43);

    // All of the mapping replaced by all of another fill-on-touch object, which has one
    // page so far.
    let Ok(second) = vmo_create_on_touch(4 * PAGE) else {
        return 1027;
    };
    check!(1028, vmo_write(second, 2 * PAGE, &[0x52]) == Ok(()));
    check!(
        1029,
        vmo_map_range(second, A, 0, 4 * PAGE, MAP_REPLACE | MAP_WRITE) == Ok(())
    );
    // The new object's page is there; where the old one had a page the new one has none.
    check!(1030, peek(A + 2 * PAGE) == 0x52 && peek(A + 3 * PAGE) == 0);
    poke(A, 0x50);
    let mut one = [0u8; 1];
    check!(
        1031,
        vmo_read(second, 0, &mut one) == Ok(()) && one[0] == 0x50
    );
    // The first object kept its page.
    check!(
        1032,
        vmo_read(touch, 3 * PAGE, &mut one) == Ok(()) && one[0] == 0x43
    );
    // All of it unmapped, with the free addresses around it.
    check!(1033, vm_unmap(A - PAGE, 6 * PAGE) == Ok(()));
    check!(1034, unmapped(A) && unmapped(A + 2 * PAGE));
    // An ordinary mapping replaced by all of a fill-on-touch object: the pages it has are
    // there, the others read as zeros.
    check!(1035, vmo_map_range(v, A, 0, 2 * PAGE, MAP_WRITE) == Ok(()));
    check!(1036, peek(A) == 0x30);
    check!(
        1037,
        vmo_map_range(touch, A, 0, 4 * PAGE, MAP_REPLACE | MAP_WRITE) == Ok(())
    );
    check!(1038, peek(A) == 0 && peek(A + 3 * PAGE) == 0x43);
    // And not back by a part.
    check!(
        1039,
        vmo_map_range(v, A, 0, 2 * PAGE, MAP_REPLACE) == INVALID
    );
    check!(1040, peek(A + 3 * PAGE) == 0x43);
    check!(1041, vm_unmap(A, 4 * PAGE) == Ok(()));
    for h in [touch, second, v] {
        check!(1042, handle_close(h) == Ok(()));
    }
    0
}

/// Amendment A1: a record the loader made is a loader page to every call. The test maps
/// two pages read-only at [`L`] and one executable at [`LX`] as the loader does (phase 7.7,
/// Task 5), between `ready` and `go`. `code` has `EXECUTE`.
fn loader(ctl: Handle, code: Handle) -> i64 {
    let Some(v) = marked(2, 0x30) else {
        return 1100;
    };
    check!(1101, channel_write(ctl, b"ready", &[]) == Ok(()));
    check!(1102, next_is(ctl, b"go"));
    check!(1103, peek(L) == 0x70 && peek(L + PAGE) == 0x71);
    check!(1104, call(LX) == 42);
    // Never replaced: any page of it, all of it, across its ends, by any access.
    check!(1105, vmo_map_range(v, L, 0, PAGE, MAP_REPLACE) == INVALID);
    check!(
        1106,
        vmo_map_range(v, L, 0, 2 * PAGE, MAP_REPLACE | MAP_WRITE) == INVALID
    );
    check!(
        1107,
        vmo_map_range(v, L + PAGE, 0, PAGE, MAP_REPLACE) == INVALID
    );
    check!(
        1108,
        vmo_map_range(v, L - PAGE, 0, 2 * PAGE, MAP_REPLACE) == INVALID
    );
    check!(
        1109,
        vmo_map_range(v, L + PAGE, 0, 2 * PAGE, MAP_REPLACE) == INVALID
    );
    check!(1110, vmo_map_range(v, L, 0, PAGE, 0) == INVALID);
    check!(1111, vmo_map(v, L, 0) == Err(Error::Invalid));
    // Not by a second executable page either.
    check!(
        1112,
        vmo_map_range(code, LX, PAGE, PAGE, MAP_REPLACE | MAP_EXEC) == INVALID
    );
    check!(
        1113,
        vmo_map_range(code, L, 0, PAGE, MAP_REPLACE | MAP_EXEC) == INVALID
    );
    // Never unmapped: part of it, all of it, with the addresses around it, by either call.
    check!(1114, vm_unmap(L, PAGE) == INVALID);
    check!(1115, vm_unmap(L + PAGE, PAGE) == INVALID);
    check!(1116, vm_unmap(L, 2 * PAGE) == INVALID);
    check!(1117, vm_unmap(L - PAGE, 4 * PAGE) == INVALID);
    check!(1118, vm_unmap(LX, PAGE) == INVALID);
    check!(1119, vmo_unmap(L) == Err(Error::Invalid));
    check!(1120, vmo_unmap(LX) == Err(Error::Invalid));
    // A mapping of the program's own in the same range: refused whole, nothing changed.
    check!(1121, vmo_map_range(v, A, 0, 2 * PAGE, MAP_WRITE) == Ok(()));
    check!(1122, vm_unmap(A, L + PAGE - A) == INVALID);
    check!(1123, peek(A) == 0x30 && writable(A + PAGE));
    check!(1124, vm_unmap(A, 2 * PAGE) == Ok(()));
    // `vm_protect` is 0 and changes nothing: it has no write to lose.
    check!(1125, vm_protect(L, PAGE) == Ok(()));
    check!(1126, vm_protect(L, 2 * PAGE) == Ok(()));
    check!(1127, vm_protect(LX, PAGE) == Ok(()));
    check!(1128, vm_protect(L + 2 * PAGE, PAGE) == INVALID);
    // All of it is still there.
    check!(1129, peek(L) == 0x70 && peek(L + PAGE) == 0x71);
    check!(1130, read_only(L) && read_only(L + PAGE));
    check!(1131, call(LX) == 42 && read_only(LX));
    check!(1132, unmapped(L - PAGE) && unmapped(L + 2 * PAGE));
    check!(1133, channel_write(ctl, b"done", &[]) == Ok(()));
    check!(1134, next_is(ctl, b"end"));
    check!(1135, handle_close(v) == Ok(()));
    0
}

/// Review Focus 4, through the real loader: this program was started from a file of an
/// image (a handle with `EXECUTE` and `MAP`), so its code and its read-only data are that
/// file's pages, mapped in place. They are pages the program was loaded with: no call
/// unmaps or replaces them (not with a second executable page either), and none can take
/// write from them, since they never had it. `code` has `EXECUTE`. The test reads the page
/// tables and the object's counts before and after.
fn own_text(ctl: Handle, code: Handle) -> i64 {
    let (text, constant) = (text_page(), constant_page());
    let Some(v) = marked(2, 0x30) else {
        return 1200;
    };
    let mut where_ = [0u8; 16];
    where_[..8].copy_from_slice(&text.to_le_bytes());
    where_[8..].copy_from_slice(&constant.to_le_bytes());
    check!(1201, channel_write(ctl, &where_, &[]) == Ok(()));
    check!(1202, next_is(ctl, b"go"));
    check!(1203, read_only(text) && read_only(constant));
    for page in [text, constant] {
        // Never replaced, by any access; never mapped over.
        check!(
            1204,
            vmo_map_range(v, page, 0, PAGE, MAP_REPLACE) == INVALID
        );
        check!(
            1205,
            vmo_map_range(v, page, 0, PAGE, MAP_REPLACE | MAP_WRITE) == INVALID
        );
        check!(1206, vmo_map_range(v, page, 0, PAGE, 0) == INVALID);
        check!(
            1207,
            vmo_map_range(v, page - PAGE, 0, 2 * PAGE, MAP_REPLACE) == INVALID
        );
        check!(1208, vmo_map(v, page, 0) == Err(Error::Invalid));
        // Not by a second executable page either.
        check!(
            1209,
            vmo_map_range(code, page, PAGE, PAGE, MAP_REPLACE | MAP_EXEC) == INVALID
        );
        check!(
            1210,
            vmo_map_range(code, page, 0, PAGE, MAP_EXEC) == INVALID
        );
        // Never unmapped, by either call, alone or with the addresses around it.
        check!(1211, vm_unmap(page, PAGE) == INVALID);
        check!(1212, vm_unmap(page - PAGE, 3 * PAGE) == INVALID);
        check!(1213, vmo_unmap(page) == Err(Error::Invalid));
        // `vm_protect` is 0 and changes nothing: there is no write to take.
        check!(1214, vm_protect(page, PAGE) == Ok(()));
        check!(1215, read_only(page));
    }
    // A range from a mapping of the program's own up over everything it was loaded with:
    // refused whole.
    check!(1216, vmo_map_range(v, A, 0, 2 * PAGE, MAP_WRITE) == Ok(()));
    check!(1217, vm_unmap(A, USER_TOP - A) == INVALID);
    check!(1218, peek(A) == 0x30 && writable(A + PAGE));
    check!(1219, vm_unmap(A, 2 * PAGE) == Ok(()));
    // The program still runs (code it has not run yet), and its constant still reads.
    check!(1220, still_runs(9) == 28);
    check!(
        1221,
        peek(core::hint::black_box(&CONSTANT) as *const [u8; 16] as u64) == b'r'
    );
    check!(1222, channel_write(ctl, b"done", &[]) == Ok(()));
    check!(1223, next_is(ctl, b"end"));
    check!(1224, handle_close(v) == Ok(()));
    0
}

/// Starts `elf` in `job` with `interp` as its run-time linker, as any program starts one,
/// and holds the child while the test looks at what it was loaded with: whether the kernel
/// shared the file's pages is decided by the rights of the handles this program was given.
fn spawns(ctl: Handle, job: Handle, elf: Handle, interp: Option<Handle>) -> i64 {
    // A bad name is refused before the handles are asked for `EXECUTE` (phase 7.8 Task 4).
    check!(
        1300,
        spawn(job, elf, interp, &[], &[], "bad\nname", None, &[]) == Err(Error::Invalid)
    );
    let child = match spawn(job, elf, interp, &[], &[], "shared_child", None, &[]) {
        Ok((_, child)) => child,
        // The error's own number (negative), from 1390 up.
        Err(e) => return 1390 - e as i64,
    };
    // The handles the child was loaded from stay with this program.
    check!(1301, handle_duplicate(elf, rights::READ).is_ok());
    check!(1302, channel_write(ctl, b"spawned", &[]) == Ok(()));
    check!(1303, next_is(ctl, b"end"));
    check!(1304, process_kill(child) == Ok(()));
    check!(
        1305,
        wait_one(child, SIG_EXITED, deadline_after(WAIT_NS)).is_ok_and(|s| s & SIG_EXITED != 0)
    );
    check!(1306, handle_close(child) == Ok(()));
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
