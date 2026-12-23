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
/// `exit(code)`: ends the calling process with `code`: every thread of it ends, and the
/// process ends as exited with `code` (unless it was already ending for another reason: the
/// first cause decides how a process ends). The calling thread's own status (see
/// [`SYS_THREAD_STATUS`]) is exited with `code`; every other thread's is killed with
/// [`KILL_BY_MANAGE`]. A thread running in user mode on another core ends at once (the kernel
/// interrupts it); one blocked in a wait is woken and ends. [`SIG_EXITED`] is raised on the
/// process once its last thread has ended and everything it held has been released. It acts
/// on the caller alone and needs no handle. Does not return.
pub const SYS_EXIT: u64 = 2;
/// `yield()`: gives up the CPU to the next ready thread; returns 0.
pub const SYS_YIELD: u64 = 3;
/// `handle_close(h)`: removes `h` from the caller's handle table; returns 0. Threads waiting
/// through `h` ([`SYS_WAIT_ONE`], or [`SYS_PORT_WAIT`] on a port) wake and get `BadHandle`;
/// the observations made through `h` are cancelled, and a packet one of them queued that
/// nobody has read yet is taken back out of its port (see [`SYS_WAIT_ASYNC`]).
pub const SYS_HANDLE_CLOSE: u64 = 4;
/// `handle_duplicate(h, rights)`: a new handle to the object of `h` with `rights`, which must
/// be a subset of the rights of `h`; `h` needs [`rights::DUPLICATE`]. Returns the new handle.
pub const SYS_HANDLE_DUPLICATE: u64 = 5;
/// `channel_create(out: *mut [u64; 2])`: creates a channel and writes the handles of its two
/// ends to `out`. Both get [`rights::READ`], [`rights::WRITE`], [`rights::WAIT`] and
/// [`rights::TRANSFER`], never [`rights::DUPLICATE`], so each end has exactly one holder.
/// Returns 0. `Fault` if `out` is not writable user memory, `NoMemory` if the caller's job or
/// handle table has no room.
pub const SYS_CHANNEL_CREATE: u64 = 6;
/// `channel_write(h, bytes, len, handles: *const u64, nhandles)`: sends a message of `len`
/// (≤ [`MSG_MAX_BYTES`]) bytes and `nhandles` (≤ [`MSG_MAX_HANDLES`]) handles through the
/// channel end `h`, which needs [`rights::WRITE`]; returns 0. The kernel stamps the message
/// with the caller's identity ([`Stamp`]).
///
/// All or nothing: on any error nothing is sent and every listed handle stays with the
/// caller. On success the listed handles leave the caller's table. Errors: for `h`
/// `BadHandle`, `WrongType` or `AccessDenied`; `Invalid` for a limit passed; `Fault` for
/// unreadable memory; for a listed handle `BadHandle`, `AccessDenied` (no
/// [`rights::TRANSFER`]), or `Invalid` (`h` itself, a handle listed twice, or a channel end
/// that would end up queued inside itself: the receiving end, or an end it is queued in,
/// however deep, up to 64 levels; deeper chains are refused too); `PeerClosed` if the other
/// end is closed; `ShouldWait` if [`CHANNEL_QUEUE_MAX`] messages are already queued for it;
/// `NoMemory` if the job that created the channel has no room for the message, or has been
/// killed. A message (its bytes and handle slots) is charged to the job that created the
/// channel, whichever end writes it, until it is read or the channel is destroyed; it is still
/// delivered if the sender closes `h` (or exits) first.
pub const SYS_CHANNEL_WRITE: u64 = 7;
/// `channel_read(h, buf, buf_len, handles_out: *mut u64, handles_cap, info_out: *mut MsgInfo)`:
/// takes the oldest message queued for the channel end `h`, which needs [`rights::READ`]:
/// copies its bytes to `buf`, the handles it carried (now in the caller's table) to
/// `handles_out`, and its sizes and stamp to `info_out`. Returns 0. Never blocks. A message
/// carries at most [`MSG_MAX_HANDLES`] handles, but a bootstrap message (see [`SYS_SPAWN`])
/// up to [`SPAWN_MAX_HANDLES`].
///
/// Errors: for `h` `BadHandle`, `WrongType` or `AccessDenied`; `ShouldWait` if nothing is
/// queued and the other end is open, `PeerClosed` if nothing is queued and it is closed (what
/// it wrote before closing is read first);
/// `Invalid` if `buf_len` or `handles_cap` is too small (`info_out` still receives the sizes
/// and the message stays queued); `Fault` if a range is not writable user memory, `NoMemory`
/// if the caller's handle table cannot take the handles. On any error the message stays
/// queued, with its handles, and what `buf` holds is unspecified: part of this message, or of
/// another one that a concurrent read on the same end took first. After a `Fault`, part of
/// `handles_out` may have been written; a handle value written then names nothing.
pub const SYS_CHANNEL_READ: u64 = 8;
/// `wait_one(h, signals, deadline_ns)`: blocks until the object of `h`, which needs
/// [`rights::WAIT`], asserts any of `signals` (`SIG_*` bits), then returns the signals it
/// asserts (all of them, not only those asked for). The signals are checked before blocking,
/// so a signal that is already asserted returns at once; a wakeup that finds none of them
/// asserted any more blocks again.
///
/// `deadline_ns` is absolute, on the [`SYS_CLOCK_GET`] clock (nanoseconds since boot): the
/// wait gives up with `TimedOut` once that time has passed (seen at the next timer tick, 4
/// ms). Any time already past, `0` included, checks once and never blocks; [`WAIT_FOREVER`]
/// never times out. With `signals` 0 it only waits for the deadline.
///
/// The wait follows the handle, not the object, and does not keep the object open: if `h`
/// stops naming it while the thread waits (another thread closes `h`, or moves it out with
/// [`SYS_CHANNEL_WRITE`] or [`SYS_SPAWN`]), the wait ends with `BadHandle`, and a channel end
/// closes as soon as its last holder lets go, whoever is waiting on it.
///
/// Errors: for `h` `BadHandle` (also once `h` no longer names the object, as above),
/// `WrongType` (the object has no signals: a debug log, a memory object, a job) or
/// `AccessDenied`;
/// `Invalid` if `signals` does not fit 32 bits; `TimedOut`.
pub const SYS_WAIT_ONE: u64 = 9;
// 10..=13 were the wait-set calls (`waitset_create`, `waitset_add`, `waitset_remove`,
// `waitset_wait`), retired in phase 6 for ports ([`SYS_PORT_CREATE`] and on). They return
// `BadSyscall` and are never reused.

