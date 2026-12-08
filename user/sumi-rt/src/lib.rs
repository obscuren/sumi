//! The Sumi userspace runtime: the `_start` entry point, system call wrappers, the panic
//! handler, the heap ([`heap`], the global allocator), an allocator of addresses for mappings
//! ([`vm`]), the request-reply helper ([`call`]), the namespace client ([`ns`]), the file
//! client ([`file`]), the serving helper ([`serve`]), the child-starting code of
//! supervisors ([`supervise`]), the driver library ([`driver`]) and the log reader's records
//! ([`log`]).
//!
//! A program links this crate, is `#![no_std]` + `#![no_main]`, and defines
//! `#[unsafe(no_mangle)] fn main() -> i64`; its return value becomes the exit code. Programs are
//! linked with `user.ld` (xtask passes it), non-PIE. A program that wants `Vec`, `Box` and the
//! like declares `extern crate alloc;`.
#![no_std]

extern crate alloc;

mod call;
pub mod driver;
pub mod file;
pub mod heap;
pub mod log;
pub mod ns;
pub mod serve;
pub mod supervise;
pub mod vm;

pub use call::call;

use core::arch::{asm, naked_asm};
use core::fmt::{self, Write};

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use alloc::vec::Vec;
pub use sumi_proto::startup::{Startup, split_bootstrap};

pub use sumi_abi::{
    APP_JOB_RIGHTS, DEBUG_PROCESS_RIGHTS, DMA_RIGHTS, Error, FRAMEBUFFER_MEMORY_RIGHTS,
    FRAMEBUFFER_RIGHTS, FramebufferInfo, HARDWARE_AUTHORITY_RIGHTS, Handle, IOPORT_RIGHTS, IRQ_ISA,
    IRQ_MSI, IRQ_RIGHTS, JOB_KERNEL_BYTES_MIN, JOB_NEW_APP, JOB_RIGHTS, JobLimits, KILL_BY_MANAGE,
    LOG_DEBUG, LOG_ERROR, LOG_INFO, LOG_OK, LOG_READER_RIGHTS, LOG_READERS_MAX, LOG_RECORD_HEADER,
    LOG_RECORD_MAX, LOG_SOURCE_RIGHTS, LOG_TAG_MAX, LOG_TEXT_MAX, LOG_WARN, LogRecord,
    LogRecordView, MAP_EXEC, MAP_WRITE, MAX_GROUPS, MMIO_RIGHTS, MsgInfo, MsiInfo,
    OBSERVERS_PER_OBJECT, OPENED_PROCESS_RIGHTS, PACKET_SIGNAL, PACKET_USER, PORT_RIGHTS,
    PORT_USER_PACKETS_MAX, PRIORITY_DEFAULT, PRIORITY_MAX, PRIORITY_MIN, PROCESS_RIGHTS, Packet,
    ProcessStatus, QUOTA_RIGHTS, RANDOM_GET_MAX, SIG_EXITED, SIG_PEER_CLOSED, SIG_READABLE,
    SIG_SIGNALED, SIG_WRITABLE, STATUS_EXITED, STATUS_KILLED, STATUS_RUNNING, STREAM_CAPACITY,
    STREAM_RIGHTS, SUSPEND_TOKEN_RIGHTS, SpawnArgs, SpawnIdentity, Stamp, THREAD_RIGHTS,
    TIMER_RIGHTS, TIMERS_PER_PROCESS, WAIT_FOREVER, rights,
};
use sumi_abi::{
    SPAWN_MAX_HANDLES, SPAWN_NAMES_MAX, SYS_CHANNEL_CREATE, SYS_CHANNEL_READ, SYS_CHANNEL_WRITE,
    SYS_CLOCK_GET, SYS_CPU_CURRENT, SYS_DEBUG_OPEN_PROCESS, SYS_DEBUG_WRITE, SYS_DMA_CREATE,
    SYS_DMA_PIN, SYS_DMA_UNPIN, SYS_EXIT, SYS_FRAMEBUFFER_CLAIM, SYS_FUTEX_WAIT, SYS_FUTEX_WAKE,
    SYS_HANDLE_CLOSE, SYS_HANDLE_DUPLICATE, SYS_IOPORT_CREATE, SYS_IOPORT_READ, SYS_IOPORT_WRITE,
    SYS_IRQ_ACK, SYS_IRQ_CREATE, SYS_JOB_CREATE, SYS_JOB_INFO, SYS_JOB_KILL, SYS_JOB_LIST,
    SYS_JOB_OPEN_PROCESS, SYS_JOB_SUSPEND, SYS_JOB_USAGE, SYS_LOG_PANIC_REPORT, SYS_LOG_READ,
    SYS_LOG_READER_CREATE, SYS_LOG_WRITE, SYS_MMIO_CREATE, SYS_PCI_CONFIG_READ,
    SYS_PCI_CONFIG_WRITE, SYS_PORT_CREATE, SYS_PORT_QUEUE, SYS_PORT_WAIT, SYS_PROCESS_KILL,
    SYS_PROCESS_READ_MEMORY, SYS_PROCESS_STATUS, SYS_QUOTA_CREATE, SYS_QUOTA_USED, SYS_RANDOM_GET,
    SYS_SET_FS_BASE, SYS_SPAWN, SYS_STREAM_CREATE, SYS_STREAM_READ, SYS_STREAM_WRITE,
    SYS_THREAD_CREATE, SYS_THREAD_EXIT, SYS_THREAD_SELF, SYS_THREAD_SET_PRIORITY,
    SYS_THREAD_STATUS, SYS_TIMER_CANCEL, SYS_TIMER_CREATE, SYS_TIMER_SET, SYS_VMO_CREATE,
    SYS_VMO_CREATE_CHARGED, SYS_VMO_MAP, SYS_VMO_READ, SYS_VMO_UNMAP, SYS_VMO_WRITE,
    SYS_WAIT_ASYNC, SYS_WAIT_ONE, SYS_YIELD,
};

