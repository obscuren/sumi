//! The Sumi system call wrappers: one copy, shared by `sumi-rt` and the `std` port. `no_std`,
//! no allocation and no global state, so it is safe to link into `std` itself. Each call has a
//! typed wrapper (checks the result into an [`Error`]) and, where a program may want to pass
//! arguments the wrappers would refuse (tests, the kernel's argument checks), a `_raw` form
//! that returns the kernel's `i64` result.
//!
//! Target-only, like `sumi-rt`: it makes `syscall` instructions.
#![no_std]

use core::arch::asm;
use core::fmt::{self, Write};
use core::sync::atomic::AtomicU32;

pub use sumi_abi::{
    APP_JOB_RIGHTS, CLOCK_AUTHORITY_RIGHTS, CODE_AUTHORITY_RIGHTS, DEBUG_PROCESS_RIGHTS,
    DMA_RIGHTS, Error, FRAMEBUFFER_MEMORY_RIGHTS, FRAMEBUFFER_RIGHTS, FramebufferInfo,
    HANDLE_KIND_CHANNEL, HANDLE_KIND_CLOCK_AUTHORITY, HANDLE_KIND_CODE_AUTHORITY,
    HANDLE_KIND_DEBUG_AUTHORITY, HANDLE_KIND_DEBUG_LOG, HANDLE_KIND_DMA, HANDLE_KIND_FRAMEBUFFER,
    HANDLE_KIND_HARDWARE_AUTHORITY, HANDLE_KIND_IDENTITY_AUTHORITY, HANDLE_KIND_IOPORTS,
    HANDLE_KIND_IRQ, HANDLE_KIND_JOB, HANDLE_KIND_LOG_READER, HANDLE_KIND_LOG_SOURCE,
    HANDLE_KIND_MEMORY, HANDLE_KIND_PORT, HANDLE_KIND_POWER_AUTHORITY, HANDLE_KIND_PROCESS,
    HANDLE_KIND_QUOTA, HANDLE_KIND_STREAM, HANDLE_KIND_SUSPEND_TOKEN, HANDLE_KIND_THREAD,
    HANDLE_KIND_TIMER, HARDWARE_AUTHORITY_RIGHTS, Handle, HandleInfo, IOPORT_RIGHTS, IRQ_ISA,
    IRQ_MSI, IRQ_PCI_MSI, IRQ_RIGHTS, JOB_KERNEL_BYTES_MIN, JOB_NEW_APP, JOB_RIGHTS, JobLimits,
    KILL_BY_MANAGE, LOG_DEBUG, LOG_ERROR, LOG_INFO, LOG_OK, LOG_READER_RIGHTS, LOG_READERS_MAX,
    LOG_RECORD_HEADER, LOG_RECORD_MAX, LOG_SOURCE_RIGHTS, LOG_TAG_MAX, LOG_TEXT_MAX, LOG_WARN,
    LogRecord, LogRecordView, MAP_EXEC, MAP_REPLACE, MAP_WRITE, MAX_GROUPS, MMIO_RIGHTS, MsgInfo,
    MsiInfo, OBSERVERS_PER_OBJECT, OPENED_PROCESS_RIGHTS, PACKET_SIGNAL, PACKET_USER, PORT_RIGHTS,
    PORT_USER_PACKETS_MAX, POWER_AUTHORITY_RIGHTS, POWER_OFF, PRIORITY_DEFAULT, PRIORITY_MAX,
    PRIORITY_MIN, PROCESS_ENDED, PROCESS_LIST_RIGHTS, PROCESS_RIGHTS, PROCESS_RUNNING,
    PROCESS_SUSPENDED, Packet, ProcessInfo, ProcessStatus, QUOTA_RIGHTS, RANDOM_GET_MAX, RESTART,
    SESSION_RIGHTS, SIG_EXITED, SIG_PEER_CLOSED, SIG_READABLE, SIG_SIGNALED, SIG_WRITABLE,
    SPAWN_CMDLINE_MAX, STATUS_EXITED, STATUS_KILLED, STATUS_RUNNING, STREAM_CAPACITY,
    STREAM_ONE_WAY, STREAM_READ_END_RIGHTS, STREAM_RIGHTS, STREAM_WRITE_END_RIGHTS,
    SUSPEND_TOKEN_RIGHTS, SYSTEM_IMAGES, SpawnArgs, SpawnIdentity, Stamp, StreamInfo,
    THREAD_RIGHTS, TIMER_RIGHTS, TIMERS_PER_PROCESS, VMO_FROZEN_RIGHTS, VMO_SLICE_RIGHTS,
    WAIT_FOREVER, cmdline_of, rights,
};
use sumi_abi::{
    SYS_CHANNEL_CREATE, SYS_CHANNEL_READ, SYS_CHANNEL_WRITE, SYS_CLOCK_GET, SYS_CPU_CURRENT,
    SYS_DEBUG_OPEN_PROCESS, SYS_DEBUG_WRITE, SYS_DMA_CREATE, SYS_DMA_PIN, SYS_DMA_UNPIN, SYS_EXIT,
    SYS_FRAMEBUFFER_CLAIM, SYS_FUTEX_WAIT, SYS_FUTEX_WAKE, SYS_HANDLE_CLOSE, SYS_HANDLE_DUPLICATE,
    SYS_IOPORT_CREATE, SYS_IOPORT_READ, SYS_IOPORT_WRITE, SYS_IRQ_ACK, SYS_IRQ_CREATE,
    SYS_JOB_CREATE, SYS_JOB_INFO, SYS_JOB_KILL, SYS_JOB_LIST, SYS_JOB_OPEN_PROCESS,
    SYS_JOB_SUSPEND, SYS_JOB_USAGE, SYS_LOG_PANIC_REPORT, SYS_LOG_READ, SYS_LOG_READER_CREATE,
    SYS_LOG_WRITE, SYS_MMIO_CREATE, SYS_PCI_CONFIG_READ, SYS_PCI_CONFIG_WRITE, SYS_PORT_CREATE,
    SYS_PORT_QUEUE, SYS_PORT_WAIT, SYS_PROCESS_INFO, SYS_PROCESS_KILL, SYS_PROCESS_READ_MEMORY,
    SYS_PROCESS_STATUS, SYS_QUOTA_CREATE, SYS_QUOTA_USED, SYS_RANDOM_GET, SYS_SET_FS_BASE,
    SYS_SPAWN, SYS_STREAM_CREATE, SYS_STREAM_PEEK, SYS_STREAM_READ, SYS_STREAM_WRITE,
    SYS_SYSTEM_POWER, SYS_THREAD_CREATE, SYS_THREAD_EXIT, SYS_THREAD_SELF, SYS_THREAD_SET_PRIORITY,
    SYS_THREAD_STATUS, SYS_TIMER_CANCEL, SYS_TIMER_CREATE, SYS_TIMER_SET, SYS_VM_GIVE_BACK,
    SYS_VM_PROTECT, SYS_VM_UNMAP, SYS_VMO_CREATE, SYS_VMO_CREATE_CHARGED, SYS_VMO_CREATE_ON_TOUCH,
    SYS_VMO_FREEZE, SYS_VMO_MAP, SYS_VMO_MAP_RANGE, SYS_VMO_READ, SYS_VMO_SLICE, SYS_VMO_UNMAP,
    SYS_VMO_WRITE, SYS_WAIT_ASYNC, SYS_WAIT_ONE, SYS_WALL_CLOCK_GET, SYS_WALL_CLOCK_SET, SYS_YIELD,
};

/// The helper that turns a system call result into an [`Error`]: `Ok(value)` for a result of 0
/// or more, otherwise the [`Error`] its code names (`Invalid` for an unknown code).
pub fn check(result: i64) -> Result<u64, Error> {
    if result >= 0 {
        Ok(result as u64)
    } else {
        Err(Error::from_code(result).unwrap_or(Error::Invalid))
    }
}

#[cfg(target_arch = "aarch64")]
fn syscall3(nr: u64, a: u64, b: u64, c: u64) -> i64 {
    syscall6(nr, [a, b, c, 0, 0, 0])
}

#[cfg(target_arch = "aarch64")]
fn syscall6(nr: u64, args: [u64; 6]) -> i64 {
    let result: i64;
    // SAFETY: Sumi returns the signed result in x0, preserving x1..x30.
    // The syscall can change memory even when all its arguments are scalars.
    unsafe {
        asm!("svc #0", in("x8") nr, inlateout("x0") args[0]=>result,
            in("x1") args[1],in("x2") args[2],in("x3") args[3],
            in("x4") args[4],in("x5") args[5],options(nostack));
    }
    result
}

