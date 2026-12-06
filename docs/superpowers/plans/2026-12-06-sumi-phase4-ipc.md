# Sumi Phase 4 (Handles, IPC, Memory Objects, Jobs, Identity) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** User programs reach kernel objects only through handles with rights. They talk over channels whose messages the kernel stamps with the sender's identity. They share memory objects, and they spawn children into jobs whose resource limits contain them. Nothing a user program does can panic or exhaust the kernel.

**Architecture:**
- A new `kernel/src/object/` module holds the object types (channel, memory object, job, wait set, authorities, debug log) and the per-process handle table.
- `kernel/src/user/` keeps the process, the loader, usercopy and the syscall dispatch, now split per object family.
- `sumi-abi` defines every number and `#[repr(C)]` struct shared with user space. `sumi-rt` wraps them for programs.
- Hostile ring-3 test programs, like phase 3's `bad_ptr`, pin every security rule.

**Tech Stack:** Rust 1.98 stable (no nightly), existing crates only (`x86_64` 0.15.5, `spin` 0.12, `linked_list_allocator` 0.10); `sumi-elf`, `sumi-abi`, `sumi-rt`.

**Spec:** `docs/superpowers/specs/2026-12-06-security-ipc-design.md`. Also read:
- the "Phase 4" section of `docs/superpowers/plans/2026-12-06-sumi-foundations-followups.md`;
- `docs/superpowers/specs/2026-12-06-desktop-design.md` §10, "Phase 4" items 1–5.

## Global Constraints

All Global Constraints of `docs/superpowers/plans/2026-12-06-sumi-foundations.md` still apply: the name, MIT licence, Rust 1.98 with no nightly, x86_64 only, Limine, the QEMU command line, the test exit codes, the colours from `sumi-style`, and per-CPU state behind `PerCpu`.

**No ambient authority.** Every syscall that acts on an object takes a handle and checks its rights. Only `exit`, `yield` and `handle_close` act on the caller alone.

**Rights.** Rights only ever shrink: `duplicate` and `transfer` never add a right.

**Rights bits** (`sumi_abi::rights`):

| Right | Bit | Right | Bit |
|---|---|---|---|
| READ | 1<<0 | WAIT | 1<<6 |
| WRITE | 1<<1 | INSPECT | 1<<7 |
| MAP | 1<<2 | MANAGE | 1<<8 |
| EXECUTE | 1<<3 | SPAWN | 1<<9 |
| DUPLICATE | 1<<4 | SPAWN_AS | 1<<10 |
| TRANSFER | 1<<5 | | |

**Errors** (`sumi_abi::Error`, `#[repr(i64)]`): keep `BadSyscall=-1`, `Fault=-2`, `Invalid=-3`, and add:

| Error | Value | Error | Value |
|---|---|---|---|
| BadHandle | -4 | PeerClosed | -8 |
| AccessDenied | -5 | TimedOut | -9 |
| NoMemory | -6 | WrongType | -10 |
| ShouldWait | -7 | | |

**Limits:**
- message bytes ≤ 65 536 (`MSG_MAX_BYTES`);
- handles per message ≤ 16 (`MSG_MAX_HANDLES`);
- handle table ≤ 4096 entries (`HANDLE_TABLE_MAX`);
- channel queue ≤ 64 messages per end (`CHANNEL_QUEUE_MAX`);
- supplementary groups ≤ 16 (`MAX_GROUPS`);
- spawn handles ≤ 64 (`SPAWN_MAX_HANDLES`).

**Handle values** are nonzero `u32`, built as `(generation << 12) | (slot + 1)` with `slot < 4096`. A stale value (closed, transferred, or a reused slot with an older generation) returns `BadHandle`, never another object.

**Identity stamp** on every message (`sumi_abi::Stamp`): sender pid (u64), uid (u32), gid (u32), the supplementary groups with their count. The kernel writes it and the sender cannot influence it.

**Process ids** are `u64`, start at 1, and are never reused during a boot.

**Out of memory is an error, never a panic, on any user-reachable path.**
- Kernel heap memory and physical frames used on behalf of a process are charged to its job and to all of that job's ancestors.
- The root job's limits are set below the machine's capacity, keeping a reserve for the kernel itself, so user actions can never exhaust the heap or the frame allocator:
  - `kernel_bytes = HEAP_SIZE - 8 MiB`;
  - `frames = free frames at boot - 1024`.
- `HEAP_SIZE` becomes 64 MiB.
- Stable Rust has no `Box::try_new`. Charge the job *before* allocating. Within those limits, heap allocations cannot fail.

**SIP rules:**
- `INSPECT` on a process is held only by its spawner, and by the debug authority when the kernel cmdline contains `sumi.sip=off`.
- Job handles and process handles opened by pid never carry `INSPECT`.
- Being uid 0 grants nothing in the kernel.

