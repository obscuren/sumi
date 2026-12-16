//! The Linux system calls musl makes, answered in Sumi's terms (consoles spec §18.3,
//! invariant P4): [`Posix::syscall`] takes a Linux x86_64 number and its six arguments, as
//! musl's hook `__sumi_syscall` passes them, and answers what Linux would (a value, or
//! `-errno`). The kernel never sees a Linux number.
//!
//! What reaches Sumi goes through [`Os`] (the system calls, the namespace and the file
//! protocol on Sumi: `sys.rs`; a fake on the host), so everything here (the numbers, the
//! argument and struct layouts, the descriptor rules, the paths) is host-tested.
//!
//! **The calls** (the brief's list, ruling 75-L16's additions, and what `chello`'s trace
//! showed): `read`, `write`, `open`, `close`, `stat`, `fstat`, `poll` (below), `lseek`,
//! `mmap`, `mprotect` and `munmap` (below; [`crate::mem`]), `brk` (0:
//! there is no break, so musl's allocator uses `mmap`), `rt_sigaction` and `rt_sigprocmask`
//! (0: Sumi sends no signals; `EINVAL` for a signal set's size other than 8, as on Linux),
//! `ioctl` (the terminal's, below), `pread64` (a file, at an offset of the call's; the
//! descriptor's own stays), `readv`, `writev`,
//! `access`, `nanosleep`, `getpid`, `exit`, `fcntl`, `getcwd`, `rename`, `mkdir`, `unlink`,
//! `getuid`, `geteuid`, `getgid` and `getegid` (the uid and gid the kernel stamps on the
//! process's messages; the real and the effective id are one, Sumi has no set-uid files),
//! `arch_prctl` (`ARCH_SET_FS` only), `set_tid_address`, `clock_gettime` (the monotonic
//! clocks; the real-time ones from `/dev/rtc0`, read once), `exit_group`, `openat`
//! (`AT_FDCWD`, or an absolute path) and `getrandom`; since phase 7.8 `chmod`, `umask` and
//! `readlink` (below; `fchmod` stays unanswered). `madvise` and `mremap` are `ENOSYS`
//! quietly (musl copes). Anything else is `ENOSYS`, written once per number to stderr as
//! `sumi-posix: no syscall N` (so `clone` and `fork` are refused, never answered 0).
//!
//! **`mmap`** (phase 7.7 Task 7, invariants P9 and P11; the bookkeeping is [`crate::mem`]).
//! What a call gives, by what it asks (`prot`), how (`flags`) and of what:
//!
//! - **Anonymous memory**, no fixed place: a fresh object, read-write whatever `prot` says
//!   (musl's allocator maps `PROT_NONE` and asks for more with `mprotect`); the address hint
//!   is not read.
//! - **One object per descriptor** (phase 7.8 Task 6, ruling 78-D17). At the first mapping
//!   of a descriptor to read or to run, its file's server is asked for the **file's own
//!   object** (`GetSlice`: the files of the system image), and if it has none (`ENOTSUP`)
//!   for a **snapshot** (`GetSnapshot`, with a quota of the file's size from the process's
//!   own job: `ramfsd`, for a file of `/tmp` or a home whose execute bit the process has).
//!   Either is frozen: nobody writes it again. The answer, whichever it is, is kept with the
//!   descriptor and closed with it, and every later mapping of the descriptor comes from
//!   that one object, so every page mapped from the descriptor is of one moment of its file.
//!   Not all musl reads of a library is: its linker reads the ELF header and the program
//!   headers with `read`/`pread`, from the file, and maps a library whose lowest segment is
//!   writable as a copy read from the file before any object is asked for (Task 6's review,
//!   m4).
//! - **A file, to read or to run** (`PROT_READ`, with or without `PROT_EXEC`; `PROT_NONE`
//!   is read as `PROT_READ`), `MAP_PRIVATE` or `MAP_SHARED`: pages of the descriptor's
//!   object, mapped in place. Nothing is copied, and every process that maps the object has
//!   the same frames; the pages can never be written. A file that has neither (`/boot`,
//!   whose server makes neither; a file without its execute bit, `EACCES` from `ramfsd`) is
//!   **copied** into a fresh object mapped read-only, and asking to run it is `EACCES`:
//!   executable pages come only from frozen objects, the image's and snapshots (owner's
//!   ruling R1, and the execute bit since 7.8). A `MAP_SHARED` copy does not follow the
//!   file.
//! - **A file, to write** (`PROT_READ | PROT_WRITE`, `MAP_PRIVATE`): a fresh object,
//!   read-write, with the bytes **copied out of the descriptor's object** if it has one
//!   (never read from the file again), else read from the file. A mapping to write asks for
//!   no object itself. The file is never written through a mapping: `MAP_SHARED` with
//!   `PROT_WRITE` is `EACCES`.
//! - **Without `MAP_FIXED`** a file mapping takes the whole length asked as addresses (a
//!   *reservation*) and maps the pages the file has from `off` on; the rest holds nothing.
//!   musl's linker asks for a library's whole span so and then maps each segment into it.
//! - **`MAP_FIXED`**, of a file or anonymous: only if the whole range lies inside one
//!   reservation, else `EINVAL` before anything is asked of the system (Review Focus 4: no
//!   call replaces a page of the program, of `libc.so`, of a stack or of the allocator's).
//!   There it replaces what is mapped, in one step; pages of the range past the file's end
//!   hold nothing afterwards.
//! - **Refused**: `PROT_WRITE | PROT_EXEC` and anonymous `PROT_EXEC` (`EACCES`: nothing is
//!   writable and executable, and nothing that was writable is ever run);
//!   `MAP_FIXED_NOREPLACE`, a call with neither or both of `MAP_SHARED` and `MAP_PRIVATE`,
//!   a length of 0, an offset inside a page (`EINVAL`); a descriptor that is no file
//!   (`ENODEV`), or not open for reading (`EACCES`).
//!
//! `munmap` unmaps the pages it names: anonymous ones give their addresses back at once, a
//! reservation's when its last page is unmapped.
//!
//! **`mprotect`** (phase 7.7 Tasks 6 and 7, invariant P10). Protection only goes down, as
//! in the kernel:
//!
//! - `PROT_READ` alone takes write away for good (the kernel's `vm_protect`, whose error is
//!   the call's): musl's linker does it to a library's RELRO run and to the program's own
//!   after relocating them, and stops the program if it fails. The range is remembered.
//! - Anything with `PROT_WRITE` is `EACCES` where write is known to be gone: a range
//!   `PROT_READ` was applied to, a static program's own RELRO run (its start lowers it),
//!   the code and constants of the files the kernel loaded (the program and `libc.so`;
//!   the start tells of both: [`Posix::note_lowered`]), a file's shared pages, a read-only
//!   copy of a file. Anywhere else it is answered 0 and changes nothing: anonymous memory
//!   and a library's data are read-write already (musl's allocator asks for read-write on
//!   memory it mapped with `PROT_NONE`).
//! - `PROT_NONE` is answered 0 and changes nothing: the memory stays readable (and
//!   writable, if it was).
//! - Anything with `PROT_EXEC` is `EACCES`: no page gains execute.
//!
//! The answer 0 to `PROT_WRITE` is a promise only for memory this library knows: on a page
//! that came some other way and is read-only (a Rust library in the program mapping an
//! object itself, say) it is answered 0 too, and the page stays as it is: a write there
//! faults. Nothing `mprotect` answers ever makes a page writable or executable.
//!
//! **`poll`** (phase 7.7 Task 7) cannot wait: any timeout but 0 is `ENOSYS` (waiting on
//! several descriptors is phase 13's). With 0, an entry whose descriptor is not open
//! answers `POLLNVAL` and any other the events it asked for (nothing is known about what a
//! descriptor has ready). musl's start uses it to see whether descriptors 0–2 are open.
//!
//! **`/dev/null`** is answered here ([`Fd::Null`]): no server has it. Reads are at the end,
//! writes take everything, `stat` and `fstat` say a character device.
//!
//! **The terminal** (phase 7.5b spec §5.2, invariant P7): `ioctl` on a descriptor `_start`
//! marked a terminal ([`crate::fd::Table::mark_terminal`]) answers `TCGETS` (Linux's kernel
//! `struct termios`, 36 bytes), `TCSETS`, `TCSETSW` and `TCSETSF` (all three set at once; see
//! below) and `TIOCGWINSZ`, mapped onto the console's modes and size as [`crate::termios`] says;
//! any other request, and any request on an unmarked descriptor, is `ENOTTY` (`EBADF` on one that
//! is not open). musl's `isatty` is `TIOCGWINSZ`, so it is true exactly for a marked descriptor.
//! Setting the modes of a job not in front is refused by the console (`EIO`, as Linux's `tcsetattr`
//! from a background process).
//!
//! What the three set calls do **not** do, though Linux's do (review of Task 6, m-7; for the C
//! ports of phase 7.6): `TCSETSW` does not wait until output already written is shown (the
//! job's stdout stream may still hold some); `TCSETSF` (`TCSAFLUSH`) does not discard input
//! typed before it (the console's type-ahead and the job's stdin stream keep it: musl's
//! `getpass` relies on the discard, so a key typed before its prompt is read as part of the
//! password); and `VMIN` 0 or a `VTIME` does not make a raw read return with nothing or by a
//! time: it blocks until a byte is there. The console has no request for any of the three yet.
//!
//! **Signals**: `rt_sigaction` is accepted and does nothing, so `signal(SIGINT, f)` succeeds and
//! never calls `f` (POSIX signals are phase 13's). A C program that wants Ctrl+C asks for it
//! with `sumi_interrupt_fd()` (`<sumi/interrupt.h>`, [`Posix::interrupt_fd`]): `sumi-posix`
//! sends `HandlesInterrupts` on `ctl` and gives a descriptor that reads one byte, `0x03`, for
//! each Ctrl+C, waiting for it; closing it closes `ctl`, and its starter then ends the program
//! on Ctrl+C again. It is given once: a second call is `EBUSY`.
//!
//! **Paths** not starting with `/` are joined to the working directory the process started
//! with (`sumi_proto::path::join_normalised`: lexical, `..` never past the root). Sumi has no
//! links and no owners checked here (the server decides).
//!
//! **Modes** (phase 7.8 Task 6, ruling 78-D14). The process has a `umask`, `0o022` at start;
//! `umask(mask)` sets the mask's `0o777` bits and answers the old one. A file `open` creates
//! (`O_CREAT`) gets `mode & 0o777 & !umask`, sent in the `Open` that makes it (phase 10: the
//! server makes the file with that mode, so it never stands with another); if the file was
//! there (and `O_EXCL` was not asked) it is opened as before and its mode is not touched. A
//! server that keeps no modes keeps its own. `mkdir` passes its mode to the server as it is (no `umask`). `chmod`
//! sends `SetMode` with the mode's `0o7777` bits (only the owner may: the server decides).
//! `fchmod` is not answered. `readlink` is `EINVAL` for a path that exists (there are no
//! links) and the open's error (`ENOENT`) for one that does not, so musl's `realpath`
//! works; nothing is written to its buffer.
//!
//! **A marked start** (phase 7.7 Task 8, invariant A8; [`Posix::mark`]). A program whose
//! starter set `FLAG_SECURE` in its start-up message runs with more authority than whoever
//! chose its environment, its working directory and its view (`sudo`: `privd` starts it as
//! root with the asker's `ns`). Its starter also gave it the system image as the starter
//! itself sees it, the handle `sys`. Then:
//!
//! - Every path that, once resolved, is `/sys`, `/bin` or below either goes to `sys`
//!   ([`Road::Sys`]) as a path below the image's root (`/sys/lib/x` is `lib/x`, `/bin/x` is
//!   `bin/x`: [`image_path`]), never to the view: for `open`, `openat`, `stat`, `access`,
//!   `readlink`, `unlink`, `mkdir`, `rename` and `chmod` alike (the last four end at the
//!   image's server, which is read-only; a rename between the image and the view is
//!   `EXDEV`). The path is decided
//!   after it is resolved, so a relative path from a working directory inside the image
//!   and one that climbs into it with `..` go to `sys`, and one that climbs out does not.
//!   A path given to `sys` cannot climb: it holds no `..` once resolved, and a connection
//!   to a directory never reaches above it (invariant N1).
//! - Without a `sys` handle those calls fail with `EACCES`: a marked program with no image
//!   of its starter's loads nothing (fail closed), and asks its view nothing about them.
//! - `mmap` with `PROT_EXEC` works only on a descriptor opened through `sys`; on any other
//!   (a file of the view, whatever its path and whatever its server hands out; a
//!   descriptor the starter handed in) it is `EACCES` before the file's server is asked
//!   for anything (an object or a snapshot). So a name in the view that leads to the
//!   image's files, a server in the view that hands out pages of the image, or a file of
//!   `/tmp` with its execute bit gives a marked program no code.
//! - Every other path goes through the process's own view, as for any program (owner's
//!   ruling R4: a root program's other files still come through the asker's view in phase
//!   7.7).
//!
//! This holds for the marked program itself: its libraries, the linker's own files and its
//! executable mappings. It does not reach a program that a marked one starts: that one is
//! fetched whole through its starter's view, unmarked and without `sys` (invariant A8, "What
//! it does not cover"; phase 7.6).
//!
//! The start-up vector says `AT_SECURE = 1`, so musl ignores `LD_PRELOAD` and
//! `LD_LIBRARY_PATH` and reads its path file, `/sys/etc/ld-musl-x86_64.path`, and every
//! library through `sys`. An unmarked start does none of this: a handle `sys` it was given
//! is never used.
//!
//! **Trace**: with `SUMI_POSIX_TRACE=1` in the environment, each call number is written to
//! stderr once, the first time it is made, as `sumi-posix: call N`.
//!
//! **Pointers** come from the C program, in its own memory, as Linux's ABI lays them out. A
//! null one is `EFAULT`, and so is one whose object would run past the end of memory (every
//! sum of C's values is checked); any other is used as given (user space cannot check a pointer
//! the way Linux's kernel does: a bad one faults the program, as it would in its own code).