/// Makes system call `nr` with up to three arguments; returns the raw result.
#[cfg(target_arch = "x86_64")]
fn syscall3(nr: u64, a: u64, b: u64, c: u64) -> i64 {
    let result;
    // SAFETY: the kernel only reads user memory named by the arguments, and only after
    // checking the range. `syscall` clobbers rcx and r11 and preserves every other register
    // but rax.
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") nr => result,
            in("rdi") a,
            in("rsi") b,
            in("rdx") c,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack, readonly),
        )
    };
    result
}

/// Makes system call `nr` with six arguments; returns the raw result. The kernel may write
/// the user memory the arguments name.
#[cfg(target_arch = "x86_64")]
fn syscall6(nr: u64, args: [u64; 6]) -> i64 {
    let result;
    // SAFETY: the kernel only touches user memory named by the arguments, and only after
    // checking the range. `syscall` clobbers rcx and r11 and preserves every other register
    // but rax. Not `readonly`: the kernel may write memory the arguments name.
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") nr => result,
            in("rdi") args[0],
            in("rsi") args[1],
            in("rdx") args[2],
            in("r10") args[3],
            in("r8") args[4],
            in("r9") args[5],
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        )
    };
    result
}

/// Logs `s` through the debug-log handle `h` (tagged with the process name). Text longer than
/// the kernel's limit is truncated.
pub fn debug_write(h: Handle, s: &str) -> Result<(), Error> {
    let len = s.len().min(sumi_abi::DEBUG_WRITE_MAX);
    check(debug_write_raw(h, s.as_ptr() as u64, len as u64)).map(|_| ())
}

/// Logs the formatted `args` through `h` like [`debug_write`], built in a fixed buffer (it
/// does not allocate): `debug_format(h, format_args!("pid {pid}"))`.
pub fn debug_format(h: Handle, args: fmt::Arguments) -> Result<(), Error> {
    let mut out = Truncating {
        buf: [0; 256],
        len: 0,
    };
    let _ = out.write_fmt(args);
    // Only whole characters were copied, so the prefix is valid UTF-8.
    debug_write(
        h,
        core::str::from_utf8(&out.buf[..out.len]).map_err(|_| Error::Invalid)?,
    )
}

/// The raw `debug_write(h, ptr, len)` system call, with any arguments (the kernel checks
/// them): returns `len`, or a negative [`Error`] code.
pub fn debug_write_raw(h: Handle, ptr: u64, len: u64) -> i64 {
    syscall3(SYS_DEBUG_WRITE, h.0, ptr, len)
}

/// Logs `s` through the debug-log handle `h` at `level` ([`LOG_DEBUG`], [`LOG_INFO`],
/// [`LOG_WARN`] or [`LOG_ERROR`]), like [`debug_write`] (which logs at [`LOG_INFO`]); the
/// kernel tags it with this process's name, pid and app. At most `DEBUG_WRITE_MAX` bytes are
/// sent (cut at a byte, as `debug_write` does).
pub fn log_write(h: Handle, level: u8, s: &str) -> Result<(), Error> {
    let len = s.len().min(sumi_abi::DEBUG_WRITE_MAX);
    check(log_write_raw(
        h,
        u64::from(level),
        s.as_ptr() as u64,
        len as u64,
    ))
    .map(|_| ())
}

/// The raw `log_write(h, level, ptr, len)` system call, with any arguments (the kernel checks
/// them): returns `len`, or a negative [`Error`] code.
pub fn log_write_raw(h: Handle, level: u64, ptr: u64, len: u64) -> i64 {
    syscall6(SYS_LOG_WRITE, [h.0, level, ptr, len, 0, 0])
}

/// Claims the screen through the framebuffer handle `fb` (which needs [`rights::WRITE`]):
/// returns a memory object over the framebuffer's pages (with [`FRAMEBUFFER_MEMORY_RIGHTS`]:
/// map it writable and draw through the mapping) and the screen's geometry and pixel format.
/// The kernel stops drawing its log on the screen until the object dies (its last handle
/// closed and its last mapping gone); then it takes the screen back. `Busy` while an earlier
/// claim's object lives.
pub fn framebuffer_claim(fb: Handle) -> Result<(Handle, FramebufferInfo), Error> {
    let mut out = [0u8; size_of::<FramebufferInfo>()];
    let h = handle(framebuffer_claim_raw(fb, out.as_mut_ptr() as u64))?;
    Ok((h, FramebufferInfo::from_bytes(&out)))
}

/// The raw `framebuffer_claim(fb, out)` system call, with any arguments: returns a handle
/// value or a negative [`Error`] code.
pub fn framebuffer_claim_raw(fb: Handle, out: u64) -> i64 {
    syscall6(SYS_FRAMEBUFFER_CLAIM, [fb.0, out, 0, 0, 0, 0])
}

/// Makes a log reader (with [`LOG_READER_RIGHTS`]) from the log source `source`; it starts at
/// the oldest record the kernel's ring holds. Returns its handle.
pub fn log_reader_create(source: Handle) -> Result<Handle, Error> {
    handle(syscall6(SYS_LOG_READER_CREATE, [source.0, 0, 0, 0, 0, 0]))
}

/// Reads the records `reader` has not read yet into `buf`, as many whole ones as fit, and
/// moves the reader past them; returns the bytes written (0 if there is nothing new).
/// [`log::Records`] walks them. A buffer of [`LOG_RECORD_MAX`] bytes always holds the next
/// record; a shorter one that cannot is `Invalid`.
pub fn log_read(reader: Handle, buf: &mut [u8]) -> Result<usize, Error> {
    check(log_read_raw(
        reader,
        buf.as_mut_ptr() as u64,
        buf.len() as u64,
    ))
    .map(|n| n as usize)
}

/// The raw `log_read(reader, buf, len)` system call, with any arguments: returns the bytes
/// written or a negative [`Error`] code.
pub fn log_read_raw(reader: Handle, ptr: u64, len: u64) -> i64 {
    syscall6(SYS_LOG_READ, [reader.0, ptr, len, 0, 0, 0])
}

/// Copies the report the last boot kept when it ended in a kernel panic to `buf`; returns its
/// length, 0 when there is none. `source` is a log source with `READ`; a buffer of
/// [`PANIC_REPORT_MAX`](sumi_abi::PANIC_REPORT_MAX) bytes always holds it, and a shorter one
/// that cannot is `Invalid`.
pub fn log_panic_report(source: Handle, buf: &mut [u8]) -> Result<usize, Error> {
    check(log_panic_report_raw(
        source,
        buf.as_mut_ptr() as u64,
        buf.len() as u64,
    ))
    .map(|n| n as usize)
}

/// The raw `log_panic_report(source, buf, len)` system call, with any arguments: returns the
/// report's length or a negative [`Error`] code.
pub fn log_panic_report_raw(source: Handle, ptr: u64, len: u64) -> i64 {
    syscall6(SYS_LOG_PANIC_REPORT, [source.0, ptr, len, 0, 0, 0])
}

/// Creates a stream (a pipe's kernel object); returns the handles of its two ends, each with
/// [`STREAM_RIGHTS`]. What one end writes, the other reads, in order, through a ring of
/// [`STREAM_CAPACITY`] bytes per direction.
pub fn stream_create() -> Result<(Handle, Handle), Error> {
    let mut out = [0u64; 2];
    check(stream_create_raw(0, out.as_mut_ptr() as u64))?;
    Ok((Handle(out[0]), Handle(out[1])))
}

/// The raw `stream_create(flags, out)` system call, with any arguments: returns 0 or a
/// negative [`Error`] code.
pub fn stream_create_raw(flags: u64, out: u64) -> i64 {
    syscall6(SYS_STREAM_CREATE, [flags, out, 0, 0, 0, 0])
}

/// Creates a one-way stream (phase 11, a socket's stream): returns `(write end, read end)`,
/// the first with [`sumi_abi::STREAM_WRITE_END_RIGHTS`], the second with
/// [`sumi_abi::STREAM_READ_END_RIGHTS`]. One ring of [`sumi_abi::STREAM_CAPACITY`] bytes,
/// charged to the caller's job.
pub fn stream_create_one_way() -> Result<(Handle, Handle), Error> {
    let mut out = [0u64; 2];
    check(stream_create_raw(STREAM_ONE_WAY, out.as_mut_ptr() as u64))?;
    Ok((Handle(out[0]), Handle(out[1])))
}

/// What the stream end `h` is: its stream's id, which end, the creation flags and this
/// handle's rights. Needs no right. `WrongType` if `h` is not a stream end; `NoMemory` if the
/// answer's buffer (on this thread's stack, filled when touched) needs a new page and the job
/// has no room for it.
pub fn stream_info(h: Handle) -> Result<StreamInfo, Error> {
    let mut out = [0u8; size_of::<StreamInfo>()];
    check(stream_info_raw(h, out.as_mut_ptr() as u64))?;
    Ok(StreamInfo::from_bytes(&out))
}

