//! The system call handlers (numbers and errors from `sumi-abi`).

pub(crate) mod channel;
mod handle;
pub(crate) mod hw;
mod job;
mod log;
mod memory;
mod port;
mod power;
pub(crate) mod process;
mod stream;
pub(crate) mod thread;
mod wall_clock;

use core::fmt;

use sumi_abi::{
    Error, Handle, LOG_INFO, RANDOM_GET_MAX, SYS_CHANNEL_CREATE, SYS_CHANNEL_READ,
    SYS_CHANNEL_WRITE, SYS_CLOCK_GET, SYS_CPU_CURRENT, SYS_DEBUG_OPEN_PROCESS, SYS_DEBUG_WRITE,
    SYS_DMA_CREATE, SYS_DMA_PIN, SYS_DMA_UNPIN, SYS_EXIT, SYS_FRAMEBUFFER_CLAIM, SYS_FUTEX_WAIT,
    SYS_FUTEX_WAKE, SYS_HANDLE_CLOSE, SYS_HANDLE_DUPLICATE, SYS_HANDLE_INFO, SYS_IOPORT_CREATE,
    SYS_IOPORT_READ, SYS_IOPORT_WRITE, SYS_IRQ_ACK, SYS_IRQ_CREATE, SYS_JOB_CREATE, SYS_JOB_INFO,
    SYS_JOB_KILL, SYS_JOB_LIST, SYS_JOB_OPEN_PROCESS, SYS_JOB_SUSPEND, SYS_JOB_USAGE,
    SYS_LOG_PANIC_REPORT, SYS_LOG_READ, SYS_LOG_READER_CREATE, SYS_LOG_WRITE, SYS_MMIO_CREATE,
    SYS_PCI_CONFIG_READ, SYS_PCI_CONFIG_WRITE, SYS_PORT_CREATE, SYS_PORT_QUEUE, SYS_PORT_WAIT,
    SYS_PROCESS_INFO, SYS_PROCESS_KILL, SYS_PROCESS_READ_MEMORY, SYS_PROCESS_STATUS,
    SYS_QUOTA_CREATE, SYS_QUOTA_USED, SYS_RANDOM_GET, SYS_SET_FS_BASE, SYS_SPAWN,
    SYS_STREAM_CREATE, SYS_STREAM_INFO, SYS_STREAM_PEEK, SYS_STREAM_READ, SYS_STREAM_WRITE,
    SYS_SYSTEM_POWER, SYS_THREAD_CREATE, SYS_THREAD_EXIT, SYS_THREAD_SELF, SYS_THREAD_SET_PRIORITY,
    SYS_THREAD_STATUS, SYS_TIMER_CANCEL, SYS_TIMER_CREATE, SYS_TIMER_SET, SYS_VM_GIVE_BACK,
    SYS_VM_PROTECT, SYS_VM_UNMAP, SYS_VMO_CREATE, SYS_VMO_CREATE_CHARGED, SYS_VMO_CREATE_ON_TOUCH,
    SYS_VMO_FREEZE, SYS_VMO_MAP, SYS_VMO_MAP_RANGE, SYS_VMO_READ, SYS_VMO_SLICE, SYS_VMO_UNMAP,
    SYS_VMO_WRITE, SYS_WAIT_ASYNC, SYS_WAIT_ONE, SYS_WALL_CLOCK_GET, SYS_WALL_CLOCK_SET, SYS_YIELD,
};

use self::channel::{channel_create, channel_read, channel_write};
use self::handle::{handle_close, handle_duplicate, handle_info, wait_one};
use self::hw::{
    dma_create, dma_pin, dma_unpin, ioport_create, ioport_read, ioport_write, irq_ack, irq_create,
    mmio_create, pci_config_read, pci_config_write,
};
use self::job::{
    job_create, job_info, job_kill, job_list, job_open_process, job_suspend, job_usage,
    process_info,
};
use self::log::{log_panic_report, log_read, log_reader_create, log_write};
use self::memory::{
    framebuffer_claim, quota_create, quota_used, vm_give_back, vm_protect, vm_unmap, vmo_create,
    vmo_create_charged, vmo_create_on_touch, vmo_freeze, vmo_map, vmo_map_range, vmo_read,
    vmo_slice, vmo_unmap, vmo_write,
};
use self::port::{
    port_create, port_queue, port_wait, timer_cancel, timer_create, timer_set, wait_async,
};
use self::power::system_power;
use self::process::{
    debug_open_process, process_kill, process_read_memory, process_status, set_fs_base, spawn,
};
use self::stream::{stream_create, stream_info, stream_peek, stream_read, stream_write};
use self::thread::{
    futex_wait, futex_wake, thread_create, thread_self, thread_set_priority, thread_status,
};
use self::wall_clock::{wall_clock_get, wall_clock_set};
use crate::object::Object;
use crate::object::handle::HandleTable;
use crate::user::usercopy::{check_user_bounds, copy_to_user};
use crate::{random, sched, time};

