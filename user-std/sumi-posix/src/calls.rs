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
//! showed): `read`, `write`, `open`, `close`, `stat`, `fstat`, `lseek`, `mmap` (anonymous
//! only: [`crate::mem`]), `mprotect` (below), `munmap`, `brk` (0:
//! there is no break, so musl's allocator uses `mmap`), `rt_sigaction` and `rt_sigprocmask`
//! (0: Sumi sends no signals; `EINVAL` for a signal set's size other than 8, as on Linux),
//! `ioctl` (the terminal's, below), `readv`, `writev`,
//! `access`, `nanosleep`, `getpid`, `exit`, `fcntl`, `getcwd`, `rename`, `mkdir`, `unlink`,
//! `getuid`, `geteuid`, `getgid` and `getegid` (the uid and gid the kernel stamps on the
//! process's messages; the real and the effective id are one, Sumi has no set-uid files),
//! `arch_prctl` (`ARCH_SET_FS` only), `set_tid_address`, `clock_gettime` (the monotonic
//! clocks; the real-time ones from `/dev/rtc0`, read once), `exit_group`, `openat`
//! (`AT_FDCWD`, or an absolute path) and `getrandom`. `madvise` and `mremap` are `ENOSYS`
//! quietly (musl copes). Anything else is `ENOSYS`, written once per number to stderr as
//! `sumi-posix: no syscall N` (so `clone` and `fork` are refused, never answered 0).
//!
//! **`mprotect`** (phase 7.7 Task 6; the full rules are Task 7's): `PROT_READ` on memory
//! that is no `mmap` of this library's own (what the kernel loaded: the program, `libc.so`)
//! takes write away for good, the kernel's `vm_protect`: musl's run-time linker protects a
//! file's RELRO run so after relocating it, and stops the program if the call fails. Any
//! other protection there, and every call on this library's own mappings, is answered 0 and
//! changes nothing: those mappings are read-write whatever is asked (musl's allocator maps
//! `PROT_NONE` and then asks for read-write).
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
//! links, no owners checked here (the server decides) and no `umask`.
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
use crate::fd::{End, Fd, File, Table};
use crate::mem::{Mappings, Space};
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
    pub const LSEEK: i64 = 8;
    pub const MMAP: i64 = 9;
    pub const MPROTECT: i64 = 10;
    pub const MUNMAP: i64 = 11;
    pub const BRK: i64 = 12;
    pub const RT_SIGACTION: i64 = 13;
    pub const RT_SIGPROCMASK: i64 = 14;
    pub const IOCTL: i64 = 16;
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
        ("lseek", LSEEK),
        ("mmap", MMAP),
        ("mprotect", MPROTECT),
        ("munmap", MUNMAP),
        ("brk", BRK),
        ("rt_sigaction", RT_SIGACTION),
        ("rt_sigprocmask", RT_SIGPROCMASK),
        ("ioctl", IOCTL),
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

