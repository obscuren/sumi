//! The Sumi system call ABI, shared by the kernel and userspace.
//!
//! Calling convention (x86_64 `syscall`): the number in `rax`, arguments in `rdi, rsi, rdx,
//! r10, r8, r9`, the result in `rax` — ≥ 0 on success, a negative [`Error`] on failure. `rcx`
//! and `r11` are clobbered; every other register is preserved.
#![no_std]

/// `debug_write(h, ptr, len)`: logs `len` (≤ [`DEBUG_WRITE_MAX`]) bytes of text through the
/// debug-log handle `h`, which needs [`rights::WRITE`]; returns `len`. Control characters are
/// shown escaped. Fails with [`Error::BadHandle`], [`Error::WrongType`] or
/// [`Error::AccessDenied`] for the handle, then with [`Error::Fault`] if the bytes are not
/// readable user memory (a range that leaves user space is `Fault` whatever `len` is), and
/// with [`Error::Invalid`] if `len` is too large.
pub const SYS_DEBUG_WRITE: u64 = 1;
/// `exit(code)`: ends the calling thread with `code`. Does not return.
pub const SYS_EXIT: u64 = 2;
/// `yield()`: gives up the CPU to the next ready thread; returns 0.
pub const SYS_YIELD: u64 = 3;
/// `handle_close(h)`: removes `h` from the caller's handle table; returns 0.
pub const SYS_HANDLE_CLOSE: u64 = 4;
/// `handle_duplicate(h, rights)`: a new handle to the object of `h` with `rights`, which must
/// be a subset of the rights of `h`; `h` needs [`rights::DUPLICATE`]. Returns the new handle.
pub const SYS_HANDLE_DUPLICATE: u64 = 5;

/// Largest `len` accepted by `debug_write`.
pub const DEBUG_WRITE_MAX: usize = 4096;

/// Largest message payload, in bytes.
pub const MSG_MAX_BYTES: usize = 65_536;
/// Most handles in one message.
pub const MSG_MAX_HANDLES: usize = 16;
/// Most entries in a process's handle table.
pub const HANDLE_TABLE_MAX: usize = 4096;
/// Most messages queued at one end of a channel.
pub const CHANNEL_QUEUE_MAX: usize = 64;
/// Most supplementary groups in an identity.
pub const MAX_GROUPS: usize = 16;
/// Most handles passed to a new process at spawn.
pub const SPAWN_MAX_HANDLES: usize = 64;

/// What a handle allows its holder to do with the object. Rights only ever shrink.
pub mod rights {
    pub const READ: u32 = 1 << 0;
    pub const WRITE: u32 = 1 << 1;
    pub const MAP: u32 = 1 << 2;
    pub const EXECUTE: u32 = 1 << 3;
    pub const DUPLICATE: u32 = 1 << 4;
    pub const TRANSFER: u32 = 1 << 5;
    pub const WAIT: u32 = 1 << 6;
    pub const INSPECT: u32 = 1 << 7;
    pub const MANAGE: u32 = 1 << 8;
    pub const SPAWN: u32 = 1 << 9;
    pub const SPAWN_AS: u32 = 1 << 10;
    /// Every defined right.
    pub const ALL: u32 = (1 << 11) - 1;
}

/// A reference to a kernel object in the calling process's handle table.
///
/// The value is `(generation << 13) | (slot + 1)`: the low [`Handle::SLOT_BITS`] bits hold
/// `slot + 1` (1..=4096; 0 and anything above 4096 name no slot) and the upper 19 bits the
/// slot's generation, which changes each time the slot is freed, so a stale value never names
/// a later object. A value of 0 is never valid. The kernel hands out the first handles of a
/// process as `Handle(1)`, `Handle(2)`, and so on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct Handle(pub u32);

impl Handle {
    /// Bits of a handle value holding `slot + 1`.
    pub const SLOT_BITS: u32 = 13;
    /// The largest generation; a slot that would pass it is retired.
    pub const GENERATION_MAX: u32 = (1 << (32 - Self::SLOT_BITS)) - 1;

    /// The handle for `slot` (< [`HANDLE_TABLE_MAX`]) at `generation` (≤ `GENERATION_MAX`).
    pub const fn new(slot: u32, generation: u32) -> Option<Handle> {
        if slot as usize >= HANDLE_TABLE_MAX || generation > Self::GENERATION_MAX {
            return None;
        }
        Some(Handle((generation << Self::SLOT_BITS) | (slot + 1)))
    }

    /// The slot this value names, or `None` if its low bits are 0 or above 4096.
    pub const fn slot(self) -> Option<u32> {
        let low = self.0 & ((1 << Self::SLOT_BITS) - 1);
        if low == 0 || low > HANDLE_TABLE_MAX as u32 {
            None
        } else {
            Some(low - 1)
        }
    }

    /// The generation part of the value.
    pub const fn generation(self) -> u32 {
        self.0 >> Self::SLOT_BITS
    }
}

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

/// Resource limits of a job, or (as reported by the kernel) its usage. Each counts the job and
/// every job below it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct JobLimits {
    /// Kernel heap memory, in bytes.
    pub kernel_bytes: u64,
    /// Physical 4 KiB frames.
    pub frames: u64,
    /// Processes.
    pub processes: u64,
}