/// Test-only system call (ktest builds): returns 1 if the system call body runs with
/// interrupts enabled, else 0.
#[cfg(feature = "ktest")]
pub const SYS_TEST_IRQ_ENABLED: u64 = 0xFFFF_0001;

/// Runs system call `nr` with `args` (rdi, rsi, rdx, r10, r8, r9) and returns the value for
/// RAX: ≥ 0 on success, a negative [`Error`] otherwise. Called with interrupts enabled.
pub fn dispatch(nr: u64, args: [u64; 6]) -> i64 {
    // For `settle_miss`, below: whether a give-back took pages out during this call.
    #[cfg(feature = "ktest")]
    let give_backs = crate::mm::vmm::give_backs();
    let result = match nr {
        SYS_DEBUG_WRITE => debug_write(args[0], args[1], args[2]),
        SYS_HANDLE_CLOSE => handle_close(args[0]),
        SYS_HANDLE_DUPLICATE => handle_duplicate(args[0], args[1]),
        SYS_HANDLE_INFO => handle_info(args[0], args[1]),
        SYS_CHANNEL_CREATE => channel_create(args[0]),
        SYS_CHANNEL_WRITE => channel_write(args[0], args[1], args[2], args[3], args[4]),
        SYS_CHANNEL_READ => channel_read(args),
        SYS_WAIT_ONE => wait_one(args[0], args[1], args[2]),
        // 10..=13 were the wait-set calls: retired, `BadSyscall` like any unknown number.
        SYS_VMO_CREATE => vmo_create(args[0]),
        SYS_VMO_CREATE_ON_TOUCH => vmo_create_on_touch(args[0]),
        SYS_VMO_WRITE => vmo_write(args[0], args[1], args[2], args[3]),
        SYS_VMO_READ => vmo_read(args[0], args[1], args[2], args[3]),
        SYS_VMO_MAP => vmo_map(args[0], args[1], args[2]),
        SYS_VMO_UNMAP => vmo_unmap(args[0]),
        SYS_VM_GIVE_BACK => vm_give_back(args[0], args[1]),
        SYS_VMO_SLICE => vmo_slice(args[0], args[1], args[2]),
        SYS_VMO_MAP_RANGE => vmo_map_range(args[0], args[1], args[2], args[3], args[4]),
        SYS_VM_UNMAP => vm_unmap(args[0], args[1]),
        SYS_VM_PROTECT => vm_protect(args[0], args[1]),
        SYS_VMO_FREEZE => vmo_freeze(args[0], args[1], args[2]),
        sumi_abi::SYS_PROCESS_IMAGE => job::process_image(args[0], args[1]),
        SYS_SPAWN => spawn(args[0]),
        SYS_PROCESS_STATUS => process_status(args[0], args[1]),
        SYS_PROCESS_KILL => process_kill(args[0]),
        SYS_JOB_CREATE => job_create(args[0], args[1], args[2]),
        SYS_JOB_LIST => job_list(args[0], args[1], args[2]),
        SYS_JOB_KILL => job_kill(args[0]),
        SYS_JOB_SUSPEND => job_suspend(args[0]),
        SYS_JOB_OPEN_PROCESS => job_open_process(args[0], args[1]),
        SYS_PROCESS_READ_MEMORY => process_read_memory(args[0], args[1], args[2], args[3]),
        SYS_DEBUG_OPEN_PROCESS => debug_open_process(args[0], args[1]),
        SYS_EXIT => sched::exit_process(args[0] as i64),
        SYS_YIELD => {
            sched::yield_now();
            Ok(0)
        }
        SYS_SET_FS_BASE => set_fs_base(args[0]),
        SYS_CLOCK_GET => Ok(clock_get()),
        SYS_CPU_CURRENT => Ok(cpu_current()),
        SYS_PORT_CREATE => port_create(),
        SYS_PORT_WAIT => port_wait(args[0], args[1], args[2]),
        SYS_PORT_QUEUE => port_queue(args[0], args[1]),
        SYS_WAIT_ASYNC => wait_async(args[0], args[1], args[2], args[3]),
        SYS_TIMER_CREATE => timer_create(),
        SYS_TIMER_SET => timer_set(args[0], args[1]),
        SYS_TIMER_CANCEL => timer_cancel(args[0]),
        SYS_IRQ_CREATE => irq_create(args[0], args[1], args[2], args[3]),
        SYS_IRQ_ACK => irq_ack(args[0]),
        SYS_IOPORT_CREATE => ioport_create(args[0], args[1], args[2]),
        SYS_IOPORT_READ => ioport_read(args[0], args[1], args[2]),
        SYS_IOPORT_WRITE => ioport_write(args[0], args[1], args[2], args[3]),
        SYS_MMIO_CREATE => mmio_create(args[0], args[1], args[2]),
        SYS_PCI_CONFIG_READ => pci_config_read(args[0], args[1], args[2], args[3]),
        SYS_PCI_CONFIG_WRITE => pci_config_write(args[0], args[1], args[2], args[3], args[4]),
        SYS_DMA_CREATE => dma_create(args[0], args[1]),
        SYS_DMA_PIN => dma_pin(args[0], args[1], args[2], args[3]),
        SYS_DMA_UNPIN => dma_unpin(args[0], args[1]),
        SYS_QUOTA_CREATE => quota_create(args[0]),
        SYS_QUOTA_USED => quota_used(args[0]),
        SYS_VMO_CREATE_CHARGED => vmo_create_charged(args[0], args[1]),
        SYS_JOB_USAGE => job_usage(args[0], args[1]),
        SYS_JOB_INFO => job_info(args[0], args[1]),
        SYS_PROCESS_INFO => process_info(args[0], args[1], args[2]),
        SYS_THREAD_CREATE => thread_create(args[0], args[1], args[2]),
        SYS_THREAD_EXIT => sched::exit(args[0] as i64),
        SYS_THREAD_SELF => thread_self(),
        SYS_THREAD_STATUS => thread_status(args[0], args[1]),
        SYS_THREAD_SET_PRIORITY => thread_set_priority(args[0], args[1]),
        SYS_FUTEX_WAIT => futex_wait(args[0], args[1], args[2]),
        SYS_FUTEX_WAKE => futex_wake(args[0], args[1]),
        SYS_LOG_WRITE => log_write(args[0], args[1], args[2], args[3]),
        SYS_LOG_READER_CREATE => log_reader_create(args[0]),
        SYS_LOG_READ => log_read(args[0], args[1], args[2]),
        SYS_LOG_PANIC_REPORT => log_panic_report(args[0], args[1], args[2]),
        SYS_FRAMEBUFFER_CLAIM => framebuffer_claim(args[0], args[1]),
        SYS_STREAM_CREATE => stream_create(args[0], args[1]),
        SYS_STREAM_WRITE => stream_write(args[0], args[1], args[2]),
        SYS_STREAM_READ => stream_read(args[0], args[1], args[2]),
        SYS_STREAM_PEEK => stream_peek(args[0], args[1], args[2]),
        SYS_STREAM_INFO => stream_info(args[0], args[1]),
        SYS_RANDOM_GET => random_get(args[0], args[1]),
        SYS_SYSTEM_POWER => system_power(args[0], args[1]),
        SYS_WALL_CLOCK_GET => wall_clock_get(),
        SYS_WALL_CLOCK_SET => wall_clock_set(args[0], args[1]),
        #[cfg(feature = "ktest")]
        SYS_TEST_IRQ_ENABLED => Ok(crate::arch::interrupts::are_enabled() as u64),
        _ => Err(Error::BadSyscall),
    };
    // A copy of the call that faulted where it could not fill a page: was a fill missing?
    #[cfg(feature = "ktest")]
    crate::user::usercopy::settle_miss(nr, give_backs);
    result_to_rax(result)
}

