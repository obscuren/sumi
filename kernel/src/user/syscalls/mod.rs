//! The system call handlers (numbers and errors from `sumi-abi`).

pub(crate) mod channel;
mod handle;
pub(crate) mod hw;
mod job;
mod memory;
mod port;
pub(crate) mod process;
pub(crate) mod thread;

use core::fmt;

use sumi_abi::{
    DEBUG_WRITE_MAX, Error, Handle, SYS_CHANNEL_CREATE, SYS_CHANNEL_READ, SYS_CHANNEL_WRITE,
    SYS_CLOCK_GET, SYS_CPU_CURRENT, SYS_DEBUG_OPEN_PROCESS, SYS_DEBUG_WRITE, SYS_DMA_CREATE,
    SYS_DMA_PIN, SYS_DMA_UNPIN, SYS_EXIT, SYS_FUTEX_WAIT, SYS_FUTEX_WAKE, SYS_HANDLE_CLOSE,
    SYS_HANDLE_DUPLICATE, SYS_IOPORT_CREATE, SYS_IOPORT_READ, SYS_IOPORT_WRITE, SYS_IRQ_ACK,
    SYS_IRQ_CREATE, SYS_JOB_CREATE, SYS_JOB_INFO, SYS_JOB_KILL, SYS_JOB_LIST, SYS_JOB_OPEN_PROCESS,
    SYS_JOB_USAGE, SYS_MMIO_CREATE, SYS_PCI_CONFIG_READ, SYS_PCI_CONFIG_WRITE, SYS_PORT_CREATE,
    SYS_PORT_QUEUE, SYS_PORT_WAIT, SYS_PROCESS_KILL, SYS_PROCESS_READ_MEMORY, SYS_PROCESS_STATUS,
    SYS_QUOTA_CREATE, SYS_QUOTA_USED, SYS_SET_FS_BASE, SYS_SPAWN, SYS_THREAD_CREATE,
    SYS_THREAD_EXIT, SYS_THREAD_SELF, SYS_THREAD_SET_PRIORITY, SYS_THREAD_STATUS, SYS_TIMER_CANCEL,
    SYS_TIMER_CREATE, SYS_TIMER_SET, SYS_VMO_CREATE, SYS_VMO_CREATE_CHARGED, SYS_VMO_MAP,
    SYS_VMO_READ, SYS_VMO_UNMAP, SYS_VMO_WRITE, SYS_WAIT_ASYNC, SYS_WAIT_ONE, SYS_YIELD, rights,
};

use self::channel::{channel_create, channel_read, channel_write};
use self::handle::{handle_close, handle_duplicate, wait_one};
use self::hw::{
    dma_create, dma_pin, dma_unpin, ioport_create, ioport_read, ioport_write, irq_ack, irq_create,
    mmio_create, pci_config_read, pci_config_write,
};
use self::job::{job_create, job_info, job_kill, job_list, job_open_process, job_usage};
use self::memory::{
    quota_create, quota_used, vmo_create, vmo_create_charged, vmo_map, vmo_read, vmo_unmap,
    vmo_write,
};
use self::port::{
    port_create, port_queue, port_wait, timer_cancel, timer_create, timer_set, wait_async,
};
use self::process::{
    debug_open_process, process_kill, process_read_memory, process_status, set_fs_base, spawn,
};
use self::thread::{
    futex_wait, futex_wake, thread_create, thread_self, thread_set_priority, thread_status,
};
use super::usercopy::{check_user_bounds, copy_from_user};
use crate::klog::{self, Level};
use crate::object::Object;
use crate::object::handle::HandleTable;
use crate::{sched, time};

/// Test-only system call (ktest builds): returns 1 if the system call body runs with
/// interrupts enabled, else 0.
#[cfg(feature = "ktest")]
pub const SYS_TEST_IRQ_ENABLED: u64 = 0xFFFF_0001;

/// Runs system call `nr` with `args` (rdi, rsi, rdx, r10, r8, r9) and returns the value for
/// RAX: ≥ 0 on success, a negative [`Error`] otherwise. Called with interrupts enabled.
pub fn dispatch(nr: u64, args: [u64; 6]) -> i64 {
    let result = match nr {
        SYS_DEBUG_WRITE => debug_write(args[0], args[1], args[2]),
        SYS_HANDLE_CLOSE => handle_close(args[0]),
        SYS_HANDLE_DUPLICATE => handle_duplicate(args[0], args[1]),
        SYS_CHANNEL_CREATE => channel_create(args[0]),
        SYS_CHANNEL_WRITE => channel_write(args[0], args[1], args[2], args[3], args[4]),
        SYS_CHANNEL_READ => channel_read(args),
        SYS_WAIT_ONE => wait_one(args[0], args[1], args[2]),
        // 10..=13 were the wait-set calls: retired, `BadSyscall` like any unknown number.
        SYS_VMO_CREATE => vmo_create(args[0]),
        SYS_VMO_WRITE => vmo_write(args[0], args[1], args[2], args[3]),
        SYS_VMO_READ => vmo_read(args[0], args[1], args[2], args[3]),
        SYS_VMO_MAP => vmo_map(args[0], args[1], args[2]),
        SYS_VMO_UNMAP => vmo_unmap(args[0]),
        SYS_SPAWN => spawn(args[0]),
        SYS_PROCESS_STATUS => process_status(args[0], args[1]),
        SYS_PROCESS_KILL => process_kill(args[0]),
        SYS_JOB_CREATE => job_create(args[0], args[1], args[2]),
        SYS_JOB_LIST => job_list(args[0], args[1], args[2]),
        SYS_JOB_KILL => job_kill(args[0]),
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
        SYS_THREAD_CREATE => thread_create(args[0], args[1], args[2]),
        SYS_THREAD_EXIT => sched::exit(args[0] as i64),
        SYS_THREAD_SELF => thread_self(),
        SYS_THREAD_STATUS => thread_status(args[0], args[1]),
        SYS_THREAD_SET_PRIORITY => thread_set_priority(args[0], args[1]),
        SYS_FUTEX_WAIT => futex_wait(args[0], args[1], args[2]),
        SYS_FUTEX_WAKE => futex_wake(args[0], args[1]),
        #[cfg(feature = "ktest")]
        SYS_TEST_IRQ_ENABLED => Ok(x86_64::instructions::interrupts::are_enabled() as u64),
        _ => Err(Error::BadSyscall),
    };
    result_to_rax(result)
}