**Scope cuts from the spec, both [proposal] items in the spec:**
- **Thread handles** and user thread creation are deferred to phase 5. In phase 4 a process has exactly one thread, and its process handle carries the exit signal and status.
- **Memory objects** have a fixed size and no resize call, so "cannot shrink while mapped" holds by construction.

## Review Focus

1. **A stale handle value after close or transfer, when its slot has been reused,** must return `BadHandle`, never reach the new object. Test: `stale_handle_after_slot_reuse` in Task 3.
2. **A process that exits or is killed while holding handles, queued messages with handles inside, mapped memory objects and a pending wait** must release everything. Its job's counters return to their values before the spawn, and the free-frame count is unchanged. Test: `exit_releases_everything` in Task 8.
3. **A failed `channel_write`** (a bad handle in the list, a full queue, a too-big payload) must change nothing: every handle stays with the sender and every counter is unchanged. Test: `failed_write_is_atomic` in Task 5.
4. **Channel cycles.** Writing a channel end into itself is `Invalid`. An end queued inside its own peer's queue must not leak once both are closed. Test: `channel_cycles_do_not_leak` in Task 5.
5. **A thread blocked in a wait when its peer closes, its deadline passes, or its process is killed** must wake: no lost wakeups, no thread left blocked forever. Tests: `wait_wakes_on_peer_close` and `wait_times_out` in Task 6; `kill_while_waiting` in Task 8.

---

### Task 1: Syscalls run with interrupts enabled; klog never holds interrupts off for long

**Files:**
- Modify: `kernel/src/arch/x86_64/syscall.rs`, `kernel/src/klog.rs`, `kernel/src/user/syscalls.rs`, `kernel/src/sync.rs`, `kernel/src/sched/mod.rs`, `kernel/src/user/usercopy.rs`, `kernel/src/arch/x86_64/trap.rs`

**Interfaces:**
- Produces:
  - `syscall_dispatch` runs its body with IF=1. It enables interrupts after the frame is built on the kernel stack and disables them before the exit path. The asm entry still keeps IF=0 until the stack switch is done.
  - `klog::log` holds `SINK` with interrupts off for at most one output line of 160 characters or less. A longer message is emitted line by line (wrap at 160), and the lock is re-taken per line.
  - `sync::IrqOff` is the single interrupt save/restore guard. `IrqSpinGuard` and `sched` both use it.
- Folds in the follow-ups:
  - #BP logs via serial only, with no klog lock;
  - the breakpoint test uses `asm!("int3")` without `nomem`;
  - `sched::spawn_user` shares `spawn_kernel`'s insert-and-enqueue tail;
  - the duplicate `len == 0` return in usercopy is removed;
  - `user_exceptions_kill_only_the_thread` also covers #DE (`div` by zero) and `int3` (#GP, since every gate is DPL 0);
  - a test sets TF in user RFLAGS before a syscall and checks TF is clear after sysret;
  - `xtask test` prints `xtask: host tests failed, kernel tests skipped` when host `cargo test` fails;
  - the ktest slice is built from a zero-length typed array, not from two `u8` statics.

- [ ] **Step 1: Write the failing ktests**
  - `syscalls_run_with_interrupts_on`: a ring-3 program makes a syscall (number 0xFFFF0001, ktest builds only) that returns `interrupts::are_enabled() as i64`. Assert 1.
  - `long_debug_write_keeps_ticking`:
    - Record `time::ticks()` and `nanos_since_boot()`.
    - A ring-3 program calls `debug_write` four times with 4096 bytes of `0x01` (each byte escapes to `\x01`).
    - Assert that `ticks_after - ticks_before >= elapsed_ms / 4 / 2`, i.e. at least half the ticks expected at 250 Hz.
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL. The first test returns 0; the second sees 0 ticks over a long write.
- [ ] **Step 3: Implement** as listed in Interfaces. A thread preempted inside a syscall is an ordinary kernel-mode preemption: the trap path does no `swapgs`, because the saved CS is ring 0.
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS, including every earlier test.
- [ ] **Step 5:** Commit (`feat: syscalls run with interrupts enabled; bounded klog critical sections`).

### Task 2: Structured exit status, fallible spawn path, map validation

**Files:**
- Modify: `kernel/src/sched/{mod.rs,thread.rs}`, `kernel/src/mm/{kstack.rs,vmm.rs}`, `kernel/src/user/{loader.rs,mod.rs}`, `kernel/src/arch/x86_64/{trap.rs,syscall.rs}`, `crates/sumi-abi/src/lib.rs`

**Interfaces:**
- Produces (`sumi-abi`): `#[repr(C)] pub struct ProcessStatus { pub state: u32, pub code: i64, pub vector: u32 }`.
  - `state`: `STATUS_RUNNING = 0`, `STATUS_EXITED = 1`, `STATUS_KILLED = 2`.
  - `vector` is the exception vector for an exception kill, or `KILL_BY_MANAGE = 0xFFFF_FFFF` for a kill through a handle.