/// The value for RAX of a system call's `result`: the value itself on success, the negative
/// [`Error`] otherwise.
///
/// Every success value stays below 2^63, so it reads as a non-negative `i64` and never as an
/// error. They are: at most DEBUG_WRITE_MAX; a stream read's or write's count (at most the
/// `len` asked for, a user range's length); a handle value, whose bit 63 is always clear
/// (`Handle`: 16 bits of slot and 47 of generation, invariant H8); a signal set, interrupt
/// count, I/O port or PCI configuration value, or a count of pinned pages; a user address
/// below USER_TOP; a pid; a count of processes, of threads woken or of pages a quota holds;
/// nanoseconds since boot (below 2^63 for 292 years); the wall time (held at `i64::MAX`,
/// `authority::wall_clock`); or 0. A quota's count includes the pages
/// reserved for objects still being made, before their frames are charged
/// (`Quota::reserve`); each such object is at most as large as the root job's frame limit
/// (`MemoryObject::create_charged`), and a thread makes one at a time, so the count stays far
/// below 2^63.
pub(crate) fn result_to_rax(result: Result<u64, Error>) -> i64 {
    match result {
        Ok(value) => value as i64,
        Err(e) => e as i64,
    }
}

/// `clock_get()`: nanoseconds since boot on the monotonic clock that wait deadlines use. It
/// acts on the caller alone and needs no handle: reading the time grants nothing.
fn clock_get() -> u64 {
    time::nanos_since_boot()
}