/// The raw `stream_info(h, out)` system call, with any arguments: returns 0 or a negative
/// [`Error`] code.
pub fn stream_info_raw(h: Handle, out: u64) -> i64 {
    syscall6(sumi_abi::SYS_STREAM_INFO, [h.0, out, 0, 0, 0, 0])
}

/// Writes as much of `bytes` as fits through the stream end `h`; returns how much it wrote
/// (a partial write when the ring fills). `ShouldWait` when none fits (wait for
/// [`SIG_WRITABLE`]), `PeerClosed` once the other end is gone.
pub fn stream_write(h: Handle, bytes: &[u8]) -> Result<usize, Error> {
    check(stream_write_raw(
        h,
        bytes.as_ptr() as u64,
        bytes.len() as u64,
    ))
    .map(|n| n as usize)
}

/// The raw `stream_write(h, ptr, len)` system call, with any arguments: returns the count or
/// a negative [`Error`] code.
pub fn stream_write_raw(h: Handle, ptr: u64, len: u64) -> i64 {
    syscall6(SYS_STREAM_WRITE, [h.0, ptr, len, 0, 0, 0])
}

/// Reads what the stream end `h` has waiting into `buf`, up to its length; returns how much
/// it read. `ShouldWait` when nothing waits (wait for [`SIG_READABLE`]), `PeerClosed` when
/// nothing waits and the other end is gone (end of input).
pub fn stream_read(h: Handle, buf: &mut [u8]) -> Result<usize, Error> {
    check(stream_read_raw(
        h,
        buf.as_mut_ptr() as u64,
        buf.len() as u64,
    ))
    .map(|n| n as usize)
}

/// The raw `stream_read(h, ptr, len)` system call, with any arguments: returns the count or a
/// negative [`Error`] code.
pub fn stream_read_raw(h: Handle, ptr: u64, len: u64) -> i64 {
    syscall6(SYS_STREAM_READ, [h.0, ptr, len, 0, 0, 0])
}

/// Copies what the stream end `h` has waiting into `buf`, up to its length, and leaves it
/// there: the next [`stream_read`] gets the same bytes. Returns how much it copied; errors as
/// [`stream_read`].
pub fn stream_peek(h: Handle, buf: &mut [u8]) -> Result<usize, Error> {
    check(stream_peek_raw(
        h,
        buf.as_mut_ptr() as u64,
        buf.len() as u64,
    ))
    .map(|n| n as usize)
}

/// The raw `stream_peek(h, ptr, len)` system call, with any arguments: returns the count or a
/// negative [`Error`] code.
pub fn stream_peek_raw(h: Handle, ptr: u64, len: u64) -> i64 {
    syscall6(SYS_STREAM_PEEK, [h.0, ptr, len, 0, 0, 0])
}

/// Removes `h` from this process's handle table.
pub fn handle_close(h: Handle) -> Result<(), Error> {
    check(syscall3(SYS_HANDLE_CLOSE, h.0, 0, 0)).map(|_| ())
}

/// A new handle to the object of `h`, with `rights` (a subset of the rights of `h`).
pub fn handle_duplicate(h: Handle, rights: u32) -> Result<Handle, Error> {
    let new = check(syscall3(SYS_HANDLE_DUPLICATE, h.0, rights as u64, 0))?;
    Ok(Handle(new))
}

/// What the handle `h` is: the kind of object it names (a `HANDLE_KIND_*` code), this
/// handle's rights, the object's id (a channel or stream end's own, a job's only if `h` holds
/// `rights::READ`, a process's pid; 0 otherwise) and, for one end of a pair, the other end's
/// id. Any kind of handle; needs no right. `BadHandle` if `h` names nothing; `NoMemory` as for [`stream_info`].
pub fn handle_info(h: Handle) -> Result<HandleInfo, Error> {
    let mut out = [0u8; size_of::<HandleInfo>()];
    check(handle_info_raw(h, out.as_mut_ptr() as u64))?;
    Ok(HandleInfo::from_bytes(&out))
}

/// The raw `handle_info(h, out)` system call, with any arguments: returns 0 or a negative
/// [`Error`] code.
pub fn handle_info_raw(h: Handle, out: u64) -> i64 {
    syscall6(sumi_abi::SYS_HANDLE_INFO, [h.0, out, 0, 0, 0, 0])
}

/// Creates a channel; returns the handles of its two ends.
pub fn channel_create() -> Result<(Handle, Handle), Error> {
    let mut out = [0u64; 2];
    check(channel_create_raw(out.as_mut_ptr() as u64))?;
    Ok((Handle(out[0]), Handle(out[1])))
}

/// The raw `channel_create(out)` system call: returns 0 or a negative [`Error`] code.
pub fn channel_create_raw(out: u64) -> i64 {
    syscall6(SYS_CHANNEL_CREATE, [out, 0, 0, 0, 0, 0])
}

/// Sends `bytes` and `handles` through the channel end `h`. On success the handles are no
/// longer this process's; on error nothing was sent and they all still are.
pub fn channel_write(h: Handle, bytes: &[u8], handles: &[Handle]) -> Result<(), Error> {
    check(channel_write_raw(
        h,
        bytes.as_ptr() as u64,
        bytes.len() as u64,
        handles.as_ptr() as u64,
        handles.len() as u64,
    ))
    .map(|_| ())
}

/// The raw `channel_write(h, bytes, len, handles, nhandles)` system call, with any arguments
/// (the kernel checks them): returns 0 or a negative [`Error`] code.
pub fn channel_write_raw(h: Handle, bytes: u64, len: u64, handles: u64, nhandles: u64) -> i64 {
    syscall6(SYS_CHANNEL_WRITE, [h.0, bytes, len, handles, nhandles, 0])
}

/// Takes the oldest message queued for the channel end `h`: its bytes go to the start of
/// `buf`, its handles (now this process's) to the start of `handles`, and its sizes and stamp
/// to `info`. Never blocks: `ShouldWait` if nothing is queued. If `buf` or `handles` is too
/// small the result is `Invalid`, `info` still gets the sizes, and the message stays queued.
pub fn channel_read(
    h: Handle,
    buf: &mut [u8],
    handles: &mut [Handle],
    info: &mut MsgInfo,
) -> Result<(), Error> {
    check(channel_read_raw(
        h,
        buf.as_mut_ptr() as u64,
        buf.len() as u64,
        handles.as_mut_ptr() as u64,
        handles.len() as u64,
        info as *mut MsgInfo as u64,
    ))
    .map(|_| ())
}

/// The raw `channel_read(h, buf, buf_len, handles, handles_cap, info)` system call, with any
/// arguments (the kernel checks them): returns 0 or a negative [`Error`] code.
pub fn channel_read_raw(
    h: Handle,
    buf: u64,
    buf_len: u64,
    handles: u64,
    handles_cap: u64,
    info: u64,
) -> i64 {
    syscall6(
        SYS_CHANNEL_READ,
        [h.0, buf, buf_len, handles, handles_cap, info],
    )
}

/// Like [`channel_read`], but blocks while nothing is queued and the peer is open: waits for
/// [`SIG_READABLE`] or [`SIG_PEER_CLOSED`], then reads. `PeerClosed` once the peer is closed
/// and everything it wrote has been read.
pub fn channel_read_blocking(
    h: Handle,
    buf: &mut [u8],
    handles: &mut [Handle],
    info: &mut MsgInfo,
) -> Result<(), Error> {
    loop {
        match channel_read(h, buf, handles, info) {
            Err(Error::ShouldWait) => {
                wait_one(h, SIG_READABLE | SIG_PEER_CLOSED, WAIT_FOREVER)?;
            }
            result => return result,
        }
    }
}

/// This process's pid, as the kernel stamps it on the messages it writes: read from a
/// message it sends itself through a fresh channel.
pub fn own_pid() -> Result<u64, Error> {
    let (a, b) = channel_create()?;
    let mut info = MsgInfo::default();
    let result =
        channel_write(a, b"p", &[]).and_then(|()| channel_read(b, &mut [0; 1], &mut [], &mut info));
    let _ = handle_close(a);
    let _ = handle_close(b);
    result.map(|()| info.stamp.pid)
}

/// Nanoseconds since boot on the kernel's monotonic clock: the clock wait deadlines are given
/// on. Never goes backwards.
pub fn clock_get() -> u64 {
    // Never negative: nothing can fail, and the count stays below 2^63 for 292 years.
    syscall3(SYS_CLOCK_GET, 0, 0, 0) as u64
}

/// The wall time in nanoseconds since 1970 (UTC), or `None` when the system has no date.
/// `ShouldWait` while nobody has said yet. It may jump either way between two calls, when the
/// clock is set: deadlines count on [`clock_get`].
pub fn wall_clock_get() -> Result<Option<u64>, Error> {
    check(syscall3(SYS_WALL_CLOCK_GET, 0, 0, 0)).map(|ns| (ns != 0).then_some(ns))
}