/// `vmo_create(size)`: creates a memory object of `size` bytes rounded up to a multiple of
/// 4096 (its size from then on; it never changes). Its pages are zeroed and charged to the
/// caller's job until the object is destroyed (when its last handle is closed and its last
/// mapping is gone), not when it is unmapped. Returns its handle, with [`rights::READ`],
/// [`rights::WRITE`], [`rights::MAP`], [`rights::DUPLICATE`] and [`rights::TRANSFER`], never
/// [`rights::EXECUTE`]. `Invalid` if `size` is 0 or rounding it up overflows; `NoMemory` if
/// the caller's job (or handle table) has no room.
pub const SYS_VMO_CREATE: u64 = 14;
/// `vmo_write(h, offset, ptr, len)`: copies `len` bytes from `ptr` into the memory object `h`
/// at `offset`; `h` needs [`rights::WRITE`]. Returns 0. Errors: for `h` `BadHandle`,
/// `WrongType` or `AccessDenied`; `Invalid` if `offset + len` passes the object's size, if
/// the object is physical ([`SYS_MMIO_CREATE`]), or while it is mapped executable anywhere
/// (W^X across mappings: see [`SYS_VMO_MAP`]);
/// `Fault` if the bytes are not readable user memory. That is checked before anything is
/// written, but if another thread unmaps them during the call, the copy stops there with
/// `Fault` and the object keeps what was written before it. Likewise if the caller's process is
/// killed (or ends) during the call: the copy stops after a whole 4 KiB step, and the object
/// keeps the steps written before (whoever else maps it sees them).
pub const SYS_VMO_WRITE: u64 = 15;
/// `vmo_read(h, offset, ptr, len)`: copies `len` bytes of the memory object `h` from `offset`
/// to `ptr`; `h` needs [`rights::READ`]. Returns 0. Errors as for [`SYS_VMO_WRITE`], with
/// `Fault` if the destination is not writable user memory; a copy stopped by an unmap or a
/// kill leaves the steps before it written to `ptr`.
pub const SYS_VMO_READ: u64 = 16;
/// `vmo_map(h, addr, flags)`: maps the whole memory object `h` at `addr` in the caller's
/// address space, readable, plus writable for [`MAP_WRITE`] or executable for [`MAP_EXEC`].
/// Returns `addr`. The mapping keeps the object alive until it is unmapped, also after `h` is
/// closed. Its record is charged to the caller's job, and so are page tables made for it. A
/// physical object ([`SYS_MMIO_CREATE`]) is mapped uncached.
///
/// Errors, in this order: for `h` `BadHandle` or `WrongType`; `Invalid` for unknown flag bits
/// or for `MAP_WRITE | MAP_EXEC` (W^X: never both); `AccessDenied` unless `h` has
/// [`rights::READ`] and [`rights::MAP`] (every mapping is readable), plus [`rights::WRITE`]
/// for `MAP_WRITE` and [`rights::EXECUTE`] for `MAP_EXEC`; `Invalid` if `addr` is not a
/// multiple of 4096; `Fault` if the range does not lie
/// below the top of user space; `Invalid` if any page of the range is already mapped;
/// `Invalid` for `MAP_EXEC` while the object is mapped writable anywhere (in any process) or
/// a [`SYS_VMO_WRITE`] to it is under way, and for `MAP_WRITE` while it is mapped executable
/// anywhere (W^X across mappings: no object is ever writable and executable at once);
/// `Invalid` for `MAP_EXEC` while the object is pinned for DMA ([`SYS_DMA_PIN`]), or if it is
/// physical; `NoMemory` if the caller's job has no room.
pub const SYS_VMO_MAP: u64 = 17;
/// `vmo_unmap(addr)`: removes the memory-object mapping that starts at `addr` from the
/// caller's address space, whole: a mapping as [`SYS_VMO_MAP`] or [`SYS_VMO_MAP_RANGE`] made
/// it, or the part of one that starts at `addr` after a range call ([`SYS_VM_UNMAP`], a
/// replacing [`SYS_VMO_MAP_RANGE`], [`SYS_VM_PROTECT`]) cut it. Returns 0. `Invalid` if no
/// mapping starts at `addr` (an address inside a mapping is not one), or if what starts there
/// was mapped by the loader (the pages the program was loaded with are never unmapped).
pub const SYS_VMO_UNMAP: u64 = 18;
/// `spawn(args: *const SpawnArgs)`: starts a new process from the ELF image held in the memory
/// object `args.elf_vmo`, in the job `args.job`. Returns the new process's id and writes a
/// handle to it to `args.out_process`, with [`PROCESS_RIGHTS`].
///
/// The child starts with one handle, `Handle(1)`: a channel end ([`rights::READ`] and
/// [`rights::WAIT`]) whose first and only message is its bootstrap: the handles listed in
/// `args.handles`, in order, with `args.names` then `args.startup` as the bytes (see
/// [`SpawnArgs::names`] and [`SpawnArgs::startup`]; a reader splits them after the
/// `nhandles`-th NUL). The kernel carries the start-up bytes unread. The other end is closed.
/// The message is stamped by the kernel (pid 0, uid 0, gid 0) and,
/// unlike other messages, may carry up to [`SPAWN_MAX_HANDLES`] handles. The child acts as the
/// caller's identity when `args.identity` is null, and as `args.identity` otherwise.
///
/// The listed handles move to the child all or nothing, as in [`SYS_CHANNEL_WRITE`]: on any
/// error every one of them stays with the caller, under the same value; on success they leave
/// the caller's table. `args.elf_vmo` and `args.interp_vmo` name objects to load from and
/// stay with the caller either way. Everything the child uses, the bootstrap message
/// included, is charged to `args.job`, but for the pages it shares (below).
///
/// **The run-time linker** (phase 7.7). A file that names an interpreter (a `PT_INTERP`
/// header) is loaded together with the object `args.interp_vmo`, its run-time linker, which
/// the caller chose: the kernel does not read the path the header names. The linker is
/// placed at a random base of its own ([`layout::INTERP_BASE`]) and the first thread starts
/// at **the linker's** entry point. It must be a position-independent file that names no
/// interpreter itself. Without `args.interp_vmo` such a file does not start; for a file
/// that names no interpreter `args.interp_vmo` is not read.
///
/// **What the first thread is entered with.** Its stack pointer is the main stack's top
/// (16-byte aligned, nothing on it), `rdi` is 0, and every other general-purpose register
/// is 0 but two: with a run-time linker, `rsi` is the address of the program's ELF header in
/// memory (the program's load base plus the address of the loaded segment that holds the
/// file from its first byte; the program-header table is read from there) and `rdx` the
/// program's entry point; without one both are 0. The kernel builds no auxiliary vector.
///
/// **Only code runs** (phase 7.8). The handle of each object, the program's and the
/// linker's, must hold [`rights::EXECUTE`] as well as [`rights::READ`]: only a handle to an
/// object nobody can write again has it (what [`SYS_VMO_FREEZE`] returns, or a slice of an
/// object with it). Any other object is refused with `AccessDenied`, and the
/// kernel log says why with the child's name: `<name>: its file was not handed over as code
/// (the handle has no EXECUTE)`, or `its run-time linker` for the second object (one line
/// per refused call, as for the other refusals logged below).
///
/// **Shared pages.** When the handle of an object (the program's or the linker's) holds
/// [`rights::MAP`] too (a frozen object, or a slice of one), every segment of
/// that file that is not writable, takes as many bytes in memory as in the file and lies at
/// the same offset within a page in both is mapped straight from the object's pages:
/// nothing is copied, the pages are charged to nobody but the object's owner, and they are
/// pages the child was loaded with, which no call of the child unmaps, replaces or makes
/// writable. The first and last page of such a segment show the file's neighbouring bytes.
/// Every other segment, and every segment of an object whose handle lacks `MAP` (a starter
/// that wants the pages copied passes a duplicate without it), is copied into new pages
/// charged to `args.job`.
///
/// Errors, in this order: `Fault` if `args` is not readable; for `args.job` `BadHandle`,
/// `WrongType` or `AccessDenied` (it needs [`rights::SPAWN`]); for `args.elf_vmo` the same
/// (it needs [`rights::READ`] here, and [`rights::EXECUTE`] further on); for
/// `args.interp_vmo`, unless it is 0, the same (it needs [`rights::READ`]); `Invalid` if
/// `nhandles` passes [`SPAWN_MAX_HANDLES`], `names_len` passes [`SPAWN_NAMES_MAX`], `name_len`
/// passes [`SPAWN_NAME_MAX`], `cmdline_len` passes [`SPAWN_CMDLINE_MAX`] or
/// `names_len + startup_len` passes [`MSG_MAX_BYTES`]; `Fault` if
/// `identity` is not null and not readable; for `identity.authority` `BadHandle`, `WrongType`
/// or `AccessDenied` (spawning as another identity needs the identity authority with
/// [`rights::SPAWN_AS`]); `Invalid` if `identity.ngroups` passes [`MAX_GROUPS`]; `Fault` if
/// the handle list, the names, the name or the command line are not readable, `out_process`
/// is not writable, or the start-up bytes are not readable; `Invalid` if the name is not
/// UTF-8 or holds a character [`process_name_ok`] refuses, the command line the same, the
/// names do not match the handles, or two
/// handles have the same name (checked before any handle moves); for a
/// listed handle `BadHandle`, `AccessDenied` (no
/// [`rights::TRANSFER`]) or `Invalid` (listed twice); `Invalid` if `args.elf_vmo` or
/// `args.interp_vmo` is a physical object (device memory, which the kernel never reads);
/// `AccessDenied` (logged, above) if the handle `args.elf_vmo` lacks [`rights::EXECUTE`], then
/// if `args.interp_vmo`'s does, unless it is 0: so a bad name, or any refusal before it, wins
/// over a missing `EXECUTE`; then, as they are met,
/// `NoMemory` if the job has no room for another process, `Invalid` if the image's ELF header
/// is not a valid executable's, `NoMemory` if the job has no room for a buffer for the image's
/// headers (the ELF header and program-header table, at most 64 KiB, charged to `args.job`
/// while they are read), `Invalid` if those headers do not make a valid executable (or end
/// past 64 KiB), `Invalid` if the file names an interpreter and `args.interp_vmo` is 0, or
/// the linker's file is not a valid position-independent executable without an interpreter
/// of its own spanning at most [`layout::INTERP_SPAN_MAX`], or the program's headers lie in
/// no loaded segment (the linker's headers are read as the program's, with its `NoMemory`;
/// each of the three is logged with the child's name, since `Invalid` does not say which),
/// `NoMemory` if the job has no room for the rest of the child (the kernel reads
/// the image from the object as it loads it, never copying it whole), `Fault` if the start-up
/// bytes stopped being readable since they were checked (another thread unmapped them),
/// `Invalid` if the job (or a job above it) has been killed ([`SYS_JOB_KILL`]), `NoMemory` if
/// the caller's handle table is full, and `Fault` if `out_process` stopped being writable
/// since it was checked (another thread unmapped it).
/// On any error no process starts.
pub const SYS_SPAWN: u64 = 19;
/// `process_status(h, out: *mut ProcessStatus)`: writes how the process `h` stands to `out`
/// (a zero-padded image of [`ProcessStatus`]); returns 0. `h` needs [`rights::WAIT`]. Errors:
/// for `h` `BadHandle`, `WrongType` or `AccessDenied`; `Fault` if `out` is not writable.
pub const SYS_PROCESS_STATUS: u64 = 20;
/// `process_kill(h)`: ends the process `h`, which needs [`rights::MANAGE`]; returns 0. Its
/// status becomes killed with vector [`KILL_BY_MANAGE`] (unless it was ending already: the
/// first cause decides), and so does each of its threads'. A thread blocked in a wait is woken
/// and ends; one running in user mode ends at its next entry into the kernel, which the kernel
/// forces at once (an interrupt to its core; the timer tick within a time slice anyway).
/// [`SIG_EXITED`] is raised once its last thread has ended and everything the process held
/// has been released. Killing a process that has ended, or is ending, does nothing. Errors:
/// for `h` `BadHandle`, `WrongType` or `AccessDenied`.
pub const SYS_PROCESS_KILL: u64 = 21;
/// `job_create(parent, limits: *const JobLimits, flags)`: creates a job below the job `parent`,
/// which needs [`rights::SPAWN`], with `limits` (each cap counts the new job's whole subtree, on
/// top of every ancestor's caps; the priority ceiling is the lowest of its own and every
/// ancestor's). Its reserves ([`JobLimits::reserve_kernel_bytes`],
/// [`JobLimits::reserve_frames`]) are set aside at `parent` and every job above it as the job
/// is made, until it dies: a charge inside them never fails, and nothing else can take them.
/// The job dies when it is killed ([`SYS_JOB_KILL`]), or when its last handle is closed and its
/// last process and live child job are gone; its reserves come back at once then, while what
/// is still charged inside it stays charged until it goes. The new job costs `parent` some
/// kernel memory, charged until the job is destroyed, once nothing it holds is left.
///
/// The new job belongs to an **app**: with [`JOB_NEW_APP`] in `flags` it starts a new one,
/// whose id is the new job's own id (never reused in a boot), which needs [`rights::APP`] on
/// `parent`; without it, it is in `parent`'s app. The root job is an app. The kernel stamps the
/// sender's app on every message ([`Stamp::app`]), and services count their allowances per app,
/// so a program gets no fresh ones by starting processes or sub-jobs.
///
/// Returns the new job's handle: with [`APP_JOB_RIGHTS`] if `parent`'s handle holds
/// [`rights::APP`], else with [`JOB_RIGHTS`], so a holder without `APP` can never start an app,
/// however deep it nests jobs.
///
/// Errors: for `parent` `BadHandle`, `WrongType` or `AccessDenied`; `Invalid` for a bit of
/// `flags` other than [`JOB_NEW_APP`]; `AccessDenied` for [`JOB_NEW_APP`] if `parent` lacks
/// [`rights::APP`]; `Fault` if `limits` is not readable; `Invalid` if `parent` (or a job above
/// it) has been killed, if a reserve is above the new job's own cap for that kind, or if its
/// kernel-bytes cap is below [`JOB_KERNEL_BYTES_MIN`]; `NoMemory` if `parent` has no room for
/// another job or its reserves do not fit (at `parent`
/// or any job above it, the root's pools included), the tree would grow deeper than
/// [`JOB_DEPTH_MAX`] levels below the root job, or the caller's handle table is full.
pub const SYS_JOB_CREATE: u64 = 22;
/// `job_list(h, pids_out: *mut u64, cap)`: writes the pids of the live processes in the job
/// `h` and every job below it to `pids_out`, at most `cap` of them, and returns how many there
/// are, which may be more than `cap`. `h` needs [`rights::READ`] (phase 7.6: `MANAGE` alone no
/// longer lists). A process is listed from
/// the moment it is made until it has ended and released what it held. Processes that start or
/// end meanwhile may or may not be listed.
///
/// Errors: for `h` `BadHandle`, `WrongType` or `AccessDenied`; `Fault` if `cap` pids do not
/// fit in writable user memory at `pids_out`.
pub const SYS_JOB_LIST: u64 = 23;
/// `job_kill(h)`: kills every process in the job `h` and every job below it, as
/// [`SYS_PROCESS_KILL`] does, and marks those jobs killed for good: from then on, spawning into
/// them or creating a job below them fails with `Invalid`. A spawn racing the kill either fails
/// so or its process is killed, before it ever runs if it had not started. `h` needs
/// [`rights::MANAGE`]. Returns 0. Errors: for `h` `BadHandle`, `WrongType` or
/// `AccessDenied`; `AccessDenied` if `h` is the root job, whoever holds it (killing every
/// process, init included, has no legitimate use).
pub const SYS_JOB_KILL: u64 = 24;
/// `job_open_process(h, pid)`: returns a handle to the live process `pid` in the job `h` or a
/// job below it, with [`OPENED_PROCESS_RIGHTS`]: never [`rights::INSPECT`], whoever asks
/// (only a spawner and the debug authority can read a process's memory). `h` needs
/// [`rights::MANAGE`].
///
/// Errors: for `h` `BadHandle`, `WrongType` or `AccessDenied`; `Invalid` if no live process
/// `pid` is in that subtree; `NoMemory` if the caller's handle table is full.
pub const SYS_JOB_OPEN_PROCESS: u64 = 25;
/// `process_read_memory(h, addr, buf, len)`: copies `len` bytes of the user memory of the
/// process `h`, from `addr` in its address space, to `buf` in the caller's. `h` needs
/// [`rights::INSPECT`]. Returns 0. Memory the process changes meanwhile may read as a mix of
/// old and new bytes.
///
/// Errors: for `h` `BadHandle`, `WrongType` or `AccessDenied`; `Fault` if `buf..buf + len` is
/// not writable user memory, or `addr..addr + len` does not lie below the top of user space;
/// `Invalid` if the process has ended (its memory is gone); `Fault` if a page of the range is
/// not mapped readable user memory of the process. The range is read page by page, each page
/// checked as it is read, so a `Fault` for a page (or `Invalid` if the process ends during
/// the call) comes after the pages before it have been written to `buf`. If the caller's own
/// process is killed (or ends) during the call, the copy stops at a page boundary, and the
/// call never returns.
pub const SYS_PROCESS_READ_MEMORY: u64 = 26;
/// `debug_open_process(debug_authority, pid)`: returns a handle to the live process `pid`,
/// wherever it is, with [`DEBUG_PROCESS_RIGHTS`] ([`rights::INSPECT`] included).
/// `debug_authority` must name the debug authority, with [`rights::INSPECT`]. That object
/// exists only when the kernel was booted with `sumi.sip=off` (system integrity protection
/// off); otherwise nothing can make this call succeed.
///
/// Errors: for `debug_authority` `BadHandle`, `WrongType` or `AccessDenied`; `Invalid` if no
/// live process `pid` exists; `NoMemory` if the caller's handle table is full.
pub const SYS_DEBUG_OPEN_PROCESS: u64 = 27;
/// `thread_create(entry, stack_top, arg)`: creates a thread in the calling process and starts
/// it: it enters user mode at `entry` with its stack pointer at `stack_top` and `arg` in
/// `rdi`, every other general-purpose register zeroed, FS and GS base 0 and a clean FPU/SSE
/// state, at the creating thread's priority. The caller provides the stack (for example a
/// memory object mapped writable); `stack_top` is used as given, so a function entered this
/// way expects it 8 below a 16-byte boundary, as after a `call`. There is no way to create a
/// thread in another process. Returns a handle to the new thread, with [`THREAD_RIGHTS`]:
/// closing it does not stop the thread (a thread with no handle runs on, detached).
///
/// Every thread, a process's first one included, is charged to the process's job: one unit of
/// [`JobLimits::threads`], its kernel stack's frames and some kernel memory, all released once
/// it has ended, except the thread object itself, which stays charged while a handle to it is
/// open. An open thread handle also keeps the thread's process object charged (its fixed size,
/// its name and its exit signal) until it is closed, even after the process has ended. It acts
/// on the caller alone and needs no handle; the job's limits contain it.
///
/// Errors: `Invalid` if `entry` or `stack_top` is not a user address (at or above the top of
/// user space, `0x0000_8000_0000_0000`); `NoMemory` if the job has no room for another
/// thread; `Invalid` if the process is ending (a thread called [`SYS_EXIT`], faulted, or the
/// process was killed): no thread starts in a process once it is ending; `NoMemory` if the
/// caller's handle table is full. On any error no thread starts, and nothing is left allocated
/// or charged.
pub const SYS_THREAD_CREATE: u64 = 28;
/// `thread_exit(code)`: ends the calling thread only; its status (see [`SYS_THREAD_STATUS`])
/// becomes exited with `code`. If it was the process's last thread, the process ends too, as
/// exited with `code` (unless it was already ending). Does not return.
pub const SYS_THREAD_EXIT: u64 = 29;
/// `thread_self()`: returns a new handle to the calling thread, with [`THREAD_RIGHTS`] (so
/// that, for example, the first thread can set its own priority). It acts on the caller alone.
/// `NoMemory` if the caller's handle table is full.
pub const SYS_THREAD_SELF: u64 = 30;
/// `thread_status(h, out: *mut ProcessStatus)`: writes how the thread `h` stands to `out`, as
/// a zero-padded image of [`ProcessStatus`] (the layout [`SYS_PROCESS_STATUS`] uses): running
/// until the thread has ended and been cleaned up (when it asserts [`SIG_EXITED`]), then
/// exited with its `thread_exit` or `exit` code, or killed by an exception's vector (the
/// thread that faulted) or [`KILL_BY_MANAGE`] (a thread ended because its process ended).
/// Returns 0. `h` needs [`rights::WAIT`]. Joining a thread is: wait for [`SIG_EXITED`] on its
/// handle, read its status, close the handle.
///
/// Errors: for `h` `BadHandle`, `WrongType` (not a thread) or `AccessDenied`; `Fault` if `out`
/// is not writable user memory.
pub const SYS_THREAD_STATUS: u64 = 31;
/// `thread_set_priority(h, priority)`: sets the priority of the thread `h`, which needs
/// [`rights::MANAGE`]: from [`PRIORITY_MIN`] (lowest) to [`PRIORITY_MAX`]. The highest ready
/// priority always runs; threads of one priority take turns. Returns 0. A thread of a
/// process that is ending keeps running at the kernel's own level until it has ended.
///
/// Errors: for `h` `BadHandle`, `WrongType` or `AccessDenied`; `Invalid` if `priority` is
/// above [`PRIORITY_MAX`]; `AccessDenied` if it is above the ceiling of the thread's job
/// ([`JobLimits::max_priority`]: the lowest of the job's own and every ancestor's).
pub const SYS_THREAD_SET_PRIORITY: u64 = 32;
/// `set_fs_base(addr)`: sets the FS base of the calling thread to `addr`, for thread-local
/// storage (an `fs:`-relative access then reads `addr + offset`). Each thread has its own FS
/// base, kept across switches and moves between cores; a new thread starts with 0. Returns 0.
/// It acts on the caller alone and needs no handle. `Invalid` if `addr` is not a user address
/// (at or above the top of user space, `0x0000_8000_0000_0000`, which includes every
/// non-canonical and kernel-half address); the FS base is unchanged then.
pub const SYS_SET_FS_BASE: u64 = 33;
/// `futex_wait(addr, expected, deadline_ns)`: blocks while the 32-bit word at `addr` in the
/// caller's memory holds `expected`, until another thread of the process wakes it with
/// [`SYS_FUTEX_WAKE`] on the same address, then returns 0. If the word does not hold
/// `expected` it returns `ValueChanged` at once. Reading the word and starting to wait are
/// one step as far as [`SYS_FUTEX_WAKE`] is concerned: a wake made after the word changed
/// (by a thread that changes the word, then wakes) always finds this thread, so no wakeup is
/// lost between the check and the wait. A futex belongs to its process: only the process's
/// own threads can wake it. A return of 0 means a wake chose this thread; the word may have
/// changed again since, so the caller checks it.
///
/// `deadline_ns` is as for [`SYS_WAIT_ONE`]: absolute, on the [`SYS_CLOCK_GET`] clock; any
/// time already past checks the word once and never blocks; [`WAIT_FOREVER`] never times
/// out. It acts on the caller alone and needs no handle.
///
/// Errors: `Invalid` if `addr` is not 4-byte aligned or not a user address (at or above the
/// top of user space, `0x0000_8000_0000_0000`), or `expected` does not fit 32 bits; `Fault` if
/// the word is not readable user memory; `ValueChanged`; `TimedOut` (a wake that arrives as
/// the deadline passes counts: the call returns 0 then).
pub const SYS_FUTEX_WAIT: u64 = 34;
/// `futex_wake(addr, count)`: wakes up to `count` threads of the caller's process waiting in
/// [`SYS_FUTEX_WAIT`] on `addr`, oldest first, and returns how many it woke (0 if none
/// waits). Each woken thread's `futex_wait` returns 0. It reads no memory and acts on the
/// caller alone; it needs no handle.
///
/// Errors: `Invalid` if `addr` is not 4-byte aligned or not a user address.
pub const SYS_FUTEX_WAKE: u64 = 35;
/// `clock_get()`: returns the nanoseconds since boot on the kernel's monotonic clock, the
/// clock that wait deadlines are given on (see [`SYS_WAIT_ONE`]). It never goes backwards, on
/// one core or across cores. It acts on the caller alone and needs no handle; it never fails.
pub const SYS_CLOCK_GET: u64 = 36;
/// `cpu_current()`: returns the index of the core the calling thread runs on (cores are
/// numbered from 0 without gaps). The thread may move to another core at any time, so the
/// answer may be stale as soon as it returns: for tests and diagnostics. It acts on the caller
/// alone and needs no handle; it never fails.
pub const SYS_CPU_CURRENT: u64 = 37;
/// `port_create()`: creates an empty port, a queue of [`Packet`]s, charged to the caller's
/// job, and returns its handle, with [`PORT_RIGHTS`]. A port asserts [`SIG_READABLE`] while
/// it holds a packet. It has no cap on how many objects post to it: every observation
/// ([`SYS_WAIT_ASYNC`]) and every user packet ([`SYS_PORT_QUEUE`]) is charged to the job that
/// asked for it. `NoMemory` if the caller's job or handle table has no room.
pub const SYS_PORT_CREATE: u64 = 38;
/// `port_wait(port, deadline_ns, out: *mut Packet)`: takes the oldest packet queued in
/// `port`, which needs [`rights::READ`], writes it to `out` and returns 0; with none queued it
/// blocks until one arrives. Each packet goes to exactly one caller, however many wait on the
/// port, and callers are served oldest first: the thread that has waited longest takes the
/// next packet, and only it is woken for it. A caller that stops waiting (its deadline
/// passes, it is killed, or writing `out` faults) takes nothing, and the packet goes to the
/// next. `deadline_ns` is as for [`SYS_WAIT_ONE`]: absolute, on the [`SYS_CLOCK_GET`] clock;
/// any time already past, `0` included, takes a packet only if one is queued;
/// [`WAIT_FOREVER`] never times out.
///
/// Like [`SYS_WAIT_ONE`], the wait follows the handle: if another thread closes `port` or
/// moves it out while this one waits, the wait ends with `BadHandle`. If writing the packet to
/// `out` faults, the packet stays at the head of the queue and the call returns `Fault`:
/// nothing is lost.
///
/// Errors: for `port` `BadHandle` (also once `port` no longer names the port, as above),
/// `WrongType` or `AccessDenied`; `TimedOut`; `Fault` if `out` is not writable user memory.
pub const SYS_PORT_WAIT: u64 = 39;
/// `port_queue(port, packet: *const Packet)`: queues a copy of `packet` in `port`, which needs
/// [`rights::WRITE`], as a user packet: its `kind` is set to [`PACKET_USER`] and its reserved
/// word to 0. Returns 0. The packet is charged to the caller's job until it is read or the
/// port is destroyed.
///
/// A port holds at most [`PORT_USER_PACKETS_MAX`] user packets; signal packets
/// ([`SYS_WAIT_ASYNC`]) are not limited here, since each is part of an observation, which is
/// limited already.
///
/// Errors: for `port` `BadHandle`, `WrongType` or `AccessDenied`; `Fault` if `packet` is not
/// readable user memory; `ShouldWait` if the port holds [`PORT_USER_PACKETS_MAX`] user packets
/// already (read one, then queue again); `NoMemory` if the caller's job has no room.
pub const SYS_PORT_QUEUE: u64 = 40;
/// `wait_async(h, signals, port, key)`: a one-shot observation of the object of `h`: the first
/// time it asserts any of `signals` (`SIG_*` bits), a [`PACKET_SIGNAL`] packet with `key` is
/// queued in `port` (`data[0]` the signals asked for, `data[1]` every signal the object
/// asserted then, `data[2]` the [`SYS_CLOCK_GET`] clock then). If one is asserted already, the
/// packet is queued at once. Then the observation is gone: to keep watching, call it again
/// after handling the packet. Returns 0.
///
/// The observation follows the handle, not the object: when `h` is closed or moved out of the
/// caller's table (written into a channel, passed at spawn, or dropped when the process ends),
/// the observation is cancelled, and a packet it queued that nobody has read yet is taken back
/// out of `port`. It keeps neither the object nor the port open; once the port is destroyed,
/// it is freed. It is charged to the caller's job until its packet is read or it is
/// cancelled. Posting never fails: the packet is part of the observation.
///
/// Errors: for `h` `BadHandle`, `WrongType` (an object without signals, or a port) or
/// `AccessDenied` (no [`rights::WAIT`]); for `port` `BadHandle`, `WrongType` or
/// `AccessDenied` (no [`rights::WRITE`]); `Invalid` if `signals` is 0 or does not fit 32 bits;
/// `NoMemory` if `h` already has 64 observations, armed or with a packet not read yet, if the
/// object already has [`OBSERVERS_PER_OBJECT`] such observations through all its handles (in
/// every process), or if the caller's job has no room. An observation whose port has been
/// destroyed does not count: it is freed then and there.
pub const SYS_WAIT_ASYNC: u64 = 41;
/// `timer_create()`: creates a timer, disarmed, charged to the caller's job, and returns its
/// handle, with [`TIMER_RIGHTS`]. A timer turns a deadline into a signal: once its deadline
/// has passed it asserts [`SIG_SIGNALED`] until it is set again or cancelled. So a loop can
/// wait for several deadlines through one port ([`SYS_WAIT_ASYNC`]). `NoMemory` if the
/// caller's job or handle table has no room, or if the caller has [`TIMERS_PER_PROCESS`]
/// timers already. A timer counts for the process that created it until the timer is
/// destroyed (its last handle closed), wherever its handles went meanwhile (into a message,
/// another process).
pub const SYS_TIMER_CREATE: u64 = 42;
/// `timer_set(timer, deadline_ns)`: clears [`SIG_SIGNALED`] and arms the timer, which needs
/// [`rights::WRITE`], for `deadline_ns` (absolute, on the [`SYS_CLOCK_GET`] clock), replacing
/// any deadline it had. It fires at the first timer tick (4 ms) at or after the deadline,
/// asserting [`SIG_SIGNALED`]; a deadline already past (`0` included) asserts it at once.
/// [`WAIT_FOREVER`] never fires. Returns 0.
///
/// Errors: for `timer` `BadHandle`, `WrongType` or `AccessDenied`.
pub const SYS_TIMER_SET: u64 = 43;
/// `timer_cancel(timer)`: disarms the timer, which needs [`rights::WRITE`], and clears
/// [`SIG_SIGNALED`]. Returns 0. A timer that is not armed stays so.
///
/// Errors: for `timer` `BadHandle`, `WrongType` or `AccessDenied`.
pub const SYS_TIMER_CANCEL: u64 = 44;
/// `irq_create(hw, kind, number, out_msi: *mut MsiInfo)`: creates an interrupt object and
/// returns its handle, with [`IRQ_RIGHTS`] (no `DUPLICATE`: an interrupt has one holder). `hw`
/// is the hardware authority, with [`rights::HARDWARE`].
/// - `kind` [`IRQ_ISA`]: ISA line `number` (0–15), routed as the firmware's ACPI tables say.
///   Lines the kernel owns are refused with `AccessDenied`: 0 (the timer), 2 (the cascade), 4
///   (COM1, the kernel's serial port). `out_msi` must be 0.
/// - `kind` [`IRQ_MSI`]: a message-signalled interrupt; `number` must be 0. The kernel writes
///   to `out_msi` the [`MsiInfo`] a device must use to raise it. If that write faults, the
///   object is destroyed and the call returns `Fault`.
///
/// When the interrupt arrives, the object counts it and asserts [`SIG_SIGNALED`]; interrupts
/// that arrive while it is asserted are counted, not queued. A level-triggered line is also
/// masked until the next [`SYS_IRQ_ACK`]. Every device interrupt is delivered to core 0.
/// Closing the handle masks the line (or frees the vector).
///
/// A driver's loop: a packet (from [`SYS_WAIT_ASYNC`] on [`SIG_SIGNALED`]) → [`SYS_IRQ_ACK`]
/// → service the device until it has nothing pending → [`SYS_WAIT_ASYNC`] again. Acknowledging
/// *before* servicing means an interrupt that arrives while the driver works asserts the signal
/// again, and the re-armed observation posts at once: nothing is lost.
///
/// Errors: for `hw` `BadHandle`, `WrongType` or `AccessDenied`; `Invalid` for an unknown
/// `kind`, a line above 15, an MSI `number` other than 0, or an ISA `out_msi` other than 0;
/// `AccessDenied` for a line the kernel owns; `Busy` while another live object holds the
/// line; `NoMemory` if no interrupt vector is free or the caller's job or handle table has no
/// room; `Fault` as above.
pub const SYS_IRQ_CREATE: u64 = 45;
/// `irq_ack(irq)`: clears [`SIG_SIGNALED`] on the interrupt object `irq`, which needs
/// [`rights::WRITE`], unmasks a level-triggered line, and returns how many interrupts arrived
/// since the last acknowledgement (0 if none). Call it before servicing the device (see
/// [`SYS_IRQ_CREATE`]).
///
/// Errors: for `irq` `BadHandle`, `WrongType` or `AccessDenied`.
pub const SYS_IRQ_ACK: u64 = 46;
/// `ioport_create(hw, base, count)`: creates an object for the I/O ports `base .. base + count`
/// and returns its handle, with [`IOPORT_RIGHTS`]. `hw` is the hardware authority, with
/// [`rights::HARDWARE`]. At most one live object holds a port.
///
/// Errors: for `hw` `BadHandle`, `WrongType` or `AccessDenied`; `Invalid` if `count` is 0 or
/// `base + count` passes 0x10000; `AccessDenied` if the range overlaps a port the kernel
/// owns (0x20–0x21 and 0xA0–0xA1, the interrupt controllers; 0x40–0x43, the timer; 0xF4–0xF7,
/// QEMU's exit device; 0x3F8–0x3FF, COM1; 0xCF8–0xCFF, PCI configuration); `Busy` if it
/// overlaps a live object's range; `NoMemory` if the caller's job or handle table has no room.
pub const SYS_IOPORT_CREATE: u64 = 47;
/// `ioport_read(io, port, width)`: reads `width` bytes (1, 2 or 4) from I/O port `port`
/// through the I/O port object `io`, which needs [`rights::READ`], and returns the value.
/// `port .. port + width` must lie inside the object's range.
///
/// Errors: for `io` `BadHandle`, `WrongType` or `AccessDenied`; `Invalid` for another width
/// or a port outside the range.
pub const SYS_IOPORT_READ: u64 = 48;
/// `ioport_write(io, port, width, value)`: writes the low `width` bytes (1, 2 or 4) of `value`
/// to I/O port `port` through the I/O port object `io`, which needs [`rights::WRITE`]. Returns
/// 0. `port .. port + width` must lie inside the object's range.
///
/// Errors: for `io` `BadHandle`, `WrongType` or `AccessDenied`; `Invalid` for another width,
/// a port outside the range, or a value that does not fit `width` bytes.
pub const SYS_IOPORT_WRITE: u64 = 49;
/// `mmio_create(hw, phys, size)`: creates a *physical* memory object for the device memory
/// `phys .. phys + size` and returns its handle, with [`MMIO_RIGHTS`] (never `EXECUTE`, never
/// `DUPLICATE`). `hw` is the hardware authority, with [`rights::HARDWARE`]. At most one live
/// object holds a page of device memory.
///
/// The object names fixed physical pages and owns no memory: it is mapped with [`SYS_VMO_MAP`]
/// (uncached, so every access reaches the device; never [`MAP_EXEC`]) and read and written
/// through that mapping, with the widths the device needs. [`SYS_VMO_READ`],
/// [`SYS_VMO_WRITE`] and [`SYS_DMA_PIN`] on it are `Invalid`. Only its record is charged to
/// the caller's job.
///
/// Errors: for `hw` `BadHandle`, `WrongType` or `AccessDenied`; `Invalid` if `phys` or `size`
/// is not a multiple of 4096, `size` is 0, or the range does not lie below both 2^52 and
/// 2^MAXPHYADDR, the machine's physical address width (CPUID leaf 0x8000_0008; 36 bits where
/// the leaf is absent);
/// `AccessDenied` if it overlaps memory the kernel owns (RAM, as the boot memory map lists it:
/// usable, bootloader-reclaimable, kernel and modules, ACPI tables and NVS, the framebuffer;
/// the local APIC's page; an I/O APIC's page); `Busy` if it overlaps a live physical object;
/// `NoMemory` if the caller's job or handle table has no room.
pub const SYS_MMIO_CREATE: u64 = 50;
/// `pci_config_read(hw, bdf, offset, width)`: reads `width` bytes (1, 2 or 4) at `offset` of
/// the PCI configuration space of function `bdf` (`bus << 8 | device << 3 | function`) and
/// returns the value. `hw` is the hardware authority, with [`rights::HARDWARE`]. The kernel
/// does the address write and the data access as one step, so callers never interleave.
/// Only the first 256 bytes are reachable (the legacy mechanism).
///
/// Errors: for `hw` `BadHandle`, `WrongType` or `AccessDenied`; `Invalid` if `bdf` passes
/// 0xFFFF, `offset` is 256 or more or not a multiple of `width`, or `width` is not 1, 2 or 4.
pub const SYS_PCI_CONFIG_READ: u64 = 51;
/// `pci_config_write(hw, bdf, offset, width, value)`: writes the low `width` bytes of `value`
/// at `offset` of function `bdf`'s configuration space, as [`SYS_PCI_CONFIG_READ`] reads.
/// Returns 0.
///
/// Errors: as for [`SYS_PCI_CONFIG_READ`], and `Invalid` if `value` does not fit `width`
/// bytes.
pub const SYS_PCI_CONFIG_WRITE: u64 = 52;
/// `dma_create(hw, bdf)`: creates a DMA object for PCI function `bdf` and returns its handle,
/// with [`DMA_RIGHTS`]. `hw` is the hardware authority, with [`rights::HARDWARE`]. It holds
/// the memory objects pinned to it ([`SYS_DMA_PIN`]) for the function's device to read and
/// write.
///
/// **Quarantine:** when its last handle is closed, the kernel first clears Bus Master Enable
/// in the function's PCI command register (stopping the device's DMA), and only then releases
/// every pin. So a device can never write into memory that was freed and reused.
///
/// Errors: for `hw` `BadHandle`, `WrongType` or `AccessDenied`; `Invalid` if `bdf` passes
/// 0xFFFF; `Busy` while a live DMA object exists for the function; `NoMemory` if the caller's
/// job or handle table has no room.
pub const SYS_DMA_CREATE: u64 = 53;
/// `dma_pin(dma, vmo, out: *mut u64, max)`: pins the whole memory object `vmo` to the DMA
/// object `dma` and writes the physical address of each of its pages, in order, to `out`
/// (one `u64` per page). Returns the number of pages. `dma` needs [`rights::WRITE`], `vmo`
/// [`rights::READ`] and [`rights::WRITE`]. A pinned object stays alive, with its pages, while
/// it is pinned, even once every handle and mapping is gone; it cannot be mapped executable
/// meanwhile ([`SYS_VMO_MAP`] with [`MAP_EXEC`] is `Invalid`). The pin's record is charged to
/// the caller's job.
///
/// The addresses are written before the pin is made: if writing them faults, nothing is
/// pinned and the call returns `Fault`.
///
/// Errors: for `dma` and then `vmo` `BadHandle`, `WrongType` or `AccessDenied`; `Invalid` if
/// `vmo` is a physical object ([`SYS_MMIO_CREATE`]), has more pages than `max`, is mapped
/// executable anywhere, or is already pinned to `dma`; `NoMemory` if the caller's job has no
/// room; `Fault` as above.
pub const SYS_DMA_PIN: u64 = 54;
/// `dma_unpin(dma, vmo)`: releases the pin of the memory object `vmo` on the DMA object `dma`,
/// which needs [`rights::WRITE`]. Returns 0. The caller stops the device from using its pages
/// first.
///
/// Errors: for `dma` and then `vmo` `BadHandle` or `WrongType`, and `AccessDenied` for `dma`;
/// `Invalid` if `vmo` is not pinned to `dma`.
pub const SYS_DMA_UNPIN: u64 = 55;
/// `quota_create(max_pages)`: creates a quota bound to the caller's own job: the right to
/// charge up to `max_pages` pages of memory objects to that job ([`SYS_VMO_CREATE_CHARGED`]).
/// Returns its handle, with [`QUOTA_RIGHTS`]. A client hands it to a service (keeping, if it
/// likes, a [`rights::READ`]-only duplicate to watch [`SYS_QUOTA_USED`]), so that what the
/// service keeps for it is paid by the client's job. Any `max_pages` is valid, 0 included (a
/// quota that can charge nothing). Only the quota's own record is charged to the job now.
/// `NoMemory` if the caller's job or handle table has no room.
pub const SYS_QUOTA_CREATE: u64 = 56;
/// `quota_used(quota)`: returns how many pages of the quota, which needs [`rights::READ`],
/// live memory objects made from it hold now. Errors: for `quota` `BadHandle`, `WrongType` or
/// `AccessDenied`.
pub const SYS_QUOTA_USED: u64 = 57;
/// `vmo_create_charged(quota, size)`: creates a memory object exactly as [`SYS_VMO_CREATE`]
/// does, except that its pages and its record are charged to the quota's job, not the
/// caller's, and its pages count against the quota until the object is destroyed (when its
/// last handle is closed and its last mapping is gone, also after the quota itself is gone).
/// `quota` needs [`rights::WRITE`]. Returns the object's handle, in the caller's table, with
/// the rights [`SYS_VMO_CREATE`] gives.
///
/// Errors: for `quota` `BadHandle`, `WrongType` or `AccessDenied`; `Invalid` if `size` is 0 or
/// rounding it up overflows, or if the quota's job has been killed; `NoMemory` if the quota's
/// remaining pages, the quota's job's limits or the machine are short, or the caller's handle
/// table has no room.
pub const SYS_VMO_CREATE_CHARGED: u64 = 58;
/// `job_usage(job, out: *mut JobLimits)`: writes the current usage of the job `job` and every
/// job below it, as the kernel counts it, to `out`, as an image of [`JobLimits`]: kernel
/// bytes, frames, processes and threads, in real use (what is reserved but not used does not
/// count). Kernel bytes are counted in whole 4 KiB heap pages: a job holds the pages its
/// kernel objects are carved from, and is charged each page from the first object in it until
/// its last is freed, whichever job's handles hold the objects meanwhile. So a job's first
/// small object costs it a page, and the next ones in that page nothing more; a job with no
/// objects at all reads 0. While a call is building objects for the job, its usage briefly
/// includes the most that call may take. `max_priority` is a ceiling, not a usage, and the reserves are not usages either:
/// all three read 0. `job` needs [`rights::READ`]. Returns 0. A supervisor uses it to check
/// that a child's job is empty once the child has ended.
///
/// Errors: for `job` `BadHandle`, `WrongType` or `AccessDenied`; `Fault` if `out` is not
/// writable user memory.
pub const SYS_JOB_USAGE: u64 = 59;
/// `job_info(job, out: *mut JobLimits)`: writes the caps in force for the job `job` to `out`,
/// as an image of [`JobLimits`]: each of kernel bytes, frames, processes and threads the lowest
/// of the job's own cap and every ancestor's (so the root job's pools at most; kernel bytes are
/// charged in whole heap pages, see [`SYS_JOB_USAGE`]), and
/// `max_priority` the ceiling in force; and the job's own two reserves, as `job_create` was
/// given them. `job` needs [`rights::READ`]. Returns 0. A supervisor uses it to size a
/// child's caps against its own.
///
/// Errors: for `job` `BadHandle`, `WrongType` or `AccessDenied`; `Fault` if `out` is not
/// writable user memory.
pub const SYS_JOB_INFO: u64 = 60;
/// `framebuffer_claim(fb, out: *mut FramebufferInfo)`: claims the screen through the
/// framebuffer handle `fb` (which needs [`rights::WRITE`]): returns a memory object over the
/// framebuffer's pages, with [`FRAMEBUFFER_MEMORY_RIGHTS`] (map it with [`SYS_VMO_MAP`] and
/// draw through the mapping), and writes the screen's geometry and pixel format to `out` as an
/// image of [`FramebufferInfo`]. From then on the kernel draws no log lines on the screen; they
/// still go to serial and the log ring ([`SYS_LOG_READ`]). When the object dies (its last
/// handle is closed and its last mapping is gone, as for any memory object) the kernel takes
/// the screen back: it clears it, draws the log again from then on, and logs the warning
/// `fb  display manager ended; the kernel draws the log again`.
///
/// The object owns no memory and is charged as kernel bytes only (its record). It is mapped
/// with the memory type the kernel's own mapping of the framebuffer has, never executable;
/// [`SYS_VMO_READ`], [`SYS_VMO_WRITE`] and [`SYS_DMA_PIN`] on it are `Invalid`, and its
/// handle cannot be duplicated or passed on (no [`rights::DUPLICATE`] or
/// [`rights::TRANSFER`]).
///
/// Errors, in order: for `fb` `BadHandle`, `WrongType` or `AccessDenied`; `Fault` if `out` is
/// not writable user memory (checked before the claim; should it stop being so meanwhile, the
/// claim is undone, the screen taken back, and the call is `Fault`); `Busy` while an object
/// from an earlier claim lives; `NoMemory` if the caller's job or handle table has no room.
pub const SYS_FRAMEBUFFER_CLAIM: u64 = 61;
/// `log_write(h, level, ptr, len)`: logs `len` (≤ [`DEBUG_WRITE_MAX`]) bytes of text through
/// the debug-log handle `h` (which needs [`rights::WRITE`]) at `level` ([`LOG_DEBUG`],
/// [`LOG_INFO`], [`LOG_WARN`] or [`LOG_ERROR`]); returns `len`. [`SYS_DEBUG_WRITE`] is this
/// call at [`LOG_INFO`]. The kernel keeps the text in its log ring ([`LogRecord`]) with the
/// tag, pid and app it fills in from the caller (its process name, its pid, its app), so no
/// writer can pass for another. The text is made safe for one line first: invalid UTF-8
/// becomes U+FFFD; C0 control characters (`\n` and ESC among them) and DEL are shown as
/// `\xNN`, a backslash as `\\`, and C1 controls and the characters of categories Zl, Zp and Cf
/// (the bidi overrides among them) as `\u{N}` (hex). A line longer than [`LOG_TEXT_MAX`]
/// bytes continues in the next record, with the same time and tag. Lines at [`LOG_DEBUG`] go
/// to the ring and serial, never to the screen.
///
/// Errors, in order: for `h` `BadHandle`, `WrongType` or `AccessDenied`; `Invalid` if `level`
/// is not one of the four; `Fault` if the bytes are not readable user memory (a range that
/// leaves user space is `Fault` whatever `len` is); `Invalid` if `len` is too large.
pub const SYS_LOG_WRITE: u64 = 62;
/// `log_reader_create(source)`: makes a log reader (with [`LOG_READER_RIGHTS`]) from the log
/// source `source`, which needs [`rights::READ`], and returns its handle. A new reader starts
/// at sequence number 0, so it reads the oldest record the ring still holds first (the boot
/// log, while it is there). It asserts [`SIG_READABLE`] while the ring holds a record it has
/// not read. At most [`LOG_READERS_MAX`] readers are alive at a time, in the whole system; a
/// reader is the kernel's, charged to no job.
///
/// Errors, in order: for `source` `BadHandle`, `WrongType` or `AccessDenied`; `NoMemory` if
/// [`LOG_READERS_MAX`] readers are alive, or the caller's handle table is full and its job has
/// no room to grow it.
pub const SYS_LOG_READER_CREATE: u64 = 63;
/// `log_read(reader, buf, len)`: writes the records `reader` (which needs [`rights::READ`]) has
/// not read yet to `buf`, oldest first, as many whole records ([`LogRecord`]) as fit in `len`
/// bytes, and moves the reader past them; returns the bytes written (0 if there is nothing
/// new). A record the ring overwrote before the reader got to it is missing: the reader sees a
/// gap in the sequence numbers, never a record half old and half new. A buffer of
/// [`LOG_RECORD_MAX`] bytes always holds the next record. One call reads no record logged after
/// it began, however fast others log meanwhile: the next call reads those.
///
/// Errors, in order: for `reader` `BadHandle`, `WrongType` or `AccessDenied`; `Fault` if
/// `buf..buf + len` leaves user space; `Invalid` if `len` cannot hold the next record (nothing
/// is written); `Fault` if `buf` is not writable user memory where a record is written. A
/// buffer that is not writable is only found out by writing to it: with nothing new to read
/// the call returns 0, and with a next record too long for `len` it is `Invalid`. On either
/// error the reader does not move.
pub const SYS_LOG_READ: u64 = 64;
/// `log_panic_report(source, buf, len)`: copies the report the kernel kept from a panic in the
/// last boot (the text of its panic page, UTF-8, lines ended by `\n`; what `bootlog --panic`
/// prints) to `buf`, through the log source `source` (which needs [`rights::READ`]); returns
/// its length in bytes, or 0 if the last boot did not end in a panic (or the report was lost:
/// a cold start, or memory the kernel cannot keep it in). The report stays readable for the
/// whole boot. It is at most [`PANIC_REPORT_MAX`] bytes, so a buffer that long always holds it.
///
/// Errors, in order: for `source` `BadHandle`, `WrongType` or `AccessDenied`; `Invalid` if
/// `len` is shorter than the report; `Fault` if `buf` is not writable user memory.
pub const SYS_LOG_PANIC_REPORT: u64 = 65;
/// `stream_create(flags, out: *mut [u64; 2])`: creates a stream (a pipe's kernel object) and
/// writes the handles of its two ends to `out`; both get [`STREAM_RIGHTS`]. Returns 0. Each
/// direction has a byte ring of [`STREAM_CAPACITY`] bytes: what one end writes, the other
/// reads, in order. The rings and the stream's state are charged to the caller's job (kernel
/// bytes) until both ends are gone. An end dies when its last handle closes, wherever its
/// duplicates went; its peer then asserts [`SIG_PEER_CLOSED`]. A pipe hands its write end on
/// with `WRITE | WAIT | DUPLICATE | TRANSFER` and its read end with
/// `READ | WAIT | DUPLICATE | TRANSFER` ([`SYS_HANDLE_DUPLICATE`]), so neither end can use the
/// other direction, and a reader sees end of input only once every duplicate of the write end
/// is closed.
///
/// An end asserts [`SIG_READABLE`] while bytes wait in its inbound ring, [`SIG_WRITABLE`]
/// while its peer lives and the peer's ring has room, and [`SIG_PEER_CLOSED`] once its peer is
/// gone.
///
/// With `flags` [`STREAM_ONE_WAY`] the stream has one direction and one ring (phase 11, a
/// socket's stream: half the kernel bytes): end 0 is the write end and gets
/// [`STREAM_WRITE_END_RIGHTS`], end 1 the read end and gets [`STREAM_READ_END_RIGHTS`]. Its
/// ends' rights are fixed at creation, so neither can be used the other way. End 0 asserts
/// [`SIG_WRITABLE`] while the ring has room and its peer lives, end 1 [`SIG_READABLE`] while
/// bytes wait; each asserts [`SIG_PEER_CLOSED`] once the other is gone.
///
/// Errors, in order: `Invalid` if `flags` has a bit other than [`STREAM_ONE_WAY`]; `Fault` if
/// `out` is not writable user memory; `NoMemory` if the caller's job or handle table has no
/// room (then nothing stays charged and no handle is left in the table).
pub const SYS_STREAM_CREATE: u64 = 66;
/// `stream_write(h, ptr, len)`: writes as many of the `len` bytes at `ptr` as fit in the ring
/// toward the peer of the stream end `h` (which needs [`rights::WRITE`]) and returns how many
/// it wrote: all of them, or fewer (a partial write), never more than the room the ring had
/// when the call began (at most [`STREAM_CAPACITY`]), even if a reader makes more meanwhile;
/// write the rest with another call. The bytes of one call go in together, never interleaved
/// with another writer's. `len` 0 writes nothing and
/// returns 0.
///
/// Errors, in order: for `h` `BadHandle`, `WrongType` or `AccessDenied`; `Fault` if the range
/// leaves user space; `NoMemory` if its first [`STREAM_CAPACITY`] bytes (what one call can use)
/// lie in pages of a fill-on-touch object ([`SYS_VMO_CREATE_ON_TOUCH`]) that are not there yet
/// and the job has no room for them, whatever the ring holds: nothing is written then;
/// `PeerClosed` if the peer end is gone; `ShouldWait` if the ring is full;
/// `Fault` if the bytes are not readable user memory before any was written (a fault after
/// some were written ends the call with their count; the bytes of the round that faulted are
/// never written).
pub const SYS_STREAM_WRITE: u64 = 67;
/// `stream_read(h, ptr, len)`: reads up to `len` bytes from the ring toward the stream end `h`
/// (which needs [`rights::READ`]) into `ptr` and returns how many it read: what was there when
/// the call began, up to `len` (so at most [`STREAM_CAPACITY`]), even if a writer adds more
/// meanwhile. `len` 0 reads nothing and returns 0.
///
/// Errors, in order: for `h` `BadHandle`, `WrongType` or `AccessDenied`; `Fault` if the range
/// leaves user space; `NoMemory` for pages of it that are not there yet, as for
/// [`SYS_STREAM_WRITE`]: nothing is read then; `ShouldWait` if the ring is empty and the peer
/// lives; `PeerClosed` if it is empty and the peer is gone (end of input: what the peer wrote
/// before it went is read first); `Fault` if `ptr` is not writable user memory before any byte
/// was read. A fault loses nothing: the bytes whose copy faulted stay in the ring (and a fault
/// after some were read ends the call with their count).
pub const SYS_STREAM_READ: u64 = 68;
/// `job_suspend(job)`: suspends the job `job` (which needs [`rights::MANAGE`]) and every job
/// below it, and returns a handle to a **suspend token** with [`SUSPEND_TOKEN_RIGHTS`]. While
/// any token for a job or a job above it is open, no thread of a process in it runs user code:
/// a thread stops at its next return to user mode (a system call's end, or an interrupt while
/// it runs in user mode), never inside a call; a thread blocked in a wait stays blocked, and if
/// its wait ends meanwhile it stops before it returns. A process started there, or in a job made
/// below it meanwhile, does not run until then either. Packets keep queueing on the ports of a
/// suspended process. Closing the last handle to the token (wherever its duplicates went: a
/// duplicate is the same token) resumes the job, once no other token holds it; so does the end
/// of the process holding it. A kill always wins: a killed thread leaves the stop at once and
/// ends. A caller that suspends its own job (or one above it) stops too, at the end of the
/// call. The token is charged to the caller's job (kernel bytes) until it is closed.
///
/// Errors, in order: for `job` `BadHandle`, `WrongType` or `AccessDenied`; `AccessDenied` if
/// `job` is the root job, whoever holds it (it would stop every process, the holder
/// included); `Invalid` if the job (or a job above it) has been killed; `NoMemory` if the
/// caller's job or handle table has no room (then nothing stays suspended).
pub const SYS_JOB_SUSPEND: u64 = 69;
/// `random_get(buf, len)`: fills the `len` bytes at `buf` with random bytes and returns `len`.
/// The bytes come from the kernel's one generator (ChaCha20, seeded at boot from the CPU's
/// random instructions, and rekeyed after every request), fit for keys and salts. At most
/// [`RANDOM_GET_MAX`] bytes per call: ask again for more. `len` 0 writes nothing and returns
/// 0. It acts on the caller alone and needs no handle: random bytes grant nothing.
///
/// Errors, in order: `Invalid` if `len` is more than [`RANDOM_GET_MAX`]; `Fault` if `buf` is
/// not writable user memory (part of it may have been written then).
pub const SYS_RANDOM_GET: u64 = 70;
/// `vmo_create_on_touch(size)`: creates a **fill-on-touch** memory object of `size` bytes
/// rounded up to a multiple of 4096 (its size from then on). It has no pages when made: a
/// page appears, zeroed, the first time it is touched, through a mapping of the object (by
/// the program, or by a system call that reads or writes user memory there) or by
/// [`SYS_VMO_WRITE`], and is charged to the caller's job then, one page at a time, before it
/// is taken. Pages stay until the object is destroyed or the program gives them back
/// ([`SYS_VM_GIVE_BACK`]). Only the object's record (and the
/// table that will name its pages: 8 bytes for every 64 pages) is charged at creation.
/// Returns its handle, with [`VMO_ON_TOUCH_RIGHTS`]: [`rights::READ`], [`rights::WRITE`],
/// [`rights::MAP`] and [`rights::DUPLICATE`]; never [`rights::TRANSFER`] (the object never
/// leaves the process that made it, so it is never sent in a message, given to a spawned
/// process or written by another process) and never [`rights::EXECUTE`].
///
/// What differs from a [`SYS_VMO_CREATE`] object:
/// - a page that was never touched reads as zeros ([`SYS_VMO_READ`]) without being charged;
/// - mapping it ([`SYS_VMO_MAP`]) charges no page; [`MAP_EXEC`] is `Invalid`, whatever the
///   handle's rights;
/// - it cannot be pinned for DMA ([`SYS_DMA_PIN`]: `Invalid`);
/// - a touch of a new page when the job has no room for it **kills the program** (it ends as
///   killed by vector 14, with a log line `<name>: killed: page at 0x… over its job's memory
///   budget`); a system call that would have to fill such a page fails with `NoMemory`
///   instead, having changed nothing, and does not kill.
///
/// `Invalid` if `size` is 0 or more than [`layout::ON_TOUCH_MAX`]; `NoMemory` if the caller's
/// job (or handle table) has no room for the record.
pub const SYS_VMO_CREATE_ON_TOUCH: u64 = 71;
/// `vm_give_back(addr, len)`: gives the touched pages of `addr..addr + len` back to the system.
/// The range lies in the caller's own address space, wholly inside one mapping of a
/// fill-on-touch memory object ([`SYS_VMO_CREATE_ON_TOUCH`]; a program's main stack and its
/// threads' stacks are such mappings). Every page of the range that is there leaves the
/// object: it is taken out of every mapping of the object, freed, and the job that made the
/// object is charged one frame less for it. The object, its size and its mappings stay; a
/// page of the range reads as zeros again, and its next touch fills it anew, charged again.
/// Pages of the range that were never touched cost nothing and are skipped, so giving a range
/// back twice is harmless. Page tables stay. Returns 0.
///
/// Once the call returns no thread of the process, on any core, still reaches the old pages.
/// A thread that touches the range, or has a system call copy to or from it, while another
/// gives it back gets one outcome or the other: the old bytes, zeros, or the call's error.
/// What a thread still needs (its own stack above its stack pointer) is its own to keep out
/// of the range.
///
/// `Invalid`, and nothing changed, if `addr` or `len` is not a multiple of 4096, `len` is 0,
/// `addr + len` overflows or passes the top of user space, or the range does not lie wholly
/// inside one mapping of a fill-on-touch object (it is not mapped, reaches past the mapping's
/// end, or is a mapping of any other memory object).
pub const SYS_VM_GIVE_BACK: u64 = 72;
/// `vmo_slice(h, offset, len)`: makes a **slice**, a new memory object that is the pages
/// `offset..offset + len` of the memory object `h`, and returns its handle. A slice has no
/// pages of its own: it shares its parent's frames (what is written to the parent is read
/// through the slice), and keeps the parent alive, with everything the parent was charged,
/// until the slice's own last handle is closed and its last mapping is gone. Its size is
/// `len` and never changes.
///
/// A slice can never be written, mapped writable or pinned for DMA, whatever its handle's
/// rights: [`SYS_VMO_WRITE`], [`SYS_VMO_MAP`] with [`MAP_WRITE`] and [`SYS_DMA_PIN`] are
/// `Invalid` on it. Its handle gets `h`'s rights and [`VMO_SLICE_RIGHTS`] in common, so never
/// [`rights::WRITE`], and [`rights::EXECUTE`] only if `h` has it. A slice of a slice is a
/// slice of the first object (its parent is never a slice). For W^X (see [`SYS_VMO_MAP`]) a
/// slice and its parent are one object: a slice cannot be mapped executable while the parent,
/// or any slice of it, is mapped writable anywhere, being written or pinned, and the other
/// way round.
///
/// `h` needs [`rights::DUPLICATE`] (a slice is a second handle to the same pages). Its record
/// is charged to the caller's job.
///
/// Errors, in this order: for `h` `BadHandle`, `WrongType` or `AccessDenied`; `Invalid` if
/// `offset` or `len` is not a multiple of 4096, `len` is 0, `offset + len` passes the
/// object's size, or the object is fill-on-touch ([`SYS_VMO_CREATE_ON_TOUCH`]), physical
/// ([`SYS_MMIO_CREATE`]) or the framebuffer's ([`SYS_FRAMEBUFFER_CLAIM`]); `NoMemory` if the
/// caller's job (or handle table) has no room for the record.
pub const SYS_VMO_SLICE: u64 = 73;
/// `vmo_map_range(h, addr, offset, len, flags)`: maps the pages `offset..offset + len` of the
/// memory object `h` at `addr` in the caller's address space, readable, plus writable for
/// [`MAP_WRITE`] or executable for [`MAP_EXEC`]. Returns 0. The mapping keeps the object
/// alive (the whole object, with all its frames) until its last page is unmapped or
/// replaced, also after `h` is closed. Its record is charged to the caller's job, and so are
/// page tables made for it.
///
/// With [`MAP_REPLACE`] the pages of memory-object mappings that lie in `addr..addr + len`
/// are unmapped first, as [`SYS_VM_UNMAP`] would, in the same step: no thread of the process
/// ever finds a page of the range missing in between, and once the call returns no thread,
/// on any core, still reaches an old page. Addresses of the range that hold nothing are
/// simply mapped. Without it a range that holds any mapped page is `Invalid`.
///
/// What a program was loaded with is never replaced: a range that touches a page the loader
/// made (the program's own segments, a library the loader mapped) is `Invalid`, with or
/// without `MAP_REPLACE`. A fill-on-touch object ([`SYS_VMO_CREATE_ON_TOUCH`]) is mapped
/// whole or not at all (`offset` 0 and `len` its size), and a mapping of one is replaced
/// whole or not at all: a range that holds only part of one is `Invalid`.
///
/// Errors, in this order: for `h` `BadHandle` or `WrongType`; `Invalid` for unknown flag bits,
/// for `MAP_WRITE | MAP_EXEC` (W^X: never both) and for `MAP_EXEC` on a fill-on-touch object;
/// `AccessDenied` unless `h` has [`rights::READ`] and [`rights::MAP`], plus
/// [`rights::WRITE`] for `MAP_WRITE` and [`rights::EXECUTE`] for `MAP_EXEC` (the rights
/// [`SYS_VMO_MAP`] asks); `Invalid` if `addr`,
/// `offset` or `len` is not a multiple of 4096, `len` is 0, `addr + len` overflows or passes
/// the top of user space, `offset + len` overflows or passes the object's size, or the
/// object is fill-on-touch and the range is not all of it; `Invalid` if the range holds a
/// mapped page and `MAP_REPLACE` is not set, touches a page the loader made, or holds part
/// of a fill-on-touch mapping; `Invalid` if the object would be writable and executable at
/// once (as for [`SYS_VMO_MAP`]: the mappings being replaced still count), or is a slice or
/// physical and the flags ask what it never allows; `NoMemory` if the caller's job has no
/// room for a record or a page table. On any error nothing is mapped and nothing unmapped
/// (page tables made on the way stay with the address space).
pub const SYS_VMO_MAP_RANGE: u64 = 74;
/// `vm_unmap(addr, len)`: takes the pages of `addr..addr + len` out of every memory-object
/// mapping of the caller's address space. A mapping that lies partly in the range keeps its
/// other pages (it is cut: one that held the range in its middle becomes two). Addresses of
/// the range that hold nothing are no error, so unmapping a range twice is harmless.
/// Returns 0. Once the call returns no thread of the process, on any core, still reaches
/// the pages; a touch of the range is a fault.
///
/// The object behind a mapping lives until its last mapped page and its last handle are
/// gone, with all its frames: unmapping part of an object's mapping frees none of them.
///
/// `Invalid`, and nothing changed, if `addr` or `len` is not a multiple of 4096, `len` is 0,
/// `addr + len` overflows or passes the top of user space, the range touches a page the
/// loader made (the program's own segments, a library the loader mapped), or it holds part
/// of a mapping of a fill-on-touch object (a stack is one; all of such a mapping is fine).
/// `NoMemory`, and nothing changed, if a mapping must be cut in two and the caller's job has
/// no room for the second record. Needs no handle: the range is the caller's own memory.
pub const SYS_VM_UNMAP: u64 = 75;
/// `vm_protect(addr, len)`: every page of `addr..addr + len` in the caller's address space
/// loses write, for good. A page that was writable is read-only from then on; a read-only or
/// an executable page stays as it is (an executable page is never writable). Returns 0. Once
/// the call returns no thread of the process, on any core, can still write the range: a
/// write there is a fault. A mapping that lies partly in the range is cut, and the part made
/// read-only no longer counts as a writable mapping of its object.
///
/// Protection only goes down. No call adds a right to a mapped page: a page that was made
/// read-only is writable again only as a new mapping of an object ([`SYS_VMO_MAP_RANGE`]
/// with [`MAP_REPLACE`], which needs [`rights::WRITE`] on the object's handle and is never
/// allowed over a page the loader made), and a page that was ever writable is never made
/// executable, since [`rights::EXECUTE`] exists only on objects that can never be written
/// again: the image, slices, and objects frozen by [`SYS_VMO_FREEZE`].
///
/// `Invalid`, and nothing changed, unless `addr` and `len` are multiples of 4096, `len` is
/// not 0, the range lies in user space, every page of it is mapped (a page the program was
/// loaded with, or a page of a memory-object mapping) and none of it lies in a mapping of a
/// fill-on-touch object (a stack is one). `NoMemory`, and nothing changed, if a mapping must
/// be cut and the caller's job has no room for the new records (at most two). Needs no
/// handle: the range is the caller's own memory, and the call only takes a right away.
pub const SYS_VM_PROTECT: u64 = 76;
/// `vmo_freeze(code, vmo)`: freezes the memory object `vmo`, so that nothing ever writes it
/// again, and returns a **new** handle to it with [`VMO_FROZEN_RIGHTS`]: read, map, map
/// executable, duplicate and pass on, never write (phase 7.8). It is the one call that returns
/// a handle with a right its source lacked, and it gives [`rights::EXECUTE`] only in exchange
/// for the end of every write: from then on [`SYS_VMO_WRITE`], [`SYS_VMO_MAP`] and
/// [`SYS_VMO_MAP_RANGE`] with [`MAP_WRITE`] and [`SYS_DMA_PIN`] are `Invalid` on the object,
/// through any handle, whatever its rights. Nothing un-freezes. The caller's handle `vmo`
/// stays as it was (its `WRITE` is dead); no existing handle gains anything. Nothing is
/// charged anew: the pages stay charged to whoever made the object.
///
/// `code` must be the code authority with [`rights::CODE`] (`init` holds it and passes it
/// only to a direct child granted `code_authority`). `vmo` needs [`rights::READ`],
/// [`rights::WRITE`] and [`rights::DUPLICATE`]: only someone who could write the object may
/// end all writing, and the result is a second handle. The object must have pages of its
/// own, all there (one [`SYS_VMO_CREATE`] or [`SYS_VMO_CREATE_CHARGED`] made), and no
/// writable mapping in any process, no [`SYS_VMO_WRITE`] under way and no DMA pin at that
/// instant: the check and the freeze are one step, so a writable mapping made at the same
/// time either comes first (and the freeze is `Busy`) or is refused.
///
/// Errors, in this order; a call that fails has changed nothing, but that a refusal after the
/// slot is reserved (`Busy`, or `Invalid` when another thread froze the object first) may
/// leave the caller's handle table grown by one step, as if a handle had been made and closed
/// (its kernel bytes charged to the caller's job): for `code` `BadHandle`,
/// `WrongType` (not the code authority) or `AccessDenied` (no `CODE`); for `vmo`
/// `BadHandle`, `WrongType` or `AccessDenied` (not all of `READ`, `WRITE` and `DUPLICATE`);
/// `Invalid` if the object is a slice ([`SYS_VMO_SLICE`]), fill-on-touch
/// ([`SYS_VMO_CREATE_ON_TOUCH`]), physical ([`SYS_MMIO_CREATE`]), the framebuffer's
/// ([`SYS_FRAMEBUFFER_CLAIM`]) or already frozen (one freeze, one new handle; more come from
/// [`SYS_HANDLE_DUPLICATE`]); `NoMemory` if the caller's handle table has no room for the new
/// handle; `Busy` if the object is mapped writable anywhere, being written or pinned.
pub const SYS_VMO_FREEZE: u64 = 77;
/// `process_info(job, pid, out: *mut ProcessInfo)`: writes what the kernel keeps of the live
/// process `pid` in the job `job` or a job below it to `out`, as an image of [`ProcessInfo`]
/// (phase 7.6): its pid, app, user and group, how it stands ([`PROCESS_RUNNING`],
/// [`PROCESS_SUSPENDED`] or [`PROCESS_ENDED`]), how many live threads it has, the CPU time
/// its threads have used, its resident pages, its name and its command line. `job` needs
/// [`rights::READ`]. Returns 0. It reads none of the process's memory: every field is the
/// kernel's own count or what the process's starter declared.
///
/// - **CPU time** is counted at each switch and at each timer tick from the clock the
///   scheduler reads (nanoseconds since boot): every live thread's, plus every ended
///   thread's, kept by the process once the thread has ended. It never goes down; the
///   running stretch of a thread on a core is counted at the next tick or switch there.
/// - **Resident pages** are the user pages mapped present in its address space, counted as
///   each page-table entry is set or cleared: a page shared with other processes (a
///   program's code, a library) counts in each. Device memory (a physical memory object, the
///   framebuffer) is not counted.
/// - **The command line** is what the starter passed ([`SpawnArgs::cmdline`]), unchecked but
///   for its length and characters: the starter's word, not a fact. Empty if it passed none.
///
/// A process is found from the moment it is made until it has ended and released what it
/// held, as [`SYS_JOB_LIST`] lists it; a process that has begun to end reads
/// [`PROCESS_ENDED`] meanwhile.
///
/// Errors, in order: for `job` `BadHandle`, `WrongType` or `AccessDenied`; `Invalid` if no
/// live process `pid` is in that subtree (so a handle tells nothing of a process outside its
/// subtree, nor of one that has ended: as [`SYS_JOB_OPEN_PROCESS`] answers); `Fault` if `out`
/// is not writable user memory.
pub const SYS_PROCESS_INFO: u64 = 78;
/// `system_power(authority, op)`: powers the machine off ([`POWER_OFF`], ACPI S5) or restarts
/// it ([`RESTART`]) through the power authority `authority`, which needs [`rights::POWER`]
/// (the shutdown phase). Only `init` holds it, and only as [`POWER_AUTHORITY_RIGHTS`].
///
/// On success it never returns: the kernel logs `power  powering off` or `power  restarting`,
/// turns interrupts off, stops every other core, then turns the machine off or restarts it.
/// A power-off that does not take within a second logs `power  power off did not take;
/// halted` and halts the core for good (the machine stays stopped, never returns to the
/// caller).
///
/// Errors, in order: for `authority` `BadHandle`, `WrongType` unless it names the power
/// authority, `AccessDenied` without `POWER`; `Invalid` for an `op` other than
/// [`POWER_OFF`] and [`RESTART`].
pub const SYS_SYSTEM_POWER: u64 = 79;