/// `random_get(buf, len)`: `len` bytes from the kernel's generator written to `buf`; returns
/// `len`. Needs no handle: random bytes grant nothing. `Invalid` past `RANDOM_GET_MAX`, then
/// `Fault` if the range leaves user space or a page is not writable. The generator fills a
/// buffer on this stack under its lock (constant work, L7), and the copy to user memory runs
/// after the lock is let go, with interrupts on. The buffer is wiped after the copy, whether it
/// faulted or not (X10).
fn random_get(buf: u64, len: u64) -> Result<u64, Error> {
    if len > RANDOM_GET_MAX as u64 {
        return Err(Error::Invalid);
    }
    check_user_bounds(buf, len)?;
    let mut bytes = [0u8; RANDOM_GET_MAX];
    let bytes = &mut bytes[..len as usize];
    random::fill(bytes);
    let copied = copy_to_user(buf, bytes);
    random::wipe(bytes);
    copied.map(|()| len)
}

/// `cpu_current()`: the index of the core the caller runs on (possibly stale as soon as it
/// returns: the thread may move). Acts on the caller alone and needs no handle.
fn cpu_current() -> u64 {
    // With interrupts off, so the thread does not move between finding its core and reading it.
    u64::from(crate::arch::interrupts::without_interrupts(
        crate::arch::percpu::index,
    ))
}

/// A handle value from a register. Every `u64` is taken: a value that names no slot, or
/// carries a generation no slot has (bit 63 set, for one), is `BadHandle` at lookup.
pub(crate) fn handle_arg(value: u64) -> Result<Handle, Error> {
    Ok(Handle(value))
}

/// The object `h` names in `table`, as picked by `kind`, if `h` holds all of `required`:
/// `BadHandle` for no such handle, `WrongType` if `kind` does not accept the object, then
/// `AccessDenied` if a right is missing. The type is checked before the rights, so using a
/// handle for the wrong kind of call is always `WrongType`.
fn lookup<T>(
    table: &HandleTable,
    h: Handle,
    required: u32,
    kind: impl FnOnce(Object) -> Option<T>,
) -> Result<T, Error> {
    // A clone; if it is dropped here (wrong type), the table still holds the object.
    let (object, have) = table.get(h, 0)?;
    let object = kind(object).ok_or(Error::WrongType)?;
    if have & required != required {
        return Err(Error::AccessDenied);
    }
    Ok(object)
}

/// `debug_write(h, ptr, len)`: `log_write(h, LOG_INFO, ptr, len)` (see [`log::log_write`]).
fn debug_write(h: u64, ptr: u64, len: u64) -> Result<u64, Error> {
    log_write(h, u64::from(LOG_INFO), ptr, len)
}

/// Displays user bytes as text that cannot break out of its log line, nor be read as something
/// else than it is: each invalid UTF-8 sequence becomes U+FFFD; C0 control characters
/// (including `\n`, `\r` and ESC) and DEL are shown as `\xNN`, a backslash as `\\` (so an
/// escape the text spells out is told from one the kernel wrote); C1 control characters, the
/// line and paragraph separators (Zl, Zp) and the format characters (Cf: the bidi overrides and
/// isolates, zero-width characters and the like) as `\u{N}` (hex). So user text can neither
/// start a line of its own (forging a kernel message), nor reorder or hide what is drawn, nor
/// send escape sequences to a terminal.
pub(crate) struct Sanitized<'a>(pub(crate) &'a [u8]);