impl JobLimits {
    /// No limit beyond the parent's (`u64::MAX` in every field).
    pub const UNLIMITED: JobLimits = JobLimits {
        kernel_bytes: u64::MAX,
        frames: u64::MAX,
        processes: u64::MAX,
    };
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
    /// The handle is zero, unknown, closed or stale.
    BadHandle = -4,
    /// The handle lacks a required right, or a right asked for is not one it has.
    AccessDenied = -5,
    /// A limit was reached or memory ran out.
    NoMemory = -6,
    /// Nothing is ready, and the call does not block.
    ShouldWait = -7,
    /// The other end of the channel is closed.
    PeerClosed = -8,
    /// The deadline passed.
    TimedOut = -9,
    /// The handle names an object of another type.
    WrongType = -10,
}

impl Error {
    /// The error with this system call result, if there is one.
    pub const fn from_code(code: i64) -> Option<Error> {
        Some(match code {
            -1 => Error::BadSyscall,
            -2 => Error::Fault,
            -3 => Error::Invalid,
            -4 => Error::BadHandle,
            -5 => Error::AccessDenied,
            -6 => Error::NoMemory,
            -7 => Error::ShouldWait,
            -8 => Error::PeerClosed,
            -9 => Error::TimedOut,
            -10 => Error::WrongType,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_codes_are_stable() {
        assert_eq!(Error::BadSyscall as i64, -1);
        assert_eq!(Error::Fault as i64, -2);
        assert_eq!(Error::Invalid as i64, -3);
        let all = [
            (Error::BadHandle, -4),
            (Error::AccessDenied, -5),
            (Error::NoMemory, -6),
            (Error::ShouldWait, -7),
            (Error::PeerClosed, -8),
            (Error::TimedOut, -9),
            (Error::WrongType, -10),
        ];
        for (error, code) in all {
            assert_eq!(error as i64, code);
            assert_eq!(Error::from_code(code), Some(error));
        }
        assert_eq!(Error::from_code(0), None);
        assert_eq!(Error::from_code(-11), None);
    }

    #[test]
    fn rights_bits_are_stable() {
        use rights::*;
        let all = [
            READ, WRITE, MAP, EXECUTE, DUPLICATE, TRANSFER, WAIT, INSPECT, MANAGE, SPAWN, SPAWN_AS,
        ];
        for (i, right) in all.into_iter().enumerate() {
            assert_eq!(right, 1 << i);
        }
        assert_eq!(ALL, (1 << 11) - 1);
    }

    #[test]
    fn limits_and_numbers_are_stable() {
        assert_eq!(
            (
                MSG_MAX_BYTES,
                MSG_MAX_HANDLES,
                HANDLE_TABLE_MAX,
                CHANNEL_QUEUE_MAX
            ),
            (65_536, 16, 4096, 64)
        );
        assert_eq!((MAX_GROUPS, SPAWN_MAX_HANDLES), (16, 64));
        assert_eq!((SYS_DEBUG_WRITE, SYS_EXIT, SYS_YIELD), (1, 2, 3));
        assert_eq!((SYS_HANDLE_CLOSE, SYS_HANDLE_DUPLICATE), (4, 5));
    }

    #[test]
    fn handle_encoding_is_stable() {
        // The initial handles of a process are Handle(1), Handle(2), ...
        assert_eq!(Handle::new(0, 0), Some(Handle(1)));
        assert_eq!(Handle::new(1, 0), Some(Handle(2)));
        assert_eq!(Handle::new(0, 1), Some(Handle(0x2001)));
        let h = Handle::new(37, 1234).unwrap();
        assert_eq!((h.slot(), h.generation()), (Some(37), 1234));
        assert_eq!(Handle::new(HANDLE_TABLE_MAX as u32, 0), None);
        assert_eq!(Handle::new(0, Handle::GENERATION_MAX + 1), None);
        // Values with no slot: zero, and low bits above 4096.
        for bad in [0, 0x2000, 0x4000, 4097, 0x1fff, 0xffff_e000] {
            assert_eq!(Handle(bad).slot(), None, "{bad:#x}");
        }
    }

    #[test]
    fn slot_4095_generations_do_not_collide() {
        // Review fix R8: slot + 1 = 0x1000 must not reach into the generation bits.
        let a = Handle::new(4095, 0).unwrap();
        let b = Handle::new(4095, 1).unwrap();
        assert_ne!(a, b);
        assert_eq!((a.slot(), a.generation()), (Some(4095), 0));
        assert_eq!((b.slot(), b.generation()), (Some(4095), 1));
        // Every (slot, generation) pair at the edges round-trips and none repeat.
        let mut seen = [0u32; 8];
        let mut n = 0;
        for slot in [0, 4094, 4095] {
            for generation in [0, 1, Handle::GENERATION_MAX] {
                let h = Handle::new(slot, generation).unwrap();
                assert_eq!((h.slot(), h.generation()), (Some(slot), generation));
                if n < seen.len() {
                    assert!(!seen[..n].contains(&h.0));
                    seen[n] = h.0;
                    n += 1;
                }
            }
        }
        assert_eq!(Handle::GENERATION_MAX, (1 << 19) - 1);
        assert_eq!(
            Handle::new(4095, Handle::GENERATION_MAX).unwrap().0,
            0xffff_f000
        );
    }

    #[test]
    fn job_limits_layout_is_stable() {
        assert_eq!(core::mem::size_of::<JobLimits>(), 24);
        assert_eq!(core::mem::align_of::<JobLimits>(), 8);
        let JobLimits {
            kernel_bytes,
            frames,
            processes,
        } = JobLimits::UNLIMITED;
        assert_eq!(
            (kernel_bytes, frames, processes),
            (u64::MAX, u64::MAX, u64::MAX)
        );
        assert_eq!(
            JobLimits::default(),
            JobLimits {
                kernel_bytes: 0,
                frames: 0,
                processes: 0
            }
        );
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