/// The value for RAX of a system call's `result`: the value itself on success, the negative
/// [`Error`] otherwise.
///
/// Every success value stays below 2^63, so it reads as a non-negative `i64` and never as an
/// error. They are: at most DEBUG_WRITE_MAX; a handle value, whose bit 63 is always clear
/// (`Handle`: 16 bits of slot and 47 of generation, invariant H8); a signal set, interrupt
/// count, I/O port or PCI configuration value, or a count of pinned pages; a user address
/// below USER_TOP; a pid; a count of processes, of threads woken or of pages a quota holds;
/// nanoseconds since boot (below 2^63 for 292 years); or 0. A quota's count includes the pages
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

/// `cpu_current()`: the index of the core the caller runs on (possibly stale as soon as it
/// returns: the thread may move). Acts on the caller alone and needs no handle.
fn cpu_current() -> u64 {
    // With interrupts off, so the thread does not move between finding its core and reading it.
    u64::from(x86_64::instructions::interrupts::without_interrupts(
        crate::arch::x86_64::percpu::index,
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

/// `debug_write(h, ptr, len)`: logs the bytes at `ptr` at Info level, tagged with the process
/// name, made safe for one log line by [`Sanitized`]. Returns `len`.
///
/// `h` must be a debug-log handle with `WRITE` (`BadHandle`, `WrongType`, `AccessDenied`),
/// checked before the pointer. A range that leaves user space is `Fault` whatever its length;
/// a user range longer than `DEBUG_WRITE_MAX` is `Invalid`; a range that is not readable user
/// memory is `Fault`.
fn debug_write(h: u64, ptr: u64, len: u64) -> Result<u64, Error> {
    let h = handle_arg(h)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    lookup(
        &process.handles.lock(),
        h,
        rights::WRITE,
        |object| match object {
            Object::DebugLog => Some(()),
            _ => None,
        },
    )?;
    check_user_bounds(ptr, len)?;
    if len > DEBUG_WRITE_MAX as u64 {
        return Err(Error::Invalid);
    }
    let mut buf = [0u8; DEBUG_WRITE_MAX];
    let text = &mut buf[..len as usize];
    copy_from_user(text, ptr)?;
    klog::log(
        Level::Info,
        &process.name,
        format_args!("{}", Sanitized(text)),
    );
    Ok(len)
}

/// Displays user bytes as text that cannot break out of its log line: each invalid UTF-8
/// sequence becomes U+FFFD, C0 control characters (including `\n`, `\r` and ESC) and DEL are
/// shown as `\xNN`, and C1 control characters as `\u{NN}`. So user text can neither start a
/// line of its own (forging a kernel message) nor send escape sequences to a terminal.
struct Sanitized<'a>(&'a [u8]);

impl fmt::Display for Sanitized<'_> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        for chunk in self.0.utf8_chunks() {
            let valid = chunk.valid();
            // Write runs of ordinary characters whole; escape each control character.
            let mut run = 0;
            for (i, c) in valid.char_indices() {
                if c.is_control() {
                    f.write_str(&valid[run..i])?;
                    match u8::try_from(c) {
                        Ok(b) if b < 0x80 => write!(f, "\\x{b:02x}")?,
                        _ => write!(f, "\\u{{{:x}}}", u32::from(c))?,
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
            SYS_VMO_WRITE,
            SYS_VMO_READ,
            SYS_VMO_MAP,
            SYS_PROCESS_STATUS,
            SYS_PROCESS_KILL,
            SYS_JOB_CREATE,
            SYS_JOB_LIST,
            SYS_JOB_KILL,
            SYS_JOB_OPEN_PROCESS,
            SYS_JOB_USAGE,
            SYS_JOB_INFO,
            SYS_PROCESS_READ_MEMORY,
            SYS_DEBUG_OPEN_PROCESS,
            SYS_THREAD_CREATE,
            SYS_THREAD_SELF,
            SYS_THREAD_STATUS,
            SYS_THREAD_SET_PRIORITY,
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
        // `spawn` reads its arguments first; a kernel thread has no memory to read them from.
        assert_eq!(
            dispatch(SYS_SPAWN, [0x40_0000, 0, 0, 0, 0, 0]),
            Error::Fault as i64
        );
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
        // Nor does the core index: it names a core that is up.
        let cpu = dispatch(SYS_CPU_CURRENT, [0; 6]);
        assert!(
            (0..i64::from(crate::arch::x86_64::smp::cores())).contains(&cpu),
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
}
