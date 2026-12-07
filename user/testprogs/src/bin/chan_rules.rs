//! Exercises channels through the system calls: transfer, the stamp, limits, errors and the
//! all-or-nothing rules. Exits with 0 if every rule held, otherwise with the number of the
//! first check that failed. Logs `stamp pid <pid>`, the pid its own messages were stamped
//! with, for the kernel test to compare with the pid it spawned.
#![no_std]
#![no_main]

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU64, Ordering};

use sumi_abi::{CHANNEL_QUEUE_MAX, MAX_GROUPS, MSG_MAX_BYTES, MSG_MAX_HANDLES, Stamp};
use sumi_rt::{
    Error, Handle, MsgInfo, bootstrap, channel_create, channel_create_raw, channel_read,
    channel_read_raw, channel_write, channel_write_raw, debug_write, handle_close,
    handle_duplicate, rights,
};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return $n;
        }
    };
}

/// A buffer one byte larger than the largest message, in .bss.
struct Big(UnsafeCell<[u8; MSG_MAX_BYTES + 1]>);
// SAFETY: the program has one thread.
unsafe impl Sync for Big {}
static BIG: Big = Big(UnsafeCell::new([0; MSG_MAX_BYTES + 1]));

/// A kernel address: never user memory.
const KERNEL_PTR: u64 = 0xffff_8000_0000_0000;

/// The debug-log handle from the bootstrap.
static LOG: AtomicU64 = AtomicU64::new(0);

fn log() -> Handle {
    Handle(LOG.load(Ordering::Relaxed))
}

/// A debug-log handle that can be sent (`WRITE | TRANSFER`).
fn log_handle() -> Result<Handle, Error> {
    handle_duplicate(log(), rights::WRITE | rights::TRANSFER)
}

/// Whether the debug-log handle `h` is still ours, checked without logging anything: reading
/// it as a channel is `WrongType` while it exists, `BadHandle` once it is gone.
fn alive(h: Handle) -> bool {
    let mut info = MsgInfo::default();
    channel_read(h, &mut [], &mut [], &mut info) == Err(Error::WrongType)
}

/// Reads one message from `h` into `buf` and `handles`; returns its info.
fn read(h: Handle, buf: &mut [u8], handles: &mut [Handle]) -> Result<MsgInfo, Error> {
    let mut info = MsgInfo::default();
    channel_read(h, buf, handles, &mut info).map(|()| info)
}