use alloc::collections::BTreeSet;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use sumi_abi::Handle;
use sumi_proto::file::StatReply;
use sumi_proto::term::{Modes, Size};
use sumi_proto::{MODE_BITS, dir, kind};

use crate::errno::*;
use crate::fd::{End, Fd, File, MAX_FDS, Shared, Table};
use crate::mem::{Access, Mappings, PAGE, Page, Space};
use crate::termios::{self, KERNEL_TERMIOS_SIZE, Termios};

/// The Linux x86_64 system call numbers `sumi-posix` knows (`bits/syscall.h`; checked by the
/// host test `syscall_numbers_match_linux`).
pub mod nr {
    pub const READ: i64 = 0;
    pub const WRITE: i64 = 1;
    pub const OPEN: i64 = 2;
    pub const CLOSE: i64 = 3;
    pub const STAT: i64 = 4;
    pub const FSTAT: i64 = 5;
    pub const POLL: i64 = 7;
    pub const LSEEK: i64 = 8;
    pub const MMAP: i64 = 9;
    pub const MPROTECT: i64 = 10;
    pub const MUNMAP: i64 = 11;
    pub const BRK: i64 = 12;
    pub const RT_SIGACTION: i64 = 13;
    pub const RT_SIGPROCMASK: i64 = 14;
    pub const IOCTL: i64 = 16;
    pub const PREAD64: i64 = 17;
    pub const READV: i64 = 19;
    pub const WRITEV: i64 = 20;
    pub const ACCESS: i64 = 21;
    pub const MREMAP: i64 = 25;
    pub const MADVISE: i64 = 28;
    pub const NANOSLEEP: i64 = 35;
    pub const GETPID: i64 = 39;
    pub const CLONE: i64 = 56;
    pub const FORK: i64 = 57;
    pub const EXIT: i64 = 60;
    pub const FCNTL: i64 = 72;
    pub const GETCWD: i64 = 79;
    pub const RENAME: i64 = 82;
    pub const MKDIR: i64 = 83;
    pub const UNLINK: i64 = 87;
    pub const READLINK: i64 = 89;
    pub const CHMOD: i64 = 90;
    pub const UMASK: i64 = 95;
    pub const GETUID: i64 = 102;
    pub const GETGID: i64 = 104;
    pub const GETEUID: i64 = 107;
    pub const GETEGID: i64 = 108;
    pub const ARCH_PRCTL: i64 = 158;
    pub const SET_TID_ADDRESS: i64 = 218;
    pub const CLOCK_GETTIME: i64 = 228;
    pub const EXIT_GROUP: i64 = 231;
    pub const OPENAT: i64 = 257;
    pub const GETRANDOM: i64 = 318;

    /// Every number above, by its name in `bits/syscall.h` (without `__NR_`).
    pub const ALL: &[(&str, i64)] = &[
        ("read", READ),
        ("write", WRITE),
        ("open", OPEN),
        ("close", CLOSE),
        ("stat", STAT),
        ("fstat", FSTAT),
        ("poll", POLL),
        ("lseek", LSEEK),
        ("mmap", MMAP),
        ("mprotect", MPROTECT),
        ("munmap", MUNMAP),
        ("brk", BRK),
        ("rt_sigaction", RT_SIGACTION),
        ("rt_sigprocmask", RT_SIGPROCMASK),
        ("ioctl", IOCTL),
        ("pread64", PREAD64),
        ("readv", READV),
        ("writev", WRITEV),
        ("access", ACCESS),
        ("mremap", MREMAP),
        ("madvise", MADVISE),
        ("nanosleep", NANOSLEEP),
        ("getpid", GETPID),
        ("clone", CLONE),
        ("fork", FORK),
        ("exit", EXIT),
        ("fcntl", FCNTL),
        ("getcwd", GETCWD),
        ("rename", RENAME),
        ("mkdir", MKDIR),
        ("unlink", UNLINK),
        ("readlink", READLINK),
        ("chmod", CHMOD),
        ("umask", UMASK),
        ("getuid", GETUID),
        ("getgid", GETGID),
        ("geteuid", GETEUID),
        ("getegid", GETEGID),
        ("arch_prctl", ARCH_PRCTL),
        ("set_tid_address", SET_TID_ADDRESS),
        ("clock_gettime", CLOCK_GETTIME),
        ("exit_group", EXIT_GROUP),
        ("openat", OPENAT),
        ("getrandom", GETRANDOM),
    ];
}

/// ARM Linux numbers are decoded at the musl boundary. The POSIX dispatcher
/// and its existing internal callers keep using the same operation IDs.
pub mod arm64 {
    use super::*;
    pub const DIRECT: &[(&str, i64, i64)] = &[
        ("read", 63, nr::READ),
        ("write", 64, nr::WRITE),
        ("close", 57, nr::CLOSE),
        ("fstat", 80, nr::FSTAT),
        ("lseek", 62, nr::LSEEK),
        ("mmap", 222, nr::MMAP),
        ("mprotect", 226, nr::MPROTECT),
        ("munmap", 215, nr::MUNMAP),
        ("brk", 214, nr::BRK),
        ("rt_sigaction", 134, nr::RT_SIGACTION),
        ("rt_sigprocmask", 135, nr::RT_SIGPROCMASK),
        ("ioctl", 29, nr::IOCTL),
        ("pread64", 67, nr::PREAD64),
        ("readv", 65, nr::READV),
        ("writev", 66, nr::WRITEV),
        ("mremap", 216, nr::MREMAP),
        ("madvise", 233, nr::MADVISE),
        ("nanosleep", 101, nr::NANOSLEEP),
        ("getpid", 172, nr::GETPID),
        ("clone", 220, nr::CLONE),
        ("exit", 93, nr::EXIT),
        ("fcntl", 25, nr::FCNTL),
        ("getcwd", 17, nr::GETCWD),
        ("umask", 166, nr::UMASK),
        ("getuid", 174, nr::GETUID),
        ("getgid", 176, nr::GETGID),
        ("geteuid", 175, nr::GETEUID),
        ("getegid", 177, nr::GETEGID),
        ("set_tid_address", 96, nr::SET_TID_ADDRESS),
        ("clock_gettime", 113, nr::CLOCK_GETTIME),
        ("exit_group", 94, nr::EXIT_GROUP),
        ("openat", 56, nr::OPENAT),
        ("getrandom", 278, nr::GETRANDOM),
    ];