/// Makes the wall time now `ns` nanoseconds since 1970 (UTC), or says that the system has no
/// date (`None`), through the clock authority `authority` (which needs `SET_CLOCK`).
/// `BadHandle`, `WrongType` or `AccessDenied` for `authority`, then `Invalid` for a time that is
/// not after the machine's start or is past `i64::MAX`; the time then stays as it was.
/// `Some(0)` is `Invalid` too, without asking the kernel, to which 0 means "no date": a caller
/// that worked out a time of 0 has gone wrong, and must not say that by accident.
pub fn wall_clock_set(authority: Handle, ns: Option<u64>) -> Result<(), Error> {
    if ns == Some(0) {
        return Err(Error::Invalid);
    }
    check(wall_clock_set_raw(authority, ns.unwrap_or(0))).map(|_| ())
}

/// The raw `wall_clock_set(authority, ns)` system call, with any arguments (`ns` 0: no date):
/// returns 0 or a negative [`Error`] code.
pub fn wall_clock_set_raw(authority: Handle, ns: u64) -> i64 {
    syscall3(SYS_WALL_CLOCK_SET, authority.0, ns, 0)
}

/// The index of the core the calling thread runs on. It may move to another core at any time,
/// so the answer may be stale by the time it returns.
pub fn cpu_current() -> u32 {
    // Never negative and always below the core count: nothing can fail.
    syscall3(SYS_CPU_CURRENT, 0, 0, 0) as u32
}

/// Fills `buf` with random bytes from the kernel's generator, fit for keys and salts. Asks in
/// pieces of at most [`RANDOM_GET_MAX`] bytes, as many as `buf` needs. `Fault` if `buf` is not
/// writable memory.
pub fn random_get(buf: &mut [u8]) -> Result<(), Error> {
    for piece in buf.chunks_mut(RANDOM_GET_MAX) {
        check(random_get_raw(
            piece.as_mut_ptr() as u64,
            piece.len() as u64,
        ))?;
    }
    Ok(())
}

/// The raw `random_get(buf, len)` system call, with any arguments: returns `len` or a negative
/// [`Error`] code (`Invalid` past [`RANDOM_GET_MAX`]).
pub fn random_get_raw(ptr: u64, len: u64) -> i64 {
    syscall3(SYS_RANDOM_GET, ptr, len, 0)
}

/// Sets the calling thread's FS base to `addr`, for thread-local storage. `Invalid` (and the
/// FS base unchanged) if `addr` is not a user address.
pub fn set_fs_base(addr: u64) -> Result<(), Error> {
    check(syscall3(SYS_SET_FS_BASE, addr, 0, 0)).map(|_| ())
}

/// Blocks while `word` holds `expected`, until another thread of this process wakes it with
/// [`futex_wake`], or the clock reaches `deadline_ns` (`TimedOut`; as for [`wait_one`]).
/// `ValueChanged` at once if `word` does not hold `expected`. A return of `Ok` means a wake
/// chose this thread; the word may have changed again since, so check it.
pub fn futex_wait(word: &AtomicU32, expected: u32, deadline_ns: u64) -> Result<(), Error> {
    check(futex_wait_raw(
        word.as_ptr() as u64,
        u64::from(expected),
        deadline_ns,
    ))
    .map(|_| ())
}

/// The raw `futex_wait(addr, expected, deadline_ns)` system call, with any arguments: returns
/// 0 or a negative [`Error`] code.
pub fn futex_wait_raw(addr: u64, expected: u64, deadline_ns: u64) -> i64 {
    // Not `readonly` (as `syscall3` is): other threads change memory while this one blocks.
    syscall6(SYS_FUTEX_WAIT, [addr, expected, deadline_ns, 0, 0, 0])
}

/// Wakes up to `count` threads of this process waiting in [`futex_wait`] on `word`, oldest
/// first; returns how many it woke.
pub fn futex_wake(word: &AtomicU32, count: u64) -> Result<u64, Error> {
    check(futex_wake_raw(word.as_ptr() as u64, count))
}

/// The raw `futex_wake(addr, count)` system call, with any arguments: returns the number woken
/// or a negative [`Error`] code.
pub fn futex_wake_raw(addr: u64, count: u64) -> i64 {
    syscall6(SYS_FUTEX_WAKE, [addr, count, 0, 0, 0, 0])
}

/// The deadline `ns` nanoseconds from now, for [`wait_one`] and [`port_wait`]. Saturates:
/// a deadline too far away to count becomes [`WAIT_FOREVER`].
pub fn deadline_after(ns: u64) -> u64 {
    clock_get().saturating_add(ns)
}

/// Blocks until the object of `h` asserts any of `signals`, or the clock ([`clock_get`])
/// reaches `deadline_ns` (`TimedOut`; any time already past, 0 included, checks once;
/// [`WAIT_FOREVER`] never times out). Returns the signals the object asserts.
pub fn wait_one(h: Handle, signals: u32, deadline_ns: u64) -> Result<u32, Error> {
    let observed = check(wait_one_raw(h, signals as u64, deadline_ns))?;
    Ok(observed as u32)
}

/// The raw `wait_one(h, signals, deadline_ns)` system call, with any arguments: returns the
/// signals or a negative [`Error`] code.
pub fn wait_one_raw(h: Handle, signals: u64, deadline_ns: u64) -> i64 {
    // Not `readonly` (as `syscall3` is): other processes run while this one blocks.
    syscall6(SYS_WAIT_ONE, [h.0, signals, deadline_ns, 0, 0, 0])
}

/// Creates a port (with [`PORT_RIGHTS`]); returns its handle.
pub fn port_create() -> Result<Handle, Error> {
    handle(syscall6(SYS_PORT_CREATE, [0; 6]))
}

/// Takes the oldest packet queued in `port`, blocking until one is queued or the clock reaches
/// `deadline_ns` (`TimedOut`; as for [`wait_one`]). Several threads may wait on one port; each
/// packet goes to one of them, oldest waiter first (only that thread is woken). A waiter that
/// times out, faults or is killed takes nothing: the packet goes to the next.
pub fn port_wait(port: Handle, deadline_ns: u64) -> Result<Packet, Error> {
    let mut out = Packet::default();
    check(port_wait_raw(
        port,
        deadline_ns,
        &mut out as *mut Packet as u64,
    ))?;
    Ok(out)
}

/// The raw `port_wait(port, deadline_ns, out)` system call, with any arguments: returns 0 or a
/// negative [`Error`] code.
pub fn port_wait_raw(port: Handle, deadline_ns: u64, out: u64) -> i64 {
    // Not `readonly`: other threads run while this one blocks, and the kernel writes `out`.
    syscall6(SYS_PORT_WAIT, [port.0, deadline_ns, out, 0, 0, 0])
}

/// Queues a copy of `packet` in `port` as a user packet (its `kind` becomes [`PACKET_USER`]).
/// It is charged to this process's job until it is read or the port is destroyed.
pub fn port_queue(port: Handle, packet: &Packet) -> Result<(), Error> {
    check(syscall6(
        SYS_PORT_QUEUE,
        [port.0, packet as *const Packet as u64, 0, 0, 0, 0],
    ))
    .map(|_| ())
}

/// The raw `port_queue(port, packet)` system call, with any arguments: returns 0 or a
/// negative [`Error`] code.
pub fn port_queue_raw(port: Handle, packet: u64) -> i64 {
    syscall6(SYS_PORT_QUEUE, [port.0, packet, 0, 0, 0, 0])
}

/// Asks for one packet in `port`, with `key`, the first time the object of `h` asserts any of
/// `signals` (at once if it does already). One-shot: call it again after handling the packet
/// to keep watching. The observation follows `h`: closing `h`, or moving it away, cancels it
/// and takes its packet back out of the port if nobody has read it yet.
pub fn wait_async(h: Handle, signals: u32, port: Handle, key: u64) -> Result<(), Error> {
    check(wait_async_raw(h, u64::from(signals), port, key)).map(|_| ())
}

/// The raw `wait_async(h, signals, port, key)` system call, with any arguments: returns 0 or a
/// negative [`Error`] code.
pub fn wait_async_raw(h: Handle, signals: u64, port: Handle, key: u64) -> i64 {
    syscall6(SYS_WAIT_ASYNC, [h.0, signals, port.0, key, 0, 0])
}

/// Creates a timer (with [`TIMER_RIGHTS`]), disarmed; returns its handle.
pub fn timer_create() -> Result<Handle, Error> {
    handle(syscall6(SYS_TIMER_CREATE, [0; 6]))
}