- Produces (kernel): `pub enum ExitStatus { Exited(i64), Killed { vector: u32 } }`.
  - `sched::join(id) -> ExitStatus`.
  - `sched::exit(code)` records `Exited(code)`.
  - The trap-path kill and the syscall-path kill (a non-canonical return address) both record `Killed { vector }`. They log the same message format: `<process>: killed by <exception> at <rip>`.
- Produces:
  - `kstack::alloc() -> Option<KernelStack>`.
  - `Thread::new(..) -> Option<Box<Thread>>`.
  - `sched::spawn_kernel` and `sched::spawn_user` return `Option<ThreadId>`.
  - `loader::spawn_user` maps every failure to `LoadError::OutOfMemory`.
- Produces:
  - `MapError::Unaligned`; `map` and `unmap` return it instead of panicking.
  - `unmap` returns `Result<PhysAddr, UnmapError>`, with `NotMapped` and `Unaligned` distinguished.
  - `vmm::init` asserts it is called once.

- [ ] **Step 1: Write the failing ktests**
  - `exit_and_kill_are_distinguishable`: a program calling `exit(-142)` gives `Exited(-142)`. `fault_null` gives `Killed { vector: 14 }`.
  - `kstack_alloc_reports_exhaustion`: allocate until `None`; no panic. Free them all; `pmm::free_frames()` returns to its earlier value.
  - `map_rejects_unaligned`: `map(0x40_0001, ..)` gives `Err(MapError::Unaligned)`.
  - Update the existing tests for the new `join` type, e.g. `-128 - 14` becomes `Killed { vector: 14 }`.
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL to compile.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: structured exit status, fallible spawn path, map validation`).

### Task 3: Handle table, rights and the debug-log object

**Files:**
- Create: `kernel/src/object/{mod.rs,handle.rs}`, `user/testprogs/src/bin/handle_rules.rs`
- Modify: `crates/sumi-abi/src/lib.rs`, `kernel/src/user/{mod.rs,syscalls.rs}`, `kernel/src/main.rs`, `user/sumi-rt/src/lib.rs`, `user/init/src/main.rs`, `user/testprogs/src/bin/{bad_ptr.rs,fault_null.rs}`, `xtask/src/user.rs`

**Interfaces:**
- Produces (`sumi-abi`):
  - `pub struct Handle(pub u32)` and `pub mod rights` (the bits from Global Constraints).
  - The new `Error` values.
  - `SYS_HANDLE_CLOSE = 4` (args: h) and `SYS_HANDLE_DUPLICATE = 5` (args: h, rights; returns the new handle).
  - `SYS_DEBUG_WRITE` changes to `(h, ptr, len)` and needs a debug-log handle with `WRITE`.
- Produces (kernel):
  - `pub enum Object { DebugLog, .. }`. Later tasks add variants: `Channel`, `Memory`, `Job`, `Process`, `WaitSet`, `IdentityAuthority`, `DebugAuthority`.
  - `pub struct HandleTable`:
    - `insert(Object, rights: u32) -> Result<Handle, Error>`; `Err(NoMemory)` at 4096 entries.
    - `get(h, required: u32) -> Result<(Object, u32), Error>`: `BadHandle` for a stale or unknown value, `AccessDenied` when a right is missing.
    - `remove(h) -> Result<(Object, u32), Error>`.
    - `duplicate(h, rights) -> Result<Handle, Error>`: needs `DUPLICATE`; asking for a right the handle lacks gives `AccessDenied`.
  - `Process` gains `handles: IrqSpinLock<HandleTable>`.
  - `loader::spawn_user(elf, name, initial: &[(Object, u32)])` places the initial handles at fixed handle values in order. The first gets the first slot (generation 0), so `Handle(1)`, `Handle(2)` and so on.
  - Init and the test programs receive a debug-log handle as `Handle(1)` with `WRITE|DUPLICATE|TRANSFER`.
- Produces (`sumi-rt`):
  - `debug_write(h: Handle, s: &str)`, `handle_close(h)`, `handle_duplicate(h, rights) -> Result<Handle, Error>`.
  - `pub const DEBUG_LOG: Handle = Handle(1)` as the convention for programs started by the kernel.

- [ ] **Step 1: Write the failing tests.**
  - Host tests in `sumi-abi` pin the bit values and error codes.
  - Ktest `handle_rules_hold` runs `handle_rules`, which must exit 0. It checks that:
    - `debug_write` with no handle (`Handle(0)`) gives `BadHandle`;
    - a duplicate with only `WRITE` succeeds, and duplicating that duplicate gives `AccessDenied` (no `DUPLICATE`);
    - a duplicate asking for `INSPECT` gives `AccessDenied`;
    - `debug_write` through a handle without `WRITE` gives `AccessDenied`;
    - a closed handle gives `BadHandle`;
    - **Review Focus 1, `stale_handle_after_slot_reuse`:** close h, duplicate again so the slot is reused, then use the old value → `BadHandle`;
    - 4096 duplicates fill the table and the next gives `NoMemory` with no kill.
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement.** The table is a `Vec` of slots with a generation counter per slot, preallocated in steps (builder's choice). Its memory is charged to the job in Task 4.
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS. The boot log still shows `init  hello from userspace`.
- [ ] **Step 5:** Commit (`feat: handle table with rights; debug log through a handle`).

### Task 4: Jobs, resource accounting and process ids

**Files:**
- Create: `kernel/src/object/job.rs`
- Modify: `kernel/src/object/mod.rs`, `kernel/src/user/{mod.rs,loader.rs}`, `kernel/src/mm/heap.rs` (`HEAP_SIZE = 64 << 20`), `kernel/src/main.rs`, `crates/sumi-abi/src/lib.rs`

**Interfaces:**
- Produces (`sumi-abi`): `#[repr(C)] pub struct JobLimits { pub kernel_bytes: u64, pub frames: u64, pub processes: u64 }`. `u64::MAX` means no limit beyond the parent's.
- Produces (kernel):
  - `pub struct Job`: parent, children, process ids, limits and usage.
  - `Job::root() -> Arc<Job>`, created in `kmain` with the limits from Global Constraints.
  - `Job::new_child(parent: &Arc<Job>, limits: JobLimits) -> Result<Arc<Job>, Error>`.
  - `Job::charge(&Arc<Job>, kind: ChargeKind, amount: u64) -> Result<Charge, Error>` checks the job and every ancestor, and fails with `NoMemory` if any of them would exceed its limit. `ChargeKind` is `KernelBytes`, `Frames` or `Processes`.
  - `Charge` releases on drop. It is stored inside the object it pays for.
  - `Job::usage(&self) -> JobLimits` reports current usage, for tests.
