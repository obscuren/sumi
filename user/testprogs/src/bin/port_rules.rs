//! Exercises ports, `wait_async` and signal packets through the system calls. Exits with 0 if
//! every rule held, otherwise with the number of the first check that failed.
//!
//! Its bootstrap passes the debug log as `debug_log`, a job it may spawn into as `job`, and a
//! memory object holding the `exit_zero` image as `exit_zero`.
#![no_std]
#![no_main]

use core::arch::asm;

use sumi_rt::MsgInfo;
use sumi_rt::{
    Error, Handle, OBSERVERS_PER_OBJECT, PACKET_SIGNAL, PACKET_USER, PORT_USER_PACKETS_MAX, Packet,
    SIG_EXITED, SIG_READABLE, SIG_SIGNALED, TIMER_RIGHTS, bootstrap, channel_create, channel_read,
    channel_write, clock_get, deadline_after, handle_close, handle_duplicate, port_create,
    port_queue, port_wait, port_wait_raw, rights, spawn, spawn_thread, thread_exit, timer_create,
    wait_async, wait_async_raw, wait_one,
};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return $n;
        }
    };
}

/// How long a check waits for a packet that must come: long, for TCG.
const SECOND: u64 = 1_000_000_000;

/// The most observations one handle may have live (`OBSERVERS_PER_HANDLE` in the kernel).
const PER_HANDLE: u64 = 64;

/// A user packet with `key` and `data`; `kind` is set to something the kernel overrides.
fn user(key: u64, data: [u64; 4]) -> Packet {
    Packet {
        key,
        kind: 77,
        reserved: 0,
        data,
    }
}

/// Reads and drops every message queued for `h`.
fn drain(h: Handle) {
    let mut buf = [0u8; 16];
    let mut info = MsgInfo::default();
    while channel_read(h, &mut buf, &mut [], &mut info).is_ok() {}
}

/// Makes system call `nr` with no arguments; returns the raw result.
fn raw_syscall(nr: u64) -> i64 {
    let result;
    // SAFETY: a system call with all-zero arguments touches no user memory. `syscall` clobbers
    // rcx and r11 and preserves every other register but rax.
    unsafe {
        #[cfg(target_arch = "aarch64")]
        asm!("svc #0", in("x8")nr,inlateout("x0")0u64=>result,in("x1")0u64,
            in("x2")0u64,in("x3")0u64,in("x4")0u64,in("x5")0u64,options(nostack));
        #[cfg(target_arch = "x86_64")]
        asm!(
            "syscall",
            inlateout("rax") nr => result,
            in("rdi") 0u64,
            in("rsi") 0u64,
            in("rdx") 0u64,
            in("r10") 0u64,
            in("r8") 0u64,
            in("r9") 0u64,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        )
    };
    result
}