/// Process entry point. The kernel enters it with a 16-byte-aligned stack and no return address;
/// clearing `rbp` ends frame-pointer walks, and the `call` gives `start` the ABI's alignment.
///
/// # Safety
/// Only the kernel may jump here, once, at process start.
#[unsafe(naked)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _start() -> ! {
    naked_asm!(
        "xor ebp, ebp",
        "and rsp, -16",
        "call {start}",
        "ud2",
        start = sym start,
    )
}

extern "C" fn start() -> ! {
    unsafe extern "Rust" {
        /// The program's `main`, defined with `#[unsafe(no_mangle)]` by the binary.
        fn main() -> i64;
    }
    // SAFETY: every program linking this crate defines `main` with this exact signature.
    exit(unsafe { main() })
}

/// The channel end every process starts with, holding its bootstrap message.
const BOOTSTRAP: Handle = Handle(1);

/// The handles a process was started with, by name, and its start-up message (see
/// [`bootstrap`]).
pub struct Bootstrap {
    handles: [Handle; SPAWN_MAX_HANDLES],
    count: usize,
    /// The message's bytes (the names, then the start-up bytes) when they fit here, which is
    /// always the case without start-up bytes: no allocation.
    inline: [u8; SPAWN_NAMES_MAX],
    inline_len: usize,
    /// The message's bytes when they did not fit [`Bootstrap::inline`] (empty otherwise).
    heap: Vec<u8>,
}

/// Reads the bootstrap message the process was started with (the handles its spawner passed,
/// with their names, then its start-up message) and closes the channel end that held it. Call
/// it once, at the start: a later call finds nothing and returns an empty [`Bootstrap`].
///
/// The bytes are read into an inline buffer of [`SPAWN_NAMES_MAX`] bytes first. A message
/// with more (start-up bytes, up to 64 KiB in all) does not fit: `channel_read` is `Invalid`,
/// gives the sizes and leaves the message queued, and it is read again into a buffer of its
/// size on the heap, so no handle is lost. (Only if the heap has no room for it does the
/// process start with nothing.)
pub fn bootstrap() -> Bootstrap {
    let mut boot = Bootstrap {
        handles: [Handle(0); SPAWN_MAX_HANDLES],
        count: 0,
        inline: [0; SPAWN_NAMES_MAX],
        inline_len: 0,
        heap: Vec::new(),
    };
    let mut info = MsgInfo::default();
    let mut read = channel_read(BOOTSTRAP, &mut boot.inline, &mut boot.handles, &mut info);
    if read == Err(Error::Invalid) && info.bytes as usize > SPAWN_NAMES_MAX {
        let mut heap = Vec::new();
        if heap.try_reserve_exact(info.bytes as usize).is_ok() {
            heap.resize(info.bytes as usize, 0);
            read = channel_read(BOOTSTRAP, &mut heap, &mut boot.handles, &mut info);
            boot.heap = heap;
        }
    }
    if read.is_ok() {
        boot.count = info.handles as usize;
        if boot.heap.is_empty() {
            boot.inline_len = info.bytes as usize;
        } else {
            boot.heap.truncate(info.bytes as usize);
        }
        let _ = handle_close(BOOTSTRAP);
    } else {
        boot.heap = Vec::new();
    }
    // The namespace handle goes where `ns::root` finds it.
    if let Some(i) = boot.index("ns") {
        let h = core::mem::replace(&mut boot.handles[i], Handle(0));
        // Relaxed: only the handle value passes through it (see `ns::root`).
        ns::ROOT.store(h.0, Ordering::Relaxed);
    }
    boot
}