- Produces:
  - `Process { pid: u64, job: Arc<Job>, .. }`; `user::next_pid()` is a global `AtomicU64` starting at 1.
  - `loader::spawn_user(job: &Arc<Job>, elf, name, initial)`.
  - These are charged: the process (`Processes`, 1), its kernel stack (`Frames`), page tables (`Frames`, as they are allocated), loaded segment pages (`Frames`), and handle-table growth (`KernelBytes`).

- [ ] **Step 1: Write the failing ktests**
  - `charges_reach_ancestors`: a child of a child; charging the grandchild raises all three `usage()` values.
  - `limit_fails_cleanly`: a job with `frames = 40` fails to spawn init with `LoadError::OutOfMemory`, and its usage returns to zero.
  - `sibling_unaffected`: job A at its frame limit; spawning init in sibling job B still exits 0.
  - `spawn_then_exit_restores_usage`: the usage of the job used for spawning is identical before the spawn and after the join.
  - `pids_never_repeat`: 50 spawn/join cycles give strictly increasing pids.
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement.** Ordering: charge first, then allocate. If the allocation fails anyway (frames), drop the charge.
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: job tree with resource accounting and stable process ids`).

### Task 5: Channels with identity stamps

**Files:**
- Create: `kernel/src/object/channel.rs`, `kernel/src/user/identity.rs`, `user/testprogs/src/bin/chan_rules.rs`
- Modify: `crates/sumi-abi/src/lib.rs`, `kernel/src/object/mod.rs`, `kernel/src/user/{mod.rs,syscalls.rs,usercopy.rs}`, `user/sumi-rt/src/lib.rs`, `xtask/src/user.rs`

**Interfaces:**
- Produces (`sumi-abi`):
  - `#[repr(C)] pub struct Stamp { pub pid: u64, pub uid: u32, pub gid: u32, pub ngroups: u32, pub groups: [u32; 16] }`.
  - `#[repr(C)] pub struct MsgInfo { pub stamp: Stamp, pub bytes: u32, pub handles: u32 }`.
  - `SYS_CHANNEL_CREATE = 6`: args `out: *mut [u32; 2]`; both ends get `READ|WRITE|WAIT|TRANSFER`, without `DUPLICATE`.
  - `SYS_CHANNEL_WRITE = 7`: args `h, bytes, len, handles: *const u32, nhandles`; needs `WRITE`.
  - `SYS_CHANNEL_READ = 8`: args `h, buf, buf_len, handles_out: *mut u32, handles_cap, info_out: *mut MsgInfo`; needs `READ`; never blocks.
- Produces (kernel):
  - `pub struct Identity { pub uid: u32, pub gid: u32, pub groups: [u32; 16], pub ngroups: u32 }`.
  - `Process.identity: Identity`. Root is `uid = gid = 0` with no groups.
  - `usercopy::copy_to_user(dst: u64, src: &[u8]) -> Result<(), Error>`, with the same checks as `copy_from_user` plus `WRITABLE`.
  - `loader::spawn_user(job, elf, name, identity: Identity, initial)`.