/// Arms timer `t` for `deadline_ns` (on the [`clock_get`] clock), replacing any deadline it
/// had, and clears [`SIG_SIGNALED`]: the timer asserts it at the first tick at or after the
/// deadline, at once if that has passed, and keeps it until set again or cancelled.
pub fn timer_set(t: Handle, deadline_ns: u64) -> Result<(), Error> {
    check(syscall6(SYS_TIMER_SET, [t.0, deadline_ns, 0, 0, 0, 0])).map(|_| ())
}

/// Disarms timer `t` and clears [`SIG_SIGNALED`].
pub fn timer_cancel(t: Handle) -> Result<(), Error> {
    check(syscall6(SYS_TIMER_CANCEL, [t.0, 0, 0, 0, 0, 0])).map(|_| ())
}

/// Creates an interrupt object through the hardware authority `hw` (which needs
/// [`rights::HARDWARE`]): ISA line `number` for [`IRQ_ISA`], or a message-signalled interrupt
/// for [`IRQ_MSI`] (`number` 0), whose [`MsiInfo`] is returned too. Its handle has
/// [`IRQ_RIGHTS`]. A driver's loop: a packet → [`irq_ack`] → service the device until it has
/// nothing pending → [`wait_async`] again (acknowledging first loses no interrupt).
pub fn irq_create(hw: Handle, kind: u64, number: u64) -> Result<(Handle, Option<MsiInfo>), Error> {
    let mut out = [0u8; size_of::<MsiInfo>()];
    let msi = matches!(kind, IRQ_MSI | IRQ_PCI_MSI);
    let ptr = if msi { out.as_mut_ptr() as u64 } else { 0 };
    let h = handle(irq_create_raw(hw, kind, number, ptr))?;
    Ok((h, msi.then(|| MsiInfo::from_bytes(&out))))
}

/// The raw `irq_create(hw, kind, number, out_msi)` system call, with any arguments: returns a
/// handle value or a negative [`Error`] code.
pub fn irq_create_raw(hw: Handle, kind: u64, number: u64, out_msi: u64) -> i64 {
    syscall6(SYS_IRQ_CREATE, [hw.0, kind, number, out_msi, 0, 0])
}

/// Clears [`SIG_SIGNALED`] on the interrupt `h` (needs [`rights::WRITE`]), unmasks a
/// level-triggered line, and returns how many interrupts arrived since the last
/// acknowledgement.
pub fn irq_ack(h: Handle) -> Result<u32, Error> {
    let count = check(syscall6(SYS_IRQ_ACK, [h.0, 0, 0, 0, 0, 0]))?;
    u32::try_from(count).map_err(|_| Error::Invalid)
}

/// Creates an object for the I/O ports `base .. base + count` through the hardware authority
/// `hw` (which needs [`rights::HARDWARE`]); its handle has [`IOPORT_RIGHTS`].
pub fn ioport_create(hw: Handle, base: u16, count: u16) -> Result<Handle, Error> {
    handle(ioport_create_raw(hw, u64::from(base), u64::from(count)))
}

/// The raw `ioport_create(hw, base, count)` system call, with any arguments: returns a handle
/// value or a negative [`Error`] code.
pub fn ioport_create_raw(hw: Handle, base: u64, count: u64) -> i64 {
    syscall6(SYS_IOPORT_CREATE, [hw.0, base, count, 0, 0, 0])
}

/// Reads `width` bytes (1, 2 or 4) from I/O port `port` through `io` (needs [`rights::READ`]).
pub fn ioport_read(io: Handle, port: u16, width: u8) -> Result<u32, Error> {
    let value = check(syscall6(
        SYS_IOPORT_READ,
        [io.0, u64::from(port), u64::from(width), 0, 0, 0],
    ))?;
    u32::try_from(value).map_err(|_| Error::Invalid)
}

/// Writes the low `width` bytes (1, 2 or 4) of `value` to I/O port `port` through `io` (needs
/// [`rights::WRITE`]).
pub fn ioport_write(io: Handle, port: u16, width: u8, value: u32) -> Result<(), Error> {
    check(syscall6(
        SYS_IOPORT_WRITE,
        [
            io.0,
            u64::from(port),
            u64::from(width),
            u64::from(value),
            0,
            0,
        ],
    ))
    .map(|_| ())
}

/// Creates a physical memory object for the device memory `phys .. phys + size` (both
/// multiples of 4096) through the hardware authority `hw` (which needs [`rights::HARDWARE`]).
/// Its handle has [`MMIO_RIGHTS`]: map it with [`vmo_map`] (uncached) and access the device's
/// registers through the mapping.
pub fn mmio_create(hw: Handle, phys: u64, size: u64) -> Result<Handle, Error> {
    handle(syscall6(SYS_MMIO_CREATE, [hw.0, phys, size, 0, 0, 0]))
}

/// Reads `width` bytes (1, 2 or 4) at `offset` of the PCI configuration space of function
/// `bdf` (`bus << 8 | device << 3 | function`), through the hardware authority `hw`.
pub fn pci_config_read(hw: Handle, bdf: u16, offset: u8, width: u8) -> Result<u32, Error> {
    let value = check(pci_config_read_raw(
        hw,
        u64::from(bdf),
        u64::from(offset),
        u64::from(width),
    ))?;
    u32::try_from(value).map_err(|_| Error::Invalid)
}

/// The raw `pci_config_read(hw, bdf, offset, width)` system call, with any arguments: returns
/// the value or a negative [`Error`] code.
pub fn pci_config_read_raw(hw: Handle, bdf: u64, offset: u64, width: u64) -> i64 {
    syscall6(SYS_PCI_CONFIG_READ, [hw.0, bdf, offset, width, 0, 0])
}

/// Writes the low `width` bytes (1, 2 or 4) of `value` at `offset` of the PCI configuration
/// space of function `bdf`, through the hardware authority `hw`.
pub fn pci_config_write(
    hw: Handle,
    bdf: u16,
    offset: u8,
    width: u8,
    value: u32,
) -> Result<(), Error> {
    check(pci_config_write_raw(
        hw,
        u64::from(bdf),
        u64::from(offset),
        u64::from(width),
        u64::from(value),
    ))
    .map(|_| ())
}

/// The raw `pci_config_write(hw, bdf, offset, width, value)` system call, with any arguments:
/// returns 0 or a negative [`Error`] code.
pub fn pci_config_write_raw(hw: Handle, bdf: u64, offset: u64, width: u64, value: u64) -> i64 {
    syscall6(SYS_PCI_CONFIG_WRITE, [hw.0, bdf, offset, width, value, 0])
}

/// Creates the DMA object of PCI function `bdf` through the hardware authority `hw`; its
/// handle has [`DMA_RIGHTS`]. When its last handle is closed, the kernel turns the function's
/// bus mastering off before it releases the pins.
pub fn dma_create(hw: Handle, bdf: u16) -> Result<Handle, Error> {
    handle(dma_create_raw(hw, u64::from(bdf)))
}

/// The raw `dma_create(hw, bdf)` system call, with any arguments: returns a handle value or a
/// negative [`Error`] code.
pub fn dma_create_raw(hw: Handle, bdf: u64) -> i64 {
    syscall6(SYS_DMA_CREATE, [hw.0, bdf, 0, 0, 0, 0])
}

/// Pins the memory object `vmo` to the DMA object `dma` and writes the physical address of
/// each of its pages to `out`; returns how many pages it has. `Invalid` if `out` is too short.
pub fn dma_pin(dma: Handle, vmo: Handle, out: &mut [u64]) -> Result<usize, Error> {
    let pages = check(dma_pin_raw(
        dma,
        vmo,
        out.as_mut_ptr() as u64,
        out.len() as u64,
    ))?;
    usize::try_from(pages).map_err(|_| Error::Invalid)
}

/// The raw `dma_pin(dma, vmo, out, max)` system call, with any arguments: returns the number of
/// pages or a negative [`Error`] code.
pub fn dma_pin_raw(dma: Handle, vmo: Handle, out: u64, max: u64) -> i64 {
    syscall6(SYS_DMA_PIN, [dma.0, vmo.0, out, max, 0, 0])
}

/// Releases the pin of `vmo` on the DMA object `dma`.
pub fn dma_unpin(dma: Handle, vmo: Handle) -> Result<(), Error> {
    check(syscall6(SYS_DMA_UNPIN, [dma.0, vmo.0, 0, 0, 0, 0])).map(|_| ())
}

/// Creates a memory object of `size` bytes (rounded up to 4096), zeroed; returns its handle.
pub fn vmo_create(size: u64) -> Result<Handle, Error> {
    let h = check(syscall6(SYS_VMO_CREATE, [size, 0, 0, 0, 0, 0]))?;
    Ok(Handle(h))
}

