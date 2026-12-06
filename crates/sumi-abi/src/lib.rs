//! The Sumi system call ABI, shared by the kernel and userspace.
//!
//! Calling convention (x86_64 `syscall`): the number in `rax`, arguments in `rdi, rsi, rdx,
//! r10, r8, r9`, the result in `rax` — ≥ 0 on success, a negative [`Error`] on failure. `rcx`
//! and `r11` are clobbered; every other register is preserved.
#![no_std]

/// `debug_write(ptr, len)`: logs `len` (≤ [`DEBUG_WRITE_MAX`]) bytes of text; returns `len`.
/// Control characters are shown escaped. Fails with [`Error::Fault`] if the bytes are not
/// readable user memory (a range that leaves user space is `Fault` whatever `len` is), and
/// with [`Error::Invalid`] if `len` is too large.
pub const SYS_DEBUG_WRITE: u64 = 1;
/// `exit(code)`: ends the calling thread with `code`. Does not return.
pub const SYS_EXIT: u64 = 2;
/// `yield()`: gives up the CPU to the next ready thread; returns 0.
pub const SYS_YIELD: u64 = 3;

/// Largest `len` accepted by `debug_write`.
pub const DEBUG_WRITE_MAX: usize = 4096;

/// `ProcessStatus::state`: the process has not ended.
pub const STATUS_RUNNING: u32 = 0;
/// `ProcessStatus::state`: the process called `exit`; `code` is its exit code.
pub const STATUS_EXITED: u32 = 1;
/// `ProcessStatus::state`: the process was killed; `vector` says by what.
pub const STATUS_KILLED: u32 = 2;
/// `ProcessStatus::vector` of a process killed through a handle rather than by an exception.
pub const KILL_BY_MANAGE: u32 = 0xFFFF_FFFF;

/// How a process stands, as reported to user space.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct ProcessStatus {
    /// `STATUS_RUNNING`, `STATUS_EXITED` or `STATUS_KILLED`.
    pub state: u32,
    /// The exit code, when `state` is `STATUS_EXITED`.
    pub code: i64,
    /// The exception vector, or `KILL_BY_MANAGE`, when `state` is `STATUS_KILLED`.
    pub vector: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i64)]
pub enum Error {
    /// Unknown system call number.
    BadSyscall = -1,
    /// A pointer argument does not name readable user memory.
    Fault = -2,
    /// An argument is out of range.
    Invalid = -3,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_codes_are_stable() {
        assert_eq!(Error::BadSyscall as i64, -1);
        assert_eq!(Error::Fault as i64, -2);
        assert_eq!(Error::Invalid as i64, -3);
    }

    #[test]
    fn process_status_layout_is_stable() {
        assert_eq!(core::mem::size_of::<ProcessStatus>(), 24);
        assert_eq!(core::mem::align_of::<ProcessStatus>(), 8);
        assert_eq!(
            (STATUS_RUNNING, STATUS_EXITED, STATUS_KILLED, KILL_BY_MANAGE),
            (0, 1, 2, 0xFFFF_FFFF)
        );
    }
}