- Semantics:
  - `channel_write` is all-or-nothing. It checks every handle in the list for `TRANSFER`, and checks length limits, queue space and the job charge, before anything moves. Only then are the handles removed from the sender's table.
  - A message is charged to the sender's job (`KernelBytes`: payload plus fixed overhead) until it is read.
  - The queue holds 64 messages; one more gives `ShouldWait`.
  - Writing to an end whose peer is closed gives `PeerClosed`. Reading an empty end whose peer is closed gives `PeerClosed`; reading an empty end whose peer is open gives `ShouldWait`.
  - Reading with a buffer or handle capacity that is too small gives `Invalid`. Nothing is dequeued, and `info_out` still receives the sizes.
  - Putting a channel end into a message on that same end gives `Invalid`.
  - Ends refer to their peer weakly, so a peer queued in its own partner's queue is freed when the last handle closes.

- [ ] **Step 1: Write the failing tests**
  - Ktest `chan_rules_hold` runs `chan_rules`, which must exit 0. It checks:
    - a round trip of bytes and a debug-log duplicate;
    - the received stamp has the receiver's own pid and uid 0. The sender wrote fake stamp-shaped bytes into its payload; they arrive as payload only;
    - a handle that was sent is `BadHandle` for the sender afterwards;
    - 65 writes: the 65th gives `ShouldWait`;
    - 65 537 bytes gives `Invalid`, and 17 handles gives `Invalid`;
    - writing after the peer closes gives `PeerClosed`;
    - a small read buffer gives `Invalid` and the message is still there;
    - `channel_read` on a debug-log handle gives `WrongType`.
  - **Review Focus 3**, ktest `failed_write_is_atomic`: a write listing a valid handle plus a stale one gives `BadHandle`, and the valid handle still works in the sender. Job usage is unchanged.
  - **Review Focus 4**, ktest `channel_cycles_do_not_leak`: create (a, b), write b into a, close a. Then `Job::usage().kernel_bytes` returns to its value before the create.
  - Ktest `stamp_carries_groups`: a process spawned with groups `[10, 20]`, through the kernel API, sends a message; the receiver's stamp shows `ngroups = 2` and `groups[..2] == [10, 20]`.
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: channels with handle transfer and kernel identity stamps`).

### Task 6: Signals, waiting and wait sets

**Files:**
- Create: `kernel/src/object/wait.rs`
- Modify: `crates/sumi-abi/src/lib.rs`, `kernel/src/object/{mod.rs,channel.rs}`, `kernel/src/sched/mod.rs`, `kernel/src/time.rs`, `kernel/src/user/syscalls.rs`, `user/sumi-rt/src/lib.rs`

**Interfaces:**
- Produces (`sumi-abi`):
  - Signals: `SIG_READABLE = 1`, `SIG_WRITABLE = 2`, `SIG_PEER_CLOSED = 4`, `SIG_EXITED = 8`.
  - `SYS_WAIT_ONE = 9`: args `h, signals, deadline_ns`; returns the observed signals. Needs `WAIT`. `deadline_ns = u64::MAX` means no deadline. Times out with `TimedOut`.
  - `SYS_WAITSET_CREATE = 10`: returns a handle with `WAIT|DUPLICATE|TRANSFER`.
  - `SYS_WAITSET_ADD = 11`: args `ws, h, signals, key: u64`. Needs `WAIT` on both. At most 64 entries per set; one more gives `NoMemory`.
  - `SYS_WAITSET_REMOVE = 12`: args `ws, key`.
  - `SYS_WAITSET_WAIT = 13`: args `ws, out: *mut WaitResult, deadline_ns`, with `#[repr(C)] pub struct WaitResult { pub key: u64, pub signals: u32 }`. Returns one ready entry.
- Produces (kernel):
  - Every waitable object has `signals() -> u32` and a waiter list. `sched::block_on(&WaiterList, deadline)` and `WaiterList::wake_all()` are built on `Switch::Block`, with a deadline checked from the timer tick.
  - A channel end raises `READABLE` when its queue is non-empty, `WRITABLE` when its peer's queue has room, and `PEER_CLOSED` when the peer is gone.
  - `sumi-rt` gains `channel_read_blocking`, which waits for `READABLE|PEER_CLOSED` and then reads.