/// process_image(job, pid) returns the immutable main executable tag, or zero
/// for an unidentified image. Same READ and subtree checks as process_info.
pub const SYS_PROCESS_IMAGE: u64 = 80;

/// Tags are one-based indexes, append only. Only a holder of CODE may
/// supply one when freezing the executable. Never inferred from argv.
pub const SYSTEM_IMAGES: &[&str] = &[
    "appd", "sudo", "passwd", "devctl", "kura", "useradd", "userdel", "usermod", "shutdown",
    "poweroff", "reboot", "ps", "net", "ifconfig", "nc", "open", "tell", "security",
];

pub fn system_image(tag: u64) -> Option<&'static str> {
    SYSTEM_IMAGES
        .get(usize::try_from(tag.checked_sub(1)?).ok()?)
        .copied()
}

/// `stream_info(h, out: *mut StreamInfo)`: writes what the stream end `h` is to `out`: the
/// stream's id (unique for the kernel's life, never reused, the same for both ends), which end
/// (0 or 1), the stream's creation flags and this handle's rights. Returns 0. Needs no right:
/// it reveals nothing but what the handle itself is, so holding it is enough (a server that
/// is handed ends can check what they are, and that two ends are not of one stream).
///
/// Errors, in order: `BadHandle`; `WrongType` if `h` is not a stream end; `Fault` if `out` is
/// not writable user memory; `NoMemory` if `out` lies in a page of a fill-on-touch object
/// ([`SYS_VMO_CREATE_ON_TOUCH`]) that is not there yet and the job has no room for it.
pub const SYS_STREAM_INFO: u64 = 81;
/// `handle_info(h, out: *mut HandleInfo)`: writes what the handle `h` is to `out` (phase 11
/// M2, like Zircon's `ZX_INFO_HANDLE_BASIC`): the kind of object it names (a `HANDLE_KIND_*`
/// code), this handle's rights, the object's id and, for one end of a pair, the other end's
/// id ([`HandleInfo`]). Returns 0. Works for a handle of any kind, and needs no right: it
/// reveals nothing but what the handle itself is (an id is no secret: the kernel stamps a
/// sender's app id, a job id, on every message), so an end narrowed to no rights can still be
/// asked. A job's id is told only when the handle holds [`rights::READ`], as [`SYS_JOB_INFO`]
/// asks (phase 11 M3, ruling R9): through a job handle without it the id reads 0, and kind,
/// rights and peer are as for any handle, so a job handle narrowed for handing on does not
/// tell even the id of a job made without [`JOB_NEW_APP`], which no message carries.
///
/// The ids are never reused for the kernel's life. A channel end and a stream end each have
/// an id of their own, from one counter, given when the pair is created; an end's `peer` is the
/// other end's id, recorded then, so it stays the same once the other end has closed. A job's
/// id is its job id (the app id of the app it started, if it was made with [`JOB_NEW_APP`]),
/// with `READ` only; a process's is its pid. Every other kind has no id (0), and only the ends of a pair have a
/// `peer` (else 0). Ids are unique within a kind (and channel and stream ends share theirs),
/// not across kinds: compare the kind too.
///
/// What it is for: a server can tell that a handle it was handed is the other end of a
/// channel it serves (that handle's `id` equals the `peer` of its own end), and a supervisor
/// can learn a job's id, and so the app id the kernel will stamp on its processes' messages,
/// from the job handle (with `READ`) before anything runs in it.
///
/// Errors, in order: `BadHandle`; `Fault` if `out` is not writable user memory; `NoMemory` if
/// `out` lies in a page of a fill-on-touch object ([`SYS_VMO_CREATE_ON_TOUCH`]) that is not
/// there yet and the job has no room for it.
pub const SYS_HANDLE_INFO: u64 = 82;
/// `stream_peek(h, ptr, len)`: [`SYS_STREAM_READ`] that takes nothing (phase 11 M5): copies up
/// to `len` bytes from the ring toward the stream end `h` (which needs [`rights::READ`]) into
/// `ptr`, the oldest first, and returns how many it copied: what was there when the call began,
/// up to `len`. The bytes stay in the ring, so the next read or peek gets them again, and the
/// peer gains no room: no signal changes, nobody is woken, and nothing is posted to a port that
/// watches either end. `len` 0 copies nothing and returns 0.
///
/// Errors, in the same order as [`SYS_STREAM_READ`]: for `h` `BadHandle`, `WrongType` or
/// `AccessDenied`; `Fault` if the range leaves user space; `NoMemory` for pages of it that are
/// not there yet; `ShouldWait` if the ring is empty and the peer lives; `PeerClosed` if it is
/// empty and the peer is gone; `Fault` if `ptr` is not writable user memory before any byte was
/// copied (a fault after some were copied ends the call with their count).
pub const SYS_STREAM_PEEK: u64 = 83;
/// `wall_clock_get()`: the wall time, in nanoseconds since 1970 (UTC), never more than
/// `i64::MAX`; 0 when the system has no date (phase 12 part A). It is the monotonic clock
/// ([`SYS_CLOCK_GET`]) plus one value that [`SYS_WALL_CLOCK_SET`] sets, so it may jump, either
/// way, between two calls: a deadline counts on [`SYS_CLOCK_GET`], never on this. Needs no
/// handle and no right: reading the time grants nothing.
///
/// Errors: `ShouldWait` while nobody has said yet what the time is, or that there is no date.
pub const SYS_WALL_CLOCK_GET: u64 = 84;
/// `wall_clock_set(authority, ns)`: makes the wall time now `ns` nanoseconds since 1970 (UTC)
/// through the clock authority `authority`, which needs [`rights::SET_CLOCK`] (phase 12 part
/// A); no user id allows it. `ns` 0 says that the system has no date, so that nobody waits for
/// one. Returns 0. May be called again, and may move the time either way: every process sees
/// the new time at its next [`SYS_WALL_CLOCK_GET`].
///
/// Errors, in order: for `authority` `BadHandle`, `WrongType` unless it names the clock
/// authority, `AccessDenied` without `SET_CLOCK`; `Invalid` for an `ns` other than 0 that is
/// not after the machine's start (not more than [`SYS_CLOCK_GET`] now) or is past `i64::MAX`.
/// On any error the time stays as it was.
pub const SYS_WALL_CLOCK_SET: u64 = 85;
/// [`SYS_SYSTEM_POWER`]'s `op`: turn the machine off (ACPI S5).
pub const POWER_OFF: u64 = 1;
/// [`SYS_SYSTEM_POWER`]'s `op`: restart the machine.
pub const RESTART: u64 = 2;