// Linux's flags and constants (x86_64, as musl's headers have them).
const O_ACCMODE: u64 = 3;
const O_CREAT: u64 = 0o100;
const O_EXCL: u64 = 0o200;
const O_TRUNC: u64 = 0o1000;
const O_APPEND: u64 = 0o2000;
const O_DIRECTORY: u64 = 0o200000;
const AT_FDCWD: i32 = -100;
const SEEK_SET: u64 = 0;
const SEEK_CUR: u64 = 1;
const SEEK_END: u64 = 2;
const F_GETFD: u64 = 1;
const F_SETFD: u64 = 2;
const F_GETFL: u64 = 3;
const F_SETFL: u64 = 4;
const PROT_READ: u64 = 1;
const PROT_EXEC: u64 = 4;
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
const S_IFIFO: u32 = 0o010000;
const S_IFCHR: u32 = 0o020000;
const S_IFDIR: u32 = 0o040000;
const S_IFREG: u32 = 0o100000;
/// `sizeof(struct stat)` (and musl's `struct kstat`) on x86_64.
const STAT_SIZE: usize = 144;
/// The longest path read from the program (Linux's `PATH_MAX`).
const PATH_LIMIT: usize = 4096;
/// The signal set's size `rt_sigaction` and `rt_sigprocmask` take (Linux's `sigset_t`, 64
/// signals; musl passes `_NSIG / 8`).
const SIGSET_SIZE: u64 = 8;
/// The most `iovec`s one `readv` or `writev` takes (Linux's `IOV_MAX`).
const IOV_MAX: u64 = 1024;
const NANOS: u64 = 1_000_000_000;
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
    /// Opens `path` with `dir::Open` flags: the connection and the node's kind.
    fn open(&mut self, path: &str, flags: u32) -> Result<(Handle, u32), Errno>;
    /// One `Read` at `offset` of the file `conn`: how many bytes (0 at its end).
    fn read_at(&mut self, conn: Handle, offset: u64, buf: &mut [u8]) -> Result<usize, Errno>;
    /// One `Write` at `offset` of the file `conn`: how many bytes it took.
    fn write_at(&mut self, conn: Handle, offset: u64, buf: &[u8]) -> Result<usize, Errno>;
    /// The node's `Stat`.
    fn stat(&mut self, conn: Handle) -> Result<StatReply, Errno>;
    /// Closes a handle.
    fn close(&mut self, h: Handle);
    /// Makes `name` in the directory `dir`.
    fn mkdir(&mut self, dir: &str, name: &str, mode: u16) -> Result<(), Errno>;
    /// Removes `name` from the directory `dir`.
    fn unlink(&mut self, dir: &str, name: &str) -> Result<(), Errno>;
    /// Renames `from` to `to`, both below the directory `dir`.
    fn rename(&mut self, dir: &str, from: &str, to: &str) -> Result<(), Errno>;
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

/// `p` (absolute, normalised) split into the directory that holds it and its last name;
/// `None` for the root.
fn split(p: &str) -> Option<(&str, &str)> {
    match p.rfind('/') {
        Some(i) if i + 1 < p.len() => Some((&p[..i], &p[i + 1..])),
        _ => None,
    }
}