impl Bootstrap {
    /// Takes the handle passed as `name`, once: `None` if there is none (or it was taken).
    /// Names are unique: `spawn` refuses two handles under one name (`Invalid`), so a name
    /// names one handle. Taking `debug_log` also makes it the handle the panic handler reports
    /// through.
    ///
    /// `ns` is [`ns::root`]'s: taking it here takes it there.
    pub fn take(&mut self, name: &str) -> Option<Handle> {
        if name == "ns" {
            return ns::root();
        }
        let i = self.index(name)?;
        let h = core::mem::replace(&mut self.handles[i], Handle(0));
        if h.0 == 0 {
            return None;
        }
        if name == "debug_log" {
            PANIC_LOG.store(h.0, Ordering::Relaxed);
        }
        Some(h)
    }

    /// The start-up message the process was started with: its arguments, environment and
    /// working directory (consoles spec §11.2). None (a spawner that passed no start-up
    /// bytes) is no arguments, no environment and `/`. Malformed bytes from the spawner are
    /// that too, and log `startup message refused: <status>` once on `debug_log` (taken or
    /// not), if the process has one.
    pub fn startup(&self) -> Startup<'_> {
        let (_, bytes) = split_bootstrap(self.bytes(), self.count);
        match Startup::decode(bytes) {
            Ok(startup) => startup,
            Err(status) => {
                // Relaxed: it only keeps the warning to one line.
                if !STARTUP_WARNED.swap(true, Ordering::Relaxed) {
                    let log = match PANIC_LOG.load(Ordering::Relaxed) {
                        0 => self.index("debug_log").map(|i| self.handles[i]),
                        h => Some(Handle(h)),
                    };
                    if let Some(log) = log.filter(|h| h.0 != 0) {
                        let _ = debug_format(
                            log,
                            format_args!(
                                "startup message refused: {}",
                                supervise::StatusName(status)
                            ),
                        );
                    }
                }
                Startup::empty()
            }
        }
    }

    /// The bootstrap message's bytes: the names, then the start-up bytes.
    fn bytes(&self) -> &[u8] {
        if self.heap.is_empty() {
            &self.inline[..self.inline_len.min(SPAWN_NAMES_MAX)]
        } else {
            &self.heap
        }
    }

    /// The index of the handle passed as `name`.
    fn index(&self, name: &str) -> Option<usize> {
        let (names, _) = split_bootstrap(self.bytes(), self.count);
        let names = names.split(|&b| b == 0);
        names.take(self.count).position(|n| n == name.as_bytes())
    }
}

/// Whether [`Bootstrap::startup`] has logged its warning.
static STARTUP_WARNED: AtomicBool = AtomicBool::new(false);

/// The debug-log handle the panic handler writes to (0: none), set by [`Bootstrap::take`].
static PANIC_LOG: AtomicU64 = AtomicU64::new(0);

/// Turns a system call result into `Ok(value)` or the [`Error`] it names.
fn check(result: i64) -> Result<u64, Error> {
    if result >= 0 {
        Ok(result as u64)
    } else {
        Err(Error::from_code(result).unwrap_or(Error::Invalid))
    }
}

/// Makes system call `nr` with up to three arguments; returns the raw result.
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

/// Removes `h` from this process's handle table.
pub fn handle_close(h: Handle) -> Result<(), Error> {
    check(syscall3(SYS_HANDLE_CLOSE, h.0, 0, 0)).map(|_| ())
}