/// The rights of the handle [`SYS_VMO_CREATE_ON_TOUCH`] returns: never [`rights::TRANSFER`],
/// never [`rights::EXECUTE`].
pub const VMO_ON_TOUCH_RIGHTS: u32 = rights::READ | rights::WRITE | rights::MAP | rights::DUPLICATE;

/// The most a slice's handle holds ([`SYS_VMO_SLICE`]): the rights of the handle it was made
/// from that are among these. Never [`rights::WRITE`].
pub const VMO_SLICE_RIGHTS: u32 =
    rights::READ | rights::MAP | rights::EXECUTE | rights::DUPLICATE | rights::TRANSFER;

/// The rights of the handle [`SYS_VMO_FREEZE`] returns (phase 7.8): read it, map it, map it
/// executable, slice it and pass it on; never write it (nothing can, once it is frozen). The
/// one way to a handle with [`rights::EXECUTE`] since the system image's handle retired
/// (phase 10 stage 4): executable memory comes only from frozen objects and their slices
/// ([`SYS_VMO_SLICE`]), whose bytes no handle can change.
pub const VMO_FROZEN_RIGHTS: u32 =
    rights::READ | rights::MAP | rights::EXECUTE | rights::DUPLICATE | rights::TRANSFER;

/// The rights of the code authority's handle, which init is given as `code_authority` and
/// passes only to direct children granted `code_authority` (phase 7.8): [`rights::CODE`],
/// to freeze memory objects into code ([`SYS_VMO_FREEZE`]), and duplicate and pass on.
pub const CODE_AUTHORITY_RIGHTS: u32 = rights::CODE | rights::DUPLICATE | rights::TRANSFER;
/// The rights of init's power-authority handle (the shutdown phase): `POWER` alone, no
/// `DUPLICATE` and no `TRANSFER`, so init cannot pass it on, even by mistake.
pub const POWER_AUTHORITY_RIGHTS: u32 = rights::POWER;
/// The rights of init's clock-authority handle (phase 12 part A): [`rights::SET_CLOCK`], to set
/// the wall clock ([`SYS_WALL_CLOCK_SET`]), and duplicate and pass on, as init hands it to the
/// one service that sets the clock.
pub const CLOCK_AUTHORITY_RIGHTS: u32 = rights::SET_CLOCK | rights::DUPLICATE | rights::TRANSFER;

/// Sizes and places in a program's address space that the kernel and the runtimes agree on.
pub mod layout {
    /// The least a stack may be: a smaller request is raised to it.
    pub const STACK_MIN: u64 = 64 << 10;
    /// The most a stack may be: a program file asking for more does not start.
    pub const STACK_MAX: u64 = 256 << 20;
    /// The main stack of a program whose file asks for no size of its own.
    pub const STACK_DEFAULT: u64 = 8 << 20;
    /// The most [`SYS_VMO_CREATE_ON_TOUCH`](super::SYS_VMO_CREATE_ON_TOUCH) accepts: the
    /// largest stack plus room for what a runtime keeps in the same object (a thread's
    /// thread-local area, after its stack).
    pub const ON_TOUCH_MAX: u64 = STACK_MAX + (16 << 20);

    // The zones of a program's address space (invariant M9). Each kind of memory has a zone
    // of its own, and starts at a random page inside it, so nothing collides wherever the
    // random numbers fall: the image, the heap, the mappings a program asks an address for,
    // the thread stacks of each runtime, and the main stack. A random start is the zone's
    // base plus one of [`RANDOM_PAGES`] page offsets ([`random_start`]); the main stack's
    // top is counted down from its zone's end ([`stack_top`]). The kernel picks the image's
    // base, the main stack's top and, for a program with one, its run-time linker's base
    // when it loads a program; a runtime picks the others, each from 8 bytes of
    // `SYS_RANDOM_GET` at the zone's first use.

    /// How many page positions a random start has: 2^28, so 28 bits, over 1 TiB.
    pub const RANDOM_PAGES: u64 = 1 << 28;

    /// Where a fixed-address (`ET_EXEC`) file's segments must begin, at the earliest: above
    /// the first page, so that address 0 is mapped in no program and a null pointer faults.
    pub const EXEC_START: u64 = 4096;
    /// Where a fixed-address (`ET_EXEC`) file's segments must end, at the latest: below
    /// every random zone.
    pub const EXEC_END: u64 = IMAGE_BASE;
    /// The base of the zone a position-independent (`ET_DYN`) image is placed in: its load
    /// base is `random_start(IMAGE_BASE, r)`.
    pub const IMAGE_BASE: u64 = 0x0000_0100_0000_0000;
    /// The most address space a position-independent image may span, from its load base to
    /// the end of its last segment: the highest base plus this is still below
    /// [`INTERP_BASE`].
    pub const IMAGE_SPAN_MAX: u64 = 1 << 40;
    /// The base of the zone a program's run-time linker is placed in (the second object of
    /// [`SYS_SPAWN`](super::SYS_SPAWN), for a file that names one): its load base is
    /// `random_start(INTERP_BASE, r)`, with a random number of its own, above every image.
    pub const INTERP_BASE: u64 = 0x0000_0400_0000_0000;
    /// The most address space a run-time linker may span, from its load base to the end of
    /// its last segment.
    pub const INTERP_SPAN_MAX: u64 = 1 << 30;
    /// The heap's zone: a runtime's heap grows up from `random_start(HEAP_BASE, r)` and never
    /// past [`HEAP_END`].
    pub const HEAP_BASE: u64 = 0x0000_1000_0000_0000;
    /// Where the heap's zone ends.
    pub const HEAP_END: u64 = 0x0000_2000_0000_0000;
    /// The zone of mappings a program lets its runtime place (`sumi_rt::vm`), from
    /// `random_start(VM_BASE, r)` up to [`VM_END`].
    pub const VM_BASE: u64 = 0x0000_2000_0000_0000;
    /// Where the mappings' zone ends.
    pub const VM_END: u64 = 0x0000_4000_0000_0000;
    /// The fixed address older test programs map at, in a zone nothing random uses
    /// (`OLD_FIXED .. OLD_FIXED_END`).
    pub const OLD_FIXED: u64 = 0x0000_5000_0000_0000;
    /// Where the old fixed addresses' zone ends.
    pub const OLD_FIXED_END: u64 = RT_THREADS;
    /// The zone of the thread stacks `sumi_rt::spawn_thread` makes, from
    /// `random_start(RT_THREADS, r)` up to [`RT_THREADS_END`].
    pub const RT_THREADS: u64 = 0x0000_6000_0000_0000;
    /// Where `sumi-rt`'s thread stacks' zone ends.
    pub const RT_THREADS_END: u64 = 0x0000_6800_0000_0000;
    /// The zone of `std`'s threads (each one's stack and thread-local area), up to
    /// [`STD_THREADS_END`].
    pub const STD_THREADS: u64 = 0x0000_6800_0000_0000;
    /// Where `std`'s threads' zone ends.
    pub const STD_THREADS_END: u64 = 0x0000_7F00_0000_0000;
    /// The main stack's zone: the stack ends at a random top in it ([`stack_top`]), with its
    /// guard page below it, all above this address.
    pub const STACK_ZONE: u64 = 0x0000_7F00_0000_0000;
    /// The highest top a main stack has: the last page of user space stays free above it.
    pub const STACK_TOP_MAX: u64 = 0x0000_7FFF_FFFF_F000;
    /// How many page positions the main stack's top has: as many as leave the largest stack
    /// ([`STACK_MAX`]) and its guard page above [`STACK_ZONE`] at the lowest. A little under
    /// 2^28: the zone is one page short of 1 TiB and must hold both.
    pub const STACK_RANDOM_PAGES: u64 = (STACK_TOP_MAX - STACK_ZONE - STACK_MAX - PAGE) / PAGE + 1;

    const PAGE: u64 = 4096;

    /// A zone's random start: `base` plus the page offset the random number `r` picks, one
    /// of [`RANDOM_PAGES`].
    pub const fn random_start(base: u64, r: u64) -> u64 {
        base + (r % RANDOM_PAGES) * PAGE
    }

    /// The main stack's top (page aligned; the stack ends there) that the random number `r`
    /// picks, one of [`STACK_RANDOM_PAGES`] counted down from [`STACK_TOP_MAX`].
    pub const fn stack_top(r: u64) -> u64 {
        STACK_TOP_MAX - (r % STACK_RANDOM_PAGES) * PAGE
    }

    /// What a thread may give back of its stack (`SYS_VM_GIVE_BACK`): the stack is
    /// `low..top`, the thread's stack pointer is `sp`, and it keeps `margin` bytes below
    /// `sp`. The answer is the stack from its lowest address up to `sp - margin` rounded
    /// down to a whole page, as `(address, length)`; `Ok(None)` when that is empty (the
    /// thread is within `margin` of its stack's end: there is nothing to give).
    ///
    /// Everything below a thread's stack pointer is dead, so the range holds nothing the
    /// thread still uses; the margin keeps the pages its next calls touch first, and the
    /// frame of whoever asks. `Invalid` if `margin` is less than a page, if `low` is not
    /// page aligned, or if `sp` is not inside the stack (`low < sp <= top`: the thread runs
    /// on another stack than the one it gave, and must not give that one away).
    pub const fn stack_give_back(
        low: u64,
        top: u64,
        sp: u64,
        margin: u64,
    ) -> Result<Option<(u64, u64)>, super::Error> {
        if margin < PAGE || !low.is_multiple_of(PAGE) || sp <= low || sp > top {
            return Err(super::Error::Invalid);
        }
        let end = sp.saturating_sub(margin) / PAGE * PAGE;
        if end <= low {
            return Ok(None);
        }
        Ok(Some((low, end - low)))
    }
}

/// `vmo_map` flag: map writable (needs [`rights::WRITE`]).
pub const MAP_WRITE: u64 = 1;
/// `vmo_map` flag: map executable (needs [`rights::EXECUTE`]). Never with [`MAP_WRITE`].
pub const MAP_EXEC: u64 = 2;
/// `vmo_map_range` flag ([`SYS_VMO_MAP_RANGE`] only; `Invalid` for `vmo_map`): first unmap
/// the pages of memory-object mappings that lie in the range. Never a page the loader made.
pub const MAP_REPLACE: u64 = 4;

/// Largest `len` accepted by `debug_write`.
pub const DEBUG_WRITE_MAX: usize = 4096;

/// Log level: detail for debugging; kept in the ring and sent to serial, never drawn on the
/// screen.
pub const LOG_DEBUG: u8 = 0;
/// Log level: an ordinary line ([`SYS_DEBUG_WRITE`]'s).
pub const LOG_INFO: u8 = 1;
/// Log level: something is wrong but the system goes on.
pub const LOG_WARN: u8 = 2;
/// Log level: something failed.
pub const LOG_ERROR: u8 = 3;
/// Log level: a kernel setup step that succeeded (the boot log's `ok`); only the kernel writes
/// it.
pub const LOG_OK: u8 = 4;
/// The most bytes of a record's tag: a process name's ([`SPAWN_NAME_MAX`]).
pub const LOG_TAG_MAX: usize = SPAWN_NAME_MAX;
/// The most bytes of text in one record; a longer line continues in the next record.
pub const LOG_TEXT_MAX: usize = 440;
/// The size of a [`LogRecord`]'s header.
pub const LOG_RECORD_HEADER: usize = 40;
/// The largest record: header, the longest tag and the longest text (already a multiple of 8).
pub const LOG_RECORD_MAX: usize = LOG_RECORD_HEADER + LOG_TAG_MAX + LOG_TEXT_MAX;
/// The longest report [`SYS_LOG_PANIC_REPORT`] returns.
pub const PANIC_REPORT_MAX: usize = 4064;
/// The most log readers alive at a time ([`SYS_LOG_READER_CREATE`]).
pub const LOG_READERS_MAX: usize = 16;
/// The rights of the log source init is given: make readers, and pass it on.
pub const LOG_SOURCE_RIGHTS: u32 = rights::READ | rights::DUPLICATE | rights::TRANSFER;
/// The rights of a log reader's handle, as `log_reader_create` returns it.
pub const LOG_READER_RIGHTS: u32 =
    rights::READ | rights::WAIT | rights::DUPLICATE | rights::TRANSFER;

/// The rights of the framebuffer handle init is given: claim the screen
/// ([`SYS_FRAMEBUFFER_CLAIM`]), and pass the handle on.
pub const FRAMEBUFFER_RIGHTS: u32 = rights::WRITE | rights::DUPLICATE | rights::TRANSFER;
/// The rights of the memory object [`SYS_FRAMEBUFFER_CLAIM`] returns: map it, writable. Never
/// [`rights::EXECUTE`], and never [`rights::DUPLICATE`] or [`rights::TRANSFER`]: the claim
/// stays with the process that made it.
pub const FRAMEBUFFER_MEMORY_RIGHTS: u32 = rights::READ | rights::WRITE | rights::MAP;

/// The bytes each direction of a stream holds ([`SYS_STREAM_CREATE`]).
pub const STREAM_CAPACITY: usize = 65_536;
/// The rights of both ends of a new stream: read, write, wait, and duplicate (a pipe narrows
/// each end to one direction) and pass on.
pub const STREAM_RIGHTS: u32 =
    rights::READ | rights::WRITE | rights::WAIT | rights::DUPLICATE | rights::TRANSFER;
/// [`SYS_STREAM_CREATE`]'s flag: a one-way stream, end 0 writing and end 1 reading.
pub const STREAM_ONE_WAY: u64 = 1;
/// The rights of a one-way stream's end 0, its write end.
pub const STREAM_WRITE_END_RIGHTS: u32 =
    rights::WRITE | rights::WAIT | rights::DUPLICATE | rights::TRANSFER;
/// The rights of a one-way stream's end 1, its read end.
pub const STREAM_READ_END_RIGHTS: u32 =
    rights::READ | rights::WAIT | rights::DUPLICATE | rights::TRANSFER;

/// What [`SYS_STREAM_INFO`] writes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamInfo {
    /// The stream's id: the same for both ends, never reused.
    pub id: u64,
    /// Which end: 0 or 1.
    pub end: u32,
    /// The flags the stream was created with ([`STREAM_ONE_WAY`] or 0).
    pub flags: u32,
    /// This handle's rights.
    pub rights: u32,
    /// Zero.
    pub reserved: u32,
}

impl StreamInfo {
    /// The bytes of this value as user space sees it (it has no padding). The kernel copies
    /// this image.
    pub fn to_bytes(&self) -> [u8; size_of::<StreamInfo>()] {
        let mut out = [0u8; size_of::<StreamInfo>()];
        out[0..8].copy_from_slice(&self.id.to_ne_bytes());
        out[8..12].copy_from_slice(&self.end.to_ne_bytes());
        out[12..16].copy_from_slice(&self.flags.to_ne_bytes());
        out[16..20].copy_from_slice(&self.rights.to_ne_bytes());
        out[20..24].copy_from_slice(&self.reserved.to_ne_bytes());
        out
    }

    /// The value [`StreamInfo::to_bytes`] made these bytes from.
    pub fn from_bytes(b: &[u8; size_of::<StreamInfo>()]) -> StreamInfo {
        let u32_at = |i: usize| u32::from_ne_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        let mut id = [0u8; 8];
        id.copy_from_slice(&b[0..8]);
        StreamInfo {
            id: u64::from_ne_bytes(id),
            end: u32_at(8),
            flags: u32_at(12),
            rights: u32_at(16),
            reserved: u32_at(20),
        }
    }
}

/// [`HandleInfo::kind`] of the debug-log handle (no id).
pub const HANDLE_KIND_DEBUG_LOG: u32 = 1;
/// [`HandleInfo::kind`] of a channel end: its id is the end's own, its peer the other end's.
pub const HANDLE_KIND_CHANNEL: u32 = 2;
/// [`HandleInfo::kind`] of a port (no id).
pub const HANDLE_KIND_PORT: u32 = 3;
/// [`HandleInfo::kind`] of a timer (no id).
pub const HANDLE_KIND_TIMER: u32 = 4;
/// [`HandleInfo::kind`] of an interrupt (no id).
pub const HANDLE_KIND_IRQ: u32 = 5;
/// [`HandleInfo::kind`] of a range of I/O ports (no id).
pub const HANDLE_KIND_IOPORTS: u32 = 6;
/// [`HandleInfo::kind`] of a PCI function's DMA object (no id).
pub const HANDLE_KIND_DMA: u32 = 7;
/// [`HandleInfo::kind`] of a memory object (no id).
pub const HANDLE_KIND_MEMORY: u32 = 8;
/// [`HandleInfo::kind`] of a quota (no id).
pub const HANDLE_KIND_QUOTA: u32 = 9;
/// [`HandleInfo::kind`] of a job: its id is the job's id (the root's is 1), told only through
/// a handle with [`rights::READ`] (else 0).
pub const HANDLE_KIND_JOB: u32 = 10;
/// [`HandleInfo::kind`] of a process: its id is the pid.
pub const HANDLE_KIND_PROCESS: u32 = 11;
/// [`HandleInfo::kind`] of a user thread (no id).
pub const HANDLE_KIND_THREAD: u32 = 12;
/// [`HandleInfo::kind`] of the identity authority (no id).
pub const HANDLE_KIND_IDENTITY_AUTHORITY: u32 = 13;
/// [`HandleInfo::kind`] of the hardware authority (no id).
pub const HANDLE_KIND_HARDWARE_AUTHORITY: u32 = 14;
/// [`HandleInfo::kind`] of the code authority (no id).
pub const HANDLE_KIND_CODE_AUTHORITY: u32 = 15;
/// [`HandleInfo::kind`] of the power authority (no id).
pub const HANDLE_KIND_POWER_AUTHORITY: u32 = 16;
/// [`HandleInfo::kind`] of the debug authority (no id).
pub const HANDLE_KIND_DEBUG_AUTHORITY: u32 = 17;
/// [`HandleInfo::kind`] of the log source (no id).
pub const HANDLE_KIND_LOG_SOURCE: u32 = 18;
/// [`HandleInfo::kind`] of a log reader (no id).
pub const HANDLE_KIND_LOG_READER: u32 = 19;
/// [`HandleInfo::kind`] of the framebuffer (no id).
pub const HANDLE_KIND_FRAMEBUFFER: u32 = 20;
/// [`HandleInfo::kind`] of a stream end: its id is the end's own (not [`StreamInfo::id`], the
/// stream's, which both ends share), its peer the other end's.
pub const HANDLE_KIND_STREAM: u32 = 21;
/// [`HandleInfo::kind`] of a suspend token (no id).
pub const HANDLE_KIND_SUSPEND_TOKEN: u32 = 22;
/// [`HandleInfo::kind`] of the clock authority (no id).
pub const HANDLE_KIND_CLOCK_AUTHORITY: u32 = 23;

/// What [`SYS_HANDLE_INFO`] writes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HandleInfo {
    /// The kind of object the handle names: a `HANDLE_KIND_*` code (never 0).
    pub kind: u32,
    /// This handle's rights.
    pub rights: u32,
    /// The object's id, never reused for the kernel's life: a channel or stream end's own id,
    /// a job's id (0 through a job handle without [`rights::READ`]), a process's pid; 0 for a
    /// kind with no id.
    pub id: u64,
    /// For a channel or stream end, the other end's id (fixed when the pair was created,
    /// whether or not that end is still open); else 0.
    pub peer: u64,
}

impl HandleInfo {
    /// The bytes of this value as user space sees it (it has no padding). The kernel copies
    /// this image.
    pub fn to_bytes(&self) -> [u8; size_of::<HandleInfo>()] {
        let mut out = [0u8; size_of::<HandleInfo>()];
        out[0..4].copy_from_slice(&self.kind.to_ne_bytes());
        out[4..8].copy_from_slice(&self.rights.to_ne_bytes());
        out[8..16].copy_from_slice(&self.id.to_ne_bytes());
        out[16..24].copy_from_slice(&self.peer.to_ne_bytes());
        out
    }

    /// The value [`HandleInfo::to_bytes`] made these bytes from.
    pub fn from_bytes(b: &[u8; size_of::<HandleInfo>()]) -> HandleInfo {
        let u32_at = |i: usize| u32::from_ne_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        let u64_at = |i: usize| {
            let mut v = [0u8; 8];
            v.copy_from_slice(&b[i..i + 8]);
            u64::from_ne_bytes(v)
        };
        HandleInfo {
            kind: u32_at(0),
            rights: u32_at(4),
            id: u64_at(8),
            peer: u64_at(16),
        }
    }
}

/// The rights of a new suspend token ([`SYS_JOB_SUSPEND`]): duplicate it and pass it on. It
/// does nothing but exist: closing its last handle resumes the job.
pub const SUSPEND_TOKEN_RIGHTS: u32 = rights::DUPLICATE | rights::TRANSFER;

/// The most bytes one [`SYS_RANDOM_GET`] call returns.
pub const RANDOM_GET_MAX: usize = 256;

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
/// Most live observations ([`SYS_WAIT_ASYNC`]) of one object, through all its handles: armed,
/// or posted with a packet not read yet. Beside it, one handle may have at most 64.
pub const OBSERVERS_PER_OBJECT: usize = 1024;
/// Most user packets ([`SYS_PORT_QUEUE`]) queued in one port at a time.
pub const PORT_USER_PACKETS_MAX: usize = 4096;
/// Most timers ([`SYS_TIMER_CREATE`]) one process may have alive at a time.
pub const TIMERS_PER_PROCESS: usize = 1024;
/// Longest process name, and longest name of a bootstrap handle, in bytes.
pub const SPAWN_NAME_MAX: usize = 32;
/// Longest command line a process is started with ([`SpawnArgs::cmdline`]), in bytes.
pub const SPAWN_CMDLINE_MAX: usize = 256;
/// The one run-time linker Sumi has (musl's `libc.so` under the name C programs carry in
/// their `PT_INTERP` header), as a path in the system image. Whoever starts a program whose
/// file names an interpreter (`std`'s `Command`) accepts this path and no other, opens it
/// through its own view and passes the file as [`SpawnArgs::interp_vmo`]. The kernel never
/// reads a path.
pub const INTERP_PATH: &str = if cfg!(all(
    target_arch = "aarch64",
    any(target_os = "none", target_os = "sumi")
)) {
    "/sys/lib/ld-musl-aarch64.so.1"
} else {
    "/sys/lib/ld-musl-x86_64.so.1"
};