/// Creates a fill-on-touch memory object of `size` bytes (rounded up to 4096; at most
/// `sumi_abi::layout::ON_TOUCH_MAX`): it has no pages until they are touched, and each is
/// charged to this process's job when it first is. Returns its handle, with
/// `sumi_abi::VMO_ON_TOUCH_RIGHTS`: it cannot be passed to another process, mapped executable
/// or pinned. A touch the job has no room for kills the program; a system call that would
/// have to fill such a page fails with `NoMemory`.
pub fn vmo_create_on_touch(size: u64) -> Result<Handle, Error> {
    handle(syscall6(SYS_VMO_CREATE_ON_TOUCH, [size, 0, 0, 0, 0, 0]))
}

/// Creates a quota bound to this process's job: the right to charge up to `max_pages` pages
/// of memory objects to it ([`vmo_create_charged`]). Returns its handle (with
/// [`QUOTA_RIGHTS`]); hand it, or a duplicate, to a service that keeps memory for this process.
pub fn quota_create(max_pages: u64) -> Result<Handle, Error> {
    handle(syscall6(SYS_QUOTA_CREATE, [max_pages, 0, 0, 0, 0, 0]))
}

/// How many pages of quota `q` live memory objects made from it hold now (needs
/// [`rights::READ`]).
pub fn quota_used(q: Handle) -> Result<u64, Error> {
    check(syscall6(SYS_QUOTA_USED, [q.0, 0, 0, 0, 0, 0]))
}

/// Like [`vmo_create`], but charged to the job of quota `q` (needs [`rights::WRITE`]) and
/// counted against it until the object is destroyed. `NoMemory` if the quota or its job is
/// short; `Invalid` if its job has been killed.
pub fn vmo_create_charged(q: Handle, size: u64) -> Result<Handle, Error> {
    handle(syscall6(SYS_VMO_CREATE_CHARGED, [q.0, size, 0, 0, 0, 0]))
}

/// Copies `bytes` into the memory object `h` at `offset`.
pub fn vmo_write(h: Handle, offset: u64, bytes: &[u8]) -> Result<(), Error> {
    check(vmo_write_raw(
        h,
        offset,
        bytes.as_ptr() as u64,
        bytes.len() as u64,
    ))
    .map(|_| ())
}

/// The raw `vmo_write(h, offset, ptr, len)` system call, with any arguments: returns 0 or a
/// negative [`Error`] code.
pub fn vmo_write_raw(h: Handle, offset: u64, ptr: u64, len: u64) -> i64 {
    syscall6(SYS_VMO_WRITE, [h.0, offset, ptr, len, 0, 0])
}

/// Fills `buf` from the memory object `h`, starting at `offset`.
pub fn vmo_read(h: Handle, offset: u64, buf: &mut [u8]) -> Result<(), Error> {
    check(vmo_read_raw(
        h,
        offset,
        buf.as_mut_ptr() as u64,
        buf.len() as u64,
    ))
    .map(|_| ())
}

/// The raw `vmo_read(h, offset, ptr, len)` system call, with any arguments: returns 0 or a
/// negative [`Error`] code.
pub fn vmo_read_raw(h: Handle, offset: u64, ptr: u64, len: u64) -> i64 {
    syscall6(SYS_VMO_READ, [h.0, offset, ptr, len, 0, 0])
}

/// Maps the whole memory object `h` at `addr` (page aligned), readable, plus writable for
/// [`MAP_WRITE`] or executable for [`MAP_EXEC`]; returns `addr`.
pub fn vmo_map(h: Handle, addr: u64, flags: u64) -> Result<u64, Error> {
    check(syscall6(SYS_VMO_MAP, [h.0, addr, flags, 0, 0, 0]))
}

/// Removes the memory-object mapping that starts at `addr`.
pub fn vmo_unmap(addr: u64) -> Result<(), Error> {
    check(syscall6(SYS_VMO_UNMAP, [addr, 0, 0, 0, 0, 0])).map(|_| ())
}

/// Gives the touched pages of `addr..addr + len` back to the system: a page-aligned range
/// wholly inside one mapping of a fill-on-touch memory object ([`vmo_create_on_touch`]; a
/// stack is one). Each page that is there is freed and no longer charged to the job; the
/// mapping stays, the range reads as zeros, and a page is filled (and charged) again when it
/// is next touched. `Invalid`, and nothing changed, for any other range. The caller keeps
/// what it still needs out of the range: for a stack, see `sumi_rt::stack::give_back_below`.
pub fn vm_give_back(addr: u64, len: u64) -> Result<(), Error> {
    check(syscall6(SYS_VM_GIVE_BACK, [addr, len, 0, 0, 0, 0])).map(|_| ())
}

/// Makes a slice of the memory object `h`: a new memory object that is its pages
/// `offset..offset + len` (both multiples of 4096, `len` not 0, inside the object). The slice
/// shares the object's pages and keeps it alive; it can never be written, mapped writable or
/// pinned. Returns its handle, with `h`'s rights among [`VMO_SLICE_RIGHTS`] (never `WRITE`;
/// `EXECUTE` only if `h` has it). `h` needs `DUPLICATE` (`AccessDenied`). `Invalid` for any
/// other range, and for a fill-on-touch or physical object or the framebuffer's; `NoMemory` if
/// this process's job has no room for the slice's record. A slice of a slice is a slice of
/// the first object.
pub fn vmo_slice(h: Handle, offset: u64, len: u64) -> Result<Handle, Error> {
    handle(syscall6(SYS_VMO_SLICE, [h.0, offset, len, 0, 0, 0]))
}

/// Maps the pages `offset..offset + len` of the memory object `h` at `addr` (all three
/// multiples of 4096, `len` not 0, the range inside the object and inside user space),
/// readable, plus writable for [`MAP_WRITE`] or executable for [`MAP_EXEC`]. With
/// [`MAP_REPLACE`] the pages of memory-object mappings already in the range are unmapped
/// first, in the same step; without it a range that holds a mapped page is `Invalid`.
/// `Invalid` too for a range that touches a page the program was loaded with or holds part
/// of a fill-on-touch mapping, and for part of a fill-on-touch object (one is mapped whole
/// or not at all). `AccessDenied` without the rights `vmo_map` asks; `NoMemory` if this
/// process's job has no room for a record or a page table. On error nothing has changed.
pub fn vmo_map_range(h: Handle, addr: u64, offset: u64, len: u64, flags: u64) -> Result<(), Error> {
    check(syscall6(
        SYS_VMO_MAP_RANGE,
        [h.0, addr, offset, len, flags, 0],
    ))
    .map(|_| ())
}

/// Takes the pages of `addr..addr + len` (both multiples of 4096, `len` not 0, inside user
/// space) out of every memory-object mapping of this process; a mapping that lies partly in
/// the range keeps its other pages. Addresses of the range that hold nothing are no error.
/// `Invalid`, and nothing changed, for a range that touches a page the program was loaded
/// with or holds part of a fill-on-touch mapping (all of one is fine); `NoMemory`, and
/// nothing changed, if a mapping must be cut in two and the job has no room for the record.
/// An object lives, with all its frames, until its last mapped page and last handle go.
pub fn vm_unmap(addr: u64, len: u64) -> Result<(), Error> {
    check(syscall6(SYS_VM_UNMAP, [addr, len, 0, 0, 0, 0])).map(|_| ())
}

/// Freezes the memory object `vmo` for good through the code authority `code` (which needs
/// `CODE`): from now on nothing writes it, whatever a handle to it says, and the returned
/// **new** handle, with [`VMO_FROZEN_RIGHTS`] (never `WRITE`), maps it executable. `vmo`
/// stays as it was, but its `WRITE` is dead. `vmo` needs `READ`, `WRITE` and `DUPLICATE`.
/// Errors, in this order, with nothing changed: for `code`, then `vmo`, `BadHandle`,
/// `WrongType` or `AccessDenied`; `Invalid` for a slice, a fill-on-touch or physical object,
/// the framebuffer's, or an object frozen already; `NoMemory` if this process's handle table
/// is full; `Busy` while the object is mapped writable anywhere, being written or pinned.
pub fn vmo_freeze(code: Handle, vmo: Handle) -> Result<Handle, Error> {
    freeze_image(code, vmo, 0)
}

/// Like vmo_freeze with a system image tag supplied by the code authority.
pub fn freeze_image(code: Handle, vmo: Handle, tag: u64) -> Result<Handle, Error> {
    handle(syscall6(SYS_VMO_FREEZE, [code.0, vmo.0, tag, 0, 0, 0]))
}

/// Main executable tag of a live process in this job subtree.
pub fn process_image(job: Handle, pid: u64) -> Result<u64, Error> {
    check(syscall6(
        sumi_abi::SYS_PROCESS_IMAGE,
        [job.0, pid, 0, 0, 0, 0],
    ))
}

