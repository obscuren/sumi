//! The Sumi userspace runtime: the `_start` entry point, the panic handler, the system call
//! wrappers (they live in `sumi-sys`, shared with the `std` port, and are re-exported here:
//! `sumi_rt::debug_write` and the rest keep their names), thread stacks (`spawn_thread`,
//! `no_std` only), handing a stack's pages back ([`stack`]), the heap ([`heap`], the global
//! allocator), an allocator of addresses for mappings ([`vm`]), the request-reply helper
//! ([`call`]), the namespace client ([`ns`]), the file client ([`file`]), the serving helper
//! ([`serve`]), the privilege service's client ([`privilege`]), the child-starting code of
//! supervisors ([`supervise`]) and the lifecycle channel their children get ([`lifecycle`]),
//! the driver library ([`driver`]) and the log reader's records ([`log`]).
//!
//! A program links this crate, is `#![no_std]` + `#![no_main]`, and defines
//! `#[unsafe(no_mangle)] fn main() -> i64`; its return value becomes the exit code. Programs are
//! linked with `user.ld` (xtask passes it) as position-independent, self-contained files
//! (static-pie): the kernel places each at a random address, and `_start` applies the
//! program's relocations to itself before anything else runs (invariant P6). A program that
//! wants `Vec`, `Box` and the like declares `extern crate alloc;`.
//!
//! **Where things are** (invariant M9, `sumi_abi::layout`): the kernel picks the image's base
//! and the main stack's top; this crate picks, each from 8 random bytes at its first use,
//! where the heap starts ([`heap`]), where [`vm`] places mappings and where
//! [`spawn_thread`]'s stacks go, each inside a zone of its own.
//!
//! **Feature `no-entry`**, for C programs (`user-std/sumi-posix`, plan 7.5 ruling 75-L5): as
//! without features, but without `_start`: the C start file in `sumi-posix` is the entry point,
//! and C's `main` is not this crate's Rust `main`.
//!
//! **Feature `std`**, for programs built with the `std` toolchain (`user-std/`): `std` has the
//! process's entry point, panic handler and heap, so this crate leaves out `_start`, its panic
//! handler, `heap` (the `#[global_allocator]`) and its out-of-memory exit. A process has one
//! heap: both would grow in the one heap zone, and one would map over the other. Its
//! [`bootstrap`] reads nothing: `std` has read the bootstrap message, and [`Bootstrap`] asks
//! `std::os::sumi::startup` for handles by name; [`ns::root`] is a fresh connection to the root
//! of the process's view (`std::os::sumi::ns::fresh_root`), as `std` keeps the start-up `ns`
//! (plan 7b ruling G13). Everything else (`serve`, `call`, `file`, `ns::open`, `supervise`,
//! `driver`, …) is the same, so `std` services keep using it.
#![no_std]
#![cfg_attr(feature = "std", feature(sumi_ext))]

extern crate alloc;
#[cfg(feature = "std")]
extern crate std;

mod call;
pub mod driver;
pub mod file;
#[cfg(not(feature = "std"))]
pub mod heap;
pub mod lifecycle;
pub mod log;
pub mod watch;
pub mod kura;
pub mod ns;
pub mod privilege;
pub mod serve;
pub mod stack;
pub mod supervise;
pub mod vm;

pub use call::call;

#[cfg(not(any(feature = "std", feature = "no-entry")))]
use core::arch::naked_asm;

#[cfg(not(feature = "std"))]
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use alloc::vec::Vec;
#[cfg(not(feature = "std"))]
use sumi_abi::{SPAWN_MAX_HANDLES, SPAWN_NAMES_MAX};
pub use sumi_proto::startup::{Startup, split_bootstrap};

pub use sumi_sys::*;

/// How long [`wall_clock_wait`] sleeps between two tries.
const WALL_CLOCK_RETRY_NS: u64 = 10_000_000;