/// Whether `spawn` takes `name` as a process name (its length is checked apart): it may hold
/// no C0 control (U+0000–001F, so no newline or ESC), no DEL (U+007F), no C1 control
/// (U+0080–009F), and no bidi embedding, override or isolate (U+202A–202E, U+2066–2069). A
/// name tags every log line its process writes, on serial, on the screen and in the log ring,
/// so it must not be able to start a second line, send a terminal escape or reorder what is
/// drawn (invariant B10).
pub fn process_name_ok(name: &str) -> bool {
    !name.chars().any(|c| {
        matches!(
            c,
            '\u{0}'..='\u{1f}' | '\u{7f}'..='\u{9f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        )
    })
}

/// The command line a starter declares for `args` ([`SpawnArgs::cmdline`]), written to the
/// start of `out`; returns its length. The arguments are joined by one space; a character
/// [`process_name_ok`] refuses (a control, a bidi override) becomes `?`, so the kernel takes
/// whatever comes out (Review Focus 5: a start is never refused for its arguments). When the
/// line does not fit in [`SPAWN_CMDLINE_MAX`] bytes it is cut on a character boundary, with
/// `…` last, at most [`SPAWN_CMDLINE_MAX`] bytes in all. No arguments: 0.
pub fn cmdline_of(args: &[&str], out: &mut [u8; SPAWN_CMDLINE_MAX]) -> usize {
    const ELLIPSIS: &str = "…";
    let mut len = 0;
    // Where the line would end if it were cut now: the last character boundary that leaves
    // room for the ellipsis.
    let mut cut = 0;
    let chars = args
        .iter()
        .enumerate()
        .flat_map(|(i, arg)| (i > 0).then_some(' ').into_iter().chain(arg.chars()));
    for c in chars {
        let c = if process_name_ok(c.encode_utf8(&mut [0; 4])) {
            c
        } else {
            '?'
        };
        let width = c.len_utf8();
        if len + width > SPAWN_CMDLINE_MAX {
            out[cut..cut + ELLIPSIS.len()].copy_from_slice(ELLIPSIS.as_bytes());
            return cut + ELLIPSIS.len();
        }
        c.encode_utf8(&mut out[len..len + width]);
        len += width;
        if len + ELLIPSIS.len() <= SPAWN_CMDLINE_MAX {
            cut = len;
        }
    }
    len
}

/// Longest [`SpawnArgs::names`]: a name of at most [`SPAWN_NAME_MAX`] bytes and its NUL for
/// each of [`SPAWN_MAX_HANDLES`] handles.
pub const SPAWN_NAMES_MAX: usize = SPAWN_MAX_HANDLES * (SPAWN_NAME_MAX + 1);

/// The rights of the process handle `spawn` returns. Only the spawner gets `INSPECT`.
pub const PROCESS_RIGHTS: u32 =
    rights::WAIT | rights::MANAGE | rights::INSPECT | rights::DUPLICATE | rights::TRANSFER;

/// The rights of a job handle `job_create` returns: never `INSPECT`, and no `WAIT` (a job has
/// no signals). `READ` lists and describes the job ([`SYS_JOB_LIST`], [`SYS_JOB_USAGE`],
/// [`SYS_JOB_INFO`], [`SYS_PROCESS_INFO`]; phase 7.6), `MANAGE` acts on it.
pub const JOB_RIGHTS: u32 =
    rights::READ | rights::SPAWN | rights::MANAGE | rights::DUPLICATE | rights::TRANSFER;
/// The rights of a login session's `session` handle (phase 7.6): its job, to list and
/// describe ([`rights::READ`]: [`SYS_JOB_LIST`], [`SYS_PROCESS_INFO`]), and to hand on. Never
/// `MANAGE`, `SPAWN` or `INSPECT`: whoever holds it reads, and acts on nothing.
pub const SESSION_RIGHTS: u32 = rights::READ | rights::DUPLICATE | rights::TRANSFER;
/// The rights of `privd`'s `process_list` handle (phase 7.6): the root job, to list and
/// describe for a granted `ps -a`, and nothing else; it can be handed to `privd` once and not
/// duplicated.
pub const PROCESS_LIST_RIGHTS: u32 = rights::READ | rights::TRANSFER;
/// The rights of a job handle `job_create` returns when the parent's handle holds
/// [`rights::APP`], and of init's `root_job`: [`JOB_RIGHTS`] (so `READ` too) and `APP`.
pub const APP_JOB_RIGHTS: u32 = JOB_RIGHTS | rights::APP;
/// `job_create` flag: the new job starts a new app (see [`SYS_JOB_CREATE`]). Needs
/// [`rights::APP`] on the parent's handle.
pub const JOB_NEW_APP: u64 = 1;
/// The smallest kernel-bytes cap `job_create` accepts (64 KiB; below it `Invalid`). A job is
/// charged whole heap pages ([`SYS_JOB_USAGE`]), about one per size of kernel object it uses,
/// and each call that builds objects for it needs room for the most pages it may take: a
/// smaller cap would refuse nearly everything.
pub const JOB_KERNEL_BYTES_MIN: u64 = 64 << 10;
/// The most kernel bytes one handle the namespace service holds may cost its job: a table slot,
/// an observation and half a channel, in the bytes of the heap blocks they take (a kernel test
/// checks it against the kernel's own sizes: 564 bytes when it was set, so the planned 512 was
/// raised to the next power of two). A job is charged whole pages, but takes a new page of a
/// size only once its pages of that size are full, so its charge is at most this per handle
/// plus a page per size of object; `sumi-ns` adds 1 MiB for that and the rest when it sizes
/// `nsd`'s kernel-bytes reserve from it.
pub const KERNEL_BYTES_PER_HANDLE_MAX: u64 = 1024;
/// The rights of a process handle `job_open_process` returns: never `INSPECT`.
pub const OPENED_PROCESS_RIGHTS: u32 =
    rights::WAIT | rights::MANAGE | rights::DUPLICATE | rights::TRANSFER;
/// The rights of a process handle `debug_open_process` returns.
pub const DEBUG_PROCESS_RIGHTS: u32 = rights::INSPECT | rights::WAIT | rights::MANAGE;
/// The rights of a thread handle `thread_create` and `thread_self` return.
pub const THREAD_RIGHTS: u32 = rights::WAIT | rights::MANAGE | rights::DUPLICATE | rights::TRANSFER;
/// The rights of a port handle `port_create` returns.
pub const PORT_RIGHTS: u32 =
    rights::READ | rights::WRITE | rights::WAIT | rights::DUPLICATE | rights::TRANSFER;
/// The rights of a timer handle `timer_create` returns.
pub const TIMER_RIGHTS: u32 = rights::WAIT | rights::WRITE | rights::DUPLICATE | rights::TRANSFER;
/// The rights of a quota handle `quota_create` returns.
pub const QUOTA_RIGHTS: u32 = rights::READ | rights::WRITE | rights::DUPLICATE | rights::TRANSFER;
/// The rights of an interrupt handle `irq_create` returns: no `DUPLICATE`, so an interrupt has
/// one holder.
pub const IRQ_RIGHTS: u32 = rights::WAIT | rights::WRITE | rights::TRANSFER;
/// The rights of an I/O port handle `ioport_create` returns.
pub const IOPORT_RIGHTS: u32 = rights::READ | rights::WRITE | rights::TRANSFER;
/// The rights of a physical memory object's handle, as `mmio_create` returns it: never
/// `EXECUTE`, and no `DUPLICATE`, so a device's registers have one holder.
pub const MMIO_RIGHTS: u32 = rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER;
/// The rights of a DMA object's handle, as `dma_create` returns it. `DUPLICATE`: the device
/// manager keeps its own handle and gives the driver a duplicate, so the pins outlive a
/// driver's death until the device manager lets go.
pub const DMA_RIGHTS: u32 = rights::WRITE | rights::DUPLICATE | rights::TRANSFER;
/// The rights of the hardware authority's handle, which init is given and passes to the device
/// manager.
pub const HARDWARE_AUTHORITY_RIGHTS: u32 = rights::HARDWARE | rights::DUPLICATE | rights::TRANSFER;

/// `irq_create` kind: an ISA interrupt line.
pub const IRQ_ISA: u64 = 0;
/// `irq_create` kind: a message-signalled interrupt.
pub const IRQ_MSI: u64 = 1;
/// PCI MSI on ARM. The number is the requester ID (bus, device and function).
pub const IRQ_PCI_MSI: u64 = 2;

/// The lowest thread priority.
pub const PRIORITY_MIN: u64 = 0;
/// The priority a process's first thread starts at (or its job's ceiling, if that is lower).
pub const PRIORITY_DEFAULT: u64 = 16;
/// The highest thread priority, and the root job's ceiling.
pub const PRIORITY_MAX: u64 = 31;
/// Most levels of jobs below the root job.
pub const JOB_DEPTH_MAX: usize = 32;

/// A wait `deadline_ns` that never comes: the wait never times out.
pub const WAIT_FOREVER: u64 = u64::MAX;

/// Signal: a channel end has a message to read, a stream end bytes to read, a log reader a
/// record it has not read, or a port holds a packet.
pub const SIG_READABLE: u32 = 1;
/// Signal: a channel end's peer has room in its queue for another message, or a stream end's
/// peer has room in its ring for another byte.
pub const SIG_WRITABLE: u32 = 2;
/// Signal: a channel end's (or a stream end's) peer is closed. Stays asserted.
pub const SIG_PEER_CLOSED: u32 = 4;
/// Signal: a process or a thread has ended (and what it held has been released). Stays
/// asserted.
pub const SIG_EXITED: u32 = 8;
/// Signal: a timer's deadline has passed ([`SYS_TIMER_SET`]), and stays asserted until the
/// timer is set again or cancelled; or an interrupt arrived ([`SYS_IRQ_CREATE`]), and stays
/// asserted until it is acknowledged ([`SYS_IRQ_ACK`]).
pub const SIG_SIGNALED: u32 = 16;

/// [`Packet::kind`] of a packet an observation posted ([`SYS_WAIT_ASYNC`]).
pub const PACKET_SIGNAL: u32 = 1;
/// [`Packet::kind`] of a packet queued by [`SYS_PORT_QUEUE`].
pub const PACKET_USER: u32 = 2;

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
    /// On the hardware authority: allows creating hardware objects.
    pub const HARDWARE: u32 = 1 << 11;
    /// On a job: allows `job_create` with `JOB_NEW_APP`, starting a new app; and a job made
    /// through a handle with it gets a handle with it too.
    pub const APP: u32 = 1 << 12;
    /// On the code authority: may freeze a memory object into code
    /// ([`SYS_VMO_FREEZE`](super::SYS_VMO_FREEZE), phase 7.8).
    pub const CODE: u32 = 1 << 13;
    /// On the power authority: may power off or restart the machine
    /// ([`SYS_SYSTEM_POWER`](super::SYS_SYSTEM_POWER), the shutdown phase).
    pub const POWER: u32 = 1 << 14;
    /// On the clock authority: may set the wall clock
    /// ([`SYS_WALL_CLOCK_SET`](super::SYS_WALL_CLOCK_SET), phase 12 part A).
    pub const SET_CLOCK: u32 = 1 << 15;
    /// Every defined right.
    pub const ALL: u32 = (1 << 16) - 1;
}

/// A reference to a kernel object in the calling process's handle table.
///
/// The value is `(generation << 16) | (slot + 1)`: the low [`Handle::SLOT_BITS`] bits hold
/// `slot + 1` (1..=4096; 0 and anything above 4096 name no slot), the next
/// [`Handle::GENERATION_BITS`] the slot's generation, which changes each time the slot is
/// freed, so a stale value never names a later object; bit 63 is always 0. A value of 0 is
/// never valid. The kernel hands out the first handles of a process as `Handle(1)`,
/// `Handle(2)`, and so on.
///
/// With bit 63 clear, every handle value is a non-negative `i64`, so a system call that
/// returns one returns a value, never something that reads as an [`Error`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct Handle(pub u64);

impl Handle {
    /// Bits of a handle value holding `slot + 1`: room for 65 535 slots, of which
    /// [`HANDLE_TABLE_MAX`] are used.
    pub const SLOT_BITS: u32 = 16;
    /// Bits of a handle value holding the generation, above the slot bits.
    pub const GENERATION_BITS: u32 = 47;
    /// The largest generation; a slot that would pass it is retired.
    pub const GENERATION_MAX: u64 = (1 << Self::GENERATION_BITS) - 1;

    /// The handle for `slot` (< [`HANDLE_TABLE_MAX`]) at `generation` (≤ `GENERATION_MAX`).
    pub const fn new(slot: u32, generation: u64) -> Option<Handle> {
        if slot as usize >= HANDLE_TABLE_MAX || generation > Self::GENERATION_MAX {
            return None;
        }
        Some(Handle((generation << Self::SLOT_BITS) | (slot as u64 + 1)))
    }

    /// The slot this value names, or `None` if its low bits are 0 or above 4096.
    pub const fn slot(self) -> Option<u32> {
        let low = (self.0 & ((1 << Self::SLOT_BITS) - 1)) as u32;
        if low == 0 || low > HANDLE_TABLE_MAX as u32 {
            None
        } else {
            Some(low - 1)
        }
    }

    /// The generation part of the value (all the bits above the slot bits; for a value
    /// [`Handle::new`] made, at most `GENERATION_MAX`).
    pub const fn generation(self) -> u64 {
        self.0 >> Self::SLOT_BITS
    }
}

// The slot and generation fields leave bit 63 clear, so no handle value is negative as an
// `i64` (invariant H8).
const _: () = assert!(Handle::SLOT_BITS + Handle::GENERATION_BITS == 63);
const _: () = assert!(HANDLE_TABLE_MAX < 1 << Handle::SLOT_BITS);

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

impl ProcessStatus {
    /// The bytes of this value as user space sees it, padding included (as zero): it has 4
    /// bytes after `state` and 4 after `vector`. The kernel copies this image, never the value
    /// itself, so no kernel memory leaks through padding.
    pub fn to_bytes(&self) -> [u8; size_of::<ProcessStatus>()] {
        let mut out = [0u8; size_of::<ProcessStatus>()];
        let state = core::mem::offset_of!(ProcessStatus, state);
        out[state..state + 4].copy_from_slice(&self.state.to_ne_bytes());
        let code = core::mem::offset_of!(ProcessStatus, code);
        out[code..code + 8].copy_from_slice(&self.code.to_ne_bytes());
        let vector = core::mem::offset_of!(ProcessStatus, vector);
        out[vector..vector + 4].copy_from_slice(&self.vector.to_ne_bytes());
        out
    }
}

/// [`ProcessInfo::state`]: the process runs (its threads may be blocked, but no suspend
/// token holds its job).
pub const PROCESS_RUNNING: u32 = 0;
/// [`ProcessInfo::state`]: a suspend token holds its job ([`SYS_JOB_SUSPEND`]), its own or
/// an ancestor's.
pub const PROCESS_SUSPENDED: u32 = 1;
/// [`ProcessInfo::state`]: it has begun to end, and has not released everything yet.
pub const PROCESS_ENDED: u32 = 2;

/// What [`SYS_PROCESS_INFO`] tells of a process (phase 7.6). The eight-byte fields come
/// first, then the four-byte ones, then the texts: it has no padding, so its image is its
/// bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct ProcessInfo {
    pub pid: u64,
    /// Its app ([`Stamp::app`]).
    pub app: u64,
    /// CPU time its threads have used, live and ended, in nanoseconds.
    pub cpu_ns: u64,
    /// User pages mapped present in its address space, device memory not counted.
    pub resident_pages: u64,
    pub uid: u32,
    pub gid: u32,
    /// [`PROCESS_RUNNING`], [`PROCESS_SUSPENDED`] or [`PROCESS_ENDED`].
    pub state: u32,
    /// How many of its threads are live (started, and not ending).
    pub threads: u32,
    /// How many bytes of `name` are its name.
    pub name_len: u32,
    /// How many bytes of `cmdline` are its command line (0: its starter declared none).
    pub cmdline_len: u32,
    /// Its name ([`SpawnArgs::name`]), zero-padded.
    pub name: [u8; SPAWN_NAME_MAX],
    /// Its command line ([`SpawnArgs::cmdline`]), zero-padded.
    pub cmdline: [u8; SPAWN_CMDLINE_MAX],
}

impl ProcessInfo {
    /// Every field 0.
    pub const EMPTY: ProcessInfo = ProcessInfo {
        pid: 0,
        app: 0,
        cpu_ns: 0,
        resident_pages: 0,
        uid: 0,
        gid: 0,
        state: 0,
        threads: 0,
        name_len: 0,
        cmdline_len: 0,
        name: [0; SPAWN_NAME_MAX],
        cmdline: [0; SPAWN_CMDLINE_MAX],
    };

    /// The bytes of its name (at most the whole array, whatever `name_len` says).
    pub fn name(&self) -> &[u8] {
        &self.name[..(self.name_len as usize).min(SPAWN_NAME_MAX)]
    }

    /// The bytes of its command line (at most the whole array, whatever `cmdline_len` says).
    pub fn cmdline(&self) -> &[u8] {
        &self.cmdline[..(self.cmdline_len as usize).min(SPAWN_CMDLINE_MAX)]
    }

    /// The image of the value: its fields in order, with no padding (ruling R12).
    pub fn to_bytes(&self) -> [u8; size_of::<ProcessInfo>()] {
        let mut out = [0u8; size_of::<ProcessInfo>()];
        let words = [self.pid, self.app, self.cpu_ns, self.resident_pages];
        for (chunk, word) in out[..32].as_chunks_mut::<8>().0.iter_mut().zip(words) {
            *chunk = word.to_ne_bytes();
        }
        let halves = [
            self.uid,
            self.gid,
            self.state,
            self.threads,
            self.name_len,
            self.cmdline_len,
        ];
        for (chunk, half) in out[32..56].as_chunks_mut::<4>().0.iter_mut().zip(halves) {
            *chunk = half.to_ne_bytes();
        }
        out[56..56 + SPAWN_NAME_MAX].copy_from_slice(&self.name);
        out[56 + SPAWN_NAME_MAX..].copy_from_slice(&self.cmdline);
        out
    }

    /// The value whose image is `bytes` (see [`SpawnArgs::from_bytes`]).
    pub fn from_bytes(bytes: &[u8; size_of::<ProcessInfo>()]) -> ProcessInfo {
        let words = bytes[..32].as_chunks::<8>().0;
        let halves = bytes[32..56].as_chunks::<4>().0;
        let half = |i: usize| u32::from_ne_bytes(halves[i]);
        let mut info = ProcessInfo {
            pid: u64::from_ne_bytes(words[0]),
            app: u64::from_ne_bytes(words[1]),
            cpu_ns: u64::from_ne_bytes(words[2]),
            resident_pages: u64::from_ne_bytes(words[3]),
            uid: half(0),
            gid: half(1),
            state: half(2),
            threads: half(3),
            name_len: half(4),
            cmdline_len: half(5),
            ..ProcessInfo::EMPTY
        };
        info.name.copy_from_slice(&bytes[56..56 + SPAWN_NAME_MAX]);
        info.cmdline.copy_from_slice(&bytes[56 + SPAWN_NAME_MAX..]);
        info
    }
}

/// The arguments of [`SYS_SPAWN`].
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct SpawnArgs {
    /// The job the child goes in; needs [`rights::SPAWN`].
    pub job: u64,
    /// A memory object holding the child's ELF image from offset 0; needs [`rights::READ`].
    pub elf_vmo: u64,
    /// The handles to move to the child (at most [`SPAWN_MAX_HANDLES`]).
    pub handles: *const u64,
    pub nhandles: u32,
    /// One name per listed handle, in order, each followed by a NUL byte: for example
    /// `b"debug_log\0job\0"` for two handles. Each name has at most [`SPAWN_NAME_MAX`] bytes;
    /// no handles, no bytes.
    pub names: *const u8,
    pub names_len: u32,
    /// Null: the child acts as the caller's identity. Otherwise the identity to spawn as.
    pub identity: *const SpawnIdentity,
    /// The child's name (UTF-8, at most [`SPAWN_NAME_MAX`] bytes, as [`process_name_ok`]
    /// allows), which tags its log lines.
    pub name: *const u8,
    pub name_len: u32,
    /// Where the kernel writes the new process's handle.
    pub out_process: *mut u64,
    /// The start-up bytes (consoles spec §11.2: `sumi-proto`'s `startup` message), which the
    /// kernel puts after the names in the bootstrap message, unread. `names_len + startup_len`
    /// is at most [`MSG_MAX_BYTES`]; none: no bytes (the child sees no arguments, no
    /// environment and `/`).
    pub startup: *const u8,
    pub startup_len: u32,
    /// 0: none. Otherwise a memory object holding the run-time linker of a program whose
    /// file names one (a `PT_INTERP` header), its ELF image from offset 0; needs
    /// [`rights::READ`]. Ignored for a program whose file names none.
    pub interp_vmo: u64,
    /// The child's command line (phase 7.6): at most [`SPAWN_CMDLINE_MAX`] bytes of UTF-8,
    /// as [`process_name_ok`] allows (no controls, no bidi overrides); none: no bytes. Copied
    /// into the process and charged to `job`'s kernel bytes; [`SYS_PROCESS_INFO`] shows it.
    /// The starter's word, which the kernel does not check against anything: `std` passes
    /// the arguments ([`cmdline_of`]), a service starter usually none.
    pub cmdline: *const u8,
    pub cmdline_len: u32,
}

impl SpawnArgs {
    /// The value whose image (as user space laid it out) is `bytes`. The kernel copies the
    /// image in and reads it through this, never through a pointer to user memory.
    pub fn from_bytes(bytes: &[u8; size_of::<SpawnArgs>()]) -> SpawnArgs {
        let u32_at = |offset: usize| {
            let mut b = [0u8; 4];
            b.copy_from_slice(&bytes[offset..offset + 4]);
            u32::from_ne_bytes(b)
        };
        let u64_at = |offset: usize| {
            let mut b = [0u8; 8];
            b.copy_from_slice(&bytes[offset..offset + 8]);
            u64::from_ne_bytes(b)
        };
        use core::mem::offset_of;
        SpawnArgs {
            job: u64_at(offset_of!(SpawnArgs, job)),
            elf_vmo: u64_at(offset_of!(SpawnArgs, elf_vmo)),
            handles: u64_at(offset_of!(SpawnArgs, handles)) as usize as *const u64,
            nhandles: u32_at(offset_of!(SpawnArgs, nhandles)),
            names: u64_at(offset_of!(SpawnArgs, names)) as usize as *const u8,
            names_len: u32_at(offset_of!(SpawnArgs, names_len)),
            identity: u64_at(offset_of!(SpawnArgs, identity)) as usize as *const SpawnIdentity,
            name: u64_at(offset_of!(SpawnArgs, name)) as usize as *const u8,
            name_len: u32_at(offset_of!(SpawnArgs, name_len)),
            out_process: u64_at(offset_of!(SpawnArgs, out_process)) as usize as *mut u64,
            startup: u64_at(offset_of!(SpawnArgs, startup)) as usize as *const u8,
            startup_len: u32_at(offset_of!(SpawnArgs, startup_len)),
            interp_vmo: u64_at(offset_of!(SpawnArgs, interp_vmo)),
            cmdline: u64_at(offset_of!(SpawnArgs, cmdline)) as usize as *const u8,
            cmdline_len: u32_at(offset_of!(SpawnArgs, cmdline_len)),
        }
    }
}

/// An identity to spawn a process as (see [`SpawnArgs::identity`]).
///
/// It has 4 bytes of tail padding (84 bytes of fields, 88 in all), which the kernel ignores.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct SpawnIdentity {
    /// The identity authority; needs [`rights::SPAWN_AS`].
    pub authority: u64,
    pub uid: u32,
    pub gid: u32,
    /// How many of `groups` are the supplementary groups (at most [`MAX_GROUPS`]).
    pub ngroups: u32,
    pub groups: [u32; MAX_GROUPS],
}

impl SpawnIdentity {
    /// The value whose image is `bytes` (see [`SpawnArgs::from_bytes`]); the tail padding is
    /// ignored.
    pub fn from_bytes(bytes: &[u8; size_of::<SpawnIdentity>()]) -> SpawnIdentity {
        use core::mem::offset_of;
        let mut authority = [0u8; 8];
        authority.copy_from_slice(&bytes[..8]);
        // The 32-bit fields, from `uid` to the end of `groups`.
        let mut words = [0u32; 3 + MAX_GROUPS];
        let fields = &bytes[offset_of!(SpawnIdentity, uid)..];
        for (w, b) in words.iter_mut().zip(fields.as_chunks::<4>().0) {
            *w = u32::from_ne_bytes(*b);
        }
        let mut groups = [0u32; MAX_GROUPS];
        groups.copy_from_slice(&words[3..]);
        SpawnIdentity {
            authority: u64::from_ne_bytes(authority),
            uid: words[0],
            gid: words[1],
            ngroups: words[2],
            groups,
        }
    }
}

/// Resource limits of a job, or (as reported by the kernel) its usage or its caps in force.
/// Each cap counts the job and every job below it, on top of every ancestor's caps; `u64::MAX`
/// means no cap beyond the parent's. Each reserve is set aside for the job's subtree at every
/// job above it; 0 means none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct JobLimits {
    /// Kernel heap memory, in bytes.
    pub kernel_bytes: u64,
    /// Physical 4 KiB frames.
    pub frames: u64,
    /// Processes.
    pub processes: u64,
    /// Threads, a process's first thread included.
    pub threads: u64,
    /// The job's priority ceiling: no thread of the job, or of a job below it, can be set to a
    /// priority above it ([`SYS_THREAD_SET_PRIORITY`]), and a process's first thread starts at
    /// most at it. The ceiling in force is the lowest of the job's own and every ancestor's;
    /// the root job's is [`PRIORITY_MAX`]. Lowering it does not lower threads already above
    /// it. Not a usage: reported as 0 there.
    pub max_priority: u64,
    /// Kernel heap memory reserved for the job's subtree, in bytes: charges to the subtree up
    /// to it never fail for want of room above the job, and no other job can take it. At most
    /// `kernel_bytes`. Not a usage: reported as 0 there.
    pub reserve_kernel_bytes: u64,
    /// Frames reserved for the job's subtree, like `reserve_kernel_bytes`. At most `frames`.
    /// Not a usage: reported as 0 there.
    pub reserve_frames: u64,
}

impl JobLimits {
    /// No cap beyond the parent's (`u64::MAX` in every cap and the ceiling), and no reserve.
    pub const UNLIMITED: JobLimits = JobLimits {
        kernel_bytes: u64::MAX,
        frames: u64::MAX,
        processes: u64::MAX,
        threads: u64::MAX,
        max_priority: u64::MAX,
        reserve_kernel_bytes: 0,
        reserve_frames: 0,
    };

    /// The image of the value (ruling R12): its seven words in order, as `job_usage` and
    /// `job_info` write it. It has no padding.
    pub fn to_bytes(&self) -> [u8; size_of::<JobLimits>()] {
        let mut out = [0u8; size_of::<JobLimits>()];
        let words = [
            self.kernel_bytes,
            self.frames,
            self.processes,
            self.threads,
            self.max_priority,
            self.reserve_kernel_bytes,
            self.reserve_frames,
        ];
        for (chunk, word) in out.as_chunks_mut::<8>().0.iter_mut().zip(words) {
            *chunk = word.to_ne_bytes();
        }
        out
    }

    /// The value whose image is `bytes` (see [`SpawnArgs::from_bytes`]); it has no padding.
    pub fn from_bytes(bytes: &[u8; size_of::<JobLimits>()]) -> JobLimits {
        let words = bytes.as_chunks::<8>().0;
        JobLimits {
            kernel_bytes: u64::from_ne_bytes(words[0]),
            frames: u64::from_ne_bytes(words[1]),
            processes: u64::from_ne_bytes(words[2]),
            threads: u64::from_ne_bytes(words[3]),
            max_priority: u64::from_ne_bytes(words[4]),
            reserve_kernel_bytes: u64::from_ne_bytes(words[5]),
            reserve_frames: u64::from_ne_bytes(words[6]),
        }
    }
}

/// Who sent a message: written by the kernel from the sender's process, never by the sender.
///
/// It has 4 bytes of tail padding (92 bytes of fields, 96 in all); the kernel writes them as
/// zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct Stamp {
    /// The sender's process id.
    pub pid: u64,
    /// The sender's app: the id of the job that started the app its job belongs to (see
    /// [`SYS_JOB_CREATE`]). 0, as `pid` is, on a message the kernel sent.
    pub app: u64,
    /// The sender's user id.
    pub uid: u32,
    /// The sender's primary group.
    pub gid: u32,
    /// How many of `groups` are the sender's supplementary groups (≤ [`MAX_GROUPS`]).
    pub ngroups: u32,
    /// The supplementary groups; entries from `ngroups` on are zero.
    pub groups: [u32; MAX_GROUPS],
}

/// What `channel_read` reports about a message.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct MsgInfo {
    /// Who sent it.
    pub stamp: Stamp,
    /// Its size in bytes.
    pub bytes: u32,
    /// How many handles it carries.
    pub handles: u32,
}