    /// Adapt the *at variants and ppoll used by musl on AArch64.
    /// # Safety
    /// Pointers must satisfy musl's syscall contract for the supplied number.
    pub unsafe fn decode(n: i64, mut a: [u64; 6]) -> Result<(i64, [u64; 6]), Errno> {
        if let Some(&(_, _, op)) = DIRECT.iter().find(|(_, id, _)| *id == n) {
            return Ok((op, a));
        }
        let cwd = a[0] as i32 == AT_FDCWD;
        let op = match n {
            34 if cwd => nr::MKDIR,
            35 if cwd && a[2] as i32 == 0 => nr::UNLINK,
            38 if cwd && a[2] as i32 == AT_FDCWD => {
                a[2] = a[3];
                nr::RENAME
            }
            48 if cwd => nr::ACCESS,
            53 if cwd => nr::CHMOD,
            78 if cwd => nr::READLINK,
            79 if cwd && a[3] as u32 & !0x100 == 0 => nr::STAT,
            73 if a[2] != 0 && a[3] == 0 => {
                // Only a zero timeout is supported by the shared poll implementation.
                if unsafe { read_u64(a[2])? | read_u64(offset(a[2], 8)?)? } != 0 {
                    return Err(ENOSYS);
                }
                a[2] = 0;
                return Ok((nr::POLL, a));
            }
            _ => return Err(ENOSYS),
        };
        a.copy_within(1..6, 0);
        Ok((op, a))
    }
}

// Linux's flags and constants (x86_64, as musl's headers have them).
const O_ACCMODE: u64 = 3;
const O_CREAT: u64 = 0o100;
const O_EXCL: u64 = 0o200;
const O_TRUNC: u64 = 0o1000;
const O_APPEND: u64 = 0o2000;
const ARM_ABI: bool = cfg!(all(target_os = "sumi", target_arch = "aarch64"));
const O_DIRECTORY: u64 = if ARM_ABI { 0o40000 } else { 0o200000 };
const AT_FDCWD: i32 = -100;
const SEEK_SET: u64 = 0;
const SEEK_CUR: u64 = 1;
const SEEK_END: u64 = 2;
const F_GETFD: u64 = 1;
const F_SETFD: u64 = 2;
const F_GETFL: u64 = 3;
const F_SETFL: u64 = 4;
const PROT_READ: u64 = 1;
const PROT_WRITE: u64 = 2;
const PROT_EXEC: u64 = 4;
const MAP_SHARED: u64 = 1;
const MAP_PRIVATE: u64 = 2;
/// The bits of `mmap`'s flags that say how the mapping is shared.
const MAP_TYPE: u64 = 0x0f;
const MAP_FIXED: u64 = 0x10;
const MAP_ANONYMOUS: u64 = 0x20;
const MAP_FIXED_NOREPLACE: u64 = 0x10_0000;
const ARCH_SET_FS: u64 = 0x1002;
const CLOCK_REALTIME: u64 = 0;
const CLOCK_MONOTONIC: u64 = 1;
const CLOCK_MONOTONIC_RAW: u64 = 4;
const CLOCK_REALTIME_COARSE: u64 = 5;
const CLOCK_MONOTONIC_COARSE: u64 = 6;
const CLOCK_BOOTTIME: u64 = 7;
/// `makedev(1, 3)`: Linux's `/dev/null`.
const NULL_RDEV: u64 = 0x103;
const S_IFIFO: u32 = 0o010000;
const S_IFCHR: u32 = 0o020000;
const S_IFDIR: u32 = 0o040000;
const S_IFREG: u32 = 0o100000;
/// `sizeof(struct stat)` (and musl's `struct kstat`) on x86_64.
const STAT_SIZE: usize = if ARM_ABI { 128 } else { 144 };
const MODE_AT: usize = if ARM_ABI { 16 } else { 24 };
const RDEV_AT: usize = if ARM_ABI { 32 } else { 40 };
/// The longest path read from the program (Linux's `PATH_MAX`).
const PATH_LIMIT: usize = 4096;
/// The signal set's size `rt_sigaction` and `rt_sigprocmask` take (Linux's `sigset_t`, 64
/// signals; musl passes `_NSIG / 8`).
const SIGSET_SIZE: u64 = 8;
/// The most `iovec`s one `readv` or `writev` takes (Linux's `IOV_MAX`).
const IOV_MAX: u64 = 1024;
const NANOS: u64 = 1_000_000_000;
/// `poll`'s answer for a descriptor that is not open.
const POLLNVAL: u16 = 0x20;
/// The size of a `struct pollfd` (`{ int fd; short events; short revents; }`).
const POLLFD_SIZE: u64 = 8;
/// The path `open` answers itself.
const DEV_NULL: &str = "/dev/null";
/// The most bytes of a file one request reads into a copy of it, or one read of a file's
/// object copies (`mmap`).
const COPY_CHUNK: u64 = 32 * 1024;
/// The process's `umask` at start (phase 7.8 Task 6, ruling 78-D14): as on Unix.
const UMASK_AT_START: u32 = 0o022;
/// The permission bits of a mode (`open` and `umask` keep no others).
const PERMISSIONS: u32 = 0o777;
/// What [`Fd::Interrupt`] reads for each Ctrl+C: the byte the key makes.
const CTRL_C: u8 = 0x03;

/// What `sumi-posix` asks of Sumi. Paths are absolute and normalised (as `join_normalised`
/// gives them); `""` is the root. Errors are errno values.
pub trait Os: Space {
    /// Reads what the stream end `h` has into `buf`: waiting while it is empty if `wait`
    /// (else `EAGAIN`), and 0 at its end (the writer gone).
    fn stream_read(&mut self, h: Handle, buf: &mut [u8], wait: bool) -> Result<usize, Errno>;
    /// Writes to the stream end `h` what it has room for (at least a byte, waiting while it
    /// is full); `EPIPE` once the reader is gone.
    fn stream_write(&mut self, h: Handle, buf: &[u8]) -> Result<usize, Errno>;
    /// Opens `path`, on `road`, with `dir::Open` flags: the connection and the node's kind.
    /// On [`Road::Sys`] with no `sys` handle: `EACCES`.
    /// `mode` is the mode of a file `dir::CREATE` makes (the server keeps its permission bits);
    /// 0 for an open that does not create.
    fn open(
        &mut self,
        road: Road,
        path: &str,
        flags: u32,
        mode: u16,
    ) -> Result<(Handle, u32), Errno>;
    /// One `Read` at `offset` of the file `conn`: how many bytes (0 at its end).
    fn read_at(&mut self, conn: Handle, offset: u64, buf: &mut [u8]) -> Result<usize, Errno>;
    /// One `Write` at `offset` of the file `conn`: how many bytes it took.
    fn write_at(&mut self, conn: Handle, offset: u64, buf: &[u8]) -> Result<usize, Errno>;
    /// The node's `Stat`.
    fn stat(&mut self, conn: Handle) -> Result<StatReply, Errno>;
    /// The file's own memory object and the file's size in bytes, from a server that shares
    /// its files (`GetSlice`: the system image's, whose objects may be mapped to read and
    /// to run and never to write); the handle is the caller's to close. `None` for an empty
    /// file, which has no object. `ENOTSUP` from a server that shares nothing (`/boot`,
    /// `/tmp`, `/home`).
    fn file_object(&mut self, conn: Handle) -> Result<Option<(Handle, u64)>, Errno>;
    /// A snapshot of the file and the file's size in bytes (`GetSnapshot`, phase 7.8): a
    /// frozen copy of the file as it is now, paid for by a quota of the file's size made
    /// from the process's own job, which may be mapped to read and to run and never to
    /// write; the handle is the caller's to close. `None` for an empty file. `EACCES` when
    /// the server refuses (`ramfsd`: the process lacks the file's execute bit), `ENOTSUP`
    /// from a server that makes none (`/boot`, the image's), `ENOMEM` when the job has no
    /// room for it.
    fn file_snapshot(&mut self, conn: Handle) -> Result<Option<(Handle, u64)>, Errno>;
    /// Closes a handle.
    fn close(&mut self, h: Handle);
    /// Makes `name` in the directory `dir` (on `road`, as for [`Os::open`]).
    fn mkdir(&mut self, road: Road, dir: &str, name: &str, mode: u16) -> Result<(), Errno>;
    /// Removes `name` from the directory `dir` (on `road`).
    fn unlink(&mut self, road: Road, dir: &str, name: &str) -> Result<(), Errno>;
    /// Sets the mode of `name` in the directory `dir` (on `road`) to `mode` (bits of
    /// `MODE_BITS`): the server's `SetMode`, which only the node's owner may send.
    fn set_mode(&mut self, road: Road, dir: &str, name: &str, mode: u16) -> Result<(), Errno>;
    /// Renames `from` to `to`, both below the directory `dir` (on `road`).
    fn rename(&mut self, road: Road, dir: &str, from: &str, to: &str) -> Result<(), Errno>;
    /// The monotonic clock, in nanoseconds since boot.
    fn monotonic_ns(&mut self) -> u64;
    /// The wall-clock time at boot, in nanoseconds since 1970 (0 if it cannot be read).
    fn wall_at_boot_ns(&mut self) -> u64;
    /// Sleeps until the monotonic clock reaches `deadline_ns`.
    fn sleep_until(&mut self, deadline_ns: u64);
    /// Fills `buf` with random bytes.
    fn random(&mut self, buf: &mut [u8]) -> Result<(), Errno>;
    /// Sets the calling thread's FS base (its thread pointer).
    fn set_fs_base(&mut self, addr: u64) -> Result<(), Errno>;
    /// The process's id.
    fn pid(&mut self) -> u64;
    /// The process's user id and primary group, as the kernel stamps them on every message
    /// the process sends.
    fn identity(&mut self) -> (u32, u32);
    /// Takes write away, for good, from the pages `start .. start + len` (whole pages) of
    /// the process's memory (the kernel's `vm_protect`). On an error nothing has changed.
    fn protect(&mut self, start: u64, len: u64) -> Result<(), Errno>;
    /// The console's modes for the process's job (`GetModes` on its job connection, `tty`).
    /// `ENOTTY` without one.
    fn term_modes(&mut self) -> Result<Modes, Errno>;
    /// Sets them (`SetModes`): `EIO` if the console refuses (the job is not in front),
    /// `ENOTTY` without a job connection.
    fn set_term_modes(&mut self, modes: Modes) -> Result<(), Errno>;
    /// The console's size (`GetSize`); `ENOTTY` without a job connection.
    fn term_size(&mut self) -> Result<Size, Errno>;
    /// Sends `HandlesInterrupts` on the process's `ctl` and gives `ctl` over (it is the
    /// caller's to close). `ENOENT` if there is no `ctl` (none given, or given over before).
    fn handle_interrupts(&mut self) -> Result<Handle, Errno>;
    /// Reads `ctl` until an `Interrupt` (`true`) or its end, the starter gone (`false`); other
    /// messages are let go. Waits while nothing has come if `wait`, else `EAGAIN`.
    fn next_interrupt(&mut self, ctl: Handle, wait: bool) -> Result<bool, Errno>;
    /// Ends the process with `code`.
    fn exit(&mut self, code: i32) -> !;
}