- [ ] **Step 1: Write the failing ktests** (ring-3 helpers, or the kernel API on behalf of a ring-3 thread):
  - `wait_returns_when_readable`.
  - **Review Focus 5:** `wait_wakes_on_peer_close`: a thread blocked on `READABLE|PEER_CLOSED` gets `PEER_CLOSED` when the peer closes.
  - **Review Focus 5:** `wait_times_out`: a 20 ms deadline gives `TimedOut` after 20 ms or more and less than 200 ms.
  - **Review Focus 5:** `kill_while_waiting`. This test moves to Task 8, because kill arrives there; the waiter-list removal on thread exit is implemented here.
  - `waitset_reports_the_ready_key`: two channels in a set with keys 7 and 9; writing to the second gives key 9.
  - `waitset_full_is_nomemory`.
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement.** A woken waiter re-checks its signals, which tolerates spurious wakeups. A thread that exits while it is on a waiter list is removed from it before its stack is freed.
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: signals, blocking waits with deadlines, wait sets`).

### Task 7: Memory objects

**Files:**
- Create: `kernel/src/object/memory.rs`, `user/testprogs/src/bin/vmo_rules.rs`
- Modify: `crates/sumi-abi/src/lib.rs`, `kernel/src/object/mod.rs`, `kernel/src/mm/vmm.rs`, `kernel/src/user/{mod.rs,syscalls.rs,loader.rs}`, `user/sumi-rt/src/lib.rs`, `xtask/src/user.rs`

**Interfaces:**
- Produces (`sumi-abi`):
  - `SYS_VMO_CREATE = 14`: args `size`. The size is rounded up to 4 KiB, and the pages are zeroed and charged as `Frames`. Returns a handle with `READ|WRITE|MAP|DUPLICATE|TRANSFER` (no `EXECUTE`).
  - `SYS_VMO_WRITE = 15`: args `h, offset, ptr, len`; needs `WRITE`.
  - `SYS_VMO_READ = 16`: args `h, offset, ptr, len`; needs `READ`.
  - `SYS_VMO_MAP = 17`: args `h, addr, flags`. `flags`: `MAP_WRITE = 1`, `MAP_EXEC = 2`. `addr` is page-aligned and the whole range lies below `USER_TOP`. Needs `MAP`, plus `WRITE` for `MAP_WRITE` and `EXECUTE` for `MAP_EXEC`. `MAP_WRITE|MAP_EXEC` gives `Invalid`, since W^X holds. Returns `addr`.
  - `SYS_VMO_UNMAP = 18`: args `addr`; unmaps the whole mapping that starts at `addr`.
- Produces (kernel):
  - `pub struct MemoryObject` owns its frames and a mapping count.
  - `AddressSpace` records mappings, `(start, Arc<MemoryObject>)`. Its `Drop` unmaps memory-object pages without freeing them. Pages the address space owns itself (segments, stack, page tables) are still freed. This closes the follow-up "Drop frees every lower-half frame".
  - The loader is unchanged: it still copies ELF bytes into its own frames.
- Semantics:
  - A reader that has an object mapped read-only while another process writes to it sees the new bytes or the old ones, and never faults.
  - Mapping over an existing mapping gives `Invalid`.

- [ ] **Step 1: Write the failing tests**
  - Ktest `vmo_rules_hold` runs `vmo_rules`, which must exit 0. It checks:
    - create, write, read back;
    - map read-write, then write through memory and read it via `vmo_read`;
    - a duplicate with `READ|MAP` mapped with `MAP_WRITE` gives `AccessDenied`;
    - `MAP_WRITE|MAP_EXEC` gives `Invalid`;
    - map at `0xffff_8000_0000_0000` gives `Fault`;
    - an unaligned address gives `Invalid`;
    - an offset or length beyond the size gives `Invalid`;
    - a mapping over an existing one gives `Invalid`;
    - after unmapping, touching the page kills the process. That last check runs in a separate child spawned through the kernel API by the ktest, which expects `Killed { vector: 14 }`.
  - Ktest `shared_vmo_read_only`: process A writes a counter loop into an object that process B maps read-only. B observes the counter increase, and B's write attempt is killed with #PF.
  - Ktest `vmo_frames_released`: create plus map, then exit. Job usage and `pmm::free_frames()` return to their earlier values.
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: memory objects with rights-checked mapping`).

### Task 8: Spawn from user space, process handles, bootstrap channel

**Files:**
- Create: `kernel/src/user/process.rs` (move `Process` here), `kernel/src/user/syscalls/` (split `syscalls.rs` into `mod.rs`, `handle.rs`, `channel.rs`, `memory.rs`, `process.rs`, `job.rs`)
- Modify: `crates/sumi-abi/src/lib.rs`, `kernel/src/user/{mod.rs,loader.rs}`, `kernel/src/sched/mod.rs`, `kernel/src/main.rs`, `user/sumi-rt/src/lib.rs`, `user/init/src/main.rs`, `user/testprogs/src/bin/*.rs` (all take `debug_log` from `bootstrap()`), `xtask/src/user.rs`