/// The wall time in nanoseconds since 1970 (UTC), waiting for it until `deadline_ns` (on the
/// [`clock_get`] clock) while nobody has said yet what the time is: for a program that starts
/// before the clock is set. `None` when the system has no date, which ends the wait at once,
/// or when the deadline passes. A deadline already past tries once. `None` too, before the
/// deadline, when the process can make no timer to sleep on between two tries, as
/// [`ns::open_wait`] gives up then: it would otherwise spin until the deadline.
pub fn wall_clock_wait(deadline_ns: u64) -> Option<u64> {
    loop {
        match wall_clock_get() {
            Err(Error::ShouldWait) => {}
            answer => return answer.ok().flatten(),
        }
        let now = clock_get();
        let next = now.saturating_add(WALL_CLOCK_RETRY_NS).min(deadline_ns);
        if next <= now || !ns::sleep_until(next) {
            return None;
        }
    }
}

/// Why there is no wall time, for the log line of a program that goes on without one after
/// [`wall_clock_wait`]: the system has none, or nobody has said yet and it may still come.
/// `None` when it has just come.
pub fn wall_clock_missing() -> Option<&'static str> {
    match wall_clock_get() {
        Ok(Some(_)) => None,
        Ok(None) => Some("there is no date"),
        Err(_) => Some("no wall clock yet"),
    }
}

/// Process entry point. The kernel enters it with a 16-byte-aligned stack and no return address;
/// clearing `rbp` ends frame-pointer walks, and each `call` gives its callee the ABI's
/// alignment. Left out under feature `no-entry` (C programs: `sumi-posix` has the entry point).
/// The stack pointer it is entered with is the main stack's top: kept (in a register the
/// calls preserve) for [`start`], with the image's base, so that the program can find its
/// main stack later ([`stack`]).
///
/// The first thing it does is relocate the program (invariant P6): the kernel loaded the image
/// at a base of its choosing and changed no byte of it, so every pointer stored in its data
/// still counts from 0 until [`relocate_or_exit`] has added the base. Both arguments are
/// taken relative to the instruction pointer, which needs no relocation: the image's base
/// (`__ehdr_start`, the file's own header, which the linker script maps first) and its
/// dynamic table (`_DYNAMIC`). Both symbols are weak: in a fixed-address build (the test
/// program `exit_zero_exec`) the linker defines neither, both are 0, and nothing is relocated.
///
/// # Safety
/// Only the kernel may jump here, once, at process start.
#[cfg(not(any(feature = "std", feature = "no-entry")))]
#[unsafe(naked)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _start() -> ! {
    #[cfg(target_arch = "aarch64")]
    naked_asm!(
        ".weak __ehdr_start",
        ".weak _DYNAMIC",
        "mov x29, xzr",
        "mov x19, sp",
        "adrp x20, __ehdr_start",
        "add x20, x20, :lo12:__ehdr_start",
        "mov x0, x20",
        "adrp x1, _DYNAMIC",
        "add x1, x1, :lo12:_DYNAMIC",
        "bl {relocate}",
        "mov x0, x19",
        "mov x1, x20",
        "bl {start}",
        "brk #0",
        relocate = sym relocate_or_exit,
        start = sym start,
    );
    #[cfg(target_arch = "x86_64")]
    naked_asm!(
        ".weak __ehdr_start",
        ".weak _DYNAMIC",
        "xor ebp, ebp",
        "mov r12, rsp",
        "and rsp, -16",
        "lea rdi, [rip + __ehdr_start]",
        "mov r13, rdi",
        "lea rsi, [rip + _DYNAMIC]",
        "call {relocate}",
        "mov rdi, r12",
        "mov rsi, r13",
        "call {start}",
        "ud2",
        relocate = sym relocate_or_exit,
        start = sym start,
    )
}