/// The format characters (Unicode general category Cf, Unicode 16), as inclusive ranges in
/// order: shown escaped by [`Sanitized`].
const FORMAT_CHARS: [(u32, u32); 21] = [
    (0x00AD, 0x00AD),
    (0x0600, 0x0605),
    (0x061C, 0x061C),
    (0x06DD, 0x06DD),
    (0x070F, 0x070F),
    (0x0890, 0x0891),
    (0x08E2, 0x08E2),
    (0x180E, 0x180E),
    (0x200B, 0x200F),
    (0x202A, 0x202E),
    (0x2060, 0x2064),
    (0x2066, 0x206F),
    (0xFEFF, 0xFEFF),
    (0xFFF9, 0xFFFB),
    (0x110BD, 0x110BD),
    (0x110CD, 0x110CD),
    (0x13430, 0x1343F),
    (0x1BCA0, 0x1BCA3),
    (0x1D173, 0x1D17A),
    (0xE0001, 0xE0001),
    (0xE0020, 0xE007F),
];

/// Whether [`Sanitized`] shows `c` as `\u{N}`: a C1 control, a line or paragraph separator
/// (U+2028, U+2029: categories Zl and Zp), or a format character ([`FORMAT_CHARS`]).
fn escaped_as_code(c: char) -> bool {
    let c = u32::from(c);
    (0x80..=0x9F).contains(&c)
        || c == 0x2028
        || c == 0x2029
        || FORMAT_CHARS
            .iter()
            .any(|&(first, last)| (first..=last).contains(&c))
}

impl fmt::Display for Sanitized<'_> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        for chunk in self.0.utf8_chunks() {
            let valid = chunk.valid();
            // Write runs of ordinary characters whole; escape the others.
            let mut run = 0;
            for (i, c) in valid.char_indices() {
                let escape = match c {
                    '\\' => true,
                    '\0'..='\x1f' | '\x7f' => true,
                    c => escaped_as_code(c),
                };
                if escape {
                    f.write_str(&valid[run..i])?;
                    match c {
                        '\\' => f.write_str("\\\\")?,
                        '\0'..='\x1f' | '\x7f' => write!(f, "\\x{:02x}", u32::from(c))?,
                        c => write!(f, "\\u{{{:x}}}", u32::from(c))?,
                    }
                    run = i + c.len_utf8();
                }
            }
            f.write_str(&valid[run..])?;
            if !chunk.invalid().is_empty() {
                f.write_str("\u{FFFD}")?;
            }
        }
        Ok(())
    }
}

#[cfg(feature = "ktest")]
mod tests {
    use alloc::string::ToString;

    use super::*;
    use crate::ktest::ktest;