**Interfaces:**
- Produces (`sumi-abi`):
  - `#[repr(C)] pub struct SpawnArgs { pub job: u32, pub elf_vmo: u32, pub handles: *const u32, pub nhandles: u32, pub names: *const u8, pub names_len: u32, pub identity: *const SpawnIdentity, pub name: *const u8, pub name_len: u32, pub out_process: *mut u32 }`.
  - `#[repr(C)] pub struct SpawnIdentity { pub authority: u32, pub uid: u32, pub gid: u32, pub ngroups: u32, pub groups: [u32; 16] }`. A null `identity` means the child inherits the caller's identity.
  - `SYS_SPAWN = 19`: args `*const SpawnArgs`.
    - Needs `SPAWN` on `job`, and `READ` on `elf_vmo`.
    - The listed handles are moved to the child, in the same all-or-nothing way as `channel_write`.
    - Returns the new pid and writes a process handle with `WAIT|MANAGE|INSPECT|DUPLICATE|TRANSFER`.
  - `SYS_PROCESS_STATUS = 20`: args `h, out: *mut ProcessStatus`; needs `WAIT`.
  - `SYS_PROCESS_KILL = 21`: args `h`; needs `MANAGE`. The status becomes `Killed { vector: KILL_BY_MANAGE }`.
- Produces (kernel):
  - `process::spawn(job: &Arc<Job>, elf: &[u8], name: &'static str, identity: Identity, handles: Vec<(Object, u32)>, names: &[u8]) -> Result<(u64, Arc<Process>), SpawnError>`. It replaces `loader::spawn_user`; the loader keeps only ELF mapping.
  - The child's only initial handle is `Handle(1)`: a bootstrap channel end. Its first message holds the passed handles, with `names` as bytes: NUL-separated names, one per handle, in order.
  - A process raises `SIG_EXITED` when its thread exits or is killed.
  - Killing a process: if its thread is blocked, it is woken and ends. If it is running in user mode, it ends at its next kernel entry, which the timer tick guarantees within one slice.
  - `kmain` spawns init through `process::spawn`, in the root job as uid 0, with bootstrap names `debug_log`, `root_job`, `identity_authority`, `echo_elf`. Task 9 adds the last two handles; this task passes `debug_log` and `root_job` only.
  - `SpawnArgs` also carries `name: *const u8, name_len: u32` (≤ 32 bytes, UTF-8; longer or invalid gives `Invalid`). The kernel copies it into a `String`, charged to the job. Process names stop being `&'static str`.
- Produces (`sumi-rt`):
  - `bootstrap() -> Bootstrap`, which reads the first message from `Handle(1)`. `Bootstrap::take(name: &str) -> Option<Handle>`.
  - `spawn(..)`, `process_status(..)` and `process_kill(..)`.
  - `DEBUG_LOG` becomes `bootstrap().take("debug_log")`.

