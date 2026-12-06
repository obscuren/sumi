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
}