    ktest!(syscall_errors, {
        assert_eq!(dispatch(0, [0; 6]), Error::BadSyscall as i64);
        assert_eq!(dispatch(999, [0; 6]), Error::BadSyscall as i64);
        // The wait-set calls are retired.
        for nr in 10..=13 {
            assert_eq!(dispatch(nr, [1, 0, 0, 0, 0, 0]), Error::BadSyscall as i64);
        }
        // A kernel thread has no process, so no handles: every handle is bad, and
        // `port_create`, `timer_create`, `quota_create`, `thread_create` and `thread_self` have
        // no table to put one in.
        // (The argument checks behind a valid handle are covered by the user-mode tests.)
        for nr in [
            SYS_DEBUG_WRITE,
            SYS_HANDLE_CLOSE,
            SYS_HANDLE_DUPLICATE,
            SYS_CHANNEL_WRITE,
            SYS_CHANNEL_READ,
            SYS_WAIT_ONE,
            SYS_PORT_CREATE,
            SYS_PORT_WAIT,
            SYS_PORT_QUEUE,
            SYS_WAIT_ASYNC,
            SYS_TIMER_CREATE,
            SYS_TIMER_SET,
            SYS_TIMER_CANCEL,
            SYS_IRQ_CREATE,
            SYS_IRQ_ACK,
            SYS_IOPORT_CREATE,
            SYS_IOPORT_READ,
            SYS_IOPORT_WRITE,
            SYS_MMIO_CREATE,
            SYS_PCI_CONFIG_READ,
            SYS_PCI_CONFIG_WRITE,
            SYS_DMA_CREATE,
            SYS_DMA_PIN,
            SYS_DMA_UNPIN,
            SYS_QUOTA_CREATE,
            SYS_QUOTA_USED,
            SYS_VMO_CREATE_CHARGED,
            SYS_VMO_CREATE,
            SYS_VMO_CREATE_ON_TOUCH,
            SYS_VMO_WRITE,
            SYS_VMO_READ,
            SYS_VMO_MAP,
            SYS_VMO_SLICE,
            SYS_VMO_MAP_RANGE,
            SYS_VMO_FREEZE,
            SYS_PROCESS_STATUS,
            SYS_PROCESS_KILL,
            SYS_JOB_CREATE,
            SYS_JOB_LIST,
            SYS_JOB_KILL,
            SYS_JOB_SUSPEND,
            SYS_JOB_OPEN_PROCESS,
            SYS_JOB_USAGE,
            SYS_JOB_INFO,
            SYS_PROCESS_INFO,
            SYS_PROCESS_READ_MEMORY,
            SYS_DEBUG_OPEN_PROCESS,
            SYS_THREAD_CREATE,
            SYS_THREAD_SELF,
            SYS_THREAD_STATUS,
            SYS_THREAD_SET_PRIORITY,
            SYS_LOG_WRITE,
            SYS_LOG_READER_CREATE,
            SYS_LOG_READ,
            SYS_LOG_PANIC_REPORT,
            SYS_FRAMEBUFFER_CLAIM,
            SYS_STREAM_WRITE,
            SYS_STREAM_READ,
            SYS_STREAM_PEEK,
            SYS_STREAM_INFO,
            SYS_HANDLE_INFO,
            SYS_SYSTEM_POWER,
            SYS_WALL_CLOCK_SET,
            sumi_abi::SYS_PROCESS_IMAGE,
        ] {
            assert_eq!(
                dispatch(nr, [1, 0x40_0000, 1, 0, 0, 0]),
                Error::BadHandle as i64,
                "call {nr}"
            );
        }
        // `channel_create` takes no handle; a kernel thread has no memory to write them to.
        assert_eq!(
            dispatch(SYS_CHANNEL_CREATE, [0x40_0000, 0, 0, 0, 0, 0]),
            Error::Fault as i64
        );
        // `stream_create` takes no handle: its flags first (only `STREAM_ONE_WAY` is a
        // flag), then a kernel thread has no memory to write the ends' handles to.
        assert_eq!(
            dispatch(SYS_STREAM_CREATE, [2, 0x40_0000, 0, 0, 0, 0]),
            Error::Invalid as i64
        );
        for flags in [0, sumi_abi::STREAM_ONE_WAY] {
            assert_eq!(
                dispatch(SYS_STREAM_CREATE, [flags, 0x40_0000, 0, 0, 0, 0]),
                Error::Fault as i64
            );
        }
        // `spawn` reads its arguments first; a kernel thread has no memory to read them from.
        assert_eq!(
            dispatch(SYS_SPAWN, [0x40_0000, 0, 0, 0, 0, 0]),
            Error::Fault as i64
        );
        // `vm_give_back` takes no handle; a kernel thread has no address space to give
        // pages back from.
        assert_eq!(
            dispatch(SYS_VM_GIVE_BACK, [0x40_0000, 4096, 0, 0, 0, 0]),
            Error::Invalid as i64
        );
        // Nor do `vm_unmap` and `vm_protect`: a kernel thread has no mapping to cut or
        // protect.
        for nr in [SYS_VM_UNMAP, SYS_VM_PROTECT] {
            assert_eq!(
                dispatch(nr, [0x40_0000, 4096, 0, 0, 0, 0]),
                Error::Invalid as i64,
                "call {nr}"
            );
        }
        // The futex calls take no handle; a kernel thread has no user memory.
        assert_eq!(
            dispatch(SYS_FUTEX_WAIT, [0x40_0000, 0, 0, 0, 0, 0]),
            Error::Fault as i64
        );
        assert_eq!(
            dispatch(SYS_FUTEX_WAKE, [0x40_0000, 1, 0, 0, 0, 0]),
            Error::Fault as i64
        );
        // `vmo_unmap` takes no handle; a kernel thread has no mapping to remove.
        assert_eq!(
            dispatch(SYS_VMO_UNMAP, [0x1000_0000, 0, 0, 0, 0, 0]),
            Error::Invalid as i64
        );
        // The clock needs no handle: it runs, and never goes backwards.
        let a = dispatch(SYS_CLOCK_GET, [0; 6]);
        let b = dispatch(SYS_CLOCK_GET, [0; 6]);
        assert!(a > 0 && b >= a, "clock_get gave {a} then {b}");
        // `random_get` takes no handle: its length first, then a kernel thread has no memory
        // to write the bytes to.
        assert_eq!(
            dispatch(SYS_RANDOM_GET, [0x40_0000, 257, 0, 0, 0, 0]),
            Error::Invalid as i64
        );
        assert_eq!(
            dispatch(SYS_RANDOM_GET, [0x40_0000, 256, 0, 0, 0, 0]),
            Error::Fault as i64
        );
        assert_eq!(
            dispatch(SYS_RANDOM_GET, [u64::MAX - 8, 16, 0, 0, 0, 0]),
            Error::Fault as i64
        );
        assert_eq!(dispatch(SYS_RANDOM_GET, [0, 0, 0, 0, 0, 0]), 0);
        // Nor does the core index: it names a core that is up.
        let cpu = dispatch(SYS_CPU_CURRENT, [0; 6]);
        assert!(
            (0..i64::from(crate::arch::smp::cores())).contains(&cpu),
            "cpu_current gave {cpu}"
        );
        // A handle value whose slot bits are 0 (here `1 << 32`: generation 65 536, slot bits
        // 0) names no slot, so it is bad whatever the process.
        assert_eq!(
            dispatch(SYS_DEBUG_WRITE, [1 << 32, 0x40_0000, 1, 0, 0, 0]),
            Error::BadHandle as i64
        );
    });