- [ ] **Step 1: Write the failing ktests**
  - `user_spawns_user`: init spawns a copy of the `handle_rules` ELF from a memory object; status `Exited(0)`.
  - `spawn_needs_spawn_right`: with a job duplicate lacking `SPAWN`, spawn gives `AccessDenied`.
  - `kill_by_handle`: kill a spinning child; status `Killed { vector: 0xFFFF_FFFF }` within 100 ms.
  - **Review Focus 5,** `kill_while_waiting`: a child blocked in `wait_one` with no deadline is killed and ends.
  - **Review Focus 2,** `exit_releases_everything`. A child:
    - holds 10 handles;
    - has a channel with queued messages that carry handles;
    - has a memory object mapped;
    - is blocked in a wait.

    It is killed. Afterwards the job's usage and `pmm::free_frames()` are back to their values before the spawn.
  - `spawn_moves_handles_atomically`: a spawn listing a stale handle gives `BadHandle`, and the other listed handles are still with the caller.
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: spawn from user space with bootstrap channel and process handles`).

### Task 9: Identity authority, job operations, INSPECT and the SIP switch

**Files:**
- Create: `kernel/src/object/authority.rs`, `user/testprogs/src/bin/authority_rules.rs`
- Modify: `crates/sumi-abi/src/lib.rs`, `kernel/src/object/{mod.rs,job.rs}`, `kernel/src/user/syscalls/{process.rs,job.rs}`, `kernel/src/main.rs`, `kernel/src/boot.rs` (cmdline parse), `user/sumi-rt/src/lib.rs`, `xtask/src/user.rs`

**Interfaces:**
- Produces (`sumi-abi`):
  - `SYS_JOB_CREATE = 22`: args `parent, limits: *const JobLimits`; needs `SPAWN` on the parent. Returns a job handle with `SPAWN|MANAGE|WAIT|DUPLICATE|TRANSFER`.
  - `SYS_JOB_LIST = 23`: args `h, pids_out: *mut u64, cap`; needs `MANAGE`. Writes the pids of every live process in the subtree and returns the total count, which may be larger than `cap`.
  - `SYS_JOB_KILL = 24`: args `h`; needs `MANAGE`. Kills every process in the subtree.
  - `SYS_JOB_OPEN_PROCESS = 25`: args `h, pid`; needs `MANAGE`. Returns a process handle with `WAIT|MANAGE|DUPLICATE|TRANSFER` and **never** `INSPECT`. A pid outside the subtree gives `Invalid`.
  - `SYS_PROCESS_READ_MEMORY = 26`: args `h, addr, buf, len`; needs `INSPECT`. Reads the target's user memory through its address-space translation; a range that is not mapped gives `Fault`.
  - `SYS_DEBUG_OPEN_PROCESS = 27`: args `debug_authority, pid`. Returns a process handle with `INSPECT|WAIT|MANAGE`.
- Produces (kernel):
  - `Object::IdentityAuthority`: one, created at boot and given to init with `SPAWN_AS|DUPLICATE|TRANSFER`.
  - `SYS_SPAWN` with a non-null `identity` needs `SPAWN_AS` on `identity.authority`; without it, `AccessDenied`.
  - `Object::DebugAuthority` exists only when `boot::cmdline()` contains `sumi.sip=off`. Then it is given to init as the bootstrap name `debug_authority`, and the kernel logs `kwarn!(tag: "sip", "system integrity protection is off")`. Otherwise no such object can exist.
- Produces (`sumi-rt`): wrappers for all of the above.

- [ ] **Step 1: Write the failing tests**
  - Ktest `authority_rules_hold` runs `authority_rules` as uid 0 without the authority. It must exit 0 after checking:
    - spawning with an identity gives `AccessDenied`;
    - `job_open_process` on its sibling pid gives a handle, and `process_read_memory` through that handle gives `AccessDenied` (the SIP rule: root without `INSPECT`);
    - reading memory through the spawn-returned handle of its own child works;
    - opening a pid outside its job gives `Invalid`.
  - Ktest `spawn_as_sets_identity`: init, holding the authority, spawns a child as uid 1000 with groups `[100]`. The child's message stamp shows exactly that.
  - Ktest `job_kill_ends_subtree`: a job with a child job holding three spinning processes; `job_kill` makes all three report `Killed`, and `job_list` then returns 0.
  - Ktest `job_list_counts_beyond_cap`: five processes and `cap = 2` → returns 5 and writes 2.
  - Ktest `no_debug_authority_by_default`: the bootstrap name `debug_authority` is absent from init's bootstrap.
  - `should_panic` boot is the wrong tool here. Instead, add an xtask-driven boot with cmdline `sumi.sip=off ktest=sumi_kernel::object::authority::tests::debug_authority_reads_any`. That ktest (gated to run only when the cmdline has `sumi.sip=off`) reads a sibling's memory through the debug authority. Extend `xtask test` with one extra boot for it.
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS, including the `sumi.sip=off` boot.
- [ ] **Step 5:** Commit (`feat: identity authority, job operations, INSPECT and the SIP switch`).

### Task 10: init and echo, a stamped round trip in the boot log

**Files:**
- Create: `user/echo/{Cargo.toml,src/main.rs}`
- Modify: `user/init/src/main.rs`, `kernel/src/main.rs`, `kernel/src/user/mod.rs` (embed `SUMI_ECHO_ELF`), `xtask/src/user.rs`, `Cargo.toml` (workspace member)

**Interfaces:**
- Consumes: everything above.
- Produces:
  - The kernel puts the echo ELF into a memory object named `echo_elf` in init's bootstrap.
  - **init:**
    - writes `hello from userspace`;
    - spawns echo as uid 1000, gid 1000 in a child job with limits `kernel_bytes = 1 MiB`, `frames = 256` and `processes = 4`, handing it `debug_log` and one channel end;
    - sends `ping`;
    - waits for the reply and logs `reply "<text>" from pid <p> uid <u>`;
    - waits for echo's `SIG_EXITED` and returns 0.
  - **echo:** reads one message and logs `message "<text>" from pid <p> uid <u>`. It replies `pong` and returns 0.
  - The boot log shows four lines in order: `init  hello from userspace`, `echo  message "ping" from pid 1 uid 0`, `init  reply "pong" from pid 2 uid 1000`, then the kernel's `init: exited with 0` line.

- [ ] **Step 1: Write the failing ktest** `init_echo_round_trip`: `klog::capture` around spawning init and joining it contains exactly those three user lines, in order, with pids matching the spawned pids. Allow the pid values to be read from the capture, not hard-coded.
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** Run `cargo xtask test` and `cargo xtask run --headless --timeout 60`. Expected: PASS, and the boot log shows the four lines.
- [ ] **Step 5:** Take a screenshot with `cargo xtask screenshot target/sumi/phase4.png --after 10`, then commit (`feat: init and echo exchange stamped messages`).

*Phase 4 complete: handles, channels, memory objects, jobs, identity, SIP. Next: phase 5 (SMP); read the "Phase 5" follow-ups first.*