/// A thread that ends at once.
extern "C" fn quick(_: usize) -> ! {
    thread_exit(0)
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let (Some(log), Some(job), Some(exit_zero)) = (
        boot.take("debug_log"),
        boot.take("job"),
        boot.take("exit_zero"),
    ) else {
        return 100;
    };
    let Ok(p) = port_create() else {
        return 1;
    };

    // User packets come back in order, as `PACKET_USER`, with their data.
    for i in 0..3 {
        check!(
            2,
            port_queue(p, &user(100 + i, [i, 2 * i, 3 * i, 4 * i])).is_ok()
        );
    }
    for i in 0..3 {
        let Ok(got) = port_wait(p, 0) else {
            return 3;
        };
        check!(
            4,
            got.key == 100 + i && got.kind == PACKET_USER && got.data == [i, 2 * i, 3 * i, 4 * i]
        );
    }
    // An empty port times out, not before the deadline.
    let deadline = deadline_after(20_000_000);
    check!(5, port_wait(p, deadline) == Err(Error::TimedOut));
    check!(6, clock_get() >= deadline);

    // An observation posts nothing until its signal is asserted, then exactly one packet.
    let Ok((end, peer)) = channel_create() else {
        return 7;
    };
    check!(8, wait_async(end, SIG_READABLE, p, 7) == Ok(()));
    check!(9, port_wait(p, 0) == Err(Error::TimedOut));
    check!(10, channel_write(peer, b"x", &[]).is_ok());
    let Ok(got) = port_wait(p, deadline_after(SECOND)) else {
        return 11;
    };
    check!(
        12,
        got.key == 7
            && got.kind == PACKET_SIGNAL
            && got.data[0] == u64::from(SIG_READABLE)
            && got.data[1] & u64::from(SIG_READABLE) != 0
            && got.data[2] > 0
    );
    check!(13, port_wait(p, 0) == Err(Error::TimedOut));
    // One-shot: a second write posts nothing.
    check!(14, channel_write(peer, b"y", &[]).is_ok());
    check!(15, port_wait(p, 0) == Err(Error::TimedOut));
    // Re-arming while the signal is asserted posts at once.
    check!(16, wait_async(end, SIG_READABLE, p, 8) == Ok(()));
    check!(17, port_wait(p, 0).map(|got| got.key) == Ok(8));
    drain(end);

    // Arguments and types.
    check!(18, wait_async_raw(end, 0, p, 1) == Error::Invalid as i64);
    check!(
        19,
        wait_async_raw(end, 1 << 32, p, 1) == Error::Invalid as i64
    );
    check!(
        20,
        wait_async(log, SIG_READABLE, p, 1) == Err(Error::WrongType)
    );
    let Ok(p2) = port_create() else {
        return 21;
    };
    check!(
        22,
        wait_async(p2, SIG_READABLE, p, 1) == Err(Error::WrongType)
    );
    check!(
        23,
        wait_async(end, SIG_READABLE, log, 1) == Err(Error::WrongType)
    );
    check!(24, wait_one(p2, SIG_READABLE, 0) == Err(Error::TimedOut));
    check!(25, port_queue(p2, &user(1, [0; 4])).is_ok());
    check!(26, wait_one(p2, SIG_READABLE, 0) == Ok(SIG_READABLE));
    check!(27, handle_close(p2).is_ok());
    // Rights: `wait_async` needs WRITE on the port, `port_wait` READ, `port_queue` WRITE.
    let (Ok(p_read), Ok(p_write)) = (
        handle_duplicate(p, rights::READ | rights::WAIT),
        handle_duplicate(p, rights::WRITE),
    ) else {
        return 28;
    };
    check!(
        29,
        wait_async(end, SIG_READABLE, p_read, 1) == Err(Error::AccessDenied)
    );
    check!(30, port_wait(p_write, 0) == Err(Error::AccessDenied));
    check!(
        31,
        port_queue(p_read, &user(1, [0; 4])) == Err(Error::AccessDenied)
    );
    check!(
        32,
        handle_close(p_read).is_ok() && handle_close(p_write).is_ok()
    );
    check!(33, port_wait(Handle(0x7ff), 0) == Err(Error::BadHandle));

    // A process handle posts `SIG_EXITED` once the process has ended.
    let Ok((_, child)) = spawn(job, exit_zero, None, &[], b"", "exit_zero", None, &[]) else {
        return 34;
    };
    check!(35, wait_async(child, SIG_EXITED, p, 9) == Ok(()));
    let Ok(got) = port_wait(p, deadline_after(5 * SECOND)) else {
        return 36;
    };
    check!(
        37,
        got.key == 9
            && got.data[0] == u64::from(SIG_EXITED)
            && got.data[1] & u64::from(SIG_EXITED) != 0
    );
    check!(38, handle_close(child).is_ok());
    // And so does a thread handle.
    let Ok(thread) = spawn_thread(16 * 1024, quick, 0) else {
        return 39;
    };
    check!(40, wait_async(thread.handle(), SIG_EXITED, p, 10) == Ok(()));
    let Ok(got) = port_wait(p, deadline_after(5 * SECOND)) else {
        return 41;
    };
    check!(42, got.key == 10 && got.data[0] == u64::from(SIG_EXITED));
    check!(43, handle_close(thread.handle()).is_ok());

    // Review Focus 2: a handle closed while its packet sits unread takes the packet with it.
    let Ok((e2, peer2)) = channel_create() else {
        return 44;
    };
    check!(45, wait_async(e2, SIG_READABLE, p, 11) == Ok(()));
    check!(46, channel_write(peer2, b"z", &[]).is_ok());
    check!(47, wait_one(p, SIG_READABLE, 0) == Ok(SIG_READABLE));
    check!(48, handle_close(e2).is_ok());
    check!(49, port_wait(p, 0) == Err(Error::TimedOut));
    // The same with the handle moved into another channel.
    let (Ok((e3, peer3)), Ok((carrier, _carrier_peer))) = (channel_create(), channel_create())
    else {
        return 50;
    };
    check!(51, wait_async(e3, SIG_READABLE, p, 12) == Ok(()));
    check!(52, channel_write(peer3, b"z", &[]).is_ok());
    check!(53, wait_one(p, SIG_READABLE, 0) == Ok(SIG_READABLE));
    check!(54, channel_write(carrier, b"", &[e3]).is_ok());
    check!(55, port_wait(p, 0) == Err(Error::TimedOut));

    // The wait-set calls are retired.
    for nr in 10..=13 {
        check!(56, raw_syscall(nr) == Error::BadSyscall as i64);
    }

    // A fault writing the packet out keeps it at the head of the queue.
    check!(57, port_queue(p, &user(13, [5; 4])).is_ok());
    check!(58, port_wait_raw(p, 0, 0x10) == Error::Fault as i64);
    check!(
        59,
        port_wait(p, 0).map(|got| (got.key, got.data)) == Ok((13, [5; 4]))
    );

    // At most 64 live observations per handle.
    let Ok((e4, peer4)) = channel_create() else {
        return 60;
    };
    for key in 0..PER_HANDLE {
        check!(61, wait_async(e4, SIG_READABLE, p, 1000 + key) == Ok(()));
    }
    check!(
        62,
        wait_async(e4, SIG_READABLE, p, 2000) == Err(Error::NoMemory)
    );
    check!(63, channel_write(peer4, b"w", &[]).is_ok());
    let Ok(got) = port_wait(p, 0) else {
        return 64;
    };
    check!(65, (1000..1000 + PER_HANDLE).contains(&got.key));
    // One consumed: room for one more (which posts at once: e4 is readable).
    check!(66, wait_async(e4, SIG_READABLE, p, 2001) == Ok(()));
    check!(
        67,
        wait_async(e4, SIG_READABLE, p, 2002) == Err(Error::NoMemory)
    );
    // Closing e4 takes its 64 unread packets out of the port.
    check!(68, wait_one(p, SIG_READABLE, 0) == Ok(SIG_READABLE));
    check!(69, handle_close(e4).is_ok());
    check!(70, port_wait(p, 0) == Err(Error::TimedOut));

    check!(71, handle_close(p).is_ok());

    // At most `PORT_USER_PACKETS_MAX` user packets in a port: past it `ShouldWait`, and reading
    // one makes room for one.
    let Ok(full) = port_create() else {
        return 72;
    };
    for key in 0..PORT_USER_PACKETS_MAX as u64 {
        check!(73, port_queue(full, &user(key, [0; 4])).is_ok());
    }
    check!(
        74,
        port_queue(full, &user(5000, [0; 4])) == Err(Error::ShouldWait)
    );
    check!(75, port_wait(full, 0).map(|got| got.key) == Ok(0));
    check!(76, port_queue(full, &user(5001, [0; 4])).is_ok());
    check!(
        77,
        port_queue(full, &user(5002, [0; 4])) == Err(Error::ShouldWait)
    );
    check!(78, handle_close(full).is_ok());

    // At most `OBSERVERS_PER_OBJECT` live observations of one object, through all its handles:
    // 17 handles to one timer, 64 observations through each of the first 16 fill it.
    let (Ok(q), Ok(timer)) = (port_create(), timer_create()) else {
        return 79;
    };
    let mut dups = [timer; OBSERVERS_PER_OBJECT / PER_HANDLE as usize + 1];
    for dup in dups.iter_mut().skip(1) {
        let Ok(h) = handle_duplicate(timer, TIMER_RIGHTS) else {
            return 80;
        };
        *dup = h;
    }
    let (last, filled) = dups.split_last().expect("17 handles");
    for (i, &h) in filled.iter().enumerate() {
        for key in 0..PER_HANDLE {
            check!(
                81,
                wait_async(h, SIG_SIGNALED, q, i as u64 * PER_HANDLE + key) == Ok(())
            );
        }
    }
    check!(
        82,
        wait_async(*last, SIG_SIGNALED, q, 9999) == Err(Error::NoMemory)
    );
    // Closing one handle cancels its 64: room again.
    check!(83, handle_close(filled[3]).is_ok());
    check!(84, wait_async(*last, SIG_SIGNALED, q, 9999) == Ok(()));
    for (i, &h) in dups.iter().enumerate() {
        check!(85, i == 3 || handle_close(h).is_ok());
    }
    check!(86, handle_close(q).is_ok());
    0
}