/// Applies the program's relocations to itself (`sumi_elf::reloc::relocate`, with the image's
/// base and its dynamic table), or ends the program with `EXIT_BAD_RELOCATION` (103) if they
/// are not all of the one kind a self-contained file has. `_start` calls it before anything
/// else; a C-ABI function, so that the assembly there relies on nothing the compiler does not
/// promise (pre-flight A6).
///
/// It runs before relocation, and so must not read a relocated pointer or panic: no
/// `static`, no formatting, no slice, and no call to a function of another crate that is not
/// inlined (such a call goes through the table of addresses, which is not relocated yet).
/// `relocate` keeps the same rule and is always inlined; `exit` is one inline system call.
///
/// # Safety
/// Called once, by `_start`, with the image's base and the address of its dynamic table (or
/// null, and then any base), before any other code of the program runs.
#[cfg(not(any(feature = "std", feature = "no-entry")))]
#[inline(never)]
unsafe extern "C" fn relocate_or_exit(base: usize, dynamic: *const u64) {
    // SAFETY: the caller's contract is `relocate`'s: the running image's own base and
    // dynamic table, its relocated places writable (`user.ld` puts them in the writable
    // segment, and the build checks it), nothing else running yet.
    if unsafe { sumi_elf::reloc::relocate(base, dynamic) }.is_err() {
        exit(sumi_elf::reloc::EXIT_BAD_RELOCATION);
    }
}

/// Takes write away, for good, from the run the program's linker marked read-only after
/// relocation (`PT_GNU_RELRO`: the relocated constants, the dynamic section, the table of
/// addresses): `sumi_elf::reloc::relro_pages` of the file's own headers at `ehdr`, then
/// `vm_protect` (invariant M6). A start calls it once the program is relocated, before
/// anything else: this crate's own, and `sumi-posix`'s for a C program (`std` has the same
/// few lines in its start file).
///
/// A program without such a run, or whose run holds no whole page, or loaded without its
/// headers (`ehdr` null: a fixed-address build), protects nothing and starts as before. A
/// run the kernel will not protect (the header names pages the program does not have) ends
/// the program with `sumi_elf::reloc::EXIT_RELRO` (104): it never runs with constants it
/// was promised it could not change still writable.
///
/// # Safety
/// `ehdr` is null, or the address the running program's file was loaded at (the linker's
/// `__ehdr_start`), with its headers mapped there, as Sumi's linker scripts place them; and
/// the program's relocations are applied (nothing writes the run after this).
pub unsafe fn protect_relro_or_exit(ehdr: *const u8) {
    // SAFETY: the caller's contract is `relro_pages`'.
    if let Some((start, end)) = unsafe { sumi_elf::reloc::relro_pages(ehdr) }
        && vm_protect(start as u64, (end - start) as u64).is_err()
    {
        exit(sumi_elf::reloc::EXIT_RELRO);
    }
}

/// Makes the program's RELRO run read-only ([`protect_relro_or_exit`]), then runs its `main`
/// and exits with its result. `sp` is the stack pointer the kernel entered the program with
/// and `ehdr` the image's base (null in a fixed-address build), both from `_start`: what
/// [`stack`] needs to know the main stack.
#[cfg(not(any(feature = "std", feature = "no-entry")))]
extern "C" fn start(sp: u64, ehdr: *const u8) -> ! {
    unsafe extern "Rust" {
        /// The program's `main`, defined with `#[unsafe(no_mangle)]` by the binary.
        fn main() -> i64;
    }
    // SAFETY: called once, by `_start`, after `relocate_or_exit`, with the image's base:
    // the linker script puts the file's headers at the start of the first segment.
    unsafe { protect_relro_or_exit(ehdr) };
    // SAFETY: called once, by `_start`, on the only thread there is, with the image's base:
    // the linker scripts put the file's headers at the start of the first segment.
    unsafe { stack::known::note_main(sp, ehdr) };
    // SAFETY: every program linking this crate defines `main` with this exact signature.
    exit(unsafe { main() })
}

/// The channel end every process starts with, holding its bootstrap message.
#[cfg(not(feature = "std"))]
const BOOTSTRAP: Handle = Handle(1);

/// The handles a process was started with, by name, and its start-up message (see
/// [`bootstrap`]).
#[cfg(not(feature = "std"))]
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

/// The exit code of a process that could not hold its bootstrap message (the same as `std`
/// programs', `EXIT_NO_MEMORY_AT_START` in `third_party/rust-std-sumi`).
#[cfg(not(feature = "std"))]
const EXIT_NO_MEMORY_AT_START: i64 = 102;