/// A new handle to the object of `h`, with `rights` (a subset of the rights of `h`).
pub fn handle_duplicate(h: Handle, rights: u32) -> Result<Handle, Error> {
    let new = check(syscall3(SYS_HANDLE_DUPLICATE, h.0, rights as u64, 0))?;
    Ok(Handle(new))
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
    let msi = kind == IRQ_MSI;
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

/// Starts a process running the ELF image in the memory object `elf`, in `job`, named `name`,
/// with `handles` (which leave this process) under `names` (one per handle, each followed by a
/// NUL byte). It acts as `identity`, or as this process's identity for `None`. `startup` is
/// its start-up message ([`Startup::encode`]'s bytes; empty for none), which the kernel
/// carries after the names, unread: names and start-up bytes together at most 64 KiB
/// (`Invalid` past it). Returns its pid and a handle to it. On error every handle stays with
/// this process.
pub fn spawn(
    job: Handle,
    elf: Handle,
    handles: &[Handle],
    names: &[u8],
    name: &str,
    identity: Option<&SpawnIdentity>,
    startup: &[u8],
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
    check(syscall6(
        SYS_PROCESS_STATUS,
        [h.0, &mut out as *mut ProcessStatus as u64, 0, 0, 0, 0],
    ))?;
    Ok(out)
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

/// Fills the start of `pids` with the pids of the live processes in the job `h` and the jobs
/// below it; returns how many there are, which may be more than `pids.len()`.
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

/// The current usage of the job `h` (which needs [`rights::MANAGE`]) and the jobs below it:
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

/// The caps in force for the job `h` (which needs [`rights::MANAGE`]): each the lowest of its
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

/// Where [`spawn_thread`] maps the next thread stack (each stack is followed by an unmapped
/// guard page). Stacks are never reused.
static NEXT_STACK: AtomicU64 = AtomicU64::new(THREAD_STACKS);
/// The start of the region [`spawn_thread`] maps thread stacks in, far from where programs map
/// their memory objects.
const THREAD_STACKS: u64 = 0x6000_0000_0000;

/// Starts a thread running `f(arg)` on a new stack of `stack_bytes` (rounded up to whole
/// pages), made from a memory object mapped writable (it stays mapped, and charged, for the
/// process's life). Returns a handle to the thread.
pub fn spawn_thread(
    stack_bytes: u64,
    f: extern "C" fn(usize) -> !,
    arg: usize,
) -> Result<ThreadHandle, Error> {
    let size = stack_bytes.max(1).div_ceil(4096) * 4096;
    // Relaxed: only the addresses handed out matter, and each is handed out once.
    let base = NEXT_STACK.fetch_add(size + 4096, Ordering::Relaxed);
    let vmo = vmo_create(size)?;
    let mapped = vmo_map(vmo, base, MAP_WRITE);
    // The mapping holds the object.
    let _ = handle_close(vmo);
    mapped?;
    // 8 below the top, as after a `call`.
    thread_create(f, base + size - 8, arg).inspect_err(|_| {
        let _ = vmo_unmap(base);
    })
}

/// Ends the calling thread with `code`. If it is the process's last thread, the process ends
/// too, as exited with `code`.
pub fn thread_exit(code: i64) -> ! {
    // SAFETY: `thread_exit` never returns to user mode.
    unsafe {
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
    check(syscall6(
        SYS_THREAD_STATUS,
        [h.0, &mut out as *mut ProcessStatus as u64, 0, 0, 0, 0],
    ))?;
    Ok(out)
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
pub fn exit(code: i64) -> ! {
    // SAFETY: `exit` never returns to user mode.
    unsafe {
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
        asm!(
            "syscall",
            inlateout("rax") SYS_YIELD => _,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        )
    };
}

/// Locks for the threads of one process, built on [`futex_wait`] and [`futex_wake`].
pub mod sync {
    use core::cell::{Cell, UnsafeCell};
    use core::marker::PhantomData;
    use core::ops::{Deref, DerefMut};
    use core::sync::atomic::{AtomicU32, Ordering};

    use crate::{WAIT_FOREVER, futex_wait, futex_wake};

    /// Unlocked.
    const UNLOCKED: u32 = 0;
    /// Locked, and no thread waits for it (as far as the holder knows).
    const LOCKED: u32 = 1;
    /// Locked, and a thread may be waiting for it: the unlock wakes one.
    const CONTENDED: u32 = 2;

    /// A mutual-exclusion lock protecting a `T`, for the threads of one process. Uncontended
    /// locking and unlocking stay in user mode; a thread that finds it held sleeps in
    /// [`futex_wait`] until an unlock wakes it (a three-state lock word: unlocked, locked,
    /// locked with waiters). Not fair, and not reentrant: a thread that locks it twice waits
    /// forever.
    pub struct Mutex<T> {
        state: AtomicU32,
        value: UnsafeCell<T>,
    }

    // SAFETY: the lock hands out access to the value to one thread at a time (on any core):
    // the Acquire that takes it pairs with the Release that gave it up, so each holder sees
    // everything the previous one wrote. Sending the value between threads needs `T: Send`.
    unsafe impl<T: Send> Sync for Mutex<T> {}

    /// Access to a [`Mutex`]'s value while it is held; unlocks when dropped.
    ///
    /// It is `Sync` only if `T` is (and `Send` if `T` is): a shared guard hands out `&T`
    /// through `Deref`, so sharing it between threads shares the value itself. The
    /// `&'a Mutex<T>` alone would make it `Sync` whenever `T: Send` (`Mutex<T>` is `Sync`
    /// then), letting two threads reach a `Cell` at once (the std bug rust-lang/rust#41622);
    /// the marker ties both auto traits to `&'a mut T` instead. Checked at compile time
    /// below.
    pub struct MutexGuard<'a, T> {
        mutex: &'a Mutex<T>,
        _marker: PhantomData<&'a mut T>,
    }

    /// Compile-time checks of the guard's auto traits. A type that is `Sync` gets two impls
    /// of `AmbiguousIfSync`, so naming its `check` without picking one fails to compile;
    /// a type that is not gets exactly one.
    const _: () = {
        trait AmbiguousIfSync<A> {
            fn check() {}
        }
        impl<T: ?Sized> AmbiguousIfSync<()> for T {}
        impl<T: ?Sized + Sync> AmbiguousIfSync<u8> for T {}
        fn is_sync<T: Sync>() {}
        fn is_send<T: Send>() {}
        // A guard over a `Cell` (`Send`, not `Sync`) is not `Sync`...
        let _ = <MutexGuard<'static, Cell<u32>> as AmbiguousIfSync<_>>::check;
        // ...though it is `Send`, and a guard over a `Sync` value is both.
        let _ = is_send::<MutexGuard<'static, Cell<u32>>>;
        let _ = is_sync::<MutexGuard<'static, u32>>;
        let _ = is_send::<MutexGuard<'static, u32>>;
    };

    impl<T> Mutex<T> {
        /// An unlocked mutex holding `value`.
        pub const fn new(value: T) -> Mutex<T> {
            Mutex {
                state: AtomicU32::new(UNLOCKED),
                value: UnsafeCell::new(value),
            }
        }

        /// Waits until the lock is free and takes it.
        pub fn lock(&self) -> MutexGuard<'_, T> {
            // Acquire (here and on every swap below): taking the lock must see what the last
            // holder wrote before its Release.
            let mut seen = match self.state.compare_exchange(
                UNLOCKED,
                LOCKED,
                Ordering::Acquire,
                Ordering::Relaxed,
            ) {
                Ok(_) => {
                    return MutexGuard {
                        mutex: self,
                        _marker: PhantomData,
                    };
                }
                Err(seen) => seen,
            };
            // Held: mark it contended (so its unlock wakes a waiter), taking it if it was
            // freed meanwhile. A thread that takes it this way marks it contended too, which
            // may cost one needless wake: never a missed one.
            if seen != CONTENDED {
                seen = self.state.swap(CONTENDED, Ordering::Acquire);
            }
            while seen != UNLOCKED {
                // Any error (`ValueChanged`: unlocked or changed meanwhile) just means: try
                // again.
                let _ = futex_wait(&self.state, CONTENDED, WAIT_FOREVER);
                seen = self.state.swap(CONTENDED, Ordering::Acquire);
            }
            MutexGuard {
                mutex: self,
                _marker: PhantomData,
            }
        }
    }

    impl<T> Drop for MutexGuard<'_, T> {
        fn drop(&mut self) {
            // Release: the next holder sees everything written under the lock.
            if self.mutex.state.swap(UNLOCKED, Ordering::Release) == CONTENDED {
                let _ = futex_wake(&self.mutex.state, 1);
            }
        }
    }

    impl<T> Deref for MutexGuard<'_, T> {
        type Target = T;

        fn deref(&self) -> &T {
            // SAFETY: the guard holds the lock, so no other thread has access to the value.
            unsafe { &*self.mutex.value.get() }
        }
    }

    impl<T> DerefMut for MutexGuard<'_, T> {
        fn deref_mut(&mut self) -> &mut T {
            // SAFETY: as in `deref`, and `&mut self` makes this the only access through the
            // guard.
            unsafe { &mut *self.mutex.value.get() }
        }
    }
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

/// Logs `out of memory` through the panic log handle and ends the process with 101: what the
/// heap does when it cannot grow.
pub(crate) fn out_of_memory() -> ! {
    let _ = debug_write(Handle(PANIC_LOG.load(Ordering::Relaxed)), "out of memory");
    exit(101)
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    let mut out = Truncating {
        buf: [0; 256],
        len: 0,
    };
    let _ = write!(out, "panic: {}", info.message());
    // Only whole characters were copied, so the prefix is valid UTF-8.
    let _ = debug_write(
        Handle(PANIC_LOG.load(Ordering::Relaxed)),
        core::str::from_utf8(&out.buf[..out.len]).unwrap_or("panic"),
    );
    exit(101)
}