/// Takes write away from every page of `addr..addr + len` (both multiples of 4096, `len`
/// not 0, inside user space), for good: a writable page is read-only from then on, a
/// read-only or executable page stays as it is. No call gives a right back. `Invalid`, and
/// nothing changed, unless every page of the range is mapped and none lies in a
/// fill-on-touch mapping (a stack); `NoMemory`, and nothing changed, if a mapping must be
/// cut and the job has no room for the records.
pub fn vm_protect(addr: u64, len: u64) -> Result<(), Error> {
    check(syscall6(SYS_VM_PROTECT, [addr, len, 0, 0, 0, 0])).map(|_| ())
}

/// Starts a process running the ELF image in the memory object `elf`, in `job`, named `name`,
/// with `handles` (which leave this process) under `names` (one per handle, each followed by a
/// NUL byte). `interp` is the memory object holding its run-time linker, for a program whose
/// file names one (a `PT_INTERP` header: without it such a program does not start, `Invalid`;
/// for any other program it is not read); `elf` and `interp` stay with this process. It acts
/// as `identity`, or as this process's identity for `None`. `startup` is
/// its start-up message ([`Startup::encode`]'s bytes; empty for none), which the kernel
/// carries after the names, unread: names and start-up bytes together at most 64 KiB
/// (`Invalid` past it). Returns its pid and a handle to it. On error every handle stays with
/// this process. It declares no command line ([`spawn_with_cmdline`] does).
#[allow(clippy::too_many_arguments)]
pub fn spawn(
    job: Handle,
    elf: Handle,
    interp: Option<Handle>,
    handles: &[Handle],
    names: &[u8],
    name: &str,
    identity: Option<&SpawnIdentity>,
    startup: &[u8],
) -> Result<(u64, Handle), Error> {
    spawn_with_cmdline(
        job,
        elf,
        interp,
        handles,
        names,
        name,
        identity,
        startup,
        &[],
    )
}

/// [`spawn`], declaring `cmdline` as the child's command line (phase 7.6): at most
/// [`SPAWN_CMDLINE_MAX`] bytes of UTF-8 without controls or bidi overrides
/// ([`sumi_abi::process_name_ok`]), else `Invalid`; [`cmdline_of`] makes one from arguments
/// that always passes. Empty: none. [`process_info`] shows it to whoever may list the child.
#[allow(clippy::too_many_arguments)]
pub fn spawn_with_cmdline(
    job: Handle,
    elf: Handle,
    interp: Option<Handle>,
    handles: &[Handle],
    names: &[u8],
    name: &str,
    identity: Option<&SpawnIdentity>,
    startup: &[u8],
    cmdline: &[u8],
) -> Result<(u64, Handle), Error> {
    let mut process = 0u64;
    let args = SpawnArgs {
        job: job.0,
        elf_vmo: elf.0,
        handles: handles.as_ptr().cast(),
        nhandles: handles.len() as u32,
        names: names.as_ptr(),
        names_len: names.len() as u32,
        identity: identity.map_or(core::ptr::null(), |i| i as *const SpawnIdentity),
        name: name.as_ptr(),
        name_len: name.len() as u32,
        out_process: &mut process,
        startup: startup.as_ptr(),
        startup_len: u32::try_from(startup.len()).map_err(|_| Error::Invalid)?,
        interp_vmo: interp.map_or(0, |h| h.0),
        cmdline: cmdline.as_ptr(),
        cmdline_len: u32::try_from(cmdline.len()).map_err(|_| Error::Invalid)?,
    };
    let pid = check(spawn_raw(&args as *const SpawnArgs as u64))?;
    Ok((pid, Handle(process)))
}

/// The raw `spawn(args)` system call, with any argument: returns the pid or a negative
/// [`Error`] code.
pub fn spawn_raw(args: u64) -> i64 {
    syscall6(SYS_SPAWN, [args, 0, 0, 0, 0, 0])
}

/// How the process `h` stands.
pub fn process_status(h: Handle) -> Result<ProcessStatus, Error> {
    let mut out = ProcessStatus::default();
    check(process_status_raw(h, &mut out as *mut ProcessStatus as u64))?;
    Ok(out)
}

/// The raw `process_status(h, out)` system call, with any arguments: returns 0 or a negative
/// [`Error`] code.
pub fn process_status_raw(h: Handle, out: u64) -> i64 {
    syscall6(SYS_PROCESS_STATUS, [h.0, out, 0, 0, 0, 0])
}

/// Ends the process `h`.
pub fn process_kill(h: Handle) -> Result<(), Error> {
    check(syscall6(SYS_PROCESS_KILL, [h.0, 0, 0, 0, 0, 0])).map(|_| ())
}

/// A handle from a system call result.
fn handle(result: i64) -> Result<Handle, Error> {
    let h = check(result)?;
    Ok(Handle(h))
}

/// Creates a job below `parent` with `limits`; returns its handle (with [`APP_JOB_RIGHTS`] if
/// `parent` holds `APP`, else [`JOB_RIGHTS`]). `flags` is 0 (the job is in `parent`'s app) or
/// [`JOB_NEW_APP`] (it starts a new app; `parent` needs `APP`).
pub fn job_create(parent: Handle, limits: &JobLimits, flags: u64) -> Result<Handle, Error> {
    handle(job_create_raw(
        parent,
        limits as *const JobLimits as u64,
        flags,
    ))
}

/// The raw `job_create(parent, limits, flags)` system call, with any arguments: returns the
/// handle or a negative [`Error`] code.
pub fn job_create_raw(parent: Handle, limits: u64, flags: u64) -> i64 {
    syscall6(SYS_JOB_CREATE, [parent.0, limits, flags, 0, 0, 0])
}

/// Fills the start of `pids` with the pids of the live processes in the job `h` (which needs
/// [`rights::READ`]) and the jobs below it; returns how many there are, which may be more
/// than `pids.len()`.
pub fn job_list(h: Handle, pids: &mut [u64]) -> Result<u64, Error> {
    check(job_list_raw(h, pids.as_mut_ptr() as u64, pids.len() as u64))
}

/// The raw `job_list(h, pids_out, cap)` system call, with any arguments: returns the count or
/// a negative [`Error`] code.
pub fn job_list_raw(h: Handle, pids_out: u64, cap: u64) -> i64 {
    syscall6(SYS_JOB_LIST, [h.0, pids_out, cap, 0, 0, 0])
}

/// Kills every process in the job `h` and the jobs below it. `AccessDenied` for the root job.
pub fn job_kill(h: Handle) -> Result<(), Error> {
    check(syscall6(SYS_JOB_KILL, [h.0, 0, 0, 0, 0, 0])).map(|_| ())
}

/// Suspends the job `job` (which needs [`rights::MANAGE`]) and every job below it; returns
/// the suspend token, with [`SUSPEND_TOKEN_RIGHTS`]. No thread there runs user code until the
/// token's last handle is closed (and no other token holds the job); a kill still ends them.
pub fn job_suspend(job: Handle) -> Result<Handle, Error> {
    handle(syscall6(SYS_JOB_SUSPEND, [job.0, 0, 0, 0, 0, 0]))
}

/// The current usage of the job `h` (which needs [`rights::READ`]) and the jobs below it:
/// kernel bytes, frames, processes and threads, in real use (`max_priority` and the reserves
/// read 0).
pub fn job_usage(h: Handle) -> Result<JobLimits, Error> {
    let mut out = [0u8; size_of::<JobLimits>()];
    check(job_usage_raw(h, out.as_mut_ptr() as u64))?;
    Ok(JobLimits::from_bytes(&out))
}

/// The raw `job_usage(h, out)` system call, with any arguments: returns 0 or a negative
/// [`Error`] code.
pub fn job_usage_raw(h: Handle, out: u64) -> i64 {
    syscall6(SYS_JOB_USAGE, [h.0, out, 0, 0, 0, 0])
}

/// The caps in force for the job `h` (which needs [`rights::READ`]): each the lowest of its
/// own and every ancestor's, the ceiling in force, and the job's own reserves.
pub fn job_info(h: Handle) -> Result<JobLimits, Error> {
    let mut out = [0u8; size_of::<JobLimits>()];
    check(job_info_raw(h, out.as_mut_ptr() as u64))?;
    Ok(JobLimits::from_bytes(&out))
}

/// The raw `job_info(h, out)` system call, with any arguments: returns 0 or a negative
/// [`Error`] code.
pub fn job_info_raw(h: Handle, out: u64) -> i64 {
    syscall6(SYS_JOB_INFO, [h.0, out, 0, 0, 0, 0])
}