/// Where a rename of `old` to `new` (both absolute, normalised) is sent: the deepest directory
/// holding both, and each path below it (as `std` on Sumi does it). `None` if either is the
/// root.
fn rename_parts(old: &str, new: &str) -> Option<(String, String, String)> {
    let (old_dir, _) = split(old)?;
    let (new_dir, _) = split(new)?;
    let a: Vec<&str> = old_dir.split('/').filter(|c| !c.is_empty()).collect();
    let b: Vec<&str> = new_dir.split('/').filter(|c| !c.is_empty()).collect();
    let common = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let mut dir = String::new();
    for c in &a[..common] {
        dir.push('/');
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
    put64(16, 1); // st_nlink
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
    st[24..28].copy_from_slice(&mode.to_le_bytes());
    st[28..32].copy_from_slice(&stat.uid.to_le_bytes());
    st[32..36].copy_from_slice(&stat.gid.to_le_bytes());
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
            trace,
            traced: BTreeSet::new(),
            warned: BTreeSet::new(),
            wall_at_boot: None,
            termios: None,
            interrupts: false,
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
            nr::OPEN => self.open(unsafe { c_str(a[0])? }, a[1]),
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
                self.open(path, a[2])
            }
            nr::CLOSE => {
                let os = &mut self.os;
                self.fds.close(fd, |h| os.close(h)).map(|()| 0)
            }
            nr::STAT => {
                let path = self.resolve(unsafe { c_str(a[0])? })?;
                let (conn, kind) = self.os.open(&path, 0)?;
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
                    Fd::File(f) => {
                        let kind = if f.dir { kind::DIR } else { kind::FILE };
                        Ok(kstat(kind, &p.node_stat(f.conn, kind)?))
                    }
                })?;
                unsafe { put(a[1], &st) }.map(|()| 0)
            }
            nr::LSEEK => self.lseek(fd, a[1] as i64, a[2]),
            nr::MMAP => self.mmap(a[1], a[2], a[3]),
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
                let (conn, _) = self.os.open(&path, 0)?;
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
                let (dir, from, to) = rename_parts(&old, &new).ok_or(EBUSY)?;
                match self.os.rename(&dir, &from, &to) {
                    // Across servers, as across mounts on Linux.
                    Err(ENOTSUP) => Err(EXDEV),
                    other => other.map(|()| 0),
                }
            }
            nr::MKDIR => {
                let path = self.resolve(unsafe { c_str(a[0])? })?;
                let (dir, name) = split(&path).ok_or(EEXIST)?;
                self.os
                    .mkdir(dir, name, a[1] as u16 & MODE_BITS)
                    .map(|()| 0)
            }
            nr::UNLINK => {
                let path = self.resolve(unsafe { c_str(a[0])? })?;
                let (conn, kind) = self.os.open(&path, 0)?;
                self.os.close(conn);
                if kind == kind::DIR {
                    return Err(EISDIR);
                }
                let (dir, name) = split(&path).ok_or(EISDIR)?;
                self.os.unlink(dir, name).map(|()| 0)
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
                let mut done = 0;
                while done < buf.len() {
                    match p
                        .os
                        .read_at(f.conn, f.offset + done as u64, &mut buf[done..])
                    {
                        Ok(0) => break,
                        Ok(k) => done += k.min(buf.len() - done),
                        Err(e) if done == 0 => return Err(e),
                        Err(_) => break,
                    }
                }
                p.set_offset(n, f.offset + done as u64);
                Ok(done)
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
                    // Never reached: refused above.
                    Fd::Interrupt(_) => Err(EBADF),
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

    /// `open` of the program's `path` with Linux's `flags` (the mode is the server's: no
    /// `umask`, files `0o644`).
    fn open(&mut self, path: &str, flags: u64) -> Result<i64, Errno> {
        let path = self.resolve(path)?;
        let access = flags & O_ACCMODE;
        if access == O_ACCMODE {
            return Err(EINVAL);
        }
        let (readable, writable) = (access != 1, access != 0);
        let mut open = 0;
        // Sumi's servers make a file only on a connection that may write it.
        if writable || flags & O_CREAT != 0 {
            open |= dir::WRITE;
        }
        if flags & O_CREAT != 0 {
            open |= dir::CREATE;
            if flags & O_EXCL != 0 {
                open |= dir::EXCLUSIVE;
            }
        }
        if writable && flags & O_TRUNC != 0 {
            open |= dir::TRUNCATE;
        }
        if flags & O_DIRECTORY != 0 {
            open |= dir::DIRECTORY;
        }
        let (conn, kind) = self.os.open(&path, open)?;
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
            conn,
            offset: 0,
            readable,
            writable,
            append: flags & O_APPEND != 0,
            dir: is_dir,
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
            let Fd::File(f) = fd else {
                return Err(ESPIPE);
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

    fn mmap(&mut self, len: u64, prot: u64, flags: u64) -> Result<i64, Errno> {
        if flags & MAP_ANONYMOUS == 0 {
            // Mapping files: not in 7.5.
            return Err(ENODEV);
        }
        if flags & (MAP_FIXED | MAP_FIXED_NOREPLACE) != 0 {
            return Err(EINVAL);
        }
        if prot & PROT_EXEC != 0 {
            return Err(ENOTSUP);
        }
        // Every mapping is read-write, whatever `prot` asks (mallocng maps `PROT_NONE` and
        // then `mprotect`s it).
        self.mem.mmap(&mut self.os, len).map(|a| a as i64)
    }

    /// `mprotect(addr, len, prot)` (see the module docs): `PROT_READ` on pages that are no
    /// mapping of this library's own makes them read-only for good; anything else is
    /// accepted and changes nothing. `EINVAL` for an address inside a page, `ENOMEM` for a
    /// range past the end of memory (Linux's answers), the kernel's error if it refuses.
    fn mprotect(&mut self, addr: u64, len: u64, prot: u64) -> Result<i64, Errno> {
        if !addr.is_multiple_of(crate::mem::PAGE) {
            return Err(EINVAL);
        }
        if len == 0 {
            return Ok(0);
        }
        let end = len
            .checked_next_multiple_of(crate::mem::PAGE)
            .and_then(|len| addr.checked_add(len))
            .ok_or(ENOMEM)?;
        if prot == PROT_READ && !self.mem.touches(addr, end) {
            self.os.protect(addr, end - addr)?;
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