/// A process's Linux state over `O`: its descriptors, its mappings, its working directory.
pub struct Posix<O: Os> {
    os: O,
    fds: Table,
    mem: Mappings,
    cwd: String,
    /// Whether the start is marked ([`Posix::mark`]): the image's paths go to `sys`, and
    /// code is mapped only from there.
    secure: bool,
    /// Whether a marked start was given the handle `sys`. Without it the image's paths are
    /// refused.
    has_sys: bool,
    trace: bool,
    /// The numbers the trace has written.
    traced: BTreeSet<i64>,
    /// The unknown numbers already written to stderr.
    warned: BTreeSet<i64>,
    /// The wall clock at boot, read at the first real-time `clock_gettime`.
    wall_at_boot: Option<u64>,
    /// The termios the process last set (`TCSETS`); Linux's cooked defaults until then.
    termios: Option<Termios>,
    /// Whether `sumi_interrupt_fd` has given its descriptor.
    interrupts: bool,
    /// The permission bits a file `open` creates never gets (`umask`).
    umask: u32,
}

/// A slice of the program's memory.
///
/// # Safety
/// `ptr .. ptr + len` must be memory of the program's that nothing else uses meanwhile (the
/// C program passed it to a system call, as Linux's ABI says).
unsafe fn user<'a>(ptr: u64, len: u64) -> Result<&'a mut [u8], Errno> {
    if len == 0 {
        return Ok(&mut []);
    }
    if ptr == 0 || len > isize::MAX as u64 || ptr.checked_add(len).is_none() {
        return Err(EFAULT);
    }
    // SAFETY: the caller's.
    Ok(unsafe { core::slice::from_raw_parts_mut(ptr as *mut u8, len as usize) })
}

/// The address `by` bytes past the program's `ptr`; `EFAULT` past the end of memory (C's
/// values are never trusted to add up).
fn offset(ptr: u64, by: u64) -> Result<u64, Errno> {
    ptr.checked_add(by).ok_or(EFAULT)
}

/// Reads a `u64` of the program's at `ptr` (any alignment).
///
/// # Safety
/// As for [`user`], for 8 bytes.
unsafe fn read_u64(ptr: u64) -> Result<u64, Errno> {
    // SAFETY: the caller's.
    let bytes = unsafe { user(ptr, 8)? };
    Ok(u64::from_le_bytes(bytes.try_into().expect("8 bytes")))
}

/// Copies `bytes` to the program's memory at `ptr`.
///
/// # Safety
/// As for [`user`], for `bytes.len()` bytes.
unsafe fn put(ptr: u64, bytes: &[u8]) -> Result<(), Errno> {
    // SAFETY: the caller's.
    unsafe { user(ptr, bytes.len() as u64)? }.copy_from_slice(bytes);
    Ok(())
}

/// The NUL-terminated string of the program's at `ptr`, as UTF-8 (Sumi's paths are).
///
/// # Safety
/// `ptr` must point at a NUL-terminated string of the program's (or be null).
unsafe fn c_str<'a>(ptr: u64) -> Result<&'a str, Errno> {
    if ptr == 0 {
        return Err(EFAULT);
    }
    let mut len = 0;
    // SAFETY: the caller's: every byte up to the NUL is the string's.
    while unsafe { *(offset(ptr, len as u64)? as *const u8) } != 0 {
        len += 1;
        if len >= PATH_LIMIT {
            return Err(ENAMETOOLONG);
        }
    }
    // SAFETY: the `len` bytes just read.
    let bytes = unsafe { core::slice::from_raw_parts(ptr as *const u8, len) };
    core::str::from_utf8(bytes).map_err(|_| EINVAL)
}

/// The `iovec`s of `readv` or `writev` (`{ void *base; size_t len; }` each) as slices.
///
/// # Safety
/// `iov` must hold `count` `iovec`s of the program's, each naming its memory.
unsafe fn iovecs<'a>(iov: u64, count: u64) -> Result<Vec<&'a mut [u8]>, Errno> {
    if count > IOV_MAX {
        return Err(EINVAL);
    }
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        let at = offset(iov, 16 * i)?;
        // SAFETY: the caller's.
        let (base, len) = unsafe { (read_u64(at)?, read_u64(offset(at, 8)?)?) };
        // SAFETY: the caller's.
        out.push(unsafe { user(base, len)? });
    }
    Ok(out)
}

/// Where a copy's bytes come from ([`Posix::copy_of`]).
#[derive(Clone, Copy)]
enum Source {
    /// The file on this connection, read with `Read` requests.
    File(Handle),
    /// The descriptor's object (the image's, or a snapshot), read with `vmo_read`.
    Object(Handle),
}

/// Which of a process's two roots a path is sent to (phase 7.7 Task 8, invariant A8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Road {
    /// The process's own view (its `ns`): the path as the program sees it, absolute.
    View,
    /// The system image as the starter of a marked start gave it (the handle `sys`): the
    /// path below the image's root, with no leading slash (empty: the root itself).
    Sys,
}

/// `path` (absolute, normalised) as a path below the system image's root, if it is in the
/// image: `/sys` and what is below it (`/sys/lib/x` is `lib/x`, `/sys` itself the empty
/// path), and `/bin` and what is below it (`/bin/x` is `bin/x`: every view's `/bin` is the
/// image's `bin`, invariant N11). `None` for any other path, a name that only starts like
/// one (`/system`, `/binx`) among them.
pub fn image_path(path: &str) -> Option<&str> {
    let below = |root: &str| match path.strip_prefix(root)? {
        "" => Some(""),
        rest => rest.strip_prefix('/'),
    };
    if let Some(rest) = below("/sys") {
        return Some(rest);
    }
    // `bin/…`: the path less its leading slash.
    below("/bin").map(|_| &path[1..])
}

/// `p` (normalised; absolute, or below a directory with no leading slash) split into the
/// directory that holds it and its last name; `None` for the root (`/`, or the empty path).
fn split(p: &str) -> Option<(&str, &str)> {
    match p.rfind('/') {
        Some(i) if i + 1 < p.len() => Some((&p[..i], &p[i + 1..])),
        Some(_) => None,
        None if p.is_empty() => None,
        None => Some(("", p)),
    }
}

/// Where a rename of `old` to `new` (both normalised, both absolute or both below one
/// directory with no leading slash) is sent: the deepest directory holding both, and each
/// path below it (as `std` on Sumi does it). `None` if either is the root.
fn rename_parts(old: &str, new: &str) -> Option<(String, String, String)> {
    let (old_dir, _) = split(old)?;
    let (new_dir, _) = split(new)?;
    let absolute = old.starts_with('/');
    let a: Vec<&str> = old_dir.split('/').filter(|c| !c.is_empty()).collect();
    let b: Vec<&str> = new_dir.split('/').filter(|c| !c.is_empty()).collect();
    let common = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let mut dir = String::new();
    for c in &a[..common] {
        if absolute || !dir.is_empty() {
            dir.push('/');
        }
        dir.push_str(c);
    }
    let rest = |p: &str| p[dir.len()..].trim_start_matches('/').to_string();
    Some((dir.clone(), rest(old), rest(new)))
}

/// Linux's `struct stat` (x86_64) for a node of `kind` with `stat`. `st_dev` and `st_ino` are
/// the reply's `service_id` and `file_id` (phase 7.7): one pair exactly for one file, which
/// is how musl (its loader, for one) tells whether two paths are the same file. Zeros from a
/// server that names no files.
fn kstat(kind: u32, stat: &StatReply) -> [u8; STAT_SIZE] {
    let file_type = match kind {
        kind::DIR | kind::REMOTE => S_IFDIR,
        kind::SERVICE => S_IFCHR,
        _ => S_IFREG,
    };
    let mut st = [0u8; STAT_SIZE];
    let mut put64 = |at: usize, v: u64| st[at..at + 8].copy_from_slice(&v.to_le_bytes());
    put64(0, stat.service_id); // st_dev
    put64(8, stat.file_id); // st_ino
    if !ARM_ABI {
        put64(16, 1);
    } // st_nlink
    put64(48, stat.size); // st_size
    put64(56, 4096); // st_blksize
    put64(64, stat.size.div_ceil(512)); // st_blocks
    let (sec, nsec) = (stat.mtime_ns / NANOS, stat.mtime_ns % NANOS);
    for at in [72, 88, 104] {
        // st_atim, st_mtim, st_ctim: the last change is all Sumi keeps.
        put64(at, sec);
        put64(at + 8, nsec);
    }
    let mode = file_type | u32::from(stat.mode & MODE_BITS);
    if ARM_ABI {
        st[20..24].copy_from_slice(&1u32.to_le_bytes());
    }
    st[MODE_AT..MODE_AT + 4].copy_from_slice(&mode.to_le_bytes());
    let uid = if ARM_ABI { 24 } else { 28 };
    st[uid..uid + 4].copy_from_slice(&stat.uid.to_le_bytes());
    st[uid + 4..uid + 8].copy_from_slice(&stat.gid.to_le_bytes());
    st
}