/// Reads the bootstrap message the process was started with (the handles its spawner passed,
/// with their names, then its start-up message) and closes the channel end that held it. Call
/// it once, at the start: a later call finds nothing and returns an empty [`Bootstrap`].
///
/// The bytes are read into an inline buffer of [`SPAWN_NAMES_MAX`] bytes first. A message
/// with more (start-up bytes, up to 64 KiB in all) does not fit: `channel_read` is `Invalid`,
/// gives the sizes and leaves the message queued, and it is read again into a buffer of its
/// size on the heap, so no handle is lost. (If the heap has no room for it the process exits
/// with [`EXIT_NO_MEMORY_AT_START`]: it never starts without its handles.)
#[cfg(not(feature = "std"))]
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
        } else {
            // Starting with no handles is worse than not starting (whoever started this
            // process sees the code); 102 is the code `std` programs give for the same failure.
            exit(EXIT_NO_MEMORY_AT_START);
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
    // So does the lifecycle channel's end, where `lifecycle::take` finds it.
    if let Some(i) = boot.index(lifecycle::NAME) {
        let h = core::mem::replace(&mut boot.handles[i], Handle(0));
        // Relaxed: as `ns` above.
        lifecycle::HANDLE.store(h.0, Ordering::Relaxed);
    }
    boot
}