    ktest!(sanitized_replaces_invalid_utf8, {
        assert_eq!(Sanitized(b"ok").to_string(), "ok");
        assert_eq!(
            Sanitized(b"a\xffb\xe2\x82").to_string(),
            "a\u{FFFD}b\u{FFFD}"
        );
    });

    ktest!(sanitized_escapes_control_characters, {
        assert_eq!(Sanitized(b"x\nkmain fake").to_string(), "x\\x0akmain fake");
        assert_eq!(
            Sanitized(b"\0\t\r\x1b[31mred\x7f").to_string(),
            "\\x00\\x09\\x0d\\x1b[31mred\\x7f"
        );
        // C1 controls (here U+009B, the 8-bit CSI) are escaped too; other text is kept.
        assert_eq!(
            Sanitized("\u{9b}31m é ✓".as_bytes()).to_string(),
            "\\u{9b}31m é ✓"
        );
    });

    ktest!(sanitized_escapes_backslash_and_format_characters, {
        // A backslash is doubled, so text cannot spell out an escape the kernel would write.
        assert_eq!(Sanitized(b"a\\x0ab").to_string(), "a\\\\x0ab");
        // Line and paragraph separators (Zl, Zp) and format characters (Cf): bidi overrides
        // and isolates, zero-width characters, the soft hyphen, the byte-order mark, tags.
        for (c, shown) in [
            ('\u{2028}', "\\u{2028}"),
            ('\u{2029}', "\\u{2029}"),
            ('\u{202e}', "\\u{202e}"),
            ('\u{202a}', "\\u{202a}"),
            ('\u{2066}', "\\u{2066}"),
            ('\u{200b}', "\\u{200b}"),
            ('\u{200f}', "\\u{200f}"),
            ('\u{ad}', "\\u{ad}"),
            ('\u{feff}', "\\u{feff}"),
            ('\u{61c}', "\\u{61c}"),
            ('\u{e0041}', "\\u{e0041}"),
            ('\u{1d173}', "\\u{1d173}"),
        ] {
            let mut buf = [0u8; 4];
            let text = alloc::format!("x{}y", c.encode_utf8(&mut buf));
            assert_eq!(
                Sanitized(text.as_bytes()).to_string(),
                alloc::format!("x{shown}y"),
                "{c:?}"
            );
        }
        // Their neighbours are ordinary characters, kept.
        for c in [
            '\u{2027}',
            '\u{202f}',
            '\u{2065}',
            '\u{fefe}',
            '\u{e0080}',
            'é',
        ] {
            let text = alloc::format!("{c}");
            assert_eq!(Sanitized(text.as_bytes()).to_string(), text, "{c:?}");
        }
        assert!(FORMAT_CHARS.windows(2).all(|w| w[0].1 < w[1].0), "in order");
    });
}