impl MsgInfo {
    /// The bytes of this value as user space sees it, padding included (as zero). The kernel
    /// copies this image, never the value itself, so no kernel memory leaks through padding.
    pub fn to_bytes(&self) -> [u8; size_of::<MsgInfo>()] {
        let mut out = [0u8; size_of::<MsgInfo>()];
        let mut put = |offset: usize, bytes: &[u8]| {
            out[offset..offset + bytes.len()].copy_from_slice(bytes);
        };
        let stamp = core::mem::offset_of!(MsgInfo, stamp);
        let s = &self.stamp;
        put(
            stamp + core::mem::offset_of!(Stamp, pid),
            &s.pid.to_ne_bytes(),
        );
        put(
            stamp + core::mem::offset_of!(Stamp, app),
            &s.app.to_ne_bytes(),
        );
        put(
            stamp + core::mem::offset_of!(Stamp, uid),
            &s.uid.to_ne_bytes(),
        );
        put(
            stamp + core::mem::offset_of!(Stamp, gid),
            &s.gid.to_ne_bytes(),
        );
        let ngroups = core::mem::offset_of!(Stamp, ngroups);
        put(stamp + ngroups, &s.ngroups.to_ne_bytes());
        let groups = stamp + core::mem::offset_of!(Stamp, groups);
        for (i, g) in s.groups.iter().enumerate() {
            put(groups + 4 * i, &g.to_ne_bytes());
        }
        put(
            core::mem::offset_of!(MsgInfo, bytes),
            &self.bytes.to_ne_bytes(),
        );
        put(
            core::mem::offset_of!(MsgInfo, handles),
            &self.handles.to_ne_bytes(),
        );
        out
    }
}

/// What `port_wait` takes from a port: 48 bytes, with no padding but the reserved word, which
/// the kernel writes as zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct Packet {
    /// The key the observation or the queued packet was given.
    pub key: u64,
    /// [`PACKET_SIGNAL`] or [`PACKET_USER`].
    pub kind: u32,
    /// Zero.
    pub reserved: u32,
    /// For [`PACKET_SIGNAL`]: the signals asked for, the signals asserted at posting, the clock
    /// at posting, 0. For [`PACKET_USER`]: as queued.
    pub data: [u64; 4],
}

impl Packet {
    /// The bytes of this value as user space sees it, the reserved word written as zero.
    pub fn to_bytes(&self) -> [u8; size_of::<Packet>()] {
        let mut out = [0u8; size_of::<Packet>()];
        let key = core::mem::offset_of!(Packet, key);
        out[key..key + 8].copy_from_slice(&self.key.to_ne_bytes());
        let kind = core::mem::offset_of!(Packet, kind);
        out[kind..kind + 4].copy_from_slice(&self.kind.to_ne_bytes());
        let data = core::mem::offset_of!(Packet, data);
        for (i, d) in self.data.iter().enumerate() {
            out[data + 8 * i..data + 8 * i + 8].copy_from_slice(&d.to_ne_bytes());
        }
        out
    }

    /// The packet whose image (as [`to_bytes`](Packet::to_bytes) writes it) is `bytes`; every
    /// field is read, the reserved word included.
    pub fn from_bytes(bytes: &[u8; size_of::<Packet>()]) -> Packet {
        let u64_at = |offset: usize| {
            let mut b = [0u8; 8];
            b.copy_from_slice(&bytes[offset..offset + 8]);
            u64::from_ne_bytes(b)
        };
        let u32_at = |offset: usize| {
            let mut b = [0u8; 4];
            b.copy_from_slice(&bytes[offset..offset + 4]);
            u32::from_ne_bytes(b)
        };
        let data = core::mem::offset_of!(Packet, data);
        Packet {
            key: u64_at(core::mem::offset_of!(Packet, key)),
            kind: u32_at(core::mem::offset_of!(Packet, kind)),
            reserved: u32_at(core::mem::offset_of!(Packet, reserved)),
            data: [
                u64_at(data),
                u64_at(data + 8),
                u64_at(data + 16),
                u64_at(data + 24),
            ],
        }
    }
}

/// What `irq_create` writes for a message-signalled interrupt: the message a device must
/// write to raise it. 16 bytes, with no padding but the reserved word, which the kernel writes
/// as zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct MsiInfo {
    /// The message address: `0xFEE0_0000 | (APIC id of core 0) << 12` (fixed delivery,
    /// physical destination).
    pub address: u64,
    /// The message data: the interrupt's vector (edge, fixed).
    pub data: u32,
    /// Zero.
    pub reserved: u32,
}

impl MsiInfo {
    /// The bytes of this value as user space sees it, the reserved word written as zero.
    pub fn to_bytes(&self) -> [u8; size_of::<MsiInfo>()] {
        let mut out = [0u8; size_of::<MsiInfo>()];
        let address = core::mem::offset_of!(MsiInfo, address);
        out[address..address + 8].copy_from_slice(&self.address.to_ne_bytes());
        let data = core::mem::offset_of!(MsiInfo, data);
        out[data..data + 4].copy_from_slice(&self.data.to_ne_bytes());
        out
    }

    /// The value whose image (as [`to_bytes`](MsiInfo::to_bytes) writes it) is `bytes`; every
    /// field is read, the reserved word included.
    pub fn from_bytes(bytes: &[u8; size_of::<MsiInfo>()]) -> MsiInfo {
        let mut address = [0u8; 8];
        address.copy_from_slice(&bytes[0..8]);
        let mut data = [0u8; 4];
        data.copy_from_slice(&bytes[8..12]);
        let mut reserved = [0u8; 4];
        reserved.copy_from_slice(&bytes[12..16]);
        MsiInfo {
            address: u64::from_ne_bytes(address),
            data: u32::from_ne_bytes(data),
            reserved: u32::from_ne_bytes(reserved),
        }
    }
}

/// What [`SYS_FRAMEBUFFER_CLAIM`] writes: the screen's geometry and pixel format. 24 bytes,
/// with no padding but the reserved byte, which the kernel writes as zero. A pixel is a
/// little-endian `u32` holding each 8-bit channel at its shift; pixel `(x, y)` is at byte
/// `(y * stride + x) * 4` of the claimed memory object.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct FramebufferInfo {
    /// Visible pixels per row.
    pub width: u32,
    /// Rows.
    pub height: u32,
    /// Pixels from the start of one row to the start of the next (at least `width`).
    pub stride: u32,
    /// Where the red channel's 8 bits start in a pixel (0, 8, 16 or 24).
    pub red_shift: u8,
    /// Where the green channel's 8 bits start.
    pub green_shift: u8,
    /// Where the blue channel's 8 bits start.
    pub blue_shift: u8,
    /// Zero.
    pub reserved: u8,
    /// Bytes of pixels: `stride * height * 4`. The memory object is this, rounded up to whole
    /// pages.
    pub size: u64,
}

impl FramebufferInfo {
    /// The bytes of this value as user space sees it, the reserved byte written as zero.
    pub fn to_bytes(&self) -> [u8; size_of::<FramebufferInfo>()] {
        let mut out = [0u8; size_of::<FramebufferInfo>()];
        out[0..4].copy_from_slice(&self.width.to_ne_bytes());
        out[4..8].copy_from_slice(&self.height.to_ne_bytes());
        out[8..12].copy_from_slice(&self.stride.to_ne_bytes());
        out[12] = self.red_shift;
        out[13] = self.green_shift;
        out[14] = self.blue_shift;
        out[16..24].copy_from_slice(&self.size.to_ne_bytes());
        out
    }

    /// The value whose image (as [`to_bytes`](FramebufferInfo::to_bytes) writes it) is
    /// `bytes`; every field is read, the reserved byte included.
    pub fn from_bytes(bytes: &[u8; size_of::<FramebufferInfo>()]) -> FramebufferInfo {
        let u32_at =
            |i: usize| u32::from_ne_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
        let mut size = [0u8; 8];
        size.copy_from_slice(&bytes[16..24]);
        FramebufferInfo {
            width: u32_at(0),
            height: u32_at(4),
            stride: u32_at(8),
            red_shift: bytes[12],
            green_shift: bytes[13],
            blue_shift: bytes[14],
            reserved: bytes[15],
            size: u64::from_ne_bytes(size),
        }
    }
}

/// The header of one record of the kernel's log ring, as [`SYS_LOG_READ`] writes it: 40 bytes,
/// then `tag_len` bytes of tag and `text_len` bytes of text (each UTF-8; the text one line,
/// made safe as [`SYS_LOG_WRITE`] says), then zero padding to a multiple of 8. Records follow
/// each other in a buffer; [`LogRecord::parse`] reads one, [`LogRecordView::encode`] writes one.
/// No padding but the reserved word, which the kernel writes as zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct LogRecord {
    /// The record's sequence number: one more than the record before it in the ring.
    pub seq: u64,
    /// When its message was logged, in nanoseconds since boot (the [`SYS_CLOCK_GET`] clock).
    /// The records a long message was cut into share it.
    pub time_ns: u64,
    /// The writer's pid; 0 for the kernel.
    pub pid: u64,
    /// The writer's app (see [`Stamp::app`]); 0 for the kernel.
    pub app: u64,
    /// [`LOG_DEBUG`], [`LOG_INFO`], [`LOG_WARN`], [`LOG_ERROR`] or [`LOG_OK`].
    pub level: u8,
    /// Bytes of tag (≤ [`LOG_TAG_MAX`]): the writer's process name, or the kernel's module.
    pub tag_len: u8,
    /// Bytes of text (≤ [`LOG_TEXT_MAX`]).
    pub text_len: u16,
    /// Zero.
    pub reserved: u32,
}

/// One record of the log ring, its tag and text borrowed from the buffer it was read from
/// ([`LogRecord::parse`]) or to be written to ([`LogRecordView::encode`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogRecordView<'a> {
    /// The record's sequence number ([`LogRecord::seq`]); ignored by the kernel's own writes,
    /// which take the next one.
    pub seq: u64,
    /// When the message was logged, in nanoseconds since boot ([`LogRecord::time_ns`]); every
    /// record of one message has the same.
    pub time_ns: u64,
    /// The writer's pid; 0 for the kernel.
    pub pid: u64,
    /// The writer's app; 0 for the kernel.
    pub app: u64,
    /// [`LOG_DEBUG`], [`LOG_INFO`], [`LOG_WARN`], [`LOG_ERROR`] or [`LOG_OK`]. [`LogRecord::parse`]
    /// passes any value through: a reader should treat one it does not know as info.
    pub level: u8,
    /// The writer's process name, or the kernel's module (at most [`LOG_TAG_MAX`] bytes).
    pub tag: &'a str,
    /// The text, or this record's piece of it (at most [`LOG_TEXT_MAX`] bytes).
    pub text: &'a str,
}

impl LogRecord {
    /// The bytes a record with `tag_len` bytes of tag and `text_len` of text takes, padding
    /// included.
    pub const fn size(tag_len: usize, text_len: usize) -> usize {
        (LOG_RECORD_HEADER + tag_len + text_len).next_multiple_of(8)
    }

    /// The bytes of this header as user space sees it, the reserved word written as zero.
    pub fn to_bytes(&self) -> [u8; LOG_RECORD_HEADER] {
        use core::mem::offset_of;
        let mut out = [0u8; LOG_RECORD_HEADER];
        let mut put = |offset: usize, bytes: &[u8]| {
            out[offset..offset + bytes.len()].copy_from_slice(bytes);
        };
        put(offset_of!(LogRecord, seq), &self.seq.to_ne_bytes());
        put(offset_of!(LogRecord, time_ns), &self.time_ns.to_ne_bytes());
        put(offset_of!(LogRecord, pid), &self.pid.to_ne_bytes());
        put(offset_of!(LogRecord, app), &self.app.to_ne_bytes());
        put(offset_of!(LogRecord, level), &[self.level]);
        put(offset_of!(LogRecord, tag_len), &[self.tag_len]);
        put(
            offset_of!(LogRecord, text_len),
            &self.text_len.to_ne_bytes(),
        );
        out
    }

    /// The first record in `bytes` and the bytes it takes (padding included), or `None` if
    /// `bytes` does not start with a whole record: shorter than its header or than the record
    /// with its padding, a tag or text longer than allowed, or a tag or text that is not
    /// UTF-8. So a buffer cut anywhere yields whole records or nothing, never a short one.
    pub fn parse(bytes: &[u8]) -> Option<(LogRecordView<'_>, usize)> {
        use core::mem::offset_of;
        let header = bytes.get(..LOG_RECORD_HEADER)?;
        let u64_at = |offset: usize| {
            let mut b = [0u8; 8];
            b.copy_from_slice(&header[offset..offset + 8]);
            u64::from_ne_bytes(b)
        };
        let tag_len = usize::from(header[offset_of!(LogRecord, tag_len)]);
        let at = offset_of!(LogRecord, text_len);
        let text_len = usize::from(u16::from_ne_bytes([header[at], header[at + 1]]));
        if tag_len > LOG_TAG_MAX || text_len > LOG_TEXT_MAX {
            return None;
        }
        let size = LogRecord::size(tag_len, text_len);
        let body = bytes.get(LOG_RECORD_HEADER..size)?;
        let tag = core::str::from_utf8(&body[..tag_len]).ok()?;
        let text = core::str::from_utf8(&body[tag_len..tag_len + text_len]).ok()?;
        let view = LogRecordView {
            seq: u64_at(offset_of!(LogRecord, seq)),
            time_ns: u64_at(offset_of!(LogRecord, time_ns)),
            pid: u64_at(offset_of!(LogRecord, pid)),
            app: u64_at(offset_of!(LogRecord, app)),
            level: header[offset_of!(LogRecord, level)],
            tag,
            text,
        };
        Some((view, size))
    }
}