/// Logs `stamp pid <pid>`.
fn log_pid(pid: u64) {
    let mut text = *b"stamp pid 00000000000000000000";
    let digits = &mut text[10..];
    let mut n = pid;
    let mut i = digits.len();
    loop {
        i -= 1;
        digits[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    let start = 10 + i;
    text.copy_within(start.., 10);
    let len = text.len() - i;
    let _ = debug_write(log(), core::str::from_utf8(&text[..len]).unwrap_or("?"));
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let Some(boot_log) = bootstrap().take("debug_log") else {
        return 100;
    };
    LOG.store(boot_log.0, Ordering::Relaxed);
    let Ok((a, b)) = channel_create() else {
        return 1;
    };
    check!(1, a != b && a != log() && b != log());
    let mut buf = [0u8; 128];
    let mut hs = [Handle(0); MSG_MAX_HANDLES];

    // Nothing queued and the peer open: ShouldWait.
    check!(2, read(b, &mut buf, &mut hs) == Err(Error::ShouldWait));
    check!(2, read(a, &mut buf, &mut hs) == Err(Error::ShouldWait));

    // A round trip of bytes and a debug-log duplicate. The sender loses the handle.
    let Ok(d) = log_handle() else {
        return 3;
    };
    check!(3, channel_write(a, b"hello", &[d]) == Ok(()));
    check!(4, !alive(d));
    check!(4, debug_write(d, "x") == Err(Error::BadHandle));
    check!(4, handle_close(d) == Err(Error::BadHandle));
    let Ok(info) = read(b, &mut buf, &mut hs) else {
        return 5;
    };
    check!(5, (info.bytes, info.handles) == (5, 1));
    check!(5, &buf[..5] == b"hello");
    let got = hs[0];
    check!(6, debug_write(got, "via channel") == Ok(()));
    // It kept exactly its rights: no DUPLICATE was added.
    check!(
        6,
        handle_duplicate(got, rights::WRITE) == Err(Error::AccessDenied)
    );
    check!(6, handle_close(got) == Ok(()));
    // It came out of the queue.
    check!(7, read(b, &mut buf, &mut hs) == Err(Error::ShouldWait));

    // The stamp: our own pid, our job's app (every job is in one, ids from 1), uid 0, gid 0,
    // no groups.
    let stamp = info.stamp;
    check!(8, stamp.pid != 0 && stamp.app != 0);
    check!(8, (stamp.uid, stamp.gid, stamp.ngroups) == (0, 0, 0));
    check!(8, stamp.groups == [0; MAX_GROUPS]);
    log_pid(stamp.pid);
    // Stamp-shaped bytes in the payload are payload only.
    let fake = MsgInfo {
        stamp: Stamp {
            pid: 999_999,
            app: 888_888,
            uid: 4242,
            gid: 4343,
            ngroups: MAX_GROUPS as u32,
            groups: [7; MAX_GROUPS],
        },
        bytes: 1,
        handles: 2,
    }
    .to_bytes();
    check!(9, channel_write(a, &fake, &[]) == Ok(()));
    let Ok(info) = read(b, &mut buf, &mut hs) else {
        return 9;
    };
    check!(9, info.stamp == stamp);
    check!(9, (info.bytes as usize, info.handles) == (fake.len(), 0));
    check!(9, buf[..fake.len()] == fake);

    // The queue holds CHANNEL_QUEUE_MAX messages; one more is ShouldWait. They come out in
    // order.
    for i in 0..CHANNEL_QUEUE_MAX {
        check!(10, channel_write(a, &[i as u8], &[]) == Ok(()));
    }
    check!(
        11,
        channel_write(a, b"one more", &[]) == Err(Error::ShouldWait)
    );
    // The other direction has its own queue.
    check!(11, channel_write(b, b"back", &[]) == Ok(()));
    for i in 0..CHANNEL_QUEUE_MAX {
        let Ok(info) = read(b, &mut buf, &mut hs) else {
            return 12;
        };
        check!(12, info.bytes == 1 && buf[0] == i as u8);
    }
    check!(12, read(b, &mut buf, &mut hs) == Err(Error::ShouldWait));
    let Ok(info) = read(a, &mut buf, &mut hs) else {
        return 13;
    };
    check!(13, info.bytes == 4 && &buf[..4] == b"back");

    // Payload size: MSG_MAX_BYTES is fine, one more is Invalid.
    let big = BIG.0.get().cast::<u8>();
    for i in 0..=MSG_MAX_BYTES {
        // SAFETY: `i` is within BIG, which only this thread uses.
        unsafe { big.add(i).write((i % 251) as u8) };
    }
    check!(
        14,
        channel_write_raw(a, big as u64, MSG_MAX_BYTES as u64 + 1, 0, 0) == Error::Invalid as i64
    );
    check!(
        15,
        channel_write_raw(a, big as u64, MSG_MAX_BYTES as u64, 0, 0) == 0
    );
    // SAFETY: as above; nothing else refers to BIG while this slice lives.
    let big_slice = unsafe { &mut *BIG.0.get() };
    big_slice.fill(0);
    let Ok(info) = read(b, big_slice, &mut hs) else {
        return 15;
    };
    check!(15, info.bytes as usize == MSG_MAX_BYTES);
    check!(
        15,
        (0..MSG_MAX_BYTES).all(|i| big_slice[i] == (i % 251) as u8)
    );

    // Handles: MSG_MAX_HANDLES is fine, one more is Invalid and moves none.
    let mut many = [Handle(0); MSG_MAX_HANDLES + 1];
    for h in many.iter_mut() {
        let Ok(new) = log_handle() else {
            return 16;
        };
        *h = new;
    }
    check!(16, channel_write(a, b"", &many) == Err(Error::Invalid));
    for h in many {
        check!(16, alive(h));
    }
    check!(
        17,
        channel_write(a, b"", &many[..MSG_MAX_HANDLES]) == Ok(())
    );
    check!(17, many[..MSG_MAX_HANDLES].iter().all(|&h| !alive(h)));
    let Ok(info) = read(b, &mut buf, &mut hs) else {
        return 17;
    };
    check!(17, info.handles as usize == MSG_MAX_HANDLES);
    for h in hs {
        check!(17, handle_close(h) == Ok(()));
    }
    check!(17, handle_close(many[MSG_MAX_HANDLES]) == Ok(()));

    // All or nothing: a valid handle and a stale one (`got`, closed above) is BadHandle, and
    // the valid one stays.
    let Ok(x) = log_handle() else {
        return 18;
    };
    check!(
        18,
        channel_write(a, b"no", &[x, got]) == Err(Error::BadHandle)
    );
    check!(18, alive(x));
    // A handle without TRANSFER cannot be sent.
    let Ok(w) = handle_duplicate(log(), rights::WRITE) else {
        return 19;
    };
    check!(
        19,
        channel_write(a, b"no", &[x, w]) == Err(Error::AccessDenied)
    );
    check!(19, alive(w) && alive(x));
    // An end in a message written on that same end, or a handle listed twice: Invalid.
    check!(20, channel_write(a, b"no", &[a]) == Err(Error::Invalid));
    check!(20, channel_write(a, b"no", &[x, x]) == Err(Error::Invalid));
    check!(20, alive(x));
    check!(20, read(b, &mut buf, &mut hs) == Err(Error::ShouldWait));
    // Bad memory is Fault, and moves nothing.
    check!(
        21,
        channel_write_raw(a, KERNEL_PTR, 8, 0, 0) == Error::Fault as i64
    );
    check!(
        21,
        channel_write_raw(a, buf.as_ptr() as u64, 1, KERNEL_PTR, 1) == Error::Fault as i64
    );
    check!(21, channel_create_raw(0) == Error::Fault as i64);
    check!(21, channel_create_raw(KERNEL_PTR) == Error::Fault as i64);
    // Our own code is not writable.
    check!(
        21,
        channel_create_raw(main as *const () as u64) == Error::Fault as i64
    );
    check!(21, read(b, &mut buf, &mut hs) == Err(Error::ShouldWait));

    // A read buffer or handle array that is too small: Invalid, the sizes are reported, and
    // the message stays queued.
    check!(22, channel_write(a, b"0123456789", &[x]) == Ok(()));
    let mut info = MsgInfo::default();
    check!(
        22,
        channel_read(b, &mut buf[..4], &mut hs, &mut info) == Err(Error::Invalid)
    );
    check!(22, (info.bytes, info.handles) == (10, 1));
    let mut info = MsgInfo::default();
    check!(
        23,
        channel_read(b, &mut buf, &mut [], &mut info) == Err(Error::Invalid)
    );
    check!(23, (info.bytes, info.handles) == (10, 1));
    // Reading into memory that is not writable: Fault, and it stays queued.
    let code = main as *const () as u64;
    check!(
        24,
        channel_read_raw(
            b,
            buf.as_mut_ptr() as u64,
            128,
            hs.as_mut_ptr() as u64,
            16,
            code
        ) == Error::Fault as i64
    );
    let Ok(info) = read(b, &mut buf, &mut hs) else {
        return 25;
    };
    check!(25, (info.bytes, info.handles) == (10, 1));
    check!(25, &buf[..10] == b"0123456789");
    check!(25, alive(hs[0]) && !alive(x));

    // Wrong types, both ways.
    check!(26, read(log(), &mut buf, &mut hs) == Err(Error::WrongType));
    check!(26, channel_write(log(), b"x", &[]) == Err(Error::WrongType));
    check!(26, debug_write(a, "x") == Err(Error::WrongType));

    // A channel end travels through a channel and still works.
    let Ok((p, q)) = channel_create() else {
        return 27;
    };
    check!(27, channel_write(a, b"", &[p]) == Ok(()));
    check!(27, channel_write(p, b"x", &[]) == Err(Error::BadHandle));
    let Ok(info) = read(b, &mut buf, &mut hs) else {
        return 27;
    };
    check!(27, info.handles == 1);
    let p = hs[0];
    check!(28, channel_write(p, b"hi", &[]) == Ok(()));
    let Ok(info) = read(q, &mut buf, &mut hs) else {
        return 28;
    };
    check!(28, info.bytes == 2 && &buf[..2] == b"hi");

    // The peer closed: writing is PeerClosed, and so is reading once nothing is queued.
    check!(29, handle_close(q) == Ok(()));
    check!(29, channel_write(p, b"x", &[]) == Err(Error::PeerClosed));
    check!(29, read(p, &mut buf, &mut hs) == Err(Error::PeerClosed));
    // What an end wrote before it closed is still delivered; then the read is PeerClosed.
    let Ok(y) = log_handle() else {
        return 30;
    };
    check!(30, channel_write(b, b"kept", &[y]) == Ok(()));
    check!(30, handle_close(b) == Ok(()));
    check!(30, channel_write(a, b"x", &[]) == Err(Error::PeerClosed));
    let Ok(info) = read(a, &mut buf, &mut hs) else {
        return 30;
    };
    check!(
        30,
        (info.bytes, info.handles) == (4, 1) && &buf[..4] == b"kept"
    );
    check!(30, alive(hs[0]));
    check!(30, read(a, &mut buf, &mut hs) == Err(Error::PeerClosed));
    check!(30, handle_close(p) == Ok(()));

    // Cycles are refused when written: an end into its own inbound queue (written on its
    // peer), and across channels (g into e's queue, then e into g's).
    let Ok((c, e)) = channel_create() else {
        return 31;
    };
    check!(31, channel_write(c, b"", &[e]) == Err(Error::Invalid));
    let Ok((f, g)) = channel_create() else {
        return 31;
    };
    check!(31, channel_write(c, b"", &[g]) == Ok(()));
    check!(31, channel_write(f, b"", &[e]) == Err(Error::Invalid));
    check!(31, handle_close(e) == Ok(()));
    check!(31, handle_close(c) == Ok(()));
    check!(31, handle_close(f) == Ok(()));
    check!(31, handle_close(g) == Err(Error::BadHandle));
    check!(32, handle_close(a) == Ok(()));
    0
}
