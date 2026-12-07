# Sumi phase 5 design: all cores, priorities and user threads

Status: approved by the owner (2026-12-06).
Related documents:
- OS design: `2026-12-06-os-design.md`, §5.2, §5.4 and §7 (roadmap item 5).
- Phase 4 design: `2026-12-06-security-ipc-design.md` (handles, channels, waits, jobs). This phase builds on it and changes it only where §9 says so.
- Open follow-ups: `../plans/2026-12-06-sumi-foundations-followups.md`, sections "Phase 5" and "Before phase 6" (on `main` since the phase 4 merge, 1526c79). Phase 4 rulings cited below (R12, R15, R16, R17, R21) are restated where they are used, since the phase 4 ledger is gone.

Tags used below: [decided] is the owner's decision; [proposal] is the designer's call, open to correction; [builder] is left to whoever builds it.

## 1. Intent and why

The roadmap's phase 5 is "SMP: all cores, per-CPU scheduling". Phase 4 also deliberately left a set of thread items for this phase. Together they make the kernel ready for what comes next:
- Phase 6 starts drivers and services. They must run concurrently, and drivers must react to input even when every core is busy.
- Phase 7 brings the consoles, the shell and (owner's choice still to come) a partial Rust `std` port. `std::thread`, `std::sync::Mutex`/`Condvar` and `std::time::Instant` need kernel threads, a futex-like wait/wake, thread-local storage, FPU state that survives a context switch, and a clock.

The owner will not use Sumi until a terminal runs (phase 7), so this phase stays focused on what those two phases need. [decided]

**One phase, two milestones** [decided]:
- **Milestone A, SMP:** all cores come up and schedule threads, with priorities; every single-CPU assumption in the kernel is fixed.
- **Milestone B, threads:** user threads, FPU/SSE and TLS state, futexes, an absolute clock, and user copies that survive another thread unmapping memory.

The hard fixes (fault-tolerant user copies, a sleeping address-space lock, TLB shootdown) are needed by both halves, and threads running on several cores are the best stress test of the SMP work.

**The phase runs on its own** [decided]: this spec and its plan settle every decision up front, so the implementation can run from start to finish without asking the owner. The only stop is the final review before merge.

## 2. Goals, non-goals, anti-goals

**Goals** [decided]
1. Every core QEMU gives (`-smp 4`) runs threads. The boot log shows `cpu  cores 1 2 3 up  ok`, as in the desktop mockup (desktop design §6.3).
2. **Priorities:** 32 levels; the highest-priority ready thread runs, even if that means preempting a thread on another core. Each job has a priority ceiling, so no program can raise itself above what it was given.
3. **User threads:** a program creates threads in its own process, joins them through thread handles, and ends either by one thread calling process-exit or by its last thread exiting.
4. FPU/SSE state and the FS/GS base registers are per thread, saved and restored on every switch.
5. A **futex** (wait while a word holds a value; wake up to N waiters) within one process.
6. A **monotonic clock** call, and wait deadlines that are absolute times on that clock.
7. Nothing a user program does with threads, on any number of cores, panics, deadlocks or leaks the kernel. Every phase 4 guarantee (rights, stamps, exact job accounting, SIP) still holds with several threads per process on several cores.

**What the owner sees at the end** [decided]
- The boot line `cpu  cores 1 2 3 up  ok`.
- A demo program started at boot runs one thread per core. The threads add to a shared counter under a futex-based mutex. The program prints which cores did the work and that the total is exact.
- The whole phase 4 test suite passes on 4 cores, plus new tests: threads racing on unmap, kill and join; channels used from many cores at once; and a high-priority thread that still wakes within one tick while four busy threads fill every core.

**Non-goals** [decided]
- **Real-time scheduling**: deadline scheduling, CPU budgets or reservations ("2 ms every 10 ms"). Nothing needs guarantees before audio or video exist. Priority inheritance for mutexes belongs with it. Both come later, with their own design.
- Pinning threads to cores (affinity).
- Futexes shared between processes. Processes synchronise through channels; shared futexes can be added later without changing the private ones.
- The Rust `std` port itself (a phase 7 decision). User programs stay soft-float in this phase (§8.4).
- Tickless idle, CPU frequency, power management, CPU hotplug.
- Killing or suspending a single thread from outside; process kill and job kill end all threads.
- The ARM port (owner: later).

**Anti-goals**
- A user program that can stall, panic or deadlock the kernel through threads or many cores.
- A program that raises a thread above its job's ceiling, or plants a thread in another process.
- Lost wakeups: a thread blocked forever although what it waits for happened, or its deadline passed, or its process was killed.
- FPU or TLS state leaking between threads or processes.
- A stale TLB entry on any core that reaches memory after it was unmapped and freed.
- Kernel code that only works because there is one core or one thread per process, without saying so in its docs.

## 3. Constraints

- Rust 1.98 stable, no nightly; existing crates (`x86_64` 0.15, `spin` 0.12, `linked_list_allocator` 0.10) plus `sumi-*` crates. No new external crate without a reason written in the plan. [decided, from phase 1–4]
- x86_64 only; CPU-specific code stays under `kernel/src/arch/x86_64` so a later ARM port stays possible. [decided]
- QEMU under TCG emulation on an Apple Silicon Mac. It is slow: every new test must be bounded in time and iterations. QEMU must run the vCPUs truly in parallel (multi-threaded TCG), or races never show; `xtask` passes the accelerator option explicitly. [proposal; builder verifies the option on the installed QEMU]
- The kernel stays soft-float. Only user threads have FPU state.
- All phase 4 rules stay: no ambient authority, rights only shrink, out of memory is an error and never a panic on any user-reachable path, everything a process causes is charged to its job, SIP.
- The invariant added at the end of phase 4 stays: **an address-space lock is never taken with interrupts off**, enforced by an assert (`Process::space()`, `with_space()`).

## 4. Approaches considered

The scheduler shape decides most of the phase. [proposal: designer's pick, owner agreed to the scope it serves]

| | Approach | Trade-off |
|---|---|---|
| **A** | **Per-core run queues, one queue per priority level, idle cores steal work, wake-ups preempt across cores with an IPI** | What the OS design (§5.2) already planned. Scales, keeps threads near their cache. Needs care at three points: a thread still switching out, cross-core preemption, and keeping a high-priority thread from waiting behind a low one on another core. |
| B | One global run queue under one lock | Simplest, and priorities are exact by construction. Every switch on every core takes the same lock; fine at 4 cores, poor later, and it would be rewritten again. |
| C | Per-core queues without stealing; threads placed only at wake-up | Simple, but a core can sit idle while another has a queue of work, and a priority thread can wait behind a long-running one. |

**Picked: A.** It is what the kernel was designed for, and the three hard points are handled in §6.3–6.5.

Two smaller choices with real alternatives:
- **FPU state: eager XSAVE on every switch from or to a user thread** [proposal], not lazy switching through CR0.TS. Lazy switching leaked state across processes on real CPUs (LazyFP, 2018) and adds a trap path; the kernel is soft-float, so eager switching costs one save/restore per user switch.
- **User copies: fault-tolerant copy routines with a fixup table** (the Linux/Zircon "exception table") [proposal], not holding the address-space lock across every copy. A page fault inside a copy routine returns `Fault` to the system call instead of panicking; no lock is held for user-sized work.

## 5. Bringing up the cores (Milestone A)

### 5.1 Start-up [proposal]
- The bootstrap core (BSP) asks Limine for the other cores (the MP request) and starts each one (AP) at a kernel entry with its own boot stack.
- Each AP sets itself up in this order: its own GDT and TSS; the shared IDT; its own guarded IST stacks for #DF, NMI and #MC (the #DF stack becomes a guarded kernel stack, fixing the follow-up); its `PerCpu` and GS base; CR4 bits (SMEP, SMAP, OSFXSR, OSXMMEXCPT, OSXSAVE) and XCR0; the syscall MSRs (`syscall::init` runs on every core); its local APIC and timer (the BSP's calibration is reused); its idle thread. Then it reports in and enters the scheduler.
  - *As built:* CR0.WP, SMEP/SMAP and the FPU set-up (CR0/CR4 bits and XCR0, `fpu::init_core`) come before the `PerCpu` and GS base, so the `PerCpu` records the core's SMAP flag after CR4 is set; the order is otherwise as listed (`cpu::init_core`). Harmless: nothing in between uses per-core state.
- Core numbers are dense indices 0..n (the BSP is 0), separate from APIC ids. `MAX_CPUS = 64`, so a set of cores fits one `u64` mask. Cores beyond it are left parked, with a warning. [builder: the constant]
- An AP that does not report in within a bounded time is logged as failed, and the system runs without it. The boot line lists the cores that came up.
- The TSC is assumed invariant and synchronised across cores (true in QEMU). Each AP compares its TSC with the BSP's at start-up and warns if they differ by more than a bound. [builder: the bound] Real hardware (phase 16) revisits this.

### 5.2 Per-core state [proposal]
`PerCpu` gains: the core index and APIC id; its TSS and IST stacks; its tick count; its run queues (§6); its timer queue (§7.2); a pointer to the running thread (replacing the thread id, so finding the current thread or process never takes a global lock); the IPI mailboxes (§5.3).

- **Ticks:** each core counts its own timer ticks. `time::ticks()` reports core 0's count, so it keeps meaning "250 Hz since boot".
- **SMAP:** a per-core flag. Cores are expected to agree; a core that disagrees is logged.
- **The rule for `PerCpu` references:** a thread can move to another core whenever it is switched out. No code keeps a `&PerCpu` (or a core index) across a point where it may be switched out. The scheduler's docs state this, and the existing code is audited for it (for example `block_on` and `join`).

### 5.3 Inter-processor interrupts [proposal]
Three kinds, each with its own vector:
- **Reschedule:** "look at your run queue now". Sent when a wake-up places a thread on another core with a higher priority than the one running there, and to make a killed thread running in user mode on another core enter the kernel at once.
- **TLB shootdown** (§5.4).
- **Call** (`smp::call_on(cpu, f)`): run a short function on one core and wait for it. Used by tests (for example, to load a TLB entry on core 1) and for rare kernel work.

The IPI handlers run with interrupts off and take no sleeping lock.

### 5.4 TLB shootdown [proposal]
- Every address space keeps the set of cores that currently have it loaded (a `u64` mask). A core joins when it switches to the space and leaves when it switches away. Sumi does not use PCIDs, so a core that switched away holds no stale entries for that space.
- **Unmapping user memory** (`vmo_unmap`, process teardown) flushes the local TLB, then sends a shootdown for the range to every other core in the mask and waits until each has flushed. Above a threshold the targets flush their whole TLB instead of page by page. [builder: the threshold, e.g. 32 pages]
- **Unmapping kernel memory** (freeing a kernel stack) shoots down every core.
- **Frames and virtual ranges are reused only after the shootdown completes.** A memory object's frames are freed only when the object dies, which is after every mapping of it has been shot down. A kernel stack slot goes back to the free list only after its shootdown.
- **Deadlock rule:** a core waits for shootdown acknowledgements with interrupts enabled and holding no spinning lock (`IrqSpinLock` or `SpinLock`). Page-table updates that happen under such a lock (the kernel space's `IrqSpinLock`, for kernel stacks) release it first, then shoot down, then free. A core that is itself waiting still serves incoming shootdowns, because it waits with interrupts on.

### 5.5 Timekeeping and the other per-core follow-ups [proposal]
These come from the follow-ups file, "Phase 5":
- `time.rs` stores `BOOT_TSC` before `TSC_HZ`; `timer_ticks` gets an upper bound; the APIC calibration asserts instead of `.max(1)`; the APIC base MSR's enable and x2APIC bits are checked (Sumi uses xAPIC mode); `on_tick` uses an `AtomicPtr`.
- `Descriptor::tss_segment` gives way to `tss_segment_unchecked` for the per-core TSSs.
- NMI and #MC: the paranoid `GS_BASE` check is added now, because the NMI path may meet a per-core structure on any core. #DB keeps no IST stack while the kernel never programs debug registers (documented).
- `pmm`: `alloc` scans by 64-bit word, not bit by bit; tests at the word boundary; `init` refuses a second call.
- `PerCpu` fields get consistent visibility (all private with accessors); the `kstack.rs` doc is corrected; `logging_under_preemption` asserts that the threads interleaved.
- Kernel-target clippy runs in `cargo xtask test`, and its existing warnings are fixed.

## 6. Scheduling (Milestone A)

### 6.1 Threads in the scheduler [proposal]
- A thread becomes an `Arc<Thread>` with its own small `IrqSpinLock` for its scheduling state (state, priority, the core it last ran on, wait state). Run queues hold `Arc<Thread>`s. The global thread table leaves the hot path: switching, waking and finding the current thread never take a global lock. A registry of threads may remain for listing and tests. [builder]
- **Lock order** (as built; controller rulings S13 and Task 10), outermost first, in two chains:
  1. waiter lists (futex buckets among them), then a core's timer-queue lock, then a thread's own lock, then a core's run-queue lock (and the reaper's queue);
  2. a process's thread-list lock, then the thread registry, a thread's own lock and a core's run-queue lock, in that order. The thread-list lock also nests the process's handle-table lock (`start_created` inserts a new thread's handle under it).

  Waiter lists and timer queues never nest with a thread-list lock, in either direction. A core never holds two run-queue locks at once: stealing takes the victim's run-queue lock alone, then the stolen thread's lock and its own run-queue lock.
- Kernel threads have priorities too (§6.2). Each core's idle thread runs below every level and is never queued.

### 6.2 Priorities [decided: 32 levels and job ceilings; mechanics proposal]
- User levels are 0 (lowest) to 31 (highest). A process's first thread starts at **16**, capped at its job's ceiling; a thread made by `thread_create` starts at its creator's priority.
- **Level 32 is kernel-only** [proposal, designer's call after the builder check]: every kernel thread (the reaper, `kmain`, kernel threads that tests start) runs there, and no user thread or job ceiling can reach it. Kernel threads mostly block, so this costs user programs nothing; without it, a program allowed level 31 could keep every core busy and starve the reaper, so no process would ever be released (an anti-goal). The idle thread stays below everything.
- Each core has one FIFO queue per level and a 32-bit mask of the non-empty levels, so picking the next thread is one bit scan.
- A thread runs until it blocks, yields, exits, is preempted by a higher-priority thread, or uses its time slice (8 ms, 2 ticks). At the end of a slice it goes to the back of its level's queue: round-robin within a level.
- Strict priority means a busy high-priority thread can starve lower *user* threads. That is intended: the job ceiling decides who may use high levels, and init (phase 6) gives them only to drivers and services. It can never starve the kernel's own threads (level 32).

### 6.3 Switching a thread that is still switching out [proposal]
Today a thread is put back on a run queue before `context::switch` has saved its registers. On one core nothing can see that gap; on several, another core could pick the thread up and run it on a half-saved stack (follow-up "Scheduler").
- Each thread has an `on_cpu` flag. It is set when a core switches to the thread and cleared by the **next** thread on that core, in `finish_switch`, after the switch has saved everything (a release store).
- A core that picks a thread whose `on_cpu` is still set spins until it clears (an acquire load) before switching to it. The wait is bounded by the few instructions left in the other core's switch.
- A stealing core skips threads whose `on_cpu` is set.

### 6.4 Where threads run [proposal]
- **New threads** go to the core with the fewest ready threads (a racy read of per-core counters is fine).
- **Waking a thread:** it goes back to the core it last ran on, unless that core is running something of equal or higher priority while another core is idle; then it goes to the idle core. If the target core runs a lower-priority thread, it gets a reschedule IPI (or, if it is the waking core itself, a reschedule on return from the current interrupt or system call).
- **Idle stealing:** a core about to go idle looks at the other cores' queues and takes the highest-priority ready thread that is not `on_cpu`.
- **The tick check:** on every tick each core compares its running thread's priority with the highest ready priority published by the other cores (one atomic per core, updated under its run-queue lock). If another core has a ready thread of higher priority than its own current thread, it steals it. Together with the wake-up IPI this gives the guarantee the tests check: **a ready thread never waits more than one tick while some core runs a lower-priority thread.**

### 6.5 Kernel preemption under SMP [proposal]
- Kernel code stays preemptible except while it holds an `IrqSpinLock` or has interrupts off. A preempted thread may resume on another core (§5.2's rule on `PerCpu` references).
- `IrqOff` may still be held across a switch: the saved interrupt state belongs to the thread, not to the core, and `context::switch` saves and restores RFLAGS. Its doc changes accordingly.

## 7. Waiting, time and the clock (Milestones A and B)

### 7.1 The clock [decided: absolute deadlines; mechanics proposal]
- `clock_get() -> u64`: nanoseconds since boot on the monotonic clock (the TSC-based `time::nanos_since_boot`). It needs no handle: reading the time grants nothing. It joins the list of calls that act on the caller alone.
- **Ruling R16 is reversed:** `wait_one`, `waitset_wait` and `futex_wait` take an **absolute deadline** on that clock. `0` (or any time already past) means poll once; `u64::MAX` means wait without a deadline. This is an ABI change; `sumi-abi`, `sumi-rt` and every test program change with it.
- The clock is monotonic on each core and across cores (TSC assumption, §5.1). A test reads it from threads moving between cores and checks that it never goes backwards.

### 7.2 Timer queue [proposal]
- The scan of the whole thread table when the earliest deadline passes goes away. Each core keeps a **timer queue** of the threads that blocked on it with a deadline, ordered by deadline. The tick looks at the head only.
- It allocates nothing: the queue's nodes live in the waiting thread's wait record on its kernel stack, like the waiter-list nodes. [builder: the structure; a sorted intrusive list is enough at this scale]
- A thread woken before its deadline removes itself from that queue (it knows which core's queue it is in).
- The periodic 250 Hz tick stays.

### 7.3 Waits never keep an object open [proposal]
- `wait_one` stops holding a strong `Arc<End>` (or any strong object reference) while blocked. Like wait-set entries (rulings R15 and R17), it waits through a weak reference plus the handle it was given, and every readiness check confirms that the handle still names the same object.
- **Closing a handle wakes the threads waiting on that object.** A waiter whose handle no longer names the object returns `BadHandle`. So with several threads, one thread closing a handle another is waiting on ends that wait, and the object is not kept open by the waiter.

## 8. Threads (Milestone B)

### 8.1 Creating, ending and joining [decided: own process only, join through handles, the ending rules; mechanics proposal]
- **`thread_create(entry, stack_top, arg) -> thread handle`** creates a thread in the **caller's own process** and starts it: it enters user mode at `entry` with `rsp = stack_top` and `rdi = arg`, FS and GS base 0, and a clean FPU state. The caller allocates the stack itself (for example a memory object mapped read-write). Its priority is the creating thread's priority.
  - There is no way to create a thread in another process. That would let one process run code in another, the power that SIP keeps behind `INSPECT`.
  - It acts on the caller alone, so it needs no handle; the job limits contain it (§8.6).
- **The thread handle** has rights `WAIT | MANAGE | DUPLICATE | TRANSFER` (`THREAD_RIGHTS`). It raises `SIG_EXITED` when the thread has ended, and `thread_status(h)`, which needs `WAIT` like `process_status`, then reports how (the same layout as `ProcessStatus`). **Joining** is wait for `SIG_EXITED`, read the status, close the handle.
- **`thread_self() -> thread handle`** returns a new handle to the calling thread (caller-only), so the first thread can name itself, for example to set its priority.
- **Detaching:** a thread whose handles are all closed runs on; its object is freed once it has ended and nobody holds a handle.
- **`thread_exit(code)`** ends the calling thread only.
- A thread's `SIG_EXITED` is raised once it has been reaped: its kernel stack is freed and its charges are released (as for a process).
- A thread ended because its process ended (§8.2, cases 1, 3 and 4), other than the thread that caused it, reports `Killed { vector: KILL_BY_MANAGE }`. The faulting thread reports `Killed { vector }`; the thread that called `exit(code)` reports `Exited(code)`.
- **`exit(code)`** (today's `SYS_EXIT`, number unchanged) becomes **process exit**: it ends every thread of the process, and the process ends as `Exited(code)`. This is what `std::process::exit` and returning from `main` need. Existing programs keep working unchanged.

### 8.2 How a process ends [decided]
A process ends in exactly one of these ways; the first one to happen decides its status:
1. A thread calls `exit(code)` → `Exited(code)`.
2. Its last thread ends with `thread_exit(code)` → `Exited(code)`.
3. Any thread faults in user mode (an exception it does not handle) → `Killed { vector }`. **A fault now kills the whole process**, as on Unix. Today it kills only the faulting thread, which was the same thing while every process had one thread.
4. It is killed through a process handle or its job → `Killed { vector: KILL_BY_MANAGE }`.

In cases 1, 3 and 4 the kernel kills every other thread of the process. A thread in user mode on another core gets a reschedule IPI and ends at its next kernel entry; a thread blocked in a wait is woken and ends at its system call boundary (as phase 4 does today). The process is released (`Process::ended`) only after its last thread is reaped, and only then is `SIG_EXITED` raised on the process, so the job-accounting guarantee of phase 4 holds unchanged.

### 8.3 Priorities from user space [decided: job ceilings; mechanics proposal]
- **`thread_set_priority(h, priority)`** needs `MANAGE` on the thread handle. A priority above 31 is `Invalid`; above the thread's job's ceiling is `AccessDenied`.
- **The job ceiling:** `JobLimits` gains `max_priority` (a `u64`, like the other fields). As with the other limits, a job's effective ceiling is the lowest of its own value and every ancestor's, and `u64::MAX` means "the parent's". The root job's ceiling is 31. Lowering a job's ceiling later does not lower threads already above it. [proposal: no retroactive change; the process service can re-set them]
- A new process's first thread starts at 16, or at its job's ceiling if that is lower.

### 8.4 FPU, SSE and TLS state [proposal]
- **Eager switching with XSAVE** (§4). At start-up the kernel enables OSFXSR, OSXMMEXCPT and OSXSAVE and sets XCR0 to x87, SSE and AVX, as far as the CPU supports them. [builder: AVX-512 states stay off for now] Every user thread has an XSAVE area sized from CPUID leaf 0xD, allocated with the thread and charged to its job. Without XSAVE the kernel falls back to FXSAVE.
- On a switch away from a user thread the kernel saves its state; on a switch to a user thread it restores it. Kernel threads have none. A new thread starts from the default state (x87 initialised, MXCSR `0x1F80`).
- **#MF and #XM** from user mode are ordinary faults: they kill the faulting process (§8.2), and since the state is per thread they can no longer hit another process.
- **FS and GS base** are saved and restored per user thread. **`set_fs_base(addr)`** (caller-only) sets the calling thread's FS base for thread-local storage; a non-canonical or kernel-half address is `Invalid`. The user GS base stays 0 for now. User-mode `wrfsbase` (CR4.FSGSBASE) is not enabled. [proposal: it would let user code set GS base, which every kernel entry path would then have to distrust]
- **User programs stay soft-float.** The `x86_64-unknown-none` target cannot turn SSE on without nightly or a custom target, which is the `std` port's question (phase 7). Phase 5 tests FPU state with inline assembly that loads and checks XMM registers and MXCSR directly.

### 8.5 Futex [decided: within one process; mechanics proposal]
- **`futex_wait(addr, expected, deadline)`**: if the 32-bit word at `addr` (4-byte aligned, or `Invalid`) still holds `expected`, block until woken or until the deadline; otherwise return at once with a new error, `ValueChanged`. The check and the decision to block are atomic with respect to `futex_wake`, so no wake-up between them is lost. A killed thread returns at once, like every other wait.
- **`futex_wake(addr, count) -> woken`** wakes up to `count` threads waiting on `addr` in the caller's process, oldest first.
- Futexes are keyed by (process, user address). The kernel allocates nothing for them: a fixed table of hashed buckets, each a waiter list with its own lock; the waiter's node lives on its kernel stack.
- Reading the word happens under the bucket lock with the fault-tolerant copy (§8.7): four bytes, so interrupts off is fine. An unmapped or unreadable address is `Fault`.
- Both calls act on the caller's own memory, so they need no handle (caller-only).
- `sumi-rt` gets a small `Mutex` built on them (a three-state lock word), used by the demo and the tests.

### 8.6 Accounting [proposal]
- `JobLimits` gains `threads` (like `processes`). Every user thread, the first one included, is charged: one `Threads` unit, its kernel stack frames, its `Thread` object and XSAVE area (`KernelBytes`). The `Thread` object's charge is released when its last reference goes (it can outlive the thread through a handle, like a process object).
- `thread_create` over the limit, or with no memory, is `NoMemory`; nothing is left allocated.
- The phase 4 test of exact accounting is extended. Also: four threads spinning at level 31 on every core do not stop another process from being torn down and its job's usage returning to the start.
- The phase 4 test of exact accounting, more: a process that creates and ends many threads, some joined, some detached, some killed mid-wait, returns its job's usage to the starting values.

### 8.7 User copies that survive unmapping [proposal]
- The copy routines (`copy_from_user`, `copy_to_user`, the futex word read) run inside a **fixup table**: if a page fault hits one of them on a user address, the fault handler resumes at the routine's fixup, which clears AC (`clac`) and returns `Fault`. Any other kernel page fault still panics.
- The check-then-copy reasoning of phase 4 ("only this thread can unmap") goes. The early range checks may stay where a system call must report `Fault` before doing anything, but correctness never depends on them, and they take the address-space lock only where they still exist.
- **The commit-point rule.** A system call that changes state and then reports to user memory follows one pattern: copy everything large *before* the commit point, while nothing has changed yet. After the commit, write only small results (a handle value, a message's handle list, an info struct), under the lock that made the commit, with the fault-tolerant copy. If that write faults, undo the commit under the same lock and return `Fault`. Applied to:
  - `channel_read`: the payload is copied to the user buffer while the message is still queued (it cannot change). Then, under the channel and handle-table locks, the message is taken off the queue, its handles go into the table, and the handle values and `MsgInfo` are written. If that write faults, the handles come out of the table, back into the message, and the message goes back to the head of its queue. Nothing is lost.
  - `spawn`: the new process's handle value is written under the handle-table lock before the child starts. If that write faults, the handle is removed and the prepared child is dropped without ever running.
  - The peek-and-retry loop added at the end of phase 4 is replaced by this.
- A copy into a page that another thread unmaps at the same moment either completes into the old frame (which is not freed until the shootdown of §5.4 completes) or faults. It never reaches freed memory.

### 8.8 Kernel locks for threads [proposal]
- **The address-space lock becomes a sleeping lock** (a kernel `Mutex` built on `block_on`): a thread that finds it held blocks instead of spinning. Its rules stay: never taken with interrupts off (the assert stays), never two address-space locks at once (ruling R21).
- **A thread holding another process's address-space lock runs at level 32** (controller ruling S21, added after the final review): from before it takes the lock until after it lets go (`Process::with_space`, `sched::raise_ceiling`). The reaper takes that lock to release an ended process; without the ceiling, a reader at a low user level preempted by level-31 threads on every core would hold it for good, and nothing would be reaped again (§6.2, §8.6). A priority ceiling for this one lock, not priority inheritance, which stays a non-goal. A `thread_set_priority` meanwhile applies when the lock is released; a kill meanwhile keeps the thread at 32.
- **No last reference is dropped under a spinning lock** for objects whose teardown does work (processes, channel ends, memory objects, threads). Code that might drop one there (the `still_named` readiness check, the channel cycle walk under `OWNER_LOCK`) moves the reference out and drops it after the lock is released. A debug-only check in `Process` and `End` teardown asserts that interrupts are on.
- **`OWNER_LOCK`** (the global channel owner lock) is taken only when a message carries channel ends, not on every read and write.
- Each phase 4 module doc that says "one thread per process" or "one CPU" is rewritten to state the real rule.

## 9. ABI changes [proposal; numbers fixed in the plan]

| Call | Arguments | Result | Authority |
|---|---|---|---|
| `thread_create` | entry, stack_top, arg | thread handle | caller-only |
| `thread_exit` | code | does not return | caller-only |
| `thread_self` | — | thread handle | caller-only |
| `thread_status` | h, out | a `ProcessStatus` image | `WAIT` on the thread |
| `thread_set_priority` | h, priority | 0 | `MANAGE` on the thread; ≤ job ceiling |
| `set_fs_base` | addr | 0 | caller-only |
| `futex_wait` | addr, expected, deadline | 0 | caller-only |
| `futex_wake` | addr, count | woken | caller-only |
| `clock_get` | — | ns since boot | caller-only |
| `cpu_current` | — | index of the core the caller runs on | caller-only |

Changed:
- `exit` is process exit (§8.1).
- `wait_one`, `waitset_wait`: the deadline is absolute (§7.1).
- `JobLimits` gains `threads` and `max_priority`.
- New error `ValueChanged` (futex).
- `wait_one` can return `BadHandle` when the handle is closed during the wait (§7.3).
- New object type `Thread` (`WrongType` where a thread handle is used for another object, and the reverse).
- The list of caller-only calls in the global constraints grows to: `exit`, `thread_exit`, `yield`, `handle_close`, `thread_create`, `thread_self`, `set_fs_base`, `futex_wait`, `futex_wake`, `clock_get`, `cpu_current`.

`cpu_current` [proposal, designer's call after the builder check] tells a thread which core it ran on at the moment of the call. It is a hint (the thread may move right after), used by the demo and by tests that check placement. A system call rather than `rdpid`/`IA32_TSC_AUX`, so the contract stays the same on another architecture.

Every struct copied to user memory keeps ruling R12: written from a zeroed byte image, its size pinned by a host layout test.

## 10. Testing [proposal]

- **Everything runs at `-smp 4` with multi-threaded TCG.** `cargo xtask test` also boots once at `-smp 1` (the normal boot plus a short smoke subset), so the single-core path keeps working. [builder: the subset]
- **SMP, Milestone A:**
  - all cores come up; the boot line; each core's idle thread and ticks;
  - TLB shootdown: map a page, load it on core 1 through `smp::call_on`, remap the address to another frame on core 0, read it on core 1 again and see the new frame;
  - a thread that is still switching out is never run elsewhere (a ping-pong stress test between cores);
  - priority: four spinning threads at 16 fill the cores, a thread at 24 blocked with a deadline wakes within one tick of it; job ceiling refusals;
  - channels across cores: many threads in several processes pass messages; per-channel order is kept, nothing is lost, accounting is exact afterwards;
  - spawn and kill storms across cores.
- **Threads, Milestone B** (hostile and normal test programs, like phase 4's):
  - create, join, detach, `thread_exit`, process `exit` with threads blocked and running, a fault in one thread killing the process, process kill with threads in user mode on every core (ends within a bounded number of ticks);
  - FPU: threads on several cores load distinct XMM and MXCSR values, get preempted and migrated, and check them; the same across two processes;
  - TLS: each thread sets its own FS base and reads its own thread-local value;
  - futex: the mutex-protected counter across four cores is exact; `ValueChanged`; deadline timeout; kill while futex-waiting; misaligned and unmapped addresses;
  - unmap races: one thread `channel_read`s into a buffer another thread unmaps → `Fault`, and the message is still there to read; a spawn whose output address is unmapped → `Fault`, no child, accounting back to the start;
  - closing a handle another thread waits on → that wait returns `BadHandle`;
  - thread limit and out-of-memory on `thread_create` leave nothing allocated;
  - the clock never goes backwards across cores.
- **Panics on SMP:** a kernel panic stops the other cores (an IPI that halts them) before it prints, so the panic message is whole and `should_panic` tests still exit cleanly.
- **Phase 4 tests that assume one core** (exact log order, "the other thread cannot have run yet") are rewritten to state what they really need.
- **Soak:** the full suite runs repeatedly (phase 4 did 10 runs) to shake out races before the final review. [builder: count, bounded by wall-clock time]

## 11. Left to the builder
- Syscall numbers and argument order (the plan fixes them).
- The data structures for run queues, the timer queue, the futex buckets and the thread registry.
- The IPI vector numbers (avoid the ktest vectors 0x40, 0x42 and 0xc8).
- The shootdown threshold, the AP start-up timeout, the TSC skew bound.
- How the `-smp 1` smoke subset is chosen.
- The order of work inside each milestone.