#[cfg(not(feature = "std"))]
impl Bootstrap {
    /// Takes the handle passed as `name`, once: `None` if there is none (or it was taken).
    /// Names are unique: `spawn` refuses two handles under one name (`Invalid`), so a name
    /// names one handle. Taking `debug_log` also makes it the handle the panic handler reports
    /// through.
    ///
    /// `ns` is [`ns::root`]'s and `lifecycle` [`lifecycle::take`]'s: taking one here takes it
    /// there.
    pub fn take(&mut self, name: &str) -> Option<Handle> {
        if name == "ns" {
            return ns::root();
        }
        if name == lifecycle::NAME {
            return lifecycle::take();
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

/// The handles a process was started with, by name, and its start-up message: under `std`,
/// what `std` read at start (see [`bootstrap`]).
#[cfg(feature = "std")]
pub struct Bootstrap {
    args: Vec<Vec<u8>>,
    env: Vec<(Vec<u8>, Vec<u8>)>,
    cwd: Vec<u8>,
}

/// Under `std`: `std` has read the bootstrap message, so this reads nothing. It notes `std`'s
/// arguments, environment and working directory as they are now, for
/// [`Bootstrap::startup`], and [`Bootstrap::take`] asks `std` for handles.
#[cfg(feature = "std")]
pub fn bootstrap() -> Bootstrap {
    use std::os::sumi::ffi::OsStrExt;
    Bootstrap {
        args: std::env::args_os().map(|a| a.as_bytes().to_vec()).collect(),
        env: std::env::vars_os()
            .map(|(k, v)| (k.as_bytes().to_vec(), v.as_bytes().to_vec()))
            .collect(),
        cwd: std::env::current_dir()
            .map(|d| d.as_os_str().as_bytes().to_vec())
            .unwrap_or_else(|_| b"/".to_vec()),
    }
}

#[cfg(feature = "std")]
impl Bootstrap {
    /// The handle the process was started with under `name`, from `std::os::sumi::startup`:
    /// taken once, except the names `std` keeps (`fd:N`, `debug_log`, `job`), which give a
    /// duplicate each time, and `ns`, which is [`ns::root`]'s (a fresh connection each time).
    pub fn take(&mut self, name: &str) -> Option<Handle> {
        use std::os::sumi::handle::IntoRawHandle;
        if name == "ns" {
            return ns::root();
        }
        std::os::sumi::startup::take(name).map(|h| Handle(h.into_raw_handle()))
    }

    /// The process's arguments, environment and working directory, as `std` had them when
    /// [`bootstrap`] was called.
    pub fn startup(&self) -> Startup<'_> {
        Startup {
            args: self.args.iter().map(|a| a.as_slice()).collect(),
            env: self
                .env
                .iter()
                .map(|(k, v)| (k.as_slice(), v.as_slice()))
                .collect(),
            cwd: &self.cwd,
            // `std` does not keep the terminal marks yet (phase 7.5b Task 6), nor the flags: a
            // `std` program loads no code at run time and ignores the mark (invariant A8).
            terminal: 0,
            flags: 0,
        }
    }
}

/// Whether [`Bootstrap::startup`] has logged its warning.
#[cfg(not(feature = "std"))]
static STARTUP_WARNED: AtomicBool = AtomicBool::new(false);

/// The debug-log handle the panic handler writes to (0: none), set by [`Bootstrap::take`].
#[cfg(not(feature = "std"))]
static PANIC_LOG: AtomicU64 = AtomicU64::new(0);

/// A random number for the start of one of this crate's zones (`sumi_abi::layout`): 8 bytes
/// from the kernel's generator. The call cannot fail on a buffer of the caller's own, already
/// written; were it to, the program ends there ([`no_randomness`]) and never goes on with a
/// zone at its base, the same in every such process: randomness does not go in silence.
pub(crate) fn random_u64() -> u64 {
    let mut bytes = [0u8; 8];
    match random_get(&mut bytes) {
        Ok(()) => u64::from_le_bytes(bytes),
        Err(_) => no_randomness(),
    }
}

/// Logs `no randomness` through the panic log handle and ends the process with 101, as a
/// panic does (no allocation: the heap may be what asked).
#[cfg(not(feature = "std"))]
fn no_randomness() -> ! {
    let _ = debug_write(
        Handle(PANIC_LOG.load(Ordering::Relaxed)),
        "no randomness: random_get failed",
    );
    exit(101)
}

/// With `std`, its panic says so: nothing of this crate that needs a random start runs
/// inside `std`'s allocator there (the heap is `std`'s own).
#[cfg(feature = "std")]
fn no_randomness() -> ! {
    panic!("no randomness: random_get failed")
}

/// Where [`spawn_thread`] puts its next slot (a guard page, then the stack); 0 until the
/// first thread picks the zone's random start. Slots are never reused.
#[cfg(not(feature = "std"))]
static NEXT_STACK: AtomicU64 = AtomicU64::new(0);

/// Takes `bytes` (whole pages) of [`spawn_thread`]'s zone,
/// `random_start(RT_THREADS, r) .. RT_THREADS_END`; `None` if the zone is full. The first
/// call picks the random start.
#[cfg(not(feature = "std"))]
fn take_stack_slot(bytes: u64) -> Option<u64> {
    use sumi_abi::layout::{RT_THREADS, RT_THREADS_END, random_start};
    // Relaxed throughout: only the addresses handed out matter, and the compare-and-swap
    // loop hands each out once.
    let mut next = NEXT_STACK.load(Ordering::Relaxed);
    if next == 0 {
        // Two first calls at once both pick a start; one wins and the other uses it.
        let start = random_start(RT_THREADS, random_u64());
        next = match NEXT_STACK.compare_exchange(0, start, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => start,
            Err(theirs) => theirs,
        };
    }
    loop {
        let end = next
            .checked_add(bytes)
            .filter(|&end| end <= RT_THREADS_END)?;
        match NEXT_STACK.compare_exchange_weak(next, end, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return Some(next),
            Err(now) => next = now,
        }
    }
}

/// Starts a thread running `f(arg)` on a new stack of `stack_bytes`, rounded up to whole pages
/// and raised to the least a stack may be (64 KiB, `sumi_abi::layout::STACK_MIN`); `Invalid`
/// for more than the most (256 MiB, `STACK_MAX`). Returns a handle to the thread.
///
/// The stack is a fill-on-touch memory object mapped writable, with an unmapped guard page
/// below it, at the next free place of this crate's thread zone (which starts at a random
/// address: invariant M9). Its pages are charged to the job as the thread first touches
/// them; a touch the job has no room for kills the program (invariant M8). It stays mapped
/// for the process's life; the thread can hand the pages it no longer needs back
/// ([`stack::give_back_below`]). The top 48 bytes of the stack hold a record of where the
/// stack lies, for that (its page is written here, through the object, so it is charged
/// when the thread is made: `NoMemory` if the job has no room for it).
///
/// Not available under feature `std`: a thread made here has no thread-local block, so its
/// first `println!` would fault. `std::thread` makes threads there.
#[cfg(not(feature = "std"))]
pub fn spawn_thread(
    stack_bytes: u64,
    f: extern "C" fn(usize) -> !,
    arg: usize,
) -> Result<ThreadHandle, Error> {
    use sumi_abi::layout::{STACK_MAX, STACK_MIN};
    const PAGE: u64 = 4096;
    if stack_bytes > STACK_MAX {
        return Err(Error::Invalid);
    }
    // At most `STACK_MAX`, so rounding up cannot overflow.
    let size = stack_bytes.next_multiple_of(PAGE).max(STACK_MIN);
    // The slot's first page is the guard: nothing is ever mapped there.
    let base = take_stack_slot(PAGE + size).ok_or(Error::NoMemory)? + PAGE;
    let vmo = vmo_create_on_touch(size)?;
    let record = stack::known::Record::image(base, base + size, f, arg);
    let mapped = vmo_write(vmo, size - stack::known::RECORD_BYTES, &record)
        .and_then(|()| vmo_map(vmo, base, MAP_WRITE));
    // The mapping holds the object.
    let _ = handle_close(vmo);
    mapped?;
    // Below the record, aligned for the target calling convention. The thread links its record
    // first, then runs `f(arg)`.
    let record = base + size - stack::known::RECORD_BYTES;
    thread_create(stack::known::entry, entry_sp(record), record as usize).inspect_err(|_| {
        let _ = vmo_unmap(base);
    })
}

/// Touches every page of the calling thread's stack from this call down to `bytes` below it.
///
/// A stack is charged to the job a page at a time, as its thread first touches each page
/// (invariant M10), and the first touch in a new 2 MiB range takes a page table besides. A
/// thread that has called this has paid for that much of its stack: nothing it does later
/// within `bytes` below this call takes a frame, or can be the touch its job has no room for.
/// A program that must not be charged, or killed, at a moment it does not choose calls it
/// first; the tests that count a job's frames call it in every thread before they take the
/// count they compare with (docs/invariants.md, E1).
///
/// `bytes` must lie inside the stack: a touch below its end faults, as any overflow does.
#[inline(never)]
pub fn touch_stack(bytes: usize) {
    // SAFETY: the code reads one byte per page at addresses below the stack pointer and keeps
    // none of them; it writes nothing and moves no stack pointer. By the contract above the
    // addresses are inside the caller's own stack mapping (below it lies the unmapped guard
    // page, where a read is the ordinary fault of an overflow, not another object's memory).
    unsafe {
        #[cfg(target_arch = "aarch64")]
        core::arch::asm!(
            "mov {p}, sp", "2:", "cmp {n}, #4096", "b.lo 3f",
            "sub {p}, {p}, #4096", "sub {n}, {n}, #4096",
            "ldrb wzr, [{p}]", "b 2b", "3:", "sub {p}, {p}, {n}", "ldrb wzr, [{p}]",
            p=out(reg) _,n=inout(reg) bytes=>_,options(nostack,readonly),
        );
        #[cfg(target_arch = "x86_64")]
        core::arch::asm!(
            "mov {p}, rsp",
            "2:",
            "cmp {n}, 4096",
            "jb 3f",
            "sub {p}, 4096",
            "sub {n}, 4096",
            "cmp byte ptr [{p}], 0",
            "jmp 2b",
            "3:",
            "sub {p}, {n}",
            "cmp byte ptr [{p}], 0",
            p = out(reg) _,
            n = inout(reg) bytes => _,
            options(nostack, readonly),
        );
    }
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

/// Logs `out of memory` through the panic log handle and ends the process with 101: what the
/// heap does when it cannot grow.
#[cfg(not(feature = "std"))]
pub(crate) fn out_of_memory() -> ! {
    let _ = debug_write(Handle(PANIC_LOG.load(Ordering::Relaxed)), "out of memory");
    exit(101)
}

#[cfg(not(feature = "std"))]
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    // `debug_format` builds the line in a fixed buffer (no allocation) and truncates it.
    let _ = debug_format(
        Handle(PANIC_LOG.load(Ordering::Relaxed)),
        format_args!("panic: {}", info.message()),
    );
    exit(101)
}