impl LogRecordView<'_> {
    /// The bytes this record takes ([`LogRecord::size`]).
    pub fn size(&self) -> usize {
        LogRecord::size(self.tag.len(), self.text.len())
    }

    /// Writes this record to the start of `out` (header, tag, text, zero padding) and returns
    /// the bytes it took; `None` if the tag or text is longer than allowed or `out` is too
    /// short (then `out` is left as it was).
    pub fn encode(&self, out: &mut [u8]) -> Option<usize> {
        if self.tag.len() > LOG_TAG_MAX || self.text.len() > LOG_TEXT_MAX {
            return None;
        }
        let size = self.size();
        let out = out.get_mut(..size)?;
        let header = LogRecord {
            seq: self.seq,
            time_ns: self.time_ns,
            pid: self.pid,
            app: self.app,
            level: self.level,
            // Both fit: checked against the maxima above.
            tag_len: self.tag.len() as u8,
            text_len: self.text.len() as u16,
            reserved: 0,
        };
        out.fill(0);
        out[..LOG_RECORD_HEADER].copy_from_slice(&header.to_bytes());
        let tag_end = LOG_RECORD_HEADER + self.tag.len();
        out[LOG_RECORD_HEADER..tag_end].copy_from_slice(self.tag.as_bytes());
        out[tag_end..tag_end + self.text.len()].copy_from_slice(self.text.as_bytes());
        Some(size)
    }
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
    /// The futex word does not hold the expected value (`futex_wait`).
    ValueChanged = -11,
    /// A live object already holds the resource (an interrupt line, an I/O port, a page of
    /// device memory, a PCI function's DMA).
    Busy = -12,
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
            -11 => Error::ValueChanged,
            -12 => Error::Busy,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Image tags are one-based indexes into [`SYSTEM_IMAGES`], append only (phase 11
    /// milestone 4, plan decision 6): the network tools come after `ps`, the desktop's three
    /// programs after them, and every earlier name keeps its tag.
    #[test]
    fn system_images_append_the_network_tools() {
        let earlier = [
            "appd", "sudo", "passwd", "devctl", "kura", "useradd", "userdel", "usermod",
            "shutdown", "poweroff", "reboot", "ps",
        ];
        assert_eq!(SYSTEM_IMAGES[..earlier.len()], earlier);
        let later = ["net", "ifconfig", "nc", "open", "tell", "security"];
        assert_eq!(SYSTEM_IMAGES[earlier.len()..], later);
        for (i, name) in SYSTEM_IMAGES.iter().enumerate() {
            assert_eq!(system_image(i as u64 + 1), Some(*name));
        }
        assert_eq!(system_image(12), Some("ps"));
        assert_eq!(system_image(13), Some("net"));
        assert_eq!(system_image(14), Some("ifconfig"));
        assert_eq!(system_image(15), Some("nc"));
        assert_eq!(system_image(16), Some("open"));
        assert_eq!(system_image(17), Some("tell"));
        assert_eq!(system_image(18), Some("security"));
        assert_eq!(system_image(0), None);
        assert_eq!(system_image(19), None);
    }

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
            (Error::ValueChanged, -11),
            (Error::Busy, -12),
        ];
        for (error, code) in all {
            assert_eq!(error as i64, code);
            assert_eq!(Error::from_code(code), Some(error));
        }
        assert_eq!(Error::from_code(0), None);
        assert_eq!(Error::from_code(-13), None);
    }

    #[test]
    fn rights_bits_are_stable() {
        use rights::*;
        let all = [
            READ, WRITE, MAP, EXECUTE, DUPLICATE, TRANSFER, WAIT, INSPECT, MANAGE, SPAWN, SPAWN_AS,
            HARDWARE, APP, CODE, POWER, SET_CLOCK,
        ];
        for (i, right) in all.into_iter().enumerate() {
            assert_eq!(right, 1 << i);
        }
        assert_eq!(APP, 1 << 12);
        assert_eq!(CODE, 1 << 13);
        assert_eq!(POWER, 1 << 14);
        assert_eq!(SET_CLOCK, 1 << 15);
        assert_eq!(ALL, (1 << 16) - 1);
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
        assert_eq!(
            (
                OBSERVERS_PER_OBJECT,
                PORT_USER_PACKETS_MAX,
                TIMERS_PER_PROCESS
            ),
            (1024, 4096, 1024)
        );
        assert_eq!((SYS_DEBUG_WRITE, SYS_EXIT, SYS_YIELD), (1, 2, 3));
        assert_eq!((SYS_HANDLE_CLOSE, SYS_HANDLE_DUPLICATE), (4, 5));
        assert_eq!(
            (SYS_CHANNEL_CREATE, SYS_CHANNEL_WRITE, SYS_CHANNEL_READ),
            (6, 7, 8)
        );
        // 10..=13 were the wait-set calls, retired in phase 6 and never reused.
        assert_eq!(SYS_WAIT_ONE, 9);
        assert_eq!(
            (SIG_READABLE, SIG_WRITABLE, SIG_PEER_CLOSED, SIG_EXITED),
            (1, 2, 4, 8)
        );
        assert_eq!(WAIT_FOREVER, u64::MAX);
        assert_eq!(
            (
                SYS_VMO_CREATE,
                SYS_VMO_WRITE,
                SYS_VMO_READ,
                SYS_VMO_MAP,
                SYS_VMO_UNMAP
            ),
            (14, 15, 16, 17, 18)
        );
        assert_eq!((MAP_WRITE, MAP_EXEC), (1, 2));
        assert_eq!(
            (SYS_SPAWN, SYS_PROCESS_STATUS, SYS_PROCESS_KILL),
            (19, 20, 21)
        );
        assert_eq!(
            (
                SYS_JOB_CREATE,
                SYS_JOB_LIST,
                SYS_JOB_KILL,
                SYS_JOB_OPEN_PROCESS,
                SYS_PROCESS_READ_MEMORY,
                SYS_DEBUG_OPEN_PROCESS
            ),
            (22, 23, 24, 25, 26, 27)
        );
        assert_eq!(
            (
                SYS_THREAD_CREATE,
                SYS_THREAD_EXIT,
                SYS_THREAD_SELF,
                SYS_THREAD_STATUS,
                SYS_THREAD_SET_PRIORITY
            ),
            (28, 29, 30, 31, 32)
        );
        assert_eq!(SYS_SET_FS_BASE, 33);
        assert_eq!((SYS_FUTEX_WAIT, SYS_FUTEX_WAKE), (34, 35));
        assert_eq!((SYS_CLOCK_GET, SYS_CPU_CURRENT), (36, 37));
        assert_eq!(
            (
                SYS_PORT_CREATE,
                SYS_PORT_WAIT,
                SYS_PORT_QUEUE,
                SYS_WAIT_ASYNC
            ),
            (38, 39, 40, 41)
        );
        assert_eq!(
            (SYS_TIMER_CREATE, SYS_TIMER_SET, SYS_TIMER_CANCEL),
            (42, 43, 44)
        );
        assert_eq!(
            (
                SYS_IRQ_CREATE,
                SYS_IRQ_ACK,
                SYS_IOPORT_CREATE,
                SYS_IOPORT_READ,
                SYS_IOPORT_WRITE
            ),
            (45, 46, 47, 48, 49)
        );
        assert_eq!(
            (
                SYS_MMIO_CREATE,
                SYS_PCI_CONFIG_READ,
                SYS_PCI_CONFIG_WRITE,
                SYS_DMA_CREATE,
                SYS_DMA_PIN,
                SYS_DMA_UNPIN
            ),
            (50, 51, 52, 53, 54, 55)
        );
        assert_eq!(
            MMIO_RIGHTS,
            rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER
        );
        assert_eq!(
            DMA_RIGHTS,
            rights::WRITE | rights::DUPLICATE | rights::TRANSFER
        );
        assert_eq!((IRQ_ISA, IRQ_MSI), (0, 1));
        assert_eq!(IRQ_RIGHTS, rights::WAIT | rights::WRITE | rights::TRANSFER);
        assert_eq!(
            IOPORT_RIGHTS,
            rights::READ | rights::WRITE | rights::TRANSFER
        );
        assert_eq!(
            HARDWARE_AUTHORITY_RIGHTS,
            rights::HARDWARE | rights::DUPLICATE | rights::TRANSFER
        );
        assert_eq!(
            (
                SYS_QUOTA_CREATE,
                SYS_QUOTA_USED,
                SYS_VMO_CREATE_CHARGED,
                SYS_JOB_USAGE,
                SYS_JOB_INFO
            ),
            (56, 57, 58, 59, 60)
        );
        assert_eq!(
            QUOTA_RIGHTS,
            rights::READ | rights::WRITE | rights::DUPLICATE | rights::TRANSFER
        );
        assert_eq!(SIG_SIGNALED, 16);
        assert_eq!(
            TIMER_RIGHTS,
            rights::WAIT | rights::WRITE | rights::DUPLICATE | rights::TRANSFER
        );
        assert_eq!((PACKET_SIGNAL, PACKET_USER), (1, 2));
        assert_eq!(
            PORT_RIGHTS,
            rights::READ | rights::WRITE | rights::WAIT | rights::DUPLICATE | rights::TRANSFER
        );
        assert_eq!((PRIORITY_MIN, PRIORITY_DEFAULT, PRIORITY_MAX), (0, 16, 31));
        assert_eq!(
            THREAD_RIGHTS,
            rights::WAIT | rights::MANAGE | rights::DUPLICATE | rights::TRANSFER
        );
        assert_eq!(JOB_DEPTH_MAX, 32);
        assert_eq!((SPAWN_NAME_MAX, SPAWN_NAMES_MAX), (32, 64 * 33));
        assert_eq!(
            PROCESS_RIGHTS,
            rights::WAIT | rights::MANAGE | rights::INSPECT | rights::DUPLICATE | rights::TRANSFER
        );
        // No WAIT: a job has no signals (ruling R26). `READ` lists and describes (phase 7.6).
        assert_eq!(
            JOB_RIGHTS,
            rights::READ | rights::SPAWN | rights::MANAGE | rights::DUPLICATE | rights::TRANSFER
        );
        // Starting a new app takes `APP`, which only `APP_JOB_RIGHTS` carry (hardening §4.6).
        assert_eq!(APP_JOB_RIGHTS, JOB_RIGHTS | rights::APP);
        assert_eq!(JOB_RIGHTS & rights::APP, 0);
        assert_eq!(JOB_NEW_APP, 1);
        assert_eq!(KERNEL_BYTES_PER_HANDLE_MAX, 1024);
        assert_eq!(
            OPENED_PROCESS_RIGHTS,
            rights::WAIT | rights::MANAGE | rights::DUPLICATE | rights::TRANSFER
        );
        assert_eq!(
            DEBUG_PROCESS_RIGHTS,
            rights::INSPECT | rights::WAIT | rights::MANAGE
        );
        // The SIP rule: only a spawner and the debug authority hand out INSPECT.
        assert_eq!((JOB_RIGHTS | OPENED_PROCESS_RIGHTS) & rights::INSPECT, 0);
    }

    #[test]
    fn packet_layout_is_stable() {
        use core::mem::{align_of, offset_of, size_of};
        // 48 bytes, no padding but the reserved word (ruling R12).
        assert_eq!((size_of::<Packet>(), align_of::<Packet>()), (48, 8));
        assert_eq!(
            (
                offset_of!(Packet, key),
                offset_of!(Packet, kind),
                offset_of!(Packet, reserved),
                offset_of!(Packet, data)
            ),
            (0, 8, 12, 16)
        );
    }

    #[test]
    fn msi_info_layout_is_stable() {
        use core::mem::{align_of, offset_of, size_of};
        // 16 bytes, no padding but the reserved word (ruling R12).
        assert_eq!((size_of::<MsiInfo>(), align_of::<MsiInfo>()), (16, 8));
        assert_eq!(
            (
                offset_of!(MsiInfo, address),
                offset_of!(MsiInfo, data),
                offset_of!(MsiInfo, reserved)
            ),
            (0, 8, 12)
        );
        let info = MsiInfo {
            address: 0xFEE0_1000,
            data: 0x51,
            reserved: 0xdead_beef,
        };
        let bytes = info.to_bytes();
        assert_eq!(bytes[12..], [0; 4], "the reserved word is written as zero");
        // SAFETY: `bytes` is a fully initialised image of an `MsiInfo`, which is plain data.
        let back: MsiInfo = unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast()) };
        assert_eq!(
            back,
            MsiInfo {
                reserved: 0,
                ..info
            }
        );
        assert_eq!(MsiInfo::from_bytes(&bytes), back);
    }

    #[test]
    fn packet_bytes_round_trip_with_zero_padding() {
        let packet = Packet {
            key: 0x1122_3344_5566_7788,
            kind: PACKET_SIGNAL,
            reserved: 0xdead_beef,
            data: [1, 0xaaaa_aaaa_aaaa_aaaa, u64::MAX, 4],
        };
        let bytes = packet.to_bytes();
        assert_eq!(
            bytes[12..16],
            [0; 4],
            "the reserved word is written as zero"
        );
        // SAFETY: `bytes` is a fully initialised image of a `Packet`, which is plain data.
        let back: Packet = unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast()) };
        assert_eq!(
            back,
            Packet {
                reserved: 0,
                ..packet
            }
        );
        assert_eq!(Packet::from_bytes(&bytes), back);
        // `from_bytes` reads every byte, the reserved word included.
        let mut raw = bytes;
        raw[12..16].copy_from_slice(&7u32.to_ne_bytes());
        assert_eq!(Packet::from_bytes(&raw).reserved, 7);
        assert_eq!(Packet::default().to_bytes(), [0; 48]);
    }

    #[test]
    fn framebuffer_info_layout_is_stable() {
        use core::mem::{align_of, offset_of, size_of};
        // 24 bytes, no padding but the reserved byte (ruling R12).
        assert_eq!(
            (size_of::<FramebufferInfo>(), align_of::<FramebufferInfo>()),
            (24, 8)
        );
        assert_eq!(
            (
                offset_of!(FramebufferInfo, width),
                offset_of!(FramebufferInfo, height),
                offset_of!(FramebufferInfo, stride),
                offset_of!(FramebufferInfo, red_shift),
                offset_of!(FramebufferInfo, green_shift),
                offset_of!(FramebufferInfo, blue_shift),
                offset_of!(FramebufferInfo, reserved),
                offset_of!(FramebufferInfo, size)
            ),
            (0, 4, 8, 12, 13, 14, 15, 16)
        );
        // The number and the rights.
        assert_eq!(SYS_FRAMEBUFFER_CLAIM, 61);
        assert_eq!(
            FRAMEBUFFER_RIGHTS,
            rights::WRITE | rights::DUPLICATE | rights::TRANSFER
        );
        assert_eq!(
            FRAMEBUFFER_MEMORY_RIGHTS,
            rights::READ | rights::WRITE | rights::MAP
        );
        // The image: every field at its offset, the reserved byte zero.
        let info = FramebufferInfo {
            width: 1920,
            height: 1200,
            stride: 2048,
            red_shift: 16,
            green_shift: 8,
            blue_shift: 0,
            reserved: 0xaa,
            size: 2048 * 1200 * 4,
        };
        let bytes = info.to_bytes();
        assert_eq!(bytes[15], 0, "the reserved byte is written as zero");
        assert_eq!(bytes[12..15], [16, 8, 0]);
        // SAFETY: `bytes` is a fully initialised image of a `FramebufferInfo`, which is plain
        // data.
        let back: FramebufferInfo = unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast()) };
        assert_eq!(
            back,
            FramebufferInfo {
                reserved: 0,
                ..info
            }
        );
        assert_eq!(FramebufferInfo::from_bytes(&bytes), back);
        // `from_bytes` reads every byte, the reserved one included.
        let mut raw = bytes;
        raw[15] = 7;
        assert_eq!(FramebufferInfo::from_bytes(&raw).reserved, 7);
        assert_eq!(FramebufferInfo::default().to_bytes(), [0; 24]);
    }

    #[test]
    fn log_record_layout_is_stable() {
        use core::mem::{align_of, offset_of, size_of};
        // A 40-byte header, no padding but the reserved word (ruling R12).
        assert_eq!((size_of::<LogRecord>(), align_of::<LogRecord>()), (40, 8));
        assert_eq!(LOG_RECORD_HEADER, 40);
        assert_eq!(
            (
                offset_of!(LogRecord, seq),
                offset_of!(LogRecord, time_ns),
                offset_of!(LogRecord, pid),
                offset_of!(LogRecord, app),
                offset_of!(LogRecord, level),
                offset_of!(LogRecord, tag_len),
                offset_of!(LogRecord, text_len),
                offset_of!(LogRecord, reserved)
            ),
            (0, 8, 16, 24, 32, 33, 34, 36)
        );
        // Ruling F9: the longest record fills a 512-byte ring slot exactly.
        assert_eq!((LOG_TAG_MAX, LOG_TEXT_MAX), (32, 440));
        assert_eq!(LOG_RECORD_HEADER + LOG_TAG_MAX + LOG_TEXT_MAX, 512);
        assert_eq!(LOG_RECORD_MAX, 512);
        // Padded to a multiple of 8.
        assert_eq!(LogRecord::size(0, 0), 40);
        assert_eq!(LogRecord::size(1, 0), 48);
        assert_eq!(LogRecord::size(3, 5), 48);
        assert_eq!(LogRecord::size(3, 6), 56);
        assert_eq!(LogRecord::size(LOG_TAG_MAX, LOG_TEXT_MAX), 512);
        // The numbers.
        assert_eq!(
            (SYS_LOG_WRITE, SYS_LOG_READER_CREATE, SYS_LOG_READ),
            (62, 63, 64)
        );
        assert_eq!((SYS_LOG_PANIC_REPORT, PANIC_REPORT_MAX), (65, 4064));
        assert_eq!(
            (LOG_DEBUG, LOG_INFO, LOG_WARN, LOG_ERROR, LOG_OK),
            (0, 1, 2, 3, 4)
        );
        assert_eq!(LOG_READERS_MAX, 16);
        assert_eq!(
            LOG_SOURCE_RIGHTS,
            rights::READ | rights::DUPLICATE | rights::TRANSFER
        );
        assert_eq!(
            LOG_READER_RIGHTS,
            rights::READ | rights::WAIT | rights::DUPLICATE | rights::TRANSFER
        );
        // The image: every field at its offset, the reserved word and the padding zero.
        let record = LogRecordView {
            seq: 0x1122_3344_5566_7788,
            time_ns: 0x99aa_bbcc_ddee_ff00,
            pid: 7,
            app: 3,
            level: LOG_WARN,
            tag: "abc",
            text: "hello é",
        };
        let mut buf = [0xeeu8; 64];
        assert_eq!(record.encode(&mut buf), Some(56));
        assert_eq!(buf[0..8], 0x1122_3344_5566_7788u64.to_ne_bytes());
        assert_eq!(buf[8..16], 0x99aa_bbcc_ddee_ff00u64.to_ne_bytes());
        assert_eq!(buf[16..24], 7u64.to_ne_bytes());
        assert_eq!(buf[24..32], 3u64.to_ne_bytes());
        assert_eq!((buf[32], buf[33]), (LOG_WARN, 3));
        assert_eq!(buf[34..36], 8u16.to_ne_bytes());
        assert_eq!(buf[36..40], [0; 4]);
        assert_eq!(&buf[40..43], b"abc");
        assert_eq!(&buf[43..51], "hello é".as_bytes());
        assert_eq!(buf[51..56], [0; 5]);
        // Past the record, `out` is untouched.
        assert_eq!(buf[56..], [0xee; 8]);
        assert_eq!(LogRecord::parse(&buf), Some((record, 56)));
        assert_eq!(LogRecord::default().to_bytes(), [0; 40]);
        // Too long a tag or text, or too short a buffer, writes nothing.
        let long_tag = [b't'; LOG_TAG_MAX + 1];
        let long_tag = core::str::from_utf8(&long_tag).unwrap();
        let long_text = [b'x'; LOG_TEXT_MAX + 1];
        let long_text = core::str::from_utf8(&long_text).unwrap();
        let mut out = [0u8; 1024];
        assert_eq!(
            LogRecordView {
                tag: long_tag,
                ..record
            }
            .encode(&mut out),
            None
        );
        assert_eq!(
            LogRecordView {
                text: long_text,
                ..record
            }
            .encode(&mut out),
            None
        );
        assert_eq!(record.encode(&mut out[..55]), None);
        assert_eq!(out, [0; 1024]);
    }

    /// Two records, back to back, and the size of the first.
    fn two_records(buf: &mut [u8; 1024]) -> (LogRecordView<'static>, usize, usize) {
        let first = LogRecordView {
            seq: 41,
            time_ns: 5,
            pid: 0,
            app: 0,
            level: LOG_OK,
            tag: "heap",
            text: "16 MiB",
        };
        let second = LogRecordView {
            seq: 42,
            time_ns: 6,
            pid: 9,
            app: 2,
            level: LOG_ERROR,
            tag: "a-very-long-process-name-32bytes",
            text: "z",
        };
        let a = first.encode(buf).unwrap();
        let b = second.encode(&mut buf[a..]).unwrap();
        (first, a, a + b)
    }

    #[test]
    fn log_record_parse_rejects_truncation() {
        let mut buf = [0u8; 1024];
        let (first, size, total) = two_records(&mut buf);
        // Every prefix parses the whole first record or nothing, never a short one.
        for len in 0..=total {
            let parsed = LogRecord::parse(&buf[..len]);
            if len < size {
                assert_eq!(parsed, None, "prefix of {len} bytes");
            } else {
                assert_eq!(parsed, Some((first, size)), "prefix of {len} bytes");
            }
        }
        // The second follows the first.
        let (second, rest) = LogRecord::parse(&buf[size..total]).unwrap();
        assert_eq!(
            (second.seq, second.level, second.text),
            (42, LOG_ERROR, "z")
        );
        assert_eq!(size + rest, total);
        // A tag or text longer than allowed, or not UTF-8, is no record.
        let mut bad = buf;
        bad[33] = LOG_TAG_MAX as u8 + 1;
        assert_eq!(LogRecord::parse(&bad), None);
        let mut bad = buf;
        bad[34..36].copy_from_slice(&(LOG_TEXT_MAX as u16 + 1).to_ne_bytes());
        assert_eq!(LogRecord::parse(&bad), None);
        let mut bad = buf;
        bad[40] = 0xff;
        assert_eq!(LogRecord::parse(&bad), None);
        let mut bad = buf;
        bad[44] = 0xc3;
        assert_eq!(LogRecord::parse(&bad), None);
    }

    /// xorshift64*: deterministic, so a failure reproduces.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    /// Checks what `LogRecord::parse` made of `bytes`: nothing, or a record that fits in them
    /// and keeps every limit.
    fn parse_holds(bytes: &[u8]) {
        if let Some((record, size)) = LogRecord::parse(bytes) {
            assert!(size <= bytes.len() && size == record.size() && size % 8 == 0);
            assert!(record.tag.len() <= LOG_TAG_MAX && record.text.len() <= LOG_TEXT_MAX);
            assert!(size <= LOG_RECORD_MAX);
        }
    }

    #[test]
    fn log_record_parse_survives_hostile_input() {
        // Records cross processes (phase 7c's log service), so parse must take any bytes: never
        // panic, never read past them, never return a record breaking a limit.
        let mut rng = Rng(0x5eed_1065);
        // Header-only and oversized lengths, in a buffer long enough for any of them.
        let mut big = [0u8; 2 * LOG_RECORD_MAX];
        for (tag_len, text_len) in [
            (LOG_TAG_MAX + 1, 0),
            (255, 0),
            (0, LOG_TEXT_MAX + 1),
            (0, u16::MAX as usize),
            (LOG_TAG_MAX, LOG_TEXT_MAX),
        ] {
            big[33] = tag_len as u8;
            big[34..36].copy_from_slice(&(text_len as u16).to_ne_bytes());
            let parsed = LogRecord::parse(&big);
            let fits = tag_len <= LOG_TAG_MAX && text_len <= LOG_TEXT_MAX;
            assert_eq!(parsed.is_some(), fits, "{tag_len} + {text_len}");
            for len in 0..LOG_RECORD_HEADER + 1 {
                parse_holds(&big[..len]);
            }
        }
        // 10 000 random buffers, and 10 000 valid pairs of records with random bytes changed
        // and random cuts.
        let mut good = [0u8; 1024];
        let (_, _, total) = two_records(&mut good);
        for _ in 0..10_000 {
            let len = rng.below(2 * LOG_RECORD_MAX);
            let mut junk = [0u8; 2 * LOG_RECORD_MAX];
            for b in &mut junk[..len] {
                *b = rng.next() as u8;
            }
            // Lengths within the limits half the time, so the body checks are reached too.
            if len >= LOG_RECORD_HEADER && rng.below(2) == 0 {
                junk[33] = rng.below(LOG_TAG_MAX + 1) as u8;
                let text_len = rng.below(LOG_TEXT_MAX + 1) as u16;
                junk[34..36].copy_from_slice(&text_len.to_ne_bytes());
            }
            parse_holds(&junk[..len]);

            let mut bent = good;
            for _ in 0..1 + rng.below(4) {
                bent[rng.below(total)] = rng.next() as u8;
            }
            let cut = rng.below(total + 1);
            let mut rest = &bent[..cut];
            while let Some((_, size)) = LogRecord::parse(rest) {
                parse_holds(rest);
                rest = &rest[size..];
            }
        }
    }

    #[test]
    fn process_names_refuse_controls_and_bidi() {
        for name in [
            "init",
            "nsd",
            "a-very-long-process-name-32bytes",
            "é✓ ok",
            "a\\b",
            "",
        ] {
            assert!(process_name_ok(name), "{name:?}");
        }
        for name in [
            "x\nkmain fake",
            "\0",
            "\r",
            "\t",
            "\u{1b}[2J",
            "\u{1f}",
            "\u{7f}",
            "\u{80}",
            "\u{85}",
            "\u{9b}31m",
            "\u{9f}",
            "\u{202a}",
            "ab\u{202e}cd",
            "\u{2066}",
            "\u{2069}",
        ] {
            assert!(!process_name_ok(name), "{name:?}");
        }
        // The neighbours of each refused range are allowed.
        for c in [
            '\u{20}', '\u{7e}', '\u{a0}', '\u{2029}', '\u{202f}', '\u{2065}', '\u{206a}',
        ] {
            assert!(process_name_ok(c.encode_utf8(&mut [0; 4])), "{c:?}");
        }
    }

    #[test]
    fn stamp_and_msg_info_layout_is_stable() {
        use core::mem::{align_of, offset_of, size_of};
        // 92 bytes of fields, padded to 96 (ruling R12).
        assert_eq!((size_of::<Stamp>(), align_of::<Stamp>()), (96, 8));
        assert_eq!((size_of::<MsgInfo>(), align_of::<MsgInfo>()), (104, 8));
        assert_eq!(
            (
                offset_of!(Stamp, pid),
                offset_of!(Stamp, app),
                offset_of!(Stamp, uid),
                offset_of!(Stamp, gid),
                offset_of!(Stamp, ngroups),
                offset_of!(Stamp, groups)
            ),
            (0, 8, 16, 20, 24, 28)
        );
        assert_eq!(
            (
                offset_of!(MsgInfo, stamp),
                offset_of!(MsgInfo, bytes),
                offset_of!(MsgInfo, handles)
            ),
            (0, 96, 100)
        );
    }

    #[test]
    fn msg_info_bytes_have_zero_padding() {
        let mut groups = [0u32; MAX_GROUPS];
        for (i, g) in groups.iter_mut().enumerate() {
            *g = 0x0101_0101 * (i as u32 + 1);
        }
        let info = MsgInfo {
            stamp: Stamp {
                pid: 0x1122_3344_5566_7788,
                app: 0x99aa_bbcc_ddee_ff00,
                uid: 0xaaaa_aaaa,
                gid: 0xbbbb_bbbb,
                ngroups: 16,
                groups,
            },
            bytes: 0xcccc_cccc,
            handles: 0xdddd_dddd,
        };
        let bytes = info.to_bytes();
        // The padding at the end of the stamp is zero.
        assert_eq!(bytes[92..96], [0; 4]);
        // Every field round-trips through the image.
        // SAFETY: `bytes` is a fully initialised image of a `MsgInfo`, which is plain data.
        let back: MsgInfo = unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast()) };
        assert_eq!(back, info);
        assert_eq!(MsgInfo::default().to_bytes(), [0; 104]);
    }

    #[test]
    fn handle_encoding_is_stable() {
        // The initial handles of a process are Handle(1), Handle(2), ...
        assert_eq!(Handle::new(0, 0), Some(Handle(1)));
        assert_eq!(Handle::new(1, 0), Some(Handle(2)));
        assert_eq!(Handle::new(0, 1), Some(Handle(0x1_0001)));
        let h = Handle::new(37, 1234).unwrap();
        assert_eq!((h.slot(), h.generation()), (Some(37), 1234));
        assert_eq!(Handle::new(HANDLE_TABLE_MAX as u32, 0), None);
        assert_eq!(Handle::new(0, Handle::GENERATION_MAX + 1), None);
        // Values with no slot: zero, and low bits above 4096.
        for bad in [0, 0x1001, 0x1_0000, 0xffff, 0x2_1001, 0xffff_ffff_ffff_0000] {
            assert_eq!(Handle(bad).slot(), None, "{bad:#x}");
        }
        assert_eq!(
            (Handle::SLOT_BITS, Handle::GENERATION_BITS),
            (16, 47),
            "slot + 1 in the low 16 bits, the generation in the next 47"
        );
        assert_eq!(Handle::GENERATION_MAX, (1 << 47) - 1);
        assert_eq!(
            Handle::new(4095, Handle::GENERATION_MAX).unwrap().0,
            0x7FFF_FFFF_FFFF_1000
        );
    }

    #[test]
    fn largest_handle_value_is_non_negative() {
        // Review Focus 1: a system call returns a handle value in RAX, where a negative value
        // is an error. Bit 63 of a handle value is never set, so even the largest one reads
        // as a non-negative `i64`, and so as a value, never as an error.
        let h = Handle::new(4095, Handle::GENERATION_MAX).unwrap();
        assert_eq!(h.0 >> 63, 0);
        assert!((h.0 as i64) > 0);
        for slot in [0, 4095] {
            for generation in [0, 1, Handle::GENERATION_MAX] {
                let h = Handle::new(slot, generation).unwrap();
                assert!((h.0 as i64) > 0, "{h:?}");
            }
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
        let mut seen = [0u64; 12];
        let mut n = 0;
        for slot in [0, 4094, 4095] {
            for generation in [0, 1, 1 << 19, Handle::GENERATION_MAX] {
                let h = Handle::new(slot, generation).unwrap();
                assert_eq!((h.slot(), h.generation()), (Some(slot), generation));
                assert!(!seen[..n].contains(&h.0));
                seen[n] = h.0;
                n += 1;
            }
        }
    }

    #[test]
    fn job_limits_layout_is_stable() {
        use core::mem::offset_of;
        assert_eq!(core::mem::size_of::<JobLimits>(), 56);
        assert_eq!(core::mem::align_of::<JobLimits>(), 8);
        assert_eq!(
            (
                offset_of!(JobLimits, kernel_bytes),
                offset_of!(JobLimits, frames),
                offset_of!(JobLimits, processes),
                offset_of!(JobLimits, threads),
                offset_of!(JobLimits, max_priority),
                offset_of!(JobLimits, reserve_kernel_bytes),
                offset_of!(JobLimits, reserve_frames)
            ),
            (0, 8, 16, 24, 32, 40, 48)
        );
        let JobLimits {
            kernel_bytes,
            frames,
            processes,
            threads,
            max_priority,
            reserve_kernel_bytes,
            reserve_frames,
        } = JobLimits::UNLIMITED;
        assert_eq!(
            (kernel_bytes, frames, processes, threads, max_priority),
            (u64::MAX, u64::MAX, u64::MAX, u64::MAX, u64::MAX)
        );
        assert_eq!((reserve_kernel_bytes, reserve_frames), (0, 0), "no reserve");
        assert_eq!(
            JobLimits::default(),
            JobLimits {
                kernel_bytes: 0,
                frames: 0,
                processes: 0,
                threads: 0,
                max_priority: 0,
                reserve_kernel_bytes: 0,
                reserve_frames: 0,
            }
        );
        let limits = JobLimits {
            kernel_bytes: 0x1111_2222_3333_4444,
            frames: 5,
            processes: u64::MAX - 1,
            threads: 3,
            max_priority: 20,
            reserve_kernel_bytes: 0x5555_6666,
            reserve_frames: 4,
        };
        // SAFETY: `JobLimits` is seven `u64`s, without padding.
        let bytes: [u8; 56] = unsafe { core::mem::transmute(limits) };
        assert_eq!(JobLimits::from_bytes(&bytes), limits);
        // `to_bytes` writes the same image, which reads back as the value (ruling R12).
        assert_eq!(limits.to_bytes(), bytes);
        assert_eq!(JobLimits::from_bytes(&limits.to_bytes()), limits);
        assert_eq!(JobLimits::default().to_bytes(), [0; 56]);
    }

    #[test]
    fn process_status_layout_is_stable() {
        use core::mem::offset_of;
        assert_eq!(core::mem::size_of::<ProcessStatus>(), 24);
        assert_eq!(core::mem::align_of::<ProcessStatus>(), 8);
        assert_eq!(
            (
                offset_of!(ProcessStatus, state),
                offset_of!(ProcessStatus, code),
                offset_of!(ProcessStatus, vector)
            ),
            (0, 8, 16)
        );
        assert_eq!(
            (STATUS_RUNNING, STATUS_EXITED, STATUS_KILLED, KILL_BY_MANAGE),
            (0, 1, 2, 0xFFFF_FFFF)
        );
    }

    #[test]
    fn process_status_bytes_have_zero_padding() {
        // 16 bytes of fields, padded to 24 (ruling R12).
        let status = ProcessStatus {
            state: 0xaaaa_aaaa,
            code: -2,
            vector: 0xbbbb_bbbb,
        };
        let bytes = status.to_bytes();
        assert_eq!(bytes[4..8], [0; 4], "padding after state");
        assert_eq!(bytes[20..24], [0; 4], "tail padding");
        // SAFETY: `bytes` is a fully initialised image of a `ProcessStatus`, which is plain
        // data.
        let back: ProcessStatus = unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast()) };
        assert_eq!(back, status);
        assert_eq!(ProcessStatus::default().to_bytes(), [0; 24]);
    }

    #[test]
    fn interp_path_is_the_one_path() {
        assert_eq!(INTERP_PATH, "/sys/lib/ld-musl-x86_64.so.1");
    }

    #[test]
    fn spawn_args_layout_is_stable() {
        use core::mem::{align_of, offset_of, size_of};
        assert_eq!((size_of::<SpawnArgs>(), align_of::<SpawnArgs>()), (120, 8));
        assert_eq!(
            [
                offset_of!(SpawnArgs, job),
                offset_of!(SpawnArgs, elf_vmo),
                offset_of!(SpawnArgs, handles),
                offset_of!(SpawnArgs, nhandles),
                offset_of!(SpawnArgs, names),
                offset_of!(SpawnArgs, names_len),
                offset_of!(SpawnArgs, identity),
                offset_of!(SpawnArgs, name),
                offset_of!(SpawnArgs, name_len),
                offset_of!(SpawnArgs, out_process),
                offset_of!(SpawnArgs, startup),
                offset_of!(SpawnArgs, startup_len),
                offset_of!(SpawnArgs, interp_vmo),
                offset_of!(SpawnArgs, cmdline),
                offset_of!(SpawnArgs, cmdline_len),
            ],
            [0, 8, 16, 24, 32, 40, 48, 56, 64, 72, 80, 88, 96, 104, 112]
        );
        assert_eq!(SPAWN_CMDLINE_MAX, 256);
        assert_eq!(
            (size_of::<SpawnIdentity>(), align_of::<SpawnIdentity>()),
            (88, 8)
        );
        assert_eq!(
            (
                offset_of!(SpawnIdentity, authority),
                offset_of!(SpawnIdentity, uid),
                offset_of!(SpawnIdentity, gid),
                offset_of!(SpawnIdentity, ngroups),
                offset_of!(SpawnIdentity, groups)
            ),
            (0, 8, 12, 16, 20)
        );
    }

    #[test]
    fn spawn_args_round_trip_through_their_image() {
        let args = SpawnArgs {
            job: 0x1111_1111_1111_1111,
            elf_vmo: 0x2222_2222_2222_2222,
            handles: 0x3333_3333_3333_3330 as *const u64,
            nhandles: 0x4444_4444,
            names: 0x5555_5555_5555_5555 as *const u8,
            names_len: 0x6666_6666,
            identity: 0x7777_7777_7777_7770 as *const SpawnIdentity,
            name: 0x8888_8888_8888_8888 as *const u8,
            name_len: 0x9999_9999,
            out_process: 0xaaaa_aaaa_aaaa_aaa0 as *mut u64,
            startup: 0xbbbb_bbbb_bbbb_bbbb as *const u8,
            startup_len: 0xcccc_cccc,
            interp_vmo: 0xdddd_dddd_dddd_dddd,
            cmdline: 0xeeee_eeee_eeee_eeee as *const u8,
            cmdline_len: 0xffff_fff0,
        };
        // The image user space would pass: each field stored where the compiler places it,
        // the padding left zero.
        let mut bytes = [0u8; 120];
        let p = bytes.as_mut_ptr().cast::<SpawnArgs>();
        // SAFETY: `bytes` has room for a `SpawnArgs`; each write stores one field at its offset
        // inside it, unaligned.
        unsafe {
            (&raw mut (*p).job).write_unaligned(args.job);
            (&raw mut (*p).elf_vmo).write_unaligned(args.elf_vmo);
            (&raw mut (*p).handles).write_unaligned(args.handles);
            (&raw mut (*p).nhandles).write_unaligned(args.nhandles);
            (&raw mut (*p).names).write_unaligned(args.names);
            (&raw mut (*p).names_len).write_unaligned(args.names_len);
            (&raw mut (*p).identity).write_unaligned(args.identity);
            (&raw mut (*p).name).write_unaligned(args.name);
            (&raw mut (*p).name_len).write_unaligned(args.name_len);
            (&raw mut (*p).out_process).write_unaligned(args.out_process);
            (&raw mut (*p).startup).write_unaligned(args.startup);
            (&raw mut (*p).startup_len).write_unaligned(args.startup_len);
            (&raw mut (*p).interp_vmo).write_unaligned(args.interp_vmo);
            (&raw mut (*p).cmdline).write_unaligned(args.cmdline);
            (&raw mut (*p).cmdline_len).write_unaligned(args.cmdline_len);
        }
        let back = SpawnArgs::from_bytes(&bytes);
        assert_eq!(
            (back.cmdline, back.cmdline_len),
            (args.cmdline, args.cmdline_len)
        );
        assert_eq!(
            (
                back.job,
                back.elf_vmo,
                back.nhandles,
                back.names_len,
                back.name_len,
                back.startup_len,
                back.interp_vmo
            ),
            (
                args.job,
                args.elf_vmo,
                args.nhandles,
                args.names_len,
                args.name_len,
                args.startup_len,
                args.interp_vmo
            )
        );
        assert_eq!(
            (
                back.handles,
                back.names,
                back.identity,
                back.name,
                back.out_process,
                back.startup
            ),
            (
                args.handles,
                args.names,
                args.identity,
                args.name,
                args.out_process,
                args.startup
            )
        );
        let mut groups = [0u32; MAX_GROUPS];
        for (i, g) in groups.iter_mut().enumerate() {
            *g = 100 + i as u32;
        }
        let identity = SpawnIdentity {
            authority: 0x1122_3344_5566_7788,
            uid: 1000,
            gid: 100,
            ngroups: 16,
            groups,
        };
        // As above: each field at its offset, the tail padding left as garbage, which
        // `from_bytes` ignores.
        let mut bytes = [0xeeu8; 88];
        let p = bytes.as_mut_ptr().cast::<SpawnIdentity>();
        // SAFETY: `bytes` has room for a `SpawnIdentity`; each write stores one field at its
        // offset inside it, unaligned.
        unsafe {
            (&raw mut (*p).authority).write_unaligned(identity.authority);
            (&raw mut (*p).uid).write_unaligned(identity.uid);
            (&raw mut (*p).gid).write_unaligned(identity.gid);
            (&raw mut (*p).ngroups).write_unaligned(identity.ngroups);
            (&raw mut (*p).groups).write_unaligned(identity.groups);
        }
        assert_eq!(SpawnIdentity::from_bytes(&bytes), identity);
    }

    #[test]
    fn stream_numbers_are_stable() {
        assert_eq!(
            (SYS_STREAM_CREATE, SYS_STREAM_WRITE, SYS_STREAM_READ),
            (66, 67, 68)
        );
        // Phase 11 M5: `stream_read` that leaves the bytes.
        assert_eq!(SYS_STREAM_PEEK, 83);
        assert_eq!(STREAM_CAPACITY, 65_536);
        assert_eq!(
            STREAM_RIGHTS,
            rights::READ | rights::WRITE | rights::WAIT | rights::DUPLICATE | rights::TRANSFER
        );
        // The signals a stream end asserts are the channel's.
        assert_eq!((SIG_READABLE, SIG_WRITABLE, SIG_PEER_CLOSED), (1, 2, 4));
        // Phase 11 M2: one-way streams and `stream_info`.
        assert_eq!((STREAM_ONE_WAY, SYS_STREAM_INFO), (1, 81));
        assert_eq!(
            STREAM_WRITE_END_RIGHTS,
            rights::WRITE | rights::WAIT | rights::DUPLICATE | rights::TRANSFER
        );
        assert_eq!(
            STREAM_READ_END_RIGHTS,
            rights::READ | rights::WAIT | rights::DUPLICATE | rights::TRANSFER
        );
        assert_eq!(core::mem::size_of::<StreamInfo>(), 24);
        assert_eq!(core::mem::align_of::<StreamInfo>(), 8);
        assert_eq!(core::mem::offset_of!(StreamInfo, end), 8);
        assert_eq!(core::mem::offset_of!(StreamInfo, reserved), 20);
        let info = StreamInfo {
            id: 0x0102_0304_0506_0708,
            end: 1,
            flags: 1,
            rights: 0x13,
            reserved: 0,
        };
        assert_eq!(StreamInfo::from_bytes(&info.to_bytes()), info);
    }

    #[test]
    fn handle_info_numbers_are_stable() {
        // Phase 11 M2: `handle_info`, its layout and its kind codes.
        assert_eq!(SYS_HANDLE_INFO, 82);
        assert_eq!(
            [
                HANDLE_KIND_DEBUG_LOG,
                HANDLE_KIND_CHANNEL,
                HANDLE_KIND_PORT,
                HANDLE_KIND_TIMER,
                HANDLE_KIND_IRQ,
                HANDLE_KIND_IOPORTS,
                HANDLE_KIND_DMA,
                HANDLE_KIND_MEMORY,
                HANDLE_KIND_QUOTA,
                HANDLE_KIND_JOB,
                HANDLE_KIND_PROCESS,
                HANDLE_KIND_THREAD,
                HANDLE_KIND_IDENTITY_AUTHORITY,
                HANDLE_KIND_HARDWARE_AUTHORITY,
                HANDLE_KIND_CODE_AUTHORITY,
                HANDLE_KIND_POWER_AUTHORITY,
                HANDLE_KIND_DEBUG_AUTHORITY,
                HANDLE_KIND_LOG_SOURCE,
                HANDLE_KIND_LOG_READER,
                HANDLE_KIND_FRAMEBUFFER,
                HANDLE_KIND_STREAM,
                HANDLE_KIND_SUSPEND_TOKEN,
                HANDLE_KIND_CLOCK_AUTHORITY,
            ],
            core::array::from_fn(|i| i as u32 + 1)
        );
        assert_eq!(core::mem::size_of::<HandleInfo>(), 24);
        assert_eq!(core::mem::align_of::<HandleInfo>(), 8);
        assert_eq!(core::mem::offset_of!(HandleInfo, rights), 4);
        assert_eq!(core::mem::offset_of!(HandleInfo, id), 8);
        assert_eq!(core::mem::offset_of!(HandleInfo, peer), 16);
        let info = HandleInfo {
            kind: HANDLE_KIND_CHANNEL,
            rights: 0x4b,
            id: 0x0102_0304_0506_0708,
            peer: 0x1112_1314_1516_1718,
        };
        assert_eq!(HandleInfo::from_bytes(&info.to_bytes()), info);
    }

    #[test]
    fn job_suspend_numbers_are_stable() {
        assert_eq!(SYS_JOB_SUSPEND, 69);
        assert_eq!(SUSPEND_TOKEN_RIGHTS, rights::DUPLICATE | rights::TRANSFER);
        assert_eq!((rights::DUPLICATE, rights::TRANSFER), (1 << 4, 1 << 5));
    }

    /// Phase 7.6 (ruling 76-D21): `process_info`'s number and its image, which the kernel
    /// writes whole: eight-byte fields first, then the four-byte ones, then the two texts, so
    /// that it has no padding at all.
    #[test]
    fn process_info_layout_is_stable() {
        use core::mem::{align_of, offset_of, size_of};
        assert_eq!(SYS_PROCESS_INFO, 78);
        assert_eq!(
            (size_of::<ProcessInfo>(), align_of::<ProcessInfo>()),
            (344, 8)
        );
        assert_eq!(
            [
                offset_of!(ProcessInfo, pid),
                offset_of!(ProcessInfo, app),
                offset_of!(ProcessInfo, cpu_ns),
                offset_of!(ProcessInfo, resident_pages),
                offset_of!(ProcessInfo, uid),
                offset_of!(ProcessInfo, gid),
                offset_of!(ProcessInfo, state),
                offset_of!(ProcessInfo, threads),
                offset_of!(ProcessInfo, name_len),
                offset_of!(ProcessInfo, cmdline_len),
                offset_of!(ProcessInfo, name),
                offset_of!(ProcessInfo, cmdline),
            ],
            [0, 8, 16, 24, 32, 36, 40, 44, 48, 52, 56, 88]
        );
        assert_eq!(
            (PROCESS_RUNNING, PROCESS_SUSPENDED, PROCESS_ENDED),
            (0, 1, 2)
        );
        let mut info = ProcessInfo::EMPTY;
        info.pid = 0x1111_2222_3333_4444;
        info.app = 7;
        info.cpu_ns = 1_500_000_000;
        info.resident_pages = 42;
        info.uid = 1000;
        info.gid = 100;
        info.state = PROCESS_SUSPENDED;
        info.threads = 3;
        info.name_len = 4;
        info.name[..4].copy_from_slice(b"fude");
        info.cmdline_len = 9;
        info.cmdline[..9].copy_from_slice(b"fude -c x");
        // The image reads back as the value, and is the value's bytes: no padding to fill.
        let bytes = info.to_bytes();
        assert_eq!(ProcessInfo::from_bytes(&bytes), info);
        // SAFETY: `ProcessInfo` is plain data without padding; `bytes` is a full image.
        let back: ProcessInfo = unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast()) };
        assert_eq!(back, info);
        assert_eq!(
            (info.name(), info.cmdline()),
            (&b"fude"[..], &b"fude -c x"[..])
        );
        // Lengths past the arrays read as the whole array, never past it.
        info.name_len = 99;
        info.cmdline_len = u32::MAX;
        assert_eq!((info.name().len(), info.cmdline().len()), (32, 256));
        assert_eq!(ProcessInfo::EMPTY.to_bytes(), [0; 344]);
    }

    /// Phase 7.6 (ruling 76-D20, m1): `READ` on a job lists and describes it, and every job
    /// handle the kernel makes holds it; `MANAGE` is no longer what lists. The `session` and
    /// `process_list` handles hold `READ` and the rights to hand them on, nothing that acts.
    #[test]
    fn job_rights_hold_read() {
        assert_eq!(JOB_RIGHTS & rights::READ, rights::READ);
        assert_eq!(APP_JOB_RIGHTS & rights::READ, rights::READ);
        assert_eq!(
            SESSION_RIGHTS,
            rights::READ | rights::DUPLICATE | rights::TRANSFER
        );
        assert_eq!(PROCESS_LIST_RIGHTS, rights::READ | rights::TRANSFER);
        let acting = rights::MANAGE | rights::SPAWN | rights::INSPECT | rights::APP;
        assert_eq!((SESSION_RIGHTS | PROCESS_LIST_RIGHTS) & acting, 0);
        // Both are narrower than what they are duplicated from (H2: rights only shrink).
        assert_eq!(SESSION_RIGHTS & !JOB_RIGHTS, 0);
        assert_eq!(PROCESS_LIST_RIGHTS & !APP_JOB_RIGHTS, 0);
    }

    /// Review Focus 5: a command line is the arguments joined by one space, cut on a character
    /// boundary with `…` last when they do not fit in 256 bytes; what `process_name_ok`
    /// refuses never reaches the kernel (it would refuse the start).
    #[test]
    fn cmdline_cut_on_a_char_boundary() {
        let mut out = [0u8; SPAWN_CMDLINE_MAX];
        // 200 `é`s (two bytes each), built without an allocator.
        let mut bytes = [0u8; 400];
        for pair in bytes.as_chunks_mut::<2>().0 {
            pair.copy_from_slice("é".as_bytes());
        }
        let accents = core::str::from_utf8(&bytes).expect("valid UTF-8");
        for long in [["echo", accents], ["e", accents], ["ab", accents]] {
            out.fill(0xa5);
            let n = cmdline_of(&long, &mut out);
            assert!(n <= SPAWN_CMDLINE_MAX, "{n}");
            let text = core::str::from_utf8(&out[..n]).expect("valid UTF-8");
            assert!(text.ends_with('…'), "{text}");
            assert!(text.starts_with(long[0]) && process_name_ok(text));
            // As much as fits: one more `é` before the ellipsis would not.
            assert!(n - '…'.len_utf8() + 'é'.len_utf8() > SPAWN_CMDLINE_MAX - '…'.len_utf8());
        }
        // A short line is the arguments as they are.
        let n = cmdline_of(&["ls", "-l", "/tmp/a b"], &mut out);
        assert_eq!(&out[..n], b"ls -l /tmp/a b");
        // Exactly 256 bytes is not cut; 257 is.
        let xs = [b'x'; SPAWN_CMDLINE_MAX];
        let fits = core::str::from_utf8(&xs[..SPAWN_CMDLINE_MAX - 3]).expect("ASCII");
        let n = cmdline_of(&["ab", fits], &mut out);
        assert_eq!((n, out[n - 1]), (SPAWN_CMDLINE_MAX, b'x'));
        let over = core::str::from_utf8(&xs[..SPAWN_CMDLINE_MAX - 2]).expect("ASCII");
        let n = cmdline_of(&["ab", over], &mut out);
        let text = core::str::from_utf8(&out[..n]).expect("valid UTF-8");
        assert!(n <= SPAWN_CMDLINE_MAX && text.ends_with('…'), "{n}");
        // Controls and bidi overrides become `?`: the kernel takes what comes out.
        let n = cmdline_of(&["printf", "a\nb\x1b[31m\u{202e}"], &mut out);
        assert_eq!(&out[..n], "printf a?b?[31m?".as_bytes());
        // No arguments: nothing.
        assert_eq!(cmdline_of(&[], &mut out), 0);
    }

    #[test]
    fn random_numbers_are_stable() {
        assert_eq!(SYS_RANDOM_GET, 70);
        assert_eq!(RANDOM_GET_MAX, 256);
    }

    #[test]
    fn stack_give_back_keeps_the_margin() {
        use layout::stack_give_back;
        const PAGE: u64 = 4096;
        let (low, top) = (0x7000_0000, 0x7000_0000 + 256 * PAGE);
        // The stack from its lowest address up to the stack pointer less the margin.
        let sp = low + 100 * PAGE;
        assert_eq!(
            stack_give_back(low, top, sp, 4 * PAGE),
            Ok(Some((low, 96 * PAGE)))
        );
        // Rounded down to a page: a stack pointer inside a page keeps that page too.
        assert_eq!(
            stack_give_back(low, top, sp + 8, 4 * PAGE),
            Ok(Some((low, 96 * PAGE)))
        );
        assert_eq!(
            stack_give_back(low, top, sp - 8, 4 * PAGE),
            Ok(Some((low, 95 * PAGE)))
        );
        // A margin that is no whole number of pages keeps the page it ends in.
        assert_eq!(
            stack_give_back(low, top, sp, PAGE + 1),
            Ok(Some((low, 98 * PAGE)))
        );
        // The whole stack but the margin, from its very top.
        assert_eq!(
            stack_give_back(low, top, top, PAGE),
            Ok(Some((low, 255 * PAGE)))
        );
    }

    #[test]
    fn stack_give_back_of_nothing_is_ok() {
        use layout::stack_give_back;
        const PAGE: u64 = 4096;
        let (low, top) = (0x7000_0000, 0x7000_0000 + 16 * PAGE);
        // Within the margin of the stack's end: nothing to give, and no error.
        assert_eq!(
            stack_give_back(low, top, low + 4 * PAGE, 4 * PAGE),
            Ok(None)
        );
        assert_eq!(stack_give_back(low, top, low + PAGE, 4 * PAGE), Ok(None));
        assert_eq!(stack_give_back(low, top, low + 8, PAGE), Ok(None));
        // A margin larger than the address itself does not wrap around.
        assert_eq!(
            stack_give_back(PAGE, 16 * PAGE, 2 * PAGE, u64::MAX),
            Ok(None)
        );
        // One page above the margin: that page.
        assert_eq!(
            stack_give_back(low, top, low + 5 * PAGE, 4 * PAGE),
            Ok(Some((low, PAGE)))
        );
    }

    #[test]
    fn stack_give_back_refusals() {
        use layout::stack_give_back;
        const PAGE: u64 = 4096;
        let (low, top) = (0x7000_0000, 0x7000_0000 + 16 * PAGE);
        let sp = low + 8 * PAGE;
        // A margin under a page.
        assert_eq!(stack_give_back(low, top, sp, 0), Err(Error::Invalid));
        assert_eq!(stack_give_back(low, top, sp, PAGE - 1), Err(Error::Invalid));
        // A stack pointer that is not on the stack: below it, at its lowest address (a full
        // stack has no room for a frame), above its top.
        assert_eq!(
            stack_give_back(low, top, low - 8, PAGE),
            Err(Error::Invalid)
        );
        assert_eq!(stack_give_back(low, top, low, PAGE), Err(Error::Invalid));
        assert_eq!(
            stack_give_back(low, top, top + 8, PAGE),
            Err(Error::Invalid)
        );
        // A stack that does not start at a page.
        assert_eq!(stack_give_back(low + 8, top, sp, PAGE), Err(Error::Invalid));
    }

    #[test]
    fn on_touch_numbers_are_stable() {
        assert_eq!(SYS_VMO_CREATE_ON_TOUCH, 71);
        assert_eq!(SYS_VM_GIVE_BACK, 72);
        // Never TRANSFER (it never leaves its process), never EXECUTE.
        assert_eq!(
            VMO_ON_TOUCH_RIGHTS,
            rights::READ | rights::WRITE | rights::MAP | rights::DUPLICATE
        );
        assert_eq!(
            VMO_ON_TOUCH_RIGHTS & (rights::TRANSFER | rights::EXECUTE),
            0
        );
        assert_eq!(layout::STACK_MIN, 64 * 1024);
        assert_eq!(layout::STACK_DEFAULT, 8 * 1024 * 1024);
        assert_eq!(layout::STACK_MAX, 256 * 1024 * 1024);
        assert_eq!(layout::ON_TOUCH_MAX, 272 * 1024 * 1024);
    }

    /// Phase 7.7: the slice call's number, and what a slice's handle can ever hold (never
    /// `WRITE`).
    #[test]
    fn slice_numbers_are_stable() {
        assert_eq!(SYS_VMO_SLICE, 73);
        assert_eq!(
            VMO_SLICE_RIGHTS,
            rights::READ | rights::MAP | rights::EXECUTE | rights::DUPLICATE | rights::TRANSFER
        );
        assert_eq!(VMO_SLICE_RIGHTS & rights::WRITE, 0);
        assert_eq!(VMO_FROZEN_RIGHTS, VMO_SLICE_RIGHTS);
    }

    /// Phase 7.8: the freeze call's number, and the rights of what it returns and of the
    /// handle it needs.
    #[test]
    fn freeze_numbers_are_stable() {
        assert_eq!(SYS_VMO_FREEZE, 77);
        assert_eq!(rights::CODE, 1 << 13);
        assert_eq!(
            CODE_AUTHORITY_RIGHTS,
            rights::CODE | rights::DUPLICATE | rights::TRANSFER
        );
        assert_eq!(
            VMO_FROZEN_RIGHTS,
            rights::READ | rights::MAP | rights::EXECUTE | rights::DUPLICATE | rights::TRANSFER
        );
    }

    /// `rights::ALL` holds every right, `CODE` too, and nothing past it
    /// (`rights_bits_are_stable` checks each bit's place).
    #[test]
    fn rights_all_holds_code() {
        assert_eq!(rights::ALL & rights::CODE, rights::CODE);
        assert_eq!(rights::ALL >> 16, 0);
        assert_eq!(rights::ALL.count_ones(), 16);
    }

    /// The shutdown phase: `POWER` and the power authority's rights, which
    /// are `POWER` alone (no `DUPLICATE`, no `TRANSFER`: init cannot pass it on), and the
    /// `system_power` call's number and operations.
    #[test]
    fn power_right_and_all() {
        assert_eq!(rights::POWER, 1 << 14);
        assert_eq!(rights::ALL & rights::POWER, rights::POWER);
        assert_eq!(POWER_AUTHORITY_RIGHTS, rights::POWER);
        assert_eq!(SYS_SYSTEM_POWER, 79);
        assert_eq!((POWER_OFF, RESTART), (1, 2));
    }

    /// Phase 12 part A: the wall clock's two calls, the right to set it (the newest right), the
    /// clock authority's kind and its rights: `DUPLICATE` and `TRANSFER` too, unlike the power
    /// authority's, as init hands it on to the one service that sets the clock.
    #[test]
    fn wall_clock_numbers_are_stable() {
        assert_eq!((SYS_WALL_CLOCK_GET, SYS_WALL_CLOCK_SET), (84, 85));
        assert_eq!(rights::SET_CLOCK, 1 << 15);
        assert_eq!(rights::ALL, (1 << 16) - 1);
        assert_eq!(HANDLE_KIND_CLOCK_AUTHORITY, 23);
        assert_eq!(
            CLOCK_AUTHORITY_RIGHTS,
            rights::SET_CLOCK | rights::DUPLICATE | rights::TRANSFER
        );
    }

    /// Every system call has a number of its own, and the retired wait-set numbers (10..=13)
    /// are never reused.
    #[test]
    fn syscall_numbers_are_distinct() {
        let all = [
            SYS_DEBUG_WRITE,
            SYS_EXIT,
            SYS_YIELD,
            SYS_HANDLE_CLOSE,
            SYS_HANDLE_DUPLICATE,
            SYS_CHANNEL_CREATE,
            SYS_CHANNEL_WRITE,
            SYS_CHANNEL_READ,
            SYS_WAIT_ONE,
            SYS_VMO_CREATE,
            SYS_VMO_WRITE,
            SYS_VMO_READ,
            SYS_VMO_MAP,
            SYS_VMO_UNMAP,
            SYS_SPAWN,
            SYS_PROCESS_STATUS,
            SYS_PROCESS_KILL,
            SYS_JOB_CREATE,
            SYS_JOB_LIST,
            SYS_JOB_KILL,
            SYS_JOB_OPEN_PROCESS,
            SYS_PROCESS_READ_MEMORY,
            SYS_DEBUG_OPEN_PROCESS,
            SYS_THREAD_CREATE,
            SYS_THREAD_EXIT,
            SYS_THREAD_SELF,
            SYS_THREAD_STATUS,
            SYS_THREAD_SET_PRIORITY,
            SYS_SET_FS_BASE,
            SYS_FUTEX_WAIT,
            SYS_FUTEX_WAKE,
            SYS_CLOCK_GET,
            SYS_CPU_CURRENT,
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
            SYS_JOB_USAGE,
            SYS_JOB_INFO,
            SYS_LOG_WRITE,
            SYS_LOG_READER_CREATE,
            SYS_LOG_READ,
            SYS_LOG_PANIC_REPORT,
            SYS_FRAMEBUFFER_CLAIM,
            SYS_STREAM_CREATE,
            SYS_STREAM_WRITE,
            SYS_STREAM_READ,
            SYS_JOB_SUSPEND,
            SYS_RANDOM_GET,
            SYS_VM_GIVE_BACK,
            SYS_VMO_CREATE_ON_TOUCH,
            SYS_VMO_SLICE,
            SYS_VMO_MAP_RANGE,
            SYS_VM_UNMAP,
            SYS_VM_PROTECT,
            SYS_VMO_FREEZE,
            SYS_PROCESS_INFO,
            SYS_SYSTEM_POWER,
            SYS_PROCESS_IMAGE,
            SYS_STREAM_INFO,
            SYS_HANDLE_INFO,
            SYS_STREAM_PEEK,
            SYS_WALL_CLOCK_GET,
            SYS_WALL_CLOCK_SET,
        ];
        for (i, a) in all.iter().enumerate() {
            assert!(!(10..=13).contains(a), "{a} is a retired number");
            for b in &all[i + 1..] {
                assert_ne!(a, b, "two calls share number {a}");
            }
        }
        assert_eq!(all.iter().max(), Some(&SYS_WALL_CLOCK_SET));
    }

    /// A frozen object's handle never has `WRITE` (invariant M15), and the authority's has
    /// nothing of a memory object's.
    #[test]
    fn frozen_rights_have_no_write() {
        assert_eq!(VMO_FROZEN_RIGHTS & rights::WRITE, 0);
        assert_eq!(VMO_FROZEN_RIGHTS & rights::CODE, 0);
        assert_eq!(
            CODE_AUTHORITY_RIGHTS & (rights::READ | rights::WRITE | rights::MAP | rights::EXECUTE),
            0
        );
    }

    /// Phase 7.7: the range calls' numbers and the replace flag, a bit of its own beside
    /// the two access flags.
    #[test]
    fn range_numbers_are_stable() {
        assert_eq!(
            (SYS_VMO_MAP_RANGE, SYS_VM_UNMAP, SYS_VM_PROTECT),
            (74, 75, 76)
        );
        assert_eq!((MAP_WRITE, MAP_EXEC, MAP_REPLACE), (1, 2, 4));
    }

    /// Invariant M9: the zones of a program's address space never overlap, wherever the
    /// random numbers put each zone's start.
    #[test]
    fn zones_do_not_overlap() {
        use layout::*;
        const TIB: u64 = 1 << 40;
        // The zones in address order, each ending where the next begins or before.
        // The image's zone and the run-time linker's end where the highest random start
        // plus the largest span ends.
        let image_end = IMAGE_BASE + RANDOM_PAGES * 4096 + IMAGE_SPAN_MAX;
        let interp_end = INTERP_BASE + RANDOM_PAGES * 4096 + INTERP_SPAN_MAX;
        assert_eq!((image_end, INTERP_BASE), (3 * TIB, 4 * TIB));
        let zones = [
            (0, EXEC_END),
            (IMAGE_BASE, image_end),
            (INTERP_BASE, interp_end),
            (HEAP_BASE, HEAP_END),
            (VM_BASE, VM_END),
            (OLD_FIXED, OLD_FIXED_END),
            (RT_THREADS, RT_THREADS_END),
            (STD_THREADS, STD_THREADS_END),
            (STACK_ZONE, STACK_TOP_MAX),
        ];
        for z in zones {
            assert!(z.0 < z.1, "{z:x?}");
            assert_eq!((z.0 % 4096, z.1 % 4096), (0, 0), "{z:x?}");
        }
        for pair in zones.windows(2) {
            assert!(pair[0].1 <= pair[1].0, "{pair:x?}");
        }
        // The top of user space (`sumi_elf::USER_TOP`).
        const { assert!(STACK_TOP_MAX < 0x0000_8000_0000_0000) };
        // The highest random start of each zone, plus what the zone must then still hold,
        // stays inside it. An image: its largest span.
        let top = RANDOM_PAGES - 1;
        assert_eq!(random_start(IMAGE_BASE, 0), IMAGE_BASE);
        assert_eq!(random_start(IMAGE_BASE, top), IMAGE_BASE + TIB - 4096);
        assert!(random_start(IMAGE_BASE, top) + IMAGE_SPAN_MAX <= image_end);
        // A run-time linker: its largest span, in a zone of its own above every image, so
        // a program and its linker never meet wherever the two numbers fall.
        assert_eq!(INTERP_BASE, 0x0000_0400_0000_0000);
        assert_eq!(INTERP_SPAN_MAX, 1 << 30);
        assert_eq!(random_start(INTERP_BASE, 0), INTERP_BASE);
        assert!(random_start(INTERP_BASE, top) + INTERP_SPAN_MAX <= interp_end);
        assert!(interp_end <= HEAP_BASE);
        for r in [u64::MAX, 1 << 63, RANDOM_PAGES, RANDOM_PAGES + 1] {
            assert!((INTERP_BASE..interp_end).contains(&random_start(INTERP_BASE, r)));
        }
        // The heap, the mappings and the thread stacks: at least 7 TiB left to grow into.
        for (base, end) in [
            (HEAP_BASE, HEAP_END),
            (VM_BASE, VM_END),
            (RT_THREADS, RT_THREADS_END),
            (STD_THREADS, STD_THREADS_END),
        ] {
            assert_eq!(random_start(base, 0), base);
            assert!(random_start(base, top) + 7 * TIB <= end, "{base:#x}");
            // Any number at all stays in the zone.
            for r in [u64::MAX, 1 << 63, RANDOM_PAGES, RANDOM_PAGES + 1] {
                assert!((base..end).contains(&random_start(base, r)), "{base:#x}");
            }
        }
        // The stack: the lowest top keeps the largest stack and its guard page above the
        // zone's start, the highest is the zone's end.
        assert_eq!(stack_top(0), STACK_TOP_MAX);
        let lowest = stack_top(STACK_RANDOM_PAGES - 1);
        assert!(lowest - STACK_MAX - 4096 >= STACK_ZONE);
        // ... and one more position would not.
        assert!(lowest - 4096 - STACK_MAX - 4096 < STACK_ZONE);
        for r in [0, 1, STACK_RANDOM_PAGES - 1, STACK_RANDOM_PAGES, u64::MAX] {
            let top = stack_top(r);
            assert!(top <= STACK_TOP_MAX && top - STACK_MAX - 4096 >= STACK_ZONE);
            assert_eq!(top % 4096, 0);
        }
        // An `ET_EXEC` file lies below every random zone; the old test programs' fixed
        // address is in a zone of its own.
        assert_eq!(EXEC_END, IMAGE_BASE);
        assert_eq!(OLD_FIXED, 0x5000_0000_0000);
    }

    /// Spec §4: about 28 bits of randomness (pre-flight A15: the stack zone is a page under
    /// 1 TiB and must hold the largest stack and its guard, so it has slightly fewer).
    #[test]
    fn random_offsets_have_28_bits() {
        use layout::*;
        assert_eq!(RANDOM_PAGES, 1 << 28);
        for base in [IMAGE_BASE, HEAP_BASE, VM_BASE, RT_THREADS, STD_THREADS] {
            // Every one of the 2^28 page offsets is reached, each page aligned.
            assert_eq!(random_start(base, 1) - base, 4096);
            assert_eq!(
                random_start(base, RANDOM_PAGES - 1) - base,
                (RANDOM_PAGES - 1) * 4096
            );
            assert_eq!(random_start(base, RANDOM_PAGES), base);
        }
        // At least 2^27.9 positions for the stack's top (2^27.9 is 250 459 1xx: no floating
        // point in a `no_std` test).
        const { assert!(STACK_RANDOM_PAGES < RANDOM_PAGES) };
        const { assert!(STACK_RANDOM_PAGES >= 250_460_000) };
        assert_eq!(stack_top(1), STACK_TOP_MAX - 4096);
        assert_eq!(stack_top(STACK_RANDOM_PAGES), STACK_TOP_MAX);
    }
}