/// Linux's `struct stat` for `/dev/null`: a character device (1, 3) anyone may read and
/// write, with no file behind it (`st_dev` and `st_ino` are zeros).
fn null_stat() -> [u8; STAT_SIZE] {
    let mut st = kstat(kind::FILE, &StatReply::default());
    st[MODE_AT..MODE_AT + 4].copy_from_slice(&(S_IFCHR | 0o666).to_le_bytes());
    st[RDEV_AT..RDEV_AT + 8].copy_from_slice(&NULL_RDEV.to_le_bytes()); // st_rdev
    st
}

impl<O: Os> Posix<O> {
    /// A process over `os` with no descriptors, started in `cwd` (`/` if it is not an
    /// absolute UTF-8 path), tracing calls if `trace`.
    pub fn new(os: O, cwd: &[u8], trace: bool) -> Posix<O> {
        let cwd = match core::str::from_utf8(cwd) {
            Ok(c) if c.starts_with('/') => c.to_string(),
            _ => "/".to_string(),
        };
        Posix {
            os,
            fds: Table::new(),
            mem: Mappings::new(),
            cwd,
            secure: false,
            has_sys: false,
            trace,
            traced: BTreeSet::new(),
            warned: BTreeSet::new(),
            wall_at_boot: None,
            termios: None,
            interrupts: false,
            umask: UMASK_AT_START,
        }
    }

    /// Applies the start-up message's `flags` (`sumi_proto::startup`): with `FLAG_SECURE`
    /// the start is marked (see the module docs), and `has_sys` says whether the starter
    /// gave the handle `sys` (the [`Os`]'s [`Road::Sys`]). Without the flag nothing
    /// changes, whatever `has_sys` says. Called once, before the program runs.
    pub fn mark(&mut self, flags: u8, has_sys: bool) {
        self.secure = flags & sumi_proto::startup::FLAG_SECURE != 0;
        self.has_sys = self.secure && has_sys;
    }

    /// Whether the start is marked: `AT_SECURE` in the start-up vector.
    pub fn secure(&self) -> bool {
        self.secure
    }

