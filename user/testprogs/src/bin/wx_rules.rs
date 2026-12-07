//! One side of the W^X-across-mappings test (`wx_across_mappings`): two processes map one
//! memory object, and the kernel test steps them through `ctl`, its channel to each. What it
//! does depends on the names its bootstrap passes, with `debug_log` and `ctl`:
//! - `writer` (the object, with `VMO_RIGHTS`): maps it writable at once and says `mapped`;
//!   on `unmap` takes that mapping away and says `unmapped`; on `check` (the other side now
//!   maps it executable) finds `MAP_WRITE` and `vmo_write` refused, a read-only mapping
//!   allowed, and exits.
//! - `executor` (the object, with `READ | MAP`, to which the test adds `EXECUTE`): says
//!   `handle` with the handle's value; on `refuse` finds `MAP_EXEC` refused and says
//!   `refused`; on `accept` maps it executable and says `mapped`; on `end` exits.
//!   `dma_pinned_not_executable` runs the executor alone: the kernel pins the object for DMA
//!   instead of a writer mapping it.
//!
//! Exits with 0 if every check held, otherwise with the number of the first that failed.
#![no_std]
#![no_main]

use sumi_rt::{
    Error, Handle, MAP_EXEC, MAP_WRITE, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, bootstrap,
    channel_read, channel_write, deadline_after, vmo_map, vmo_unmap, vmo_write, wait_one,
};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return $n;
        }
    };
}

/// Where either side maps the object.
const AT: u64 = 0x1000_0000;

/// How long either side waits for the test: long, for TCG.
const WAIT_NS: u64 = 30_000_000_000;

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let (Some(_log), Some(ctl)) = (boot.take("debug_log"), boot.take("ctl")) else {
        return 100;
    };
    if let Some(vmo) = boot.take("writer") {
        writer(ctl, vmo)
    } else if let Some(vmo) = boot.take("executor") {
        executor(ctl, vmo)
    } else {
        101
    }
}

/// Waits (bounded) for the test's next step on `ctl`; it goes to the start of `buf`, and its
/// length is returned.
fn step(ctl: Handle, buf: &mut [u8]) -> Result<usize, Error> {
    let mut info = MsgInfo::default();
    loop {
        match channel_read(ctl, buf, &mut [], &mut info) {
            Ok(()) => return Ok(info.bytes as usize),
            Err(Error::ShouldWait) => {
                wait_one(ctl, SIG_READABLE | SIG_PEER_CLOSED, deadline_after(WAIT_NS))?;
            }
            Err(e) => return Err(e),
        }
    }
}

/// Whether the next step on `ctl` is `expected`.
fn next_is(ctl: Handle, expected: &[u8]) -> bool {
    let mut buf = [0u8; 16];
    step(ctl, &mut buf).is_ok_and(|n| &buf[..n] == expected)
}

/// The side that maps the object writable first.
fn writer(ctl: Handle, vmo: Handle) -> i64 {
    check!(1, vmo_map(vmo, AT, MAP_WRITE) == Ok(AT));
    // SAFETY: `AT` starts a live writable mapping of the object.
    unsafe { core::ptr::write_volatile(AT as *mut u8, 0x5a) };
    check!(2, channel_write(ctl, b"mapped", &[]) == Ok(()));
    check!(3, next_is(ctl, b"unmap"));
    check!(4, vmo_unmap(AT) == Ok(()));
    check!(5, channel_write(ctl, b"unmapped", &[]) == Ok(()));
    check!(6, next_is(ctl, b"check"));
    // The other side maps it executable now: no writable mapping, no write, here either.
    check!(7, vmo_map(vmo, AT, MAP_WRITE) == Err(Error::Invalid));
    check!(8, vmo_write(vmo, 0, b"x") == Err(Error::Invalid));
    // Reading is fine, and the byte written before is still there.
    check!(9, vmo_map(vmo, AT, 0) == Ok(AT));
    // SAFETY: `AT` starts a live readable mapping of the object.
    check!(
        10,
        unsafe { core::ptr::read_volatile(AT as *const u8) } == 0x5a
    );
    0
}

/// The side that is given `EXECUTE` and maps the object executable once it may.
fn executor(ctl: Handle, vmo: Handle) -> i64 {
    let mut report = *b"handle\0\0\0\0\0\0\0\0";
    report[6..].copy_from_slice(&vmo.0.to_le_bytes());
    check!(20, channel_write(ctl, &report, &[]) == Ok(()));
    // The test has added EXECUTE; the other side still maps the object writable.
    check!(21, next_is(ctl, b"refuse"));
    check!(22, vmo_map(vmo, AT, MAP_EXEC) == Err(Error::Invalid));
    check!(23, channel_write(ctl, b"refused", &[]) == Ok(()));
    // The other side has unmapped it: now it may be executable.
    check!(24, next_is(ctl, b"accept"));
    check!(25, vmo_map(vmo, AT, MAP_EXEC) == Ok(AT));
    check!(26, channel_write(ctl, b"mapped", &[]) == Ok(()));
    check!(27, next_is(ctl, b"end"));
    0
}