/// What the kernel keeps of the live process `pid` in the job `h` (which needs
/// [`rights::READ`]) or a job below it (phase 7.6): its ids, state, threads, CPU time,
/// resident pages, name and command line. `Invalid` if no such process is in that subtree.
pub fn process_info(h: Handle, pid: u64) -> Result<ProcessInfo, Error> {
    let mut out = [0u8; size_of::<ProcessInfo>()];
    check(process_info_raw(h, pid, out.as_mut_ptr() as u64))?;
    Ok(ProcessInfo::from_bytes(&out))
}

/// The raw `process_info(h, pid, out)` system call, with any arguments: returns 0 or a
/// negative [`Error`] code.
pub fn process_info_raw(h: Handle, pid: u64, out: u64) -> i64 {
    syscall6(SYS_PROCESS_INFO, [h.0, pid, out, 0, 0, 0])
}

/// Powers the machine off ([`POWER_OFF`], ACPI S5) or restarts it ([`RESTART`]) through the
/// power authority `authority` (which needs `POWER`; only `init` holds it, invariant O1).
/// Returns only on failure, with why: `BadHandle`, `WrongType` or `AccessDenied` for
/// `authority`, then `Invalid` for another `op`. On success it never returns: the machine
/// turns off or restarts, or, if the power-off does not take, the kernel halts it.
pub fn system_power(authority: Handle, op: u64) -> Error {
    let result = system_power_raw(authority, op);
    // A call that passed the checks does not come back: any value is an error.
    Error::from_code(result).unwrap_or(Error::Invalid)
}

/// The raw `system_power(authority, op)` system call, with any arguments: returns a negative
/// [`Error`] code, or does not return.
pub fn system_power_raw(authority: Handle, op: u64) -> i64 {
    syscall6(SYS_SYSTEM_POWER, [authority.0, op, 0, 0, 0, 0])
}

/// A handle (with [`OPENED_PROCESS_RIGHTS`], never `INSPECT`) to the process `pid` in the job
/// `h` or a job below it.
pub fn job_open_process(h: Handle, pid: u64) -> Result<Handle, Error> {
    handle(syscall6(SYS_JOB_OPEN_PROCESS, [h.0, pid, 0, 0, 0, 0]))
}

/// Fills `buf` from the memory of the process `h` (which needs `INSPECT`) at `addr`.
pub fn process_read_memory(h: Handle, addr: u64, buf: &mut [u8]) -> Result<(), Error> {
    check(process_read_memory_raw(
        h,
        addr,
        buf.as_mut_ptr() as u64,
        buf.len() as u64,
    ))
    .map(|_| ())
}

/// The raw `process_read_memory(h, addr, buf, len)` system call, with any arguments: returns 0
/// or a negative [`Error`] code.
pub fn process_read_memory_raw(h: Handle, addr: u64, buf: u64, len: u64) -> i64 {
    syscall6(SYS_PROCESS_READ_MEMORY, [h.0, addr, buf, len, 0, 0])
}

/// A handle (with [`DEBUG_PROCESS_RIGHTS`], `INSPECT` included) to any process `pid`, through
/// the debug authority, which exists only when the kernel was booted with `sumi.sip=off`.
pub fn debug_open_process(debug_authority: Handle, pid: u64) -> Result<Handle, Error> {
    handle(syscall6(
        SYS_DEBUG_OPEN_PROCESS,
        [debug_authority.0, pid, 0, 0, 0, 0],
    ))
}

/// A handle to a thread of this process (see [`thread_create`]). Closing it does not stop the
/// thread: a thread with no handle runs on, detached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThreadHandle(pub Handle);

impl ThreadHandle {
    /// The handle itself.
    pub fn handle(self) -> Handle {
        self.0
    }

    /// Joins the thread: waits until it has ended ([`SIG_EXITED`]), reads how
    /// ([`thread_status`]) and closes the handle, which is closed even if the wait or the read
    /// fails.
    pub fn join(self) -> Result<ProcessStatus, Error> {
        let status = wait_one(self.0, SIG_EXITED, WAIT_FOREVER).and_then(|_| thread_status(self.0));
        let closed = handle_close(self.0);
        let status = status?;
        closed?;
        Ok(status)
    }
}

/// Starts a thread of this process at `entry`, with `arg` as its argument and its stack pointer
/// at `stack_top` (as given: 8 below a 16-byte boundary is what a function entered by a `call`
/// expects). It runs at the calling thread's priority. Returns a handle to it.
pub fn thread_create(
    entry: extern "C" fn(usize) -> !,
    stack_top: u64,
    arg: usize,
) -> Result<ThreadHandle, Error> {
    handle(thread_create_raw(
        entry as usize as u64,
        stack_top,
        arg as u64,
    ))
    .map(ThreadHandle)
}

/// The raw `thread_create(entry, stack_top, arg)` system call, with any arguments: returns the
/// handle or a negative [`Error`] code.
pub fn thread_create_raw(entry: u64, stack_top: u64, arg: u64) -> i64 {
    syscall6(SYS_THREAD_CREATE, [entry, stack_top, arg, 0, 0, 0])
}

/// Ends the calling thread with `code`. If it is the process's last thread, the process ends
/// too, as exited with `code`.
pub fn thread_exit(code: i64) -> ! {
    // SAFETY: `thread_exit` never returns to user mode.
    unsafe {
        #[cfg(target_arch = "aarch64")]
        asm!("svc #0",in("x8") SYS_THREAD_EXIT,in("x0") code,options(nostack,noreturn));
        #[cfg(target_arch = "x86_64")]
        asm!(
            "syscall",
            in("rax") SYS_THREAD_EXIT,
            in("rdi") code,
            options(nostack, noreturn),
        )
    }
}

/// A new handle to the calling thread.
pub fn thread_self() -> Result<ThreadHandle, Error> {
    handle(syscall6(SYS_THREAD_SELF, [0; 6])).map(ThreadHandle)
}

/// How the thread `h` stands: running until it has ended and been cleaned up.
pub fn thread_status(h: Handle) -> Result<ProcessStatus, Error> {
    let mut out = ProcessStatus::default();
    check(thread_status_raw(h, &mut out as *mut ProcessStatus as u64))?;
    Ok(out)
}

/// The raw `thread_status(h, out)` system call, with any arguments: returns 0 or a negative
/// [`Error`] code.
pub fn thread_status_raw(h: Handle, out: u64) -> i64 {
    syscall6(SYS_THREAD_STATUS, [h.0, out, 0, 0, 0, 0])
}

/// Sets the priority of the thread `h` ([`PRIORITY_MIN`] to [`PRIORITY_MAX`], at most its
/// job's ceiling).
pub fn thread_set_priority(h: Handle, priority: u64) -> Result<(), Error> {
    check(syscall6(
        SYS_THREAD_SET_PRIORITY,
        [h.0, priority, 0, 0, 0, 0],
    ))
    .map(|_| ())
}

/// Ends the process with `code`: every thread of it ends.
///
/// Always inlined: a runtime's start code calls it when the program's relocations cannot be
/// applied, before any call into another crate can work (such a call goes through the table
/// of addresses, which is not relocated yet: invariant P6).
#[inline(always)]
pub fn exit(code: i64) -> ! {
    // SAFETY: `exit` never returns to user mode.
    unsafe {
        #[cfg(target_arch = "aarch64")]
        asm!("svc #0",in("x8") SYS_EXIT,in("x0") code,options(nostack,noreturn));
        #[cfg(target_arch = "x86_64")]
        asm!(
            "syscall",
            in("rax") SYS_EXIT,
            in("rdi") code,
            options(nostack, noreturn),
        )
    }
}

/// Gives up the CPU to the next ready thread.
pub fn yield_now() {
    // SAFETY: as in `debug_write`. Not `nomem`: other threads may change memory meanwhile.
    unsafe {
        #[cfg(target_arch = "aarch64")]
        asm!("svc #0",in("x8") SYS_YIELD,lateout("x0") _,options(nostack));
        #[cfg(target_arch = "x86_64")]
        asm!(
            "syscall",
            inlateout("rax") SYS_YIELD => _,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        )
    };
}

/// Formats into a fixed buffer (without allocating), dropping whatever does not fit.
struct Truncating {
    buf: [u8; 256],
    len: usize,
}

impl Write for Truncating {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for c in s.chars() {
            let mut utf8 = [0; 4];
            let bytes = c.encode_utf8(&mut utf8).as_bytes();
            let Some(dst) = self.buf.get_mut(self.len..self.len + bytes.len()) else {
                break;
            };
            dst.copy_from_slice(bytes);
            self.len += bytes.len();
        }
        Ok(())
    }
}

/// Initial SP for an extern "C" thread entry below an aligned stack top.
/// x86-64 leaves room for the return address. AArch64 passes it in LR.
pub const fn entry_sp(top: u64) -> u64 {
    assert!(top & 15 == 0);
    if cfg!(target_arch = "x86_64") {
        top - 8
    } else {
        top
    }
}