    /// Where `path` (absolute, normalised: [`Posix::resolve`]'s) is sent, and as what. In a
    /// marked process a path at or below `/sys` or `/bin` goes to `sys`, as a path below the
    /// image's root, or is `EACCES` if the starter gave no `sys`; every other path, and
    /// every path of an unmarked process, goes to the view as it is.
    fn road<'p>(&self, path: &'p str) -> Result<(Road, &'p str), Errno> {
        if !self.secure {
            return Ok((Road::View, path));
        }
        match image_path(path) {
            None => Ok((Road::View, path)),
            Some(below) if self.has_sys => Ok((Road::Sys, below)),
            Some(_) => Err(EACCES),
        }
    }

    /// The descriptors (`_start` puts 0–2 in).
    pub fn fds(&mut self) -> &mut Table {
        &mut self.fds
    }

    /// The system under it.
    pub fn os(&self) -> &O {
        &self.os
    }

    /// What the process's `mmap`s made.
    pub fn mappings(&self) -> &Mappings {
        &self.mem
    }

    /// Notes that the pages `start .. start + len` lost write for good before this state
    /// was there (a static program's own start lowers its RELRO run first of all).
    pub fn note_lowered(&mut self, start: u64, len: u64) {
        let first = start - start % PAGE;
        if let Some(end) = start
            .checked_add(len)
            .and_then(|end| end.checked_next_multiple_of(PAGE))
            .filter(|&end| first < end)
        {
            self.mem.lower(first, end);
        }
    }

    /// The system under it, to change.
    pub fn os_mut(&mut self) -> &mut O {
        &mut self.os
    }

    /// `sumi_interrupt_fd()` (see the module docs): a descriptor (the lowest free) that reads
    /// one byte, `0x03`, for each Ctrl+C. `EBUSY` once it was given; what [`Os::handle_interrupts`]
    /// says if there is no `ctl`; `EMFILE` with no free number (`ctl` is closed then, and the
    /// starter ends the program on Ctrl+C).
    pub fn interrupt_fd(&mut self) -> Result<i32, Errno> {
        if self.interrupts {
            return Err(EBUSY);
        }
        let ctl = self.os.handle_interrupts()?;
        self.interrupts = true;
        self.fds.insert(Fd::Interrupt(ctl)).inspect_err(|_| {
            self.os.close(ctl);
        })
    }

    /// Turns the trace on or off.
    pub fn set_trace(&mut self, trace: bool) {
        self.trace = trace;
    }

    /// Answers the Linux system call `n` with the arguments `a`: its value, or `-errno`.
    pub fn syscall(&mut self, n: i64, a: [u64; 6]) -> i64 {
        if self.trace && self.traced.insert(n) {
            self.say(&alloc::format!("sumi-posix: call {n}\n"));
        }
        match self.call(n, a) {
            Ok(v) => v,
            Err(e) => -i64::from(e),
        }
    }

    /// Writes `text` to stderr (descriptor 2), if it is open; errors are dropped.
    pub fn say(&mut self, text: &str) {
        let _ = self.write_one(2, text.as_bytes());
    }

    fn call(&mut self, n: i64, a: [u64; 6]) -> Result<i64, Errno> {
        // A descriptor is a C `int`.
        let fd = a[0] as i32;
        // SAFETY (every `unsafe` below): the pointers and lengths are the C program's own, as
        // Linux's ABI for call `n` lays them out (see the module docs).
        match n {
            nr::READ => {
                let buf = unsafe { user(a[1], a[2])? };
                self.read_one(fd, buf, true).map(|n| n as i64)
            }
            nr::WRITE => {
                let buf = unsafe { user(a[1], a[2])? };
                self.write_one(fd, buf).map(|n| n as i64)
            }
            nr::READV => self.readv(fd, unsafe { iovecs(a[1], a[2])? }),
            nr::WRITEV => self.writev(fd, unsafe { iovecs(a[1], a[2])? }),
            // The mode is a C `mode_t` (`unsigned int`).
            nr::OPEN => self.open(unsafe { c_str(a[0])? }, a[1], a[2] as u32),
            nr::OPENAT => {
                let path = unsafe { c_str(a[1])? };
                if fd != AT_FDCWD && !path.starts_with('/') {
                    // Descriptors of directories are not resolved against (yet).
                    return Err(if self.fds.get(fd).is_some() {
                        ENOTSUP
                    } else {
                        EBADF
                    });
                }
                self.open(path, a[2], a[3] as u32)
            }
            nr::CLOSE => {
                let os = &mut self.os;
                self.fds.close(fd, |h| os.close(h)).map(|()| 0)
            }
            nr::STAT => {
                let path = self.resolve(unsafe { c_str(a[0])? })?;
                if path == DEV_NULL {
                    return unsafe { put(a[1], &null_stat()) }.map(|()| 0);
                }
                let (road, to) = self.road(&path)?;
                let (conn, kind) = self.os.open(road, to, 0, 0)?;
                let stat = self.node_stat(conn, kind);
                self.os.close(conn);
                unsafe { put(a[1], &kstat(kind, &stat?)) }.map(|()| 0)
            }
            nr::FSTAT => {
                let st = self.using(fd, |p, fd| match fd {
                    // A stream is a FIFO, the owner's to read or write.
                    Fd::Stream(..) | Fd::Interrupt(_) => {
                        let mut st = kstat(kind::FILE, &StatReply::default());
                        st[24..28].copy_from_slice(&(S_IFIFO | 0o600).to_le_bytes());
                        Ok(st)
                    }
                    Fd::Null => Ok(null_stat()),
                    Fd::File(f) => {
                        let kind = if f.dir { kind::DIR } else { kind::FILE };
                        Ok(kstat(kind, &p.node_stat(f.conn, kind)?))
                    }
                })?;
                unsafe { put(a[1], &st) }.map(|()| 0)
            }
            nr::LSEEK => self.lseek(fd, a[1] as i64, a[2]),
            nr::PREAD64 => {
                let buf = unsafe { user(a[1], a[2])? };
                self.pread(fd, buf, a[3] as i64).map(|n| n as i64)
            }
            // The timeout is a C `int`. Waiting is phase 13's.
            nr::POLL if a[2] as i32 != 0 => Err(ENOSYS),
            nr::POLL => {
                if a[1] > MAX_FDS as u64 {
                    return Err(EINVAL);
                }
                let entries = unsafe { user(a[0], a[1] * POLLFD_SIZE)? };
                let mut ready = 0;
                // A `struct pollfd`: the descriptor, the events asked, the events found.
                for entry in entries.as_chunks_mut::<{ POLLFD_SIZE as usize }>().0 {
                    let n = i32::from_le_bytes(entry[..4].try_into().expect("4 bytes"));
                    let revents = if n < 0 {
                        // Linux skips a negative number.
                        [0, 0]
                    } else if self.fds.get(n).is_none() {
                        POLLNVAL.to_le_bytes()
                    } else {
                        // The events asked for: nothing is known to the contrary.
                        [entry[4], entry[5]]
                    };
                    entry[6..8].copy_from_slice(&revents);
                    ready += i64::from(revents != [0, 0]);
                }
                Ok(ready)
            }
            // A descriptor is a C `int`.
            nr::MMAP => self.mmap(a[0], a[1], a[2], a[3], a[4] as i32, a[5]),
            nr::MPROTECT => self.mprotect(a[0], a[1], a[2]),
            nr::MUNMAP => self.mem.munmap(&mut self.os, a[0], a[1]).map(|()| 0),
            nr::BRK => Ok(0),
            // Linux takes only its own signal set's size, so nothing is written past C's.
            nr::RT_SIGACTION | nr::RT_SIGPROCMASK if a[3] != SIGSET_SIZE => Err(EINVAL),
            nr::RT_SIGACTION => {
                if a[2] != 0 {
                    // The old action (`struct k_sigaction`: handler, flags, restorer, mask):
                    // none (`SIG_DFL`, no flags, an empty mask).
                    unsafe { put(a[2], &[0u8; 24 + SIGSET_SIZE as usize]) }?;
                }
                Ok(0)
            }
            nr::RT_SIGPROCMASK => {
                if a[2] != 0 {
                    // The old mask: nothing blocked.
                    unsafe { put(a[2], &[0u8; SIGSET_SIZE as usize]) }?;
                }
                Ok(0)
            }
            nr::IOCTL => {
                self.fds.get(fd).ok_or(EBADF)?;
                if !self.fds.is_terminal(fd) {
                    return Err(ENOTTY);
                }
                // A request is a C `int` (musl passes it so).
                self.terminal_ioctl(a[1] & 0xffff_ffff, a[2])
            }
            nr::ACCESS => {
                let path = self.resolve(unsafe { c_str(a[0])? })?;
                if path == DEV_NULL {
                    return Ok(0);
                }
                let (road, to) = self.road(&path)?;
                let (conn, _) = self.os.open(road, to, 0, 0)?;
                self.os.close(conn);
                Ok(0)
            }
            nr::NANOSLEEP => {
                let (sec, nsec) = unsafe { (read_u64(a[0])? as i64, read_u64(offset(a[0], 8)?)?) };
                if sec < 0 || nsec >= NANOS {
                    return Err(EINVAL);
                }
                let span = (sec as u64).saturating_mul(NANOS).saturating_add(nsec);
                let deadline = self.os.monotonic_ns().saturating_add(span);
                self.os.sleep_until(deadline);
                Ok(0)
            }
            nr::GETPID | nr::SET_TID_ADDRESS => Ok(i64::from(self.os.pid() as i32)),
            nr::GETUID | nr::GETEUID => Ok(i64::from(self.os.identity().0)),
            nr::GETGID | nr::GETEGID => Ok(i64::from(self.os.identity().1)),
            nr::EXIT | nr::EXIT_GROUP => self.os.exit(a[0] as i32 & 0xff),
            nr::FCNTL => self.fcntl(fd, a[1], a[2]),
            nr::GETCWD => {
                let len = self.cwd.len() as u64 + 1;
                if a[1] < len {
                    return Err(ERANGE);
                }
                let buf = unsafe { user(a[0], len)? };
                buf[..self.cwd.len()].copy_from_slice(self.cwd.as_bytes());
                buf[self.cwd.len()] = 0;
                Ok(len as i64)
            }
            nr::RENAME => {
                let old = self.resolve(unsafe { c_str(a[0])? })?;
                let new = self.resolve(unsafe { c_str(a[1])? })?;
                let ((old_road, old), (new_road, new)) = (self.road(&old)?, self.road(&new)?);
                if old_road != new_road {
                    // Between the image and the view: two servers.
                    return Err(EXDEV);
                }
                let (dir, from, to) = rename_parts(old, new).ok_or(EBUSY)?;
                match self.os.rename(old_road, &dir, &from, &to) {
                    // Across servers, as across mounts on Linux.
                    Err(ENOTSUP) => Err(EXDEV),
                    other => other.map(|()| 0),
                }
            }
            nr::MKDIR => {
                let path = self.resolve(unsafe { c_str(a[0])? })?;
                let (road, to) = self.road(&path)?;
                let (dir, name) = split(to).ok_or(EEXIST)?;
                self.os
                    .mkdir(road, dir, name, a[1] as u16 & MODE_BITS)
                    .map(|()| 0)
            }
            nr::CHMOD => {
                let path = self.resolve(unsafe { c_str(a[0])? })?;
                let (road, to) = self.road(&path)?;
                // Sumi has no root to set a mode on through a directory: as Linux answers a
                // node that is not the caller's.
                let (dir, name) = split(to).ok_or(EPERM)?;
                // A C `mode_t`: the bits a mode has.
                let mode = (a[1] as u32 & u32::from(MODE_BITS)) as u16;
                self.os.set_mode(road, dir, name, mode).map(|()| 0)
            }
            nr::UMASK => {
                let old = self.umask;
                self.umask = a[0] as u32 & PERMISSIONS;
                Ok(i64::from(old))
            }
            // Sumi has no links: a path that is there is not one (`EINVAL`), else `ENOENT`
            // (or whatever else the server answers). The buffer is never written.
            nr::READLINK => {
                let path = self.resolve(unsafe { c_str(a[0])? })?;
                if path == DEV_NULL {
                    return Err(EINVAL);
                }
                let (road, to) = self.road(&path)?;
                let (conn, _) = self.os.open(road, to, 0, 0)?;
                self.os.close(conn);
                Err(EINVAL)
            }
            nr::UNLINK => {
                let path = self.resolve(unsafe { c_str(a[0])? })?;
                let (road, to) = self.road(&path)?;
                let (conn, kind) = self.os.open(road, to, 0, 0)?;
                self.os.close(conn);
                if kind == kind::DIR {
                    return Err(EISDIR);
                }
                let (dir, name) = split(to).ok_or(EISDIR)?;
                self.os.unlink(road, dir, name).map(|()| 0)
            }
            nr::ARCH_PRCTL if a[0] == ARCH_SET_FS => self.os.set_fs_base(a[1]).map(|()| 0),
            nr::ARCH_PRCTL => Err(EINVAL),
            nr::CLOCK_GETTIME => {
                let now = self.os.monotonic_ns();
                let ns = match a[0] {
                    CLOCK_MONOTONIC
                    | CLOCK_MONOTONIC_RAW
                    | CLOCK_MONOTONIC_COARSE
                    | CLOCK_BOOTTIME => now,
                    CLOCK_REALTIME | CLOCK_REALTIME_COARSE => {
                        let os = &mut self.os;
                        let boot = *self
                            .wall_at_boot
                            .get_or_insert_with(|| os.wall_at_boot_ns());
                        boot.saturating_add(now)
                    }
                    _ => return Err(EINVAL),
                };
                let mut ts = [0u8; 16];
                ts[..8].copy_from_slice(&(ns / NANOS).to_le_bytes());
                ts[8..].copy_from_slice(&(ns % NANOS).to_le_bytes());
                unsafe { put(a[1], &ts) }.map(|()| 0)
            }
            nr::GETRANDOM => {
                let buf = unsafe { user(a[0], a[1])? };
                self.os.random(buf).map(|()| a[1] as i64)
            }
            // Expected and harmless: musl's allocator does without them.
            nr::MADVISE | nr::MREMAP => Err(ENOSYS),
            _ => {
                if self.warned.insert(n) {
                    self.say(&alloc::format!("sumi-posix: no syscall {n}\n"));
                }
                Err(ENOSYS)
            }
        }
    }

    /// The terminal's `ioctl` `request` on a marked descriptor, with its argument `arg` (a
    /// pointer of the program's): see the module docs.
    fn terminal_ioctl(&mut self, request: u64, arg: u64) -> Result<i64, Errno> {
        // SAFETY (each `unsafe`): `arg` points at the request's struct, as Linux's ABI says.
        match request {
            termios::TCGETS => {
                let modes = self.os.term_modes()?;
                let kept = self.termios.unwrap_or(Termios::linux_cooked());
                unsafe { put(arg, &termios::report(&kept, modes).to_bytes()) }.map(|()| 0)
            }
            termios::TCSETS | termios::TCSETSW | termios::TCSETSF => {
                let given = unsafe { user(arg, KERNEL_TERMIOS_SIZE as u64)? };
                let mut bytes = [0u8; KERNEL_TERMIOS_SIZE];
                bytes.copy_from_slice(given);
                let t = Termios::from_bytes(&bytes);
                self.os.set_term_modes(t.modes())?;
                self.termios = Some(t);
                Ok(0)
            }
            termios::TIOCGWINSZ => {
                let size = self.os.term_size()?;
                unsafe { put(arg, &termios::winsize(size)) }.map(|()| 0)
            }
            _ => Err(ENOTTY),
        }
    }

    /// `path` of the program's, resolved against the working directory.
    fn resolve(&self, path: &str) -> Result<String, Errno> {
        if path.is_empty() {
            return Err(ENOENT);
        }
        sumi_proto::path::join_normalised(&self.cwd, path).map_err(from_status)
    }

    /// The `Stat` of a node of `kind` on `conn`: a directory whose server does not answer it
    /// (the namespace service's) is given zeros, as `std` on Sumi does.
    fn node_stat(&mut self, conn: Handle, kind: u32) -> Result<StatReply, Errno> {
        match self.os.stat(conn) {
            Err(_) if kind != kind::FILE => Ok(StatReply {
                kind,
                ..StatReply::default()
            }),
            other => other,
        }
    }

    /// Runs `f` on descriptor `n` between [`Table::begin`] and [`Table::end`], so a `close`
    /// meanwhile leaves its handle open and its number taken until `f` is done.
    fn using<R>(
        &mut self,
        n: i32,
        f: impl FnOnce(&mut Self, Fd) -> Result<R, Errno>,
    ) -> Result<R, Errno> {
        let fd = self.fds.begin(n)?;
        let result = f(self, fd);
        let os = &mut self.os;
        self.fds.end(n, |h| os.close(h));
        result
    }

    /// Sets file descriptor `n`'s offset to `offset`. Called inside [`using`](Self::using),
    /// before its [`Table::end`], so the number still names the descriptor the call began on
    /// (P5): a `close` meanwhile leaves nothing to change, and no `open` can have reused it.
    fn set_offset(&mut self, n: i32, offset: u64) {
        self.fds.update(n, |fd| {
            if let Fd::File(f) = fd {
                f.offset = offset;
            }
        });
    }

    /// Reads from descriptor `n` into `buf`: a stream's waiting bytes (waiting for some if
    /// `wait`), or a file's at its offset, as much as there is up to `buf`'s length.
    fn read_one(&mut self, n: i32, buf: &mut [u8], wait: bool) -> Result<usize, Errno> {
        self.using(n, |p, fd| match fd {
            Fd::Stream(h, End::Reader) => p.os.stream_read(h, buf, wait),
            Fd::Stream(_, End::Writer) => Err(EBADF),
            // `/dev/null` is always at its end.
            Fd::Null => Ok(0),
            Fd::Interrupt(_) if buf.is_empty() => Ok(0),
            Fd::Interrupt(ctl) => {
                if p.os.next_interrupt(ctl, wait)? {
                    buf[0] = CTRL_C;
                    Ok(1)
                } else {
                    Ok(0)
                }
            }
            Fd::File(File {
                readable: false, ..
            }) => Err(EBADF),
            Fd::File(File { dir: true, .. }) => Err(EISDIR),
            Fd::File(f) => {
                let done = p.read_file(f.conn, f.offset, buf)?;
                p.set_offset(n, f.offset + done as u64);
                Ok(done)
            }
        })
    }

    /// Reads the file `conn` from `offset` on into `buf`, as much as there is up to
    /// `buf`'s length (a server may answer a request with less than was asked); after an
    /// error, what was read before it.
    fn read_file(&mut self, conn: Handle, offset: u64, buf: &mut [u8]) -> Result<usize, Errno> {
        let mut done = 0;
        while done < buf.len() {
            let Some(at) = offset.checked_add(done as u64) else {
                break;
            };
            match self.os.read_at(conn, at, &mut buf[done..]) {
                Ok(0) => break,
                Ok(k) => done += k.min(buf.len() - done),
                Err(e) if done == 0 => return Err(e),
                Err(_) => break,
            }
        }
        Ok(done)
    }

    /// `pread64`: reads the file `n` at `offset` into `buf`; the descriptor's own offset
    /// stays where it is. `ESPIPE` for what has no places to read at (a stream).
    fn pread(&mut self, n: i32, buf: &mut [u8], offset: i64) -> Result<usize, Errno> {
        self.using(n, |p, fd| match fd {
            Fd::Stream(..) | Fd::Interrupt(_) => Err(ESPIPE),
            Fd::Null => Ok(0),
            Fd::File(File {
                readable: false, ..
            }) => Err(EBADF),
            Fd::File(File { dir: true, .. }) => Err(EISDIR),
            Fd::File(f) => {
                let offset = u64::try_from(offset).map_err(|_| EINVAL)?;
                p.read_file(f.conn, offset, buf)
            }
        })
    }

    /// Writes all of `buf` to descriptor `n` (a file at its offset, or its end if opened
    /// for append); after an error, what was written before it.
    fn write_one(&mut self, n: i32, buf: &[u8]) -> Result<usize, Errno> {
        self.using(n, |p, fd| {
            // Where a file's bytes go: its end for append (its size first, as `std` on Sumi
            // emulates it), else its offset.
            let start = match fd {
                // `/dev/null` takes everything and keeps nothing.
                Fd::Null => return Ok(buf.len()),
                Fd::Stream(_, End::Reader)
                | Fd::Interrupt(_)
                | Fd::File(File {
                    writable: false, ..
                }) => {
                    return Err(EBADF);
                }
                Fd::File(File { dir: true, .. }) => return Err(EISDIR),
                Fd::File(f) if f.append => p.os.stat(f.conn)?.size,
                Fd::File(f) => f.offset,
                Fd::Stream(..) => 0,
            };
            let mut done = 0;
            while done < buf.len() {
                let wrote = match fd {
                    Fd::File(f) => p.os.write_at(f.conn, start + done as u64, &buf[done..]),
                    Fd::Stream(h, _) => p.os.stream_write(h, &buf[done..]),
                    // Never reached: answered above.
                    Fd::Interrupt(_) | Fd::Null => Err(EBADF),
                };
                match wrote {
                    Ok(0) => break,
                    Ok(k) => done += k.min(buf.len() - done),
                    Err(e) if done == 0 => return Err(e),
                    Err(_) => break,
                }
            }
            if done == 0 && !buf.is_empty() {
                return Err(EIO);
            }
            p.set_offset(n, start + done as u64);
            Ok(done)
        })
    }

    /// `readv`: fills the buffers in order; only the first read of a stream waits, and a
    /// short read ends it.
    fn readv(&mut self, n: i32, bufs: Vec<&mut [u8]>) -> Result<i64, Errno> {
        let mut total = 0;
        for buf in bufs {
            if buf.is_empty() {
                continue;
            }
            let want = buf.len();
            match self.read_one(n, buf, total == 0) {
                Ok(k) => {
                    total += k;
                    if k < want {
                        break;
                    }
                }
                Err(e) if total == 0 => return Err(e),
                Err(_) => break,
            }
        }
        if total == 0 {
            // A descriptor that cannot be read is an error even with nothing to read.
            self.fds.get(n).ok_or(EBADF)?;
        }
        Ok(total as i64)
    }

    /// `writev`: writes the buffers in order.
    fn writev(&mut self, n: i32, bufs: Vec<&mut [u8]>) -> Result<i64, Errno> {
        if let Some(Fd::Stream(_, End::Reader) | Fd::Interrupt(_)) | None = self.fds.get(n) {
            return Err(EBADF);
        }
        let mut total = 0;
        for buf in bufs {
            if buf.is_empty() {
                continue;
            }
            match self.write_one(n, buf) {
                Ok(k) => {
                    total += k;
                    if k < buf.len() {
                        break;
                    }
                }
                Err(e) if total == 0 => return Err(e),
                Err(_) => break,
            }
        }
        Ok(total as i64)
    }

    /// `open` of the program's `path` with Linux's `flags` and, for a file it creates, `mode`
    /// (phase 7.8 Task 6, ruling 78-D14; phase 10 stage 3 Task 1): with `O_CREAT` the one
    /// `Open` carries `mode`'s permission bits less the `umask`, so the file is made with them
    /// (a file that is there already keeps its own mode, and `O_EXCL` makes that `EEXIST`).
    fn open(&mut self, path: &str, flags: u64, mode: u32) -> Result<i64, Errno> {
        let path = self.resolve(path)?;
        let access = flags & O_ACCMODE;
        if access == O_ACCMODE {
            return Err(EINVAL);
        }
        if path == DEV_NULL {
            // No server has it: answered here, with no handle behind the number.
            if flags & O_DIRECTORY != 0 {
                return Err(ENOTDIR);
            }
            return self.fds.insert(Fd::Null).map(i64::from);
        }
        let (readable, writable) = (access != 1, access != 0);
        let creates = flags & O_CREAT != 0;
        let mut open = 0;
        // Sumi's servers make a file only on a connection that may write it.
        if writable || creates {
            open |= dir::WRITE;
        }
        if creates {
            open |= dir::CREATE;
        }
        if writable && flags & O_TRUNC != 0 {
            open |= dir::TRUNCATE;
        }
        if flags & O_DIRECTORY != 0 {
            open |= dir::DIRECTORY;
        }
        let (road, to) = self.road(&path)?;
        // At most 0o777: fits.
        let create_mode = if creates {
            (mode & PERMISSIONS & !self.umask) as u16
        } else {
            0
        };
        if creates && flags & O_EXCL != 0 {
            open |= dir::EXCLUSIVE;
        }
        let (conn, kind) = self.os.open(road, to, open, create_mode)?;
        let is_dir = kind == kind::DIR;
        let refused = if is_dir && writable {
            Some(EISDIR)
        } else if !is_dir && flags & O_DIRECTORY != 0 {
            Some(ENOTDIR)
        } else {
            None
        };
        if let Some(e) = refused {
            self.os.close(conn);
            return Err(e);
        }
        let fd = Fd::File(File {
            append: flags & O_APPEND != 0,
            through_sys: road == Road::Sys,
            ..File::new(conn, readable, writable, is_dir)
        });
        match self.fds.insert(fd) {
            Ok(n) => Ok(i64::from(n)),
            Err(e) => {
                self.os.close(conn);
                Err(e)
            }
        }
    }

    fn lseek(&mut self, n: i32, offset: i64, whence: u64) -> Result<i64, Errno> {
        self.using(n, |p, fd| {
            let f = match fd {
                Fd::File(f) => f,
                // Always at its start, as on Linux.
                Fd::Null => return Ok(0),
                Fd::Stream(..) | Fd::Interrupt(_) => return Err(ESPIPE),
            };
            let base = match whence {
                SEEK_SET => 0,
                SEEK_CUR => f.offset,
                SEEK_END => p.node_stat(f.conn, kind::FILE)?.size,
                _ => return Err(EINVAL),
            };
            let new = base
                .checked_add_signed(offset)
                .filter(|&o| o <= i64::MAX as u64)
                .ok_or(EINVAL)?;
            p.set_offset(n, new);
            Ok(new as i64)
        })
    }

    /// `mmap(addr, len, prot, flags, fd, off)`: see the module docs.
    fn mmap(
        &mut self,
        addr: u64,
        len: u64,
        prot: u64,
        flags: u64,
        fd: i32,
        off: u64,
    ) -> Result<i64, Errno> {
        if len == 0 {
            return Err(EINVAL);
        }
        let len = len.checked_next_multiple_of(PAGE).ok_or(ENOMEM)?;
        let shared = match flags & MAP_TYPE {
            MAP_SHARED => true,
            MAP_PRIVATE => false,
            _ => return Err(EINVAL),
        };
        if flags & MAP_FIXED_NOREPLACE != 0 {
            return Err(EINVAL);
        }
        // A fixed place: only inside one reservation of this process's own (Review Focus
        // 4), decided before anything is asked of the system.
        let at = if flags & MAP_FIXED != 0 {
            let inside = addr.is_multiple_of(PAGE)
                && addr
                    .checked_add(len)
                    .is_some_and(|end| self.mem.in_one_reservation(addr, end));
            if !inside {
                return Err(EINVAL);
            }
            Some(addr)
        } else {
            None
        };
        // W^X: nothing is writable and executable.
        if prot & PROT_WRITE != 0 && prot & PROT_EXEC != 0 {
            return Err(EACCES);
        }
        if flags & MAP_ANONYMOUS == 0 {
            if !off.is_multiple_of(PAGE) {
                return Err(EINVAL);
            }
            return self.using(fd, |p, f| p.map_file(fd, f, at, len, prot, shared, off));
        }
        // Anonymous memory is writable, so never executable.
        if prot & PROT_EXEC != 0 {
            return Err(EACCES);
        }
        let Some(at) = at else {
            // Read-write whatever `prot` asks (mallocng maps `PROT_NONE` and then
            // `mprotect`s it).
            return self.mem.mmap(&mut self.os, len).map(|a| a as i64);
        };
        // A library's zero pages: a fresh object in place of what is there.
        let object = self.os.object(len)?;
        let mapped = self.os.map_object(object, at, 0, len, Access::Write, true);
        // The mapping holds the object.
        self.os.close(object);
        mapped?;
        self.mem.set_pages(at, at + len, Page::Private);
        Ok(at as i64)
    }

    /// The file part of [`mmap`](Self::mmap): maps `len` bytes (whole pages) of the
    /// descriptor `n` (`fd`, begun by the caller) from the offset `off` (whole pages), at
    /// `at` (a range inside one reservation) or in a reservation made for it.
    #[expect(
        clippy::too_many_arguments,
        reason = "mmap's own six, and the descriptor"
    )]
    fn map_file(
        &mut self,
        n: i32,
        fd: Fd,
        at: Option<u64>,
        len: u64,
        prot: u64,
        shared: bool,
        off: u64,
    ) -> Result<i64, Errno> {
        let file = match fd {
            Fd::File(f) if !f.dir => f,
            _ => return Err(ENODEV),
        };
        if !file.readable {
            return Err(EACCES);
        }
        let (write, exec) = (prot & PROT_WRITE != 0, prot & PROT_EXEC != 0);
        // A file is never written through a mapping.
        if shared && write {
            return Err(EACCES);
        }
        // A marked process takes code only from the image as its starter gave it: a file it
        // opened through its view gives none, whatever its path is and whatever its server
        // would hand out, and the server is not asked (invariant A8).
        if exec && self.secure && !file.through_sys {
            return Err(EACCES);
        }
        // One object per descriptor (ruling 78-D17): a mapping to read or to run asks for it
        // (once: the answer is the descriptor's). A mapping to write is a copy whatever the
        // file is and asks for nothing: of the descriptor's object if it has one, else of
        // the file.
        let object = if write {
            file.shared
        } else {
            self.file_object(n, file)?
        };
        // The one place that says whether a file gives executable pages (R1, invariant
        // P11): only one whose server handed out its object (the system image's) or a
        // snapshot (`ramfsd`, for a process with the file's execute bit): frozen objects,
        // which nobody writes again. (A marked process asked more above: the file was
        // opened through `sys`.)
        if exec && !matches!(object, Shared::Object(..) | Shared::Empty) {
            return Err(EACCES);
        }
        // Where: the fixed place, or a reservation of the whole length.
        let (start, fresh) = match at {
            Some(at) => (at, false),
            None => (self.mem.reserve(&mut self.os, len)?, true),
        };
        let mapped = self.map_file_pages(file, object, start, len, off, write, exec, !fresh);
        let have = match mapped {
            Ok(have) => have,
            Err(e) => {
                if fresh {
                    self.mem.unreserve(&mut self.os, start);
                }
                return Err(e);
            }
        };
        if !fresh && have < len {
            // What was mapped where the file does not reach is the old mapping's: gone,
            // as on Linux those pages are the new mapping's and hold nothing.
            self.os.unmap_held(start + have, len - have)?;
            self.mem.set_pages(start + have, start + len, Page::Hole);
        }
        Ok(start as i64)
    }

    /// Maps the pages `file` has in `off .. off + len` at `start` (inside a reservation;
    /// `replace`: in place of what is there) and notes them: pages of the file's `object`
    /// mapped in place, or a fresh copy (to `write`: copied out of `object` if the
    /// descriptor has one, else read from the file; to read a file with no object: read
    /// from the file). How many bytes of pages were mapped: less than `len` if the file (or
    /// the object) ends before. On an error nothing is mapped or noted.
    #[expect(clippy::too_many_arguments, reason = "one mapping, said once")]
    fn map_file_pages(
        &mut self,
        file: File,
        object: Shared,
        start: u64,
        len: u64,
        off: u64,
        write: bool,
        exec: bool,
        replace: bool,
    ) -> Result<u64, Errno> {
        // The bytes of whole pages the file has from `off` on, at most `len`.
        let pages_of = |size: u64| {
            size.div_ceil(PAGE)
                .saturating_mul(PAGE)
                .saturating_sub(off)
                .min(len)
        };
        let (have, page) = match object {
            Shared::Empty => (0, Page::Hole),
            Shared::Object(object, size) if write => {
                let have = pages_of(size);
                if have > 0 {
                    let bytes = size.saturating_sub(off).min(have);
                    let copy = self.copy_of(Source::Object(object), off, bytes, have)?;
                    let mapped = self
                        .os
                        .map_object(copy, start, 0, have, Access::Write, replace);
                    // The mapping holds the copy.
                    self.os.close(copy);
                    mapped?;
                }
                (have, Page::Private)
            }
            Shared::Object(object, size) => {
                let have = pages_of(size);
                if have > 0 {
                    let access = if exec { Access::Exec } else { Access::Read };
                    self.os
                        .map_object(object, start, off, have, access, replace)?;
                }
                (have, Page::Shared)
            }
            Shared::No | Shared::Unasked => {
                let size = self.os.stat(file.conn)?.size;
                let have = pages_of(size);
                if have > 0 {
                    let bytes = size.saturating_sub(off).min(have);
                    let copy = self.copy_of(Source::File(file.conn), off, bytes, have)?;
                    let access = if write { Access::Write } else { Access::Read };
                    let mapped = self.os.map_object(copy, start, 0, have, access, replace);
                    // The mapping holds the copy.
                    self.os.close(copy);
                    mapped?;
                }
                (have, if write { Page::Private } else { Page::Lowered })
            }
        };
        if have > 0 {
            self.mem.set_pages(start, start + have, page);
        }
        Ok(have)
    }

    /// A fresh object of `len` bytes (whole pages) holding the `bytes` bytes of `from` from
    /// `off` on, and zeros after them: its handle, the caller's to close.
    fn copy_of(&mut self, from: Source, off: u64, bytes: u64, len: u64) -> Result<Handle, Errno> {
        let object = self.os.object(len)?;
        let mut buf = alloc::vec![0u8; bytes.min(COPY_CHUNK) as usize];
        let mut done = 0;
        while done < bytes {
            let want = (bytes - done).min(COPY_CHUNK) as usize;
            let read = match from {
                Source::File(conn) => self.os.read_at(conn, off + done, &mut buf[..want]),
                Source::Object(of) => self
                    .os
                    .read_object(of, off + done, &mut buf[..want])
                    .map(|()| want),
            };
            let copied = match read {
                // The file got shorter meanwhile: zeros from here on.
                Ok(0) => break,
                Ok(got) => {
                    let got = got.min(want);
                    self.os
                        .write_object(object, done, &buf[..got])
                        .map(|()| got as u64)
                }
                Err(e) => Err(e),
            };
            match copied {
                Ok(got) => done += got,
                Err(e) => {
                    self.os.close(object);
                    return Err(e);
                }
            }
        }
        Ok(object)
    }

    /// The descriptor `n`'s object (ruling 78-D17): what `file`'s server says when asked for
    /// the file's own object (`GetSlice`), and if it has none (`ENOTSUP`) for a snapshot
    /// (`GetSnapshot`). Asked once, and kept with the descriptor (whose handle it then is,
    /// closed with it): a refusal of both (`EACCES` or `ENOTSUP`) is kept too, as
    /// [`Shared::No`]. Any other error is the caller's, and nothing is kept.
    fn file_object(&mut self, n: i32, file: File) -> Result<Shared, Errno> {
        if file.shared != Shared::Unasked {
            return Ok(file.shared);
        }
        let found = |got: Option<(Handle, u64)>| match got {
            Some((object, size)) => Shared::Object(object, size),
            None => Shared::Empty,
        };
        let shared = match self.os.file_object(file.conn) {
            Ok(got) => found(got),
            Err(ENOTSUP) => match self.os.file_snapshot(file.conn) {
                Ok(got) => found(got),
                Err(EACCES | ENOTSUP) => Shared::No,
                Err(e) => return Err(e),
            },
            Err(e) => return Err(e),
        };
        self.fds.update(n, |fd| {
            if let Fd::File(f) = fd {
                f.shared = shared;
            }
        });
        Ok(shared)
    }

    /// `mprotect(addr, len, prot)` (see the module docs): `PROT_READ` alone makes the
    /// pages read-only for good and remembers them; write is refused where it is known to
    /// be gone, and execute everywhere; anything else is accepted and changes nothing.
    /// `EINVAL` for an address inside a page, `ENOMEM` for a range past the end of memory
    /// (Linux's answers), the kernel's error if it refuses.
    fn mprotect(&mut self, addr: u64, len: u64, prot: u64) -> Result<i64, Errno> {
        if !addr.is_multiple_of(PAGE) {
            return Err(EINVAL);
        }
        if len == 0 {
            return Ok(0);
        }
        let end = len
            .checked_next_multiple_of(PAGE)
            .and_then(|len| addr.checked_add(len))
            .ok_or(ENOMEM)?;
        // No page gains execute.
        if prot & PROT_EXEC != 0 {
            return Err(EACCES);
        }
        if prot & PROT_WRITE != 0 {
            // Protection only goes down: an error where write is known to be gone, never
            // a 0 that would be untrue.
            return if self.mem.never_writable(addr, end) {
                Err(EACCES)
            } else {
                Ok(0)
            };
        }
        if prot == PROT_READ {
            self.os.protect(addr, end - addr)?;
            self.mem.lower(addr, end);
        }
        Ok(0)
    }

    fn fcntl(&mut self, n: i32, cmd: u64, arg: u64) -> Result<i64, Errno> {
        let fd = *self.fds.get(n).ok_or(EBADF)?;
        match cmd {
            // No `exec`: close-on-exec means nothing yet.
            F_GETFD | F_SETFD => Ok(0),
            F_GETFL => Ok(match fd {
                Fd::Stream(_, End::Reader) | Fd::Interrupt(_) => 0,
                Fd::Stream(_, End::Writer) => 1,
                Fd::Null => 2,
                Fd::File(f) => {
                    let access = match (f.readable, f.writable) {
                        (true, true) => 2,
                        (false, true) => 1,
                        _ => 0,
                    };
                    access | if f.append { O_APPEND as i64 } else { 0 }
                }
            }),
            F_SETFL => {
                self.fds.update(n, |fd| {
                    if let Fd::File(f) = fd {
                        f.append = arg & O_APPEND != 0;
                    }
                });
                Ok(0)
            }
            _ => Err(EINVAL),
        }
    }
}
