//! The Sumi userspace runtime: the `_start` entry point, system call wrappers and the panic
//! handler.
//!
//! A program links this crate, is `#![no_std]` + `#![no_main]`, and defines
//! `#[unsafe(no_mangle)] fn main() -> i64`; its return value becomes the exit code. Programs are
//! linked with `user.ld` (xtask passes it), non-PIE.
#![no_std]

use core::arch::{asm, naked_asm};
use core::fmt::{self, Write};

pub use sumi_abi::{
    Error, Handle, MAP_EXEC, MAP_WRITE, MsgInfo, SIG_EXITED, SIG_PEER_CLOSED, SIG_READABLE,
    SIG_WRITABLE, Stamp, WAIT_FOREVER, WaitResult, rights,
};
use sumi_abi::{
    SYS_CHANNEL_CREATE, SYS_CHANNEL_READ, SYS_CHANNEL_WRITE, SYS_DEBUG_WRITE, SYS_EXIT,
    SYS_HANDLE_CLOSE, SYS_HANDLE_DUPLICATE, SYS_VMO_CREATE, SYS_VMO_MAP, SYS_VMO_READ,
    SYS_VMO_UNMAP, SYS_VMO_WRITE, SYS_WAIT_ONE, SYS_WAITSET_ADD, SYS_WAITSET_CREATE,
    SYS_WAITSET_REMOVE, SYS_WAITSET_WAIT, SYS_YIELD,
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

/// The debug-log handle every program started by the kernel gets, with `WRITE`, `DUPLICATE`
/// and `TRANSFER`.
pub const DEBUG_LOG: Handle = Handle(1);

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

/// The raw `debug_write(h, ptr, len)` system call, with any arguments (the kernel checks
/// them): returns `len`, or a negative [`Error`] code.
pub fn debug_write_raw(h: Handle, ptr: u64, len: u64) -> i64 {
    syscall3(SYS_DEBUG_WRITE, h.0 as u64, ptr, len)
}

/// Removes `h` from this process's handle table.
pub fn handle_close(h: Handle) -> Result<(), Error> {
    check(syscall3(SYS_HANDLE_CLOSE, h.0 as u64, 0, 0)).map(|_| ())
}

/// A new handle to the object of `h`, with `rights` (a subset of the rights of `h`).
pub fn handle_duplicate(h: Handle, rights: u32) -> Result<Handle, Error> {
    let new = check(syscall3(SYS_HANDLE_DUPLICATE, h.0 as u64, rights as u64, 0))?;
    u32::try_from(new).map(Handle).map_err(|_| Error::Invalid)
}

/// Creates a channel; returns the handles of its two ends.
pub fn channel_create() -> Result<(Handle, Handle), Error> {
    let mut out = [0u32; 2];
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
    syscall6(
        SYS_CHANNEL_WRITE,
        [h.0 as u64, bytes, len, handles, nhandles, 0],
    )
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
        [h.0 as u64, buf, buf_len, handles, handles_cap, info],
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

/// Blocks until the object of `h` asserts any of `signals`, or `timeout_ns` nanoseconds have
/// passed (`TimedOut`; 0 checks once, [`WAIT_FOREVER`] never times out). Returns the signals
/// the object asserts.
pub fn wait_one(h: Handle, signals: u32, timeout_ns: u64) -> Result<u32, Error> {
    let observed = check(wait_one_raw(h, signals as u64, timeout_ns))?;
    Ok(observed as u32)
}

/// The raw `wait_one(h, signals, timeout_ns)` system call, with any arguments: returns the
/// signals or a negative [`Error`] code.
pub fn wait_one_raw(h: Handle, signals: u64, timeout_ns: u64) -> i64 {
    // Not `readonly` (as `syscall3` is): other processes run while this one blocks.
    syscall6(SYS_WAIT_ONE, [h.0 as u64, signals, timeout_ns, 0, 0, 0])
}

/// Creates an empty wait set; returns its handle.
pub fn waitset_create() -> Result<Handle, Error> {
    let h = check(syscall6(SYS_WAITSET_CREATE, [0; 6]))?;
    u32::try_from(h).map(Handle).map_err(|_| Error::Invalid)
}

/// Adds an entry to the wait set `ws`: ready while the object of `h` asserts any of
/// `signals`, reported as `key`. The entry leaves the set by itself once the object is gone.
pub fn waitset_add(ws: Handle, h: Handle, signals: u32, key: u64) -> Result<(), Error> {
    check(waitset_add_raw(ws, h, signals as u64, key)).map(|_| ())
}

/// The raw `waitset_add(ws, h, signals, key)` system call: returns 0 or a negative [`Error`]
/// code.
pub fn waitset_add_raw(ws: Handle, h: Handle, signals: u64, key: u64) -> i64 {
    syscall6(
        SYS_WAITSET_ADD,
        [ws.0 as u64, h.0 as u64, signals, key, 0, 0],
    )
}

/// Removes the entry with `key` from the wait set `ws`.
pub fn waitset_remove(ws: Handle, key: u64) -> Result<(), Error> {
    check(syscall6(SYS_WAITSET_REMOVE, [ws.0 as u64, key, 0, 0, 0, 0])).map(|_| ())
}

/// Blocks until an entry of the wait set `ws` is ready, or `timeout_ns` nanoseconds have
/// passed (as for [`wait_one`]); returns the entry's key and its object's signals.
pub fn waitset_wait(ws: Handle, timeout_ns: u64) -> Result<WaitResult, Error> {
    let mut out = WaitResult::default();
    check(waitset_wait_raw(
        ws,
        &mut out as *mut WaitResult as u64,
        timeout_ns,
    ))?;
    Ok(out)
}

/// The raw `waitset_wait(ws, out, timeout_ns)` system call, with any arguments: returns 0 or
/// a negative [`Error`] code.
pub fn waitset_wait_raw(ws: Handle, out: u64, timeout_ns: u64) -> i64 {
    syscall6(SYS_WAITSET_WAIT, [ws.0 as u64, out, timeout_ns, 0, 0, 0])
}

/// Creates a memory object of `size` bytes (rounded up to 4096), zeroed; returns its handle.
pub fn vmo_create(size: u64) -> Result<Handle, Error> {
    let h = check(syscall6(SYS_VMO_CREATE, [size, 0, 0, 0, 0, 0]))?;
    u32::try_from(h).map(Handle).map_err(|_| Error::Invalid)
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
    syscall6(SYS_VMO_WRITE, [h.0 as u64, offset, ptr, len, 0, 0])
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
    syscall6(SYS_VMO_READ, [h.0 as u64, offset, ptr, len, 0, 0])
}

/// Maps the whole memory object `h` at `addr` (page aligned), readable, plus writable for
/// [`MAP_WRITE`] or executable for [`MAP_EXEC`]; returns `addr`.
pub fn vmo_map(h: Handle, addr: u64, flags: u64) -> Result<u64, Error> {
    check(syscall6(SYS_VMO_MAP, [h.0 as u64, addr, flags, 0, 0, 0]))
}

/// Removes the memory-object mapping that starts at `addr`.
pub fn vmo_unmap(addr: u64) -> Result<(), Error> {
    check(syscall6(SYS_VMO_UNMAP, [addr, 0, 0, 0, 0, 0])).map(|_| ())
}

/// Ends the process with `code`.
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

/// Formats into a fixed buffer (no allocator), dropping whatever does not fit.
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

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    let mut out = Truncating {
        buf: [0; 256],
        len: 0,
    };
    let _ = write!(out, "panic: {}", info.message());
    // Only whole characters were copied, so the prefix is valid UTF-8.
    let _ = debug_write(
        DEBUG_LOG,
        core::str::from_utf8(&out.buf[..out.len]).unwrap_or("panic"),
    );
    exit(101)
}
