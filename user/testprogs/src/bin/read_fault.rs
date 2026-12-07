//! Reads channel messages into memory the kernel cannot write: the payload buffer, the handle
//! array or the info unmapped. Each such read must be `Fault` and lose nothing: the message
//! stays at the head of its queue, the handles it carries are not left in this process's
//! table (a value the kernel managed to write names nothing), and the next read with good
//! memory gets the message whole. Exits with 0 if every check held, otherwise with the number
//! of the first that failed.
#![no_std]
#![no_main]

use sumi_rt::{
    Error, Handle, MAP_WRITE, MsgInfo, SIG_READABLE, bootstrap, channel_create, channel_read,
    channel_read_raw, channel_write, debug_write, handle_close, handle_duplicate, rights,
    vmo_create, vmo_map, wait_one,
};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return $n;
        }
    };
}

/// One writable page is mapped here; the page after it is not.
const PAGE: u64 = 0x1000_0000;
const UNMAPPED: u64 = PAGE + 0x1000;

/// `channel_read` of `b` with `buf`, `handles` and `info` given as raw addresses.
fn read_raw(b: Handle, buf: u64, handles: u64, info: u64) -> i64 {
    channel_read_raw(b, buf, 64, handles, 4, info)
}

/// Whether `b` asserts `SIG_READABLE` now.
fn readable(b: Handle) -> bool {
    wait_one(b, SIG_READABLE, 0).is_ok_and(|signals| signals & SIG_READABLE != 0)
}

/// The 64-bit value at `addr`.
fn peek_u64(addr: u64) -> u64 {
    // SAFETY: callers pass an address inside the mapped page, 8-aligned.
    unsafe { core::ptr::read_volatile(addr as *const u64) }
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let Some(log) = bootstrap().take("debug_log") else {
        return 100;
    };
    let (Ok((a, b)), Ok(vmo)) = (channel_create(), vmo_create(4096)) else {
        return 101;
    };
    if vmo_map(vmo, PAGE, MAP_WRITE) != Ok(PAGE) {
        return 102;
    }
    let mut buf = [0u8; 64];
    let mut hs = [Handle(0); 4];
    let mut info = MsgInfo::default();
    let good_buf = buf.as_mut_ptr() as u64;
    let good_hs = hs.as_mut_ptr() as u64;
    let good_info = &mut info as *mut MsgInfo as u64;
    let send = || handle_duplicate(log, rights::WRITE | rights::TRANSFER);

    // The payload buffer unmapped: Fault, and nothing was taken (two messages queued, the
    // first stays first).
    check!(1, channel_write(a, b"first", &[]) == Ok(()));
    check!(1, channel_write(a, b"second", &[]) == Ok(()));
    check!(
        2,
        read_raw(b, UNMAPPED, good_hs, good_info) == Error::Fault as i64
    );
    check!(2, info == MsgInfo::default());
    check!(3, channel_read(b, &mut buf, &mut hs, &mut info) == Ok(()));
    check!(
        3,
        (info.bytes, info.handles) == (5, 0) && &buf[..5] == b"first"
    );
    check!(4, channel_read(b, &mut buf, &mut hs, &mut info) == Ok(()));
    check!(4, &buf[..info.bytes as usize] == b"second");

    // The handle array straddles into the unmapped page: the first value lands, the second
    // faults. The value that landed names nothing: the handles went back into the message.
    let (Ok(x), Ok(y)) = (send(), send()) else {
        return 103;
    };
    check!(5, channel_write(a, b"two", &[x, y]) == Ok(()));
    let straddle = UNMAPPED - 8;
    info = MsgInfo::default();
    check!(
        6,
        read_raw(b, good_buf, straddle, good_info) == Error::Fault as i64
    );
    let landed = Handle(peek_u64(straddle));
    check!(7, landed != Handle(0));
    check!(7, handle_close(landed) == Err(Error::BadHandle));
    check!(7, info == MsgInfo::default());
    // Still readable, and the next read gets the message whole.
    check!(8, readable(b));
    check!(9, channel_read(b, &mut buf, &mut hs, &mut info) == Ok(()));
    check!(
        9,
        (info.bytes, info.handles) == (3, 2) && &buf[..3] == b"two"
    );
    check!(
        10,
        debug_write(hs[0], "") == Ok(()) && debug_write(hs[1], "") == Ok(())
    );

    // The info unmapped: every handle value lands, then the info faults. None of them names
    // anything, and the message (with an end of another channel) is read whole next time.
    let (Ok(z), Ok((p, q))) = (send(), channel_create()) else {
        return 104;
    };
    check!(11, channel_write(a, b"three", &[z, p]) == Ok(()));
    let mut seen = [Handle(0); 4];
    check!(
        12,
        read_raw(b, good_buf, seen.as_mut_ptr() as u64, UNMAPPED) == Error::Fault as i64
    );
    check!(13, seen[0] != Handle(0) && seen[1] != Handle(0));
    check!(13, handle_close(seen[0]) == Err(Error::BadHandle));
    check!(13, handle_close(seen[1]) == Err(Error::BadHandle));
    check!(14, readable(b));
    check!(15, channel_read(b, &mut buf, &mut hs, &mut info) == Ok(()));
    check!(
        15,
        (info.bytes, info.handles) == (5, 2) && &buf[..5] == b"three"
    );
    check!(16, debug_write(hs[0], "") == Ok(()));
    // The end works where it landed.
    check!(17, channel_write(hs[1], b"hi", &[]) == Ok(()));
    check!(17, channel_read(q, &mut buf, &mut [], &mut info) == Ok(()));
    check!(17, &buf[..2] == b"hi");

    // Nothing else was queued, and nothing is left behind.
    check!(
        18,
        channel_read(b, &mut buf, &mut hs, &mut info) == Err(Error::ShouldWait)
    );
    0
}
