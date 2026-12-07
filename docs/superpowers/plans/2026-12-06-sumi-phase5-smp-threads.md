# Sumi Phase 5 (All Cores, Priorities, User Threads) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Every core runs threads, scheduled by priority under job ceilings. User programs create, join and end threads that keep their own FPU and TLS state, synchronise through futexes, and read an absolute clock. Nothing they do on any number of cores panics, stalls or leaks the kernel.

**Architecture:**
- **Milestone A (Tasks 1–7), SMP:**
  - per-core GDT/TSS/IST/ticks;
  - a scheduler of `Arc<Thread>`s on per-core priority queues, with an `on_cpu` hand-off;
  - per-core timer queues and absolute deadlines;
  - AP bring-up through Limine;
  - IPIs (reschedule, TLB shootdown, call, halt);
  - the SMP lock fixes;
  - then placement, stealing and cross-core preemption.
- **Milestone B (Tasks 8–12), threads:**
  - fault-tolerant user copies with a fixup table;
  - eager XSAVE and FS base per thread;
  - thread objects and syscalls with the process-ending rules;
  - futexes;
  - the demo and a soak.
- The phase runs start to finish without the owner. Every decision is in the spec or here.

**Tech Stack:** Rust 1.98 stable (no nightly). Existing crates only (`x86_64` 0.15.5, `spin` 0.12, `linked_list_allocator` 0.10), plus `sumi-abi`, `sumi-elf`, `sumi-rt`. QEMU `-smp 4`, multi-threaded TCG.

**Spec:** `docs/superpowers/specs/2026-12-06-sumi-smp-threads-design.md`. Also read:
- the "Phase 5" and "Before phase 6" sections of `docs/superpowers/plans/2026-12-06-sumi-foundations-followups.md` (on `main`);
- `docs/superpowers/specs/2026-12-06-security-ipc-design.md`, for the phase 4 rules this phase keeps.

## Global Constraints

All Global Constraints of `docs/superpowers/plans/2026-12-06-sumi-foundations.md` and `docs/superpowers/plans/2026-12-06-sumi-phase4-ipc.md` still apply. In short: MIT; Rust 1.98, no nightly; x86_64 only, with CPU-specific code under `kernel/src/arch/x86_64`; Limine; the test exit codes; no ambient authority; rights only shrink; out of memory is an error and never a panic on a user-reachable path; everything is charged to the job; SIP; ruling R12 (every struct copied to user memory comes from a zeroed byte image, and its size is pinned by a host layout test).

**Phase 5 additions:**
- **QEMU:** `xtask` passes `-accel tcg,thread=multi` with `-smp 4`. `cargo xtask test` runs the full suite at `-smp 4`. It also boots once at `-smp 1` with `ktest=smp1_smoke`.
- **An address-space lock is never taken with interrupts off.** The assert in `Process::space()`/`with_space()` stays, and it holds for the sleeping lock too.
- **No `&PerCpu` (or core index) is kept across a point where the thread may be switched out.**
- **No last reference to a `Process`, channel `End`, `MemoryObject` or `Thread` is dropped while a spinning lock is held** (`IrqSpinLock`, `SpinLock`). Move it out and drop it after unlocking.
- **A shootdown is waited for with interrupts on and no spinning lock held.** Frames and virtual ranges are reused only after it completes.
- **Lock order:**
  1. waiter lists / futex buckets;
  2. a thread's own lock;
  3. a core's run-queue lock.

  Never two run-queue locks at once, stealing included: a steal takes the victim's run-queue lock alone, then the stolen thread's lock and its own run-queue lock. (Corrected after the final review: an earlier draft said stealing took a second run-queue lock in core-index order; the code never did.)
- **Constants** (`sumi-abi` unless marked kernel):

| Name | Value | Name | Value |
|---|---|---|---|
| `PRIORITY_MIN` | 0 | `MAX_CPUS` (kernel) | 64 |
| `PRIORITY_DEFAULT` | 16 | `SHOOTDOWN_FULL_FLUSH_PAGES` (kernel) | 32 |
| `PRIORITY_MAX` | 31 | `AP_START_TIMEOUT_NS` (kernel) | 5 000 000 000 |
| `KERNEL_PRIORITY` (kernel) | 32 | `SLICE_TICKS` (kernel, unchanged) | 2 |
| `VECTOR_RESCHEDULE` (kernel) | 0xF0 | `VECTOR_SHOOTDOWN` (kernel) | 0xF1 |
| `VECTOR_CALL` (kernel) | 0xF2 | `VECTOR_HALT` (kernel) | 0xF3 |

  The ktest vectors 0x40, 0x42 and 0xC8 stay reserved.
- **New syscalls:**

| Name | No. | Args → result |
|---|---|---|
| `SYS_THREAD_CREATE` | 28 | entry, stack_top, arg → thread handle |
| `SYS_THREAD_EXIT` | 29 | code → never returns |
| `SYS_THREAD_SELF` | 30 | → thread handle |
| `SYS_THREAD_STATUS` | 31 | h, out: *mut ProcessStatus → 0 (needs `WAIT`) |
| `SYS_THREAD_SET_PRIORITY` | 32 | h, priority → 0 (needs `MANAGE`) |
| `SYS_SET_FS_BASE` | 33 | addr → 0 |
| `SYS_FUTEX_WAIT` | 34 | addr, expected: u32, deadline_ns → 0 |
| `SYS_FUTEX_WAKE` | 35 | addr, count → woken |
| `SYS_CLOCK_GET` | 36 | → ns since boot |
| `SYS_CPU_CURRENT` | 37 | → core index |

- **Other ABI changes:**
  - `SYS_EXIT` (2) is process exit.
  - The `wait_one`/`waitset_wait` deadline is absolute (`0` polls, `WAIT_FOREVER = u64::MAX`).
  - `Error::ValueChanged = -11`.
  - `THREAD_RIGHTS = WAIT | MANAGE | DUPLICATE | TRANSFER`.
  - `JobLimits` becomes `{ kernel_bytes, frames, processes, threads, max_priority }`, all `u64`, 40 bytes; `u64::MAX` means "the parent's".
  - Caller-only calls: `exit`, `thread_exit`, `yield`, `handle_close`, `thread_create`, `thread_self`, `set_fs_base`, `futex_wait`, `futex_wake`, `clock_get`, `cpu_current`.
- **Kernel stays soft-float; user programs stay soft-float** (`x86_64-unknown-none`). FPU tests use inline asm on fixed registers (`movq xmm0, {r}`) with no `xmm` operands.
- **Test programs** live in `user/testprogs/src/bin/<name>.rs`. Each is registered in `xtask/src/user.rs` and included in `kernel/src/user/mod.rs` as `TEST_<NAME>_ELF` (the phase 4 pattern). Ktests use `ktest!(name, { .. })`.
- **Every new test is bounded:** no loop without an iteration cap or a deadline. Assertions about time allow for TCG (ticks, not wall-clock milliseconds, unless stated).

## Review Focus

1. **`thread_create` racing a process kill or `exit` on another core** must either fail (`Invalid`) or create a thread that is killed before it reaches user mode. No thread may run user code after its process's status is set. Test: `create_racing_exit` (Task 10).
2. **A `futex_wake` on one core between another core's value check and its block** must wake it. Test: `futex_no_lost_wakeup` (Task 11).
3. **Two cores shooting down to each other at the same time** must not deadlock. Test: `crossed_shootdowns` (Task 5).
4. **A thread stolen to another core while it is in its old core's timer queue** keeps its deadline: it wakes once, on time, and the node is unlinked from the right queue. Test: `stolen_thread_keeps_deadline` (Task 7).
5. **A process released while a sibling thread is still inside a system call on another core** must not happen. Release waits until the last thread is reaped. Test: `exit_while_sibling_in_syscall` (Task 10).

---

## Milestone A: SMP

### Task 1: Per-core foundations on the bootstrap core

**Files:**
- Create: `kernel/src/arch/x86_64/cpu.rs`
- Modify: `kernel/src/arch/x86_64/{percpu.rs,gdt.rs,idt.rs,apic.rs,trap.rs,syscall.rs,mod.rs}`, `kernel/src/time.rs`, `kernel/src/mm/{pmm.rs,kstack.rs}`, `crates/sumi-pmm/src/lib.rs`, `kernel/src/main.rs`, `kernel/src/sched/mod.rs` (the `logging_under_preemption` assert), `xtask/src/{main.rs,qemu.rs}`

**Interfaces:**
- Produces:
  - `cpu::init_core(index: u32, apic_id: u32)` runs every per-core step of spec §5.1 except the idle thread: GDT+TSS, IDT load, guarded IST stacks (#DF, NMI, #MC), `PerCpu` + GS base, CR4 (SMEP, SMAP), `syscall::init`. The BSP calls `cpu::init_core(0, bsp_apic_id)` instead of today's separate calls.
  - `gdt::CoreTables`: one GDT and one TSS per core, leaked `'static`, built with `Descriptor::tss_segment_unchecked`.
  - `gdt::set_kernel_stack(top)` writes the *current core's* TSS.
  - `PerCpu` gains `index: u32`, `apic_id: u32`, `ticks: AtomicU64`, `smap: bool`, `tables: &'static CoreTables`. All its fields are private, with accessors. Add `percpu::index() -> u32` and `percpu::for_each(f)` over the cores that came up (Task 4 fills them).
  - `time::ticks()` returns core 0's tick count. `time::on_tick` stores an `AtomicPtr`, and `time::init` stores `BOOT_TSC` before `TSC_HZ`.
  - `apic::init` asserts on a zero calibration count and checks the APIC base MSR (enabled, not x2APIC). It also exposes `apic::timer_initial_count()` so APs reuse the calibration.
  - `pmm::alloc` scans 64-bit words. `pmm::init` panics on a second call.
  - `trap.rs` gets the paranoid `GS_BASE` check on NMI and #MC (compare with the kernel half; swap if needed).
  - `xtask`:
    - `-accel tcg,thread=multi` in `base_command`;
    - `cargo xtask test` runs `cargo clippy -p kernel --target x86_64-unknown-none --features ktest -- -D warnings` and fails on findings.
- Folds in the follow-ups: the `kstack.rs` doc; `timer_ticks` gets an upper bound (`n <= 5 * 25 + 5` in 100 ms); `logging_under_preemption` asserts interleaving; `PerCpu` visibility.

- [ ] **Step 1: Write the failing tests.**
  - `ktest!(core_tables_are_per_core)`: `percpu::current().tables()` is not the address of any static, and `gdt::set_kernel_stack(x)` is visible in that core's TSS `privilege_stack_table[0]`.
  - `ktest!(double_fault_stack_is_guarded)`: the IST1 top lies in the kstack window, and the page below its stack is unmapped (`vmm::kernel().lock().translate(..)` is `None`).
  - `ktest!(ticks_are_per_core)`: the current core's `ticks()` advances by ≥ 5 in 100 ms, and `time::ticks()` equals core 0's.
  - Host tests in `sumi-pmm`: allocation at frames 63, 64 and 127, across the word boundary.
  - The `timer_ticks` upper bound.
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL (compile errors for the missing accessors).
- [ ] **Step 3: Implement** as listed in Interfaces. The #DF stack becomes a `kstack::alloc()` stack. IST stacks are therefore allocated after the heap, so `cpu::init_core` runs after `mm::heap::init`.
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS; clippy clean; the boot log is unchanged.
- [ ] **Step 5:** Commit (`feat: per-core GDT, TSS, IST stacks and ticks; kernel clippy in xtask`).

### Task 2: Scheduler of `Arc<Thread>` with priority queues and the switch hand-off (one core)

**Files:**
- Create: `kernel/src/sched/runqueue.rs`
- Modify: `kernel/src/sched/{mod.rs,thread.rs}`, `kernel/src/arch/x86_64/percpu.rs`, `kernel/src/sync.rs` (`IrqOff` doc), `kernel/src/user/process.rs`, `kernel/src/object/wait.rs`

**Interfaces:**
- Produces:
  - `pub struct Thread`, shared as `Arc<Thread>`:
    - `id: ThreadId`, `name`, `process: Option<Arc<Process>>`;
    - `sched: IrqSpinLock<SchedState { state, priority: u8, last_cpu: u32, wait: WaitState, kill: bool, detached: bool, joiner }>`;
    - `on_cpu: AtomicBool`;
    - the kernel stack and its `saved_rsp`, in an `UnsafeCell` written only by `context::switch`.
  - `PerCpu.current: AtomicPtr<Thread>` (a pointer to the running `Arc<Thread>`'s contents). It replaces the thread id, so `sched::current() -> Arc<Thread>` and `sched::current_process()` take no global lock.
  - `runqueue::RunQueue` holds 33 FIFO levels (`0..=32`, where 32 is `KERNEL_PRIORITY`), a `u64` mask of the non-empty levels and a `ready_count`:
    - `push(Arc<Thread>)`;
    - `pop_highest() -> Option<Arc<Thread>>`;
    - `highest() -> Option<u8>`;
    - `steal_highest_not_on_cpu() -> Option<Arc<Thread>>`, used in Task 7.
  - The `on_cpu` hand-off of spec §6.3:
    - `schedule` sets `next.on_cpu = true` before switching;
    - `finish_switch` clears the previous thread's `on_cpu` with `Release`;
    - a core about to switch to a thread spins while `on_cpu` is set (`Acquire`).
  - `sched::set_priority(&Arc<Thread>, u8)` re-queues a ready thread at its new level. If the running thread's priority drops below the highest ready level, it reschedules.
  - Kernel threads (`spawn_kernel`, the reaper, `kmain`) run at `KERNEL_PRIORITY`. A user process's first thread runs at `min(PRIORITY_DEFAULT, job ceiling)`; the ceiling arrives in Task 10, so until then it is `PRIORITY_DEFAULT`.
  - Keep a registry `THREADS: IrqSpinLock<BTreeMap<ThreadId, Weak<Thread>>>` for lookup by id (tests, `kill_thread`). It is **never** taken by `schedule`, `block_on`, `wake_waiter` or `tick`.
  - Every public `sched` function keeps its name and meaning. Only the id-based internals change.

- [ ] **Step 1: Write the failing ktests.**
  - `priority_runs_highest_first`: spawn kernel threads A at 10 and B at 20 while the test thread holds the CPU (interrupts off). Then yield. B's recorded order index < A's.
  - `same_level_round_robin`: three threads at 16 that each record and yield 3 times. The record is `a b c a b c a b c`.
  - `kernel_level_preempts_user_level`: a user `spin` process at 16 runs; a kernel thread at 32 wakes from `block_on` with a deadline and records a tick count. That count is ≤ the deadline tick + 1.
  - `current_without_global_lock`: hold `THREADS` from a helper (interrupts off) and call `sched::current()` from the same core. It must not deadlock (a bounded `try` loop must succeed).
  - Update the existing `sched` tests that read `ThreadId` internals.
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces. The `IrqOff` doc changes to say: "may be held across a switch; the saved state is the thread's (RFLAGS is part of `context::switch`), not the core's". Audit `block_on`, `join`, `end`, `finish_switch` and `exit_if_killed` for a `&PerCpu` kept across `schedule`, and re-read `percpu::current()` after each switch.
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS, all 138 phase 4 ktests included.
- [ ] **Step 5:** Commit (`feat: Arc<Thread> scheduler with priority levels and switch hand-off`).

### Task 3: Clock syscall, absolute deadlines and per-core timer queues

**Files:**
- Create: `kernel/src/sched/timer.rs`
- Modify: `kernel/src/sched/{mod.rs,thread.rs}`, `kernel/src/object/wait.rs`, `kernel/src/user/syscalls/{mod.rs,channel.rs}`, `crates/sumi-abi/src/lib.rs`, `user/sumi-rt/src/lib.rs`, `user/testprogs/src/bin/{wait_rules.rs,blocker.rs,..}` (every caller of a timeout)

**Interfaces:**
- Produces (`sumi-abi`):
  - `SYS_CLOCK_GET = 36`.
  - Rewrite the `SYS_WAIT_ONE` and `SYS_WAITSET_WAIT` docs: `deadline_ns` is absolute on the `clock_get` clock; any past value polls once; `WAIT_FOREVER` never times out.
- Produces (`sumi-rt`):
  - `clock_get() -> u64`;
  - `wait_one(h, signals, deadline_ns)` and `waitset_wait(ws, deadline_ns)`, with the parameters renamed;
  - `deadline_after(ns: u64) -> u64` (saturating add to `clock_get()`).
- Produces (kernel):
  - `timer::TimerQueue` per core, in `PerCpu`: an intrusive list sorted by deadline, its nodes in the waiting thread's `WaitState` on its kernel stack.
    - `insert(node)`;
    - `remove(node)`, which looks up the core through `node.cpu`;
    - `expire(now, f)`: called from `tick` with the head only.
  - `block_on(.., deadline)` inserts into the current core's queue and records the core in the node. A thread woken early removes its node under that core's queue lock.
  - `wake_expired` no longer scans threads, and `NEXT_DEADLINE` goes away.

- [ ] **Step 1: Write the failing tests.**
  - Host layout and value tests for the new constants.
  - `wait_rules` is updated to absolute deadlines and gains:
    - `clock_get` is nonzero and non-decreasing over 1000 calls;
    - `wait_one(h, SIG_READABLE, 0)` on an empty channel gives `TimedOut` at once;
    - `wait_one(.., deadline_after(20_000_000))` gives `TimedOut`, and `clock_get()` afterwards ≥ that deadline;
    - a deadline already in the past polls once.
  - `ktest!(timer_queue_no_scan)`: block 200 kernel threads with deadlines 1 s ahead, then measure one `tick()` (TSC). It costs about the same as with 0 blocked threads (ratio < 4).
  - `ktest!(early_wake_unlinks_timer)`: a thread with a 1 s deadline is woken through its list at 10 ms. The core's timer queue is then empty.
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: clock syscall, absolute wait deadlines, per-core timer queues`).

### Task 4: Bring up the other cores; IPIs; panics stop all cores

**Files:**
- Create: `kernel/src/arch/x86_64/smp.rs`
- Modify: `kernel/src/boot.rs` (Limine MP request), `kernel/src/arch/x86_64/{apic.rs,idt.rs,cpu.rs,percpu.rs}`, `kernel/src/main.rs`, `kernel/src/panic.rs`, `kernel/src/sched/mod.rs`, `xtask/src/main.rs`

**Interfaces:**
- Produces:
  - `smp::start_aps()`:
    - called by `kmain` after `sched` structures exist and before the first user process;
    - starts every Limine CPU with index < `MAX_CPUS` at `ap_entry`, on a fresh kstack;
    - waits up to `AP_START_TIMEOUT_NS` for each to report in;
    - logs `kok!(tag: "cpu", "cores 1 2 3 up")`, listing the indices that came up, or `kwarn!` naming those that failed.
  - `ap_entry`:
    - runs `cpu::init_core(index, apic_id)` and starts the local APIC timer with `apic::timer_initial_count()`;
    - creates its idle thread and checks that `time::nanos_since_boot()` ≥ the value the BSP published when it started this AP, with `kwarn!` otherwise;
    - reports in, enables interrupts and enters `sched::run_ap()`, which runs the idle loop.
    - In this task an AP's queue is never given threads (placement comes in Task 7), so APs only idle and take IPIs.
  - `apic::send_ipi(apic_id, vector)` and `apic::send_ipi_all_but_self(vector)` (xAPIC ICR).
  - `smp::call_on(cpu: u32, f: fn(usize) -> usize, arg: usize) -> usize`:
    - runs `f(arg)` on core `cpu` in its `VECTOR_CALL` handler, with interrupts off;
    - waits (interrupts on) for the result;
    - runs inline when `cpu` is the caller's core.
  - `smp::cores() -> u32`, the number that came up.
  - `VECTOR_RESCHEDULE`: its handler marks the core's run queue "check now" and returns. Preemption follows at interrupt return, through the same path as the tick.
  - `VECTOR_HALT`: `cli; hlt` forever. `panic.rs` sends it to all other cores before printing.
- `xtask test` adds the boot `-smp 1` with `ktest=smp1_smoke`. That test spawns `exit_zero` and runs one channel round trip; xtask requires its ok line and exit 33.

- [ ] **Step 1: Write the failing ktests.**
  - `all_cores_up`: `smp::cores() == 4` under `-smp 4`, and each `percpu::for_each` entry has a distinct index and APIC id.
  - `call_on_runs_there`: for each core c, `smp::call_on(c, |_| percpu::index() as usize, 0) == c`.
  - `aps_tick`: each AP's `ticks` advances by ≥ 5 in 100 ms (read through `call_on`).
  - `smp1_smoke` as above.
  - `should_panic` `panic_halts_other_cores`: a panic on core 0 while core 2 loops writing serial through `call_on`. The panic line appears whole (the xtask check is on the ok line).
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS. The normal boot log shows `cpu  cores 1 2 3 up  ok`.
- [ ] **Step 5:** Commit (`feat: bring up all cores; IPIs; panics halt every core`).

### Task 5: TLB shootdown

**Files:**
- Create: `kernel/src/arch/x86_64/tlb.rs`
- Modify: `kernel/src/mm/{vmm.rs,kstack.rs}`, `kernel/src/user/process.rs`, `kernel/src/sched/mod.rs` (the active mask on switch)

**Interfaces:**
- Produces:
  - `AddressSpace` gains `active: AtomicU64`, the mask of cores that have it loaded. In `vmm::switch_to`:
    - set the incoming space's bit **before** writing CR3;
    - clear the outgoing space's bit **after** writing CR3.
  - `tlb::shootdown(mask: u64, range: Range<VirtAddr>)`:
    - flushes locally if the current core is in `mask`;
    - sends `VECTOR_SHOOTDOWN` to the others in `mask` with the range in a per-target mailbox;
    - waits, interrupts on and no spinning lock held (debug-assert both), until each has acknowledged;
    - targets do `invlpg` per page, or a full flush past `SHOOTDOWN_FULL_FLUSH_PAGES`.
  - `AddressSpace::unmap_object` and the address-space teardown call `tlb::shootdown(self.active, range)` before they return the object or free page tables.
  - `kstack::free`:
    - unmaps under the kernel-space lock and releases it;
    - then `tlb::shootdown(all_cores, range)`;
    - then returns the slot and frames.
- Consumes: `smp::call_on` (tests), `apic::send_ipi`.

- [ ] **Step 1: Write the failing ktests.**
  - `shootdown_reaches_other_core`:
    - map a kernel test page V → frame X holding `0xAA`, and read V on core 1 via `call_on` (fills its TLB);
    - unmap V and map it → frame Y holding `0xBB`, through a test-only `vmm` helper that calls `tlb::shootdown(all, V)`;
    - read V on core 1 again. Expect `0xBB`.
  - Mutation check: with the shootdown call removed the test must fail. Record it in the report.
  - **Review Focus 3**, `crossed_shootdowns`: core 0 and core 1 (via `call_on` starting a kernel thread there) each run 200 shootdowns aimed at the other. Both finish within 10 s.
  - `user_unmap_shoots_down`: a ktest process maps a VMO; it is "active" on two cores via a test hook. `vmo_unmap` sends a shootdown to the other core (count acknowledgements in a test counter).
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: TLB shootdown for user and kernel unmaps`).

### Task 6: SMP locking fixes

**Files:**
- Modify: `kernel/src/sync.rs` (new `Mutex`), `kernel/src/user/process.rs`, `kernel/src/user/usercopy.rs`, `kernel/src/object/{wait.rs,channel.rs,handle.rs}`, `kernel/src/user/syscalls/{channel.rs,handle.rs}`, `crates/sumi-abi/src/lib.rs` (`SYS_WAIT_ONE` doc)

**Interfaces:**
- Produces:
  - `sync::Mutex<T>`: a sleeping lock. `lock()` blocks through `sched::block_on` on the mutex's `WaiterList` while it is held, and hands off FIFO. `lock()` asserts that interrupts are on.
  - `Process.space` becomes `Mutex<Option<AddressSpace>>`. `Process::space()` and `with_space()` keep their signatures and the interrupts-on assert. Ruling R21 stays: never two address-space locks at once.
  - `still_named` returns any `Arc<Process>` it upgraded to its caller instead of dropping it. Readiness checks collect such references in a fixed `[Option<Arc<Process>>; WAITSET_MAX]` and drop them after the lock is released.
  - The channel cycle walk does the same with `Arc<End>`s.
  - `OWNER_LOCK` is taken by `End::write`/`End::read` only when the message carries at least one channel end.
  - `wait_one` holds a `Weak` reference to the object plus `(process, handle)`, and re-checks `still_named` on every readiness check (rulings R15/R17 applied to single waits).
  - `handle_close` and a handle moving out in `channel_write` call `wake_all` on the object's waiter list. A waiter whose handle no longer names the object returns `BadHandle`.
  - `Process` and `End` teardown `debug_assert!(interrupts::are_enabled())`.
  - Module docs that say "one thread per process" or "one CPU" are rewritten to state the real rule (`usercopy`, `process`, `wait`, `channel`, `sched`).

- [ ] **Step 1: Write the failing ktests.**
  - `space_mutex_sleeps`: kernel thread A holds `p.space()` and blocks 20 ms with a deadline. Thread B calls `p.space()`. B's state while waiting is `Blocked`, not running (sample it from a third thread).
  - `close_wakes_waiter`: a kernel helper process blocks in `wait_one` on a channel end's handle h; a second kernel thread removes h from that process's table. The wait returns `BadHandle`, and the end's peer sees `SIG_PEER_CLOSED`.
  - `owner_lock_only_with_ends`: count `OWNER_LOCK` acquisitions (ktest counter) over 100 plain writes and reads. The count is 0.
  - `no_drop_under_spinlock`: an `IrqSpinLock`-held section that would drop the last `Arc<Process>` in `still_named` is driven by a test. The process teardown runs with interrupts on (it asserts).
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS.
- [ ] **Step 5:** Commit (`fix: sleeping address-space lock, no drops under spin locks, waits never keep objects open`).

### Task 7: Scheduling on every core

**Files:**
- Modify: `kernel/src/sched/{mod.rs,runqueue.rs,timer.rs}`, `kernel/src/arch/x86_64/{smp.rs,trap.rs,syscall.rs}`, `kernel/src/user/{process.rs,syscalls/mod.rs}`, `crates/sumi-abi/src/lib.rs`, `user/sumi-rt/src/lib.rs`, the ktests that assume one core (`user_exceptions_kill_only_the_thread`, `logging_under_preemption`, every exact-order log compare)
- Create: `user/testprogs/src/bin/{pingpong.rs,chan_storm.rs}`

**Interfaces:**
- Produces:
  - `sched::place(t: Arc<Thread>)`, the one entry point for every new or woken thread, per spec §6.4:
    - a new thread goes to the core with the lowest `ready_count`;
    - a woken thread goes to `last_cpu`, unless that core runs priority ≥ the thread's while another core is idle, in which case it goes to the idle core;
    - if the target core runs lower priority, it gets `VECTOR_RESCHEDULE`, or a local "reschedule on return".
  - Each core publishes `highest_ready: AtomicU8` (255 = none), updated under its run-queue lock.
  - **Idle stealing:** the idle loop, before `hlt`, steals `steal_highest_not_on_cpu()` from the core with the highest `highest_ready`.
  - **The tick check:** if some other core's `highest_ready` > the current thread's priority, steal from it, then switch.
  - `kill_thread` on a thread running in user mode on another core sends `VECTOR_RESCHEDULE` to that core. The existing `exit_if_killed` on the interrupt return ends the thread.
  - `SYS_CPU_CURRENT = 37` → `percpu::index()`; `sumi_rt::cpu_current() -> u32`.
  - A ktest-only kernel helper, `sched::set_priority_of_process_thread(p, prio)`, for tests before Task 10.

- [ ] **Step 1: Write the failing tests.**
  - `threads_spread`: 8 `spin` processes for 200 ms. Every core ran at least one of them; record `last_cpu` at exit through a test hook.
  - `switch_handoff_stress` (spec §6.3): two `pingpong` processes bounce 2000 messages over a channel pair while 2 `spin` processes force migration. The final count is exact, and there is no hang within 60 s.
  - `priority_wakes_within_a_tick` (goal check):
    - four `spin` processes at 16 fill the cores;
    - a `blocker` at 24 waits with a deadline D;
    - its wake time (`clock_get` written to its bootstrap channel) is ≤ D + 1 tick (4 ms) + 1 tick of slack.
  - **Review Focus 4**, `stolen_thread_keeps_deadline`: a kernel thread blocks on core 1 with a deadline 50 ms ahead and is woken early by its list at 10 ms. Meanwhile core 1 is busy, so core 0 steals it. Then it blocks again with a deadline 50 ms ahead and expires normally. It wakes exactly once per wait, and both cores' timer queues end empty.
  - `chan_storm`: 8 processes (single-threaded; threads come in Task 10) exchange 500 messages each over channels in a ring. Order per channel is preserved, totals are exact, and the job's usage returns to the start.
  - `kill_reaches_other_core`: a `spin` process on core 2 is killed from core 0. It ends within 3 ticks (`SIG_EXITED` wait with a deadline).
  - Rewrite the single-core assumptions:
    - `user_exceptions_kill_only_the_thread` compares log lines as a set;
    - `logging_under_preemption` asserts interleaving across cores.
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo xtask test` three times. Expected: PASS each time, `-smp 1` smoke included.
- [ ] **Step 5:** Commit (`feat: scheduling on every core: placement, stealing, cross-core preemption`). **Milestone A is complete.**

## Milestone B: Threads

### Task 8: Fault-tolerant user copies and the commit-point rule

**Files:**
- Create: `kernel/src/arch/x86_64/uaccess.rs`
- Modify: `kernel/src/user/usercopy.rs`, `kernel/src/arch/x86_64/trap.rs`, `kernel/src/user/syscalls/{channel.rs,process.rs}`, `kernel/src/object/channel.rs`, `kernel/src/user/process.rs`, `kernel/linker.ld` (fixup table section)

**Interfaces:**
- Produces:
  - `uaccess::copy_in(dst: *mut u8, src: u64, len: usize) -> Result<(), Fault>`, `uaccess::copy_out(dst: u64, src: *const u8, len: usize) -> Result<(), Fault>` and `uaccess::read_u32(addr: u64) -> Result<u32, Fault>`:
    - naked-asm routines between `stac`/`clac` (when SMAP is on);
    - each `rep movsb`/load site has an entry `(fault_rip, fixup_rip)` in the `.uaccess_fixup` section.
  - The kernel #PF handler: a fault in ring 0 whose RIP is in the table and whose CR2 < `USER_TOP` resumes at the fixup (`clac`, return `Err`). Every other kernel #PF panics as today.
  - `usercopy::copy_from_user`/`copy_to_user` call them. They range-check against `USER_TOP` only, and no longer take the address-space lock or require the space to be active (the scheduler activates the thread's own space).
  - `channel_read`, commit-point rule (spec §8.7):
    1. Peek the head message under the locks; take an `Arc` to its immutable payload; release.
    2. `copy_out` the payload (on `Fault`, return `Fault` with nothing changed).
    3. Under the locks, confirm the head is the same message, dequeue it, install its handles, `copy_out` the handle values and the `MsgInfo` image. Small: interrupts off is fine.
    4. On `Fault` there, remove the installed handles, put them back into the message, re-queue it at the head, and return `Fault`.

    The phase 4 peek-and-retry loop goes away.
  - `spawn`: insert the process handle and `copy_out` its value under the handle-table lock before `Prepared::start`. On `Fault`, remove the handle and drop the prepared child (it never runs), then return `Fault`.

- [ ] **Step 1: Write the failing tests** (ring-3 programs and ktests).
  - `copy_fault_returns_fault`: `debug_write` with a buffer that is in range but unmapped returns `Fault` without the kernel range pre-check. To prove the fixup handled it, use a ktest flag that disables the pre-check.
  - `channel_read_fault_keeps_message`:
    - with the payload buffer unmapped → `Fault`, and a following read with a good buffer gets the same message;
    - the same with only `handles_out` unmapped → `Fault`, the handles are not in the table (`handle_close` on each value is `BadHandle`), and the next read gets them.
  - `spawn_fault_starts_nothing`: `out_process` points to an unmapped page → `Fault`. The job's `processes` usage is unchanged and `job_list` is empty.
  - `kernel_fault_outside_uaccess_still_panics` (`should_panic`).
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: fault-tolerant user copies; commit-point rule for channel_read and spawn`).

### Task 9: FPU/SSE state and FS base per thread

**Files:**
- Create: `kernel/src/arch/x86_64/fpu.rs`, `user/testprogs/src/bin/fpu_tls.rs`
- Modify: `kernel/src/arch/x86_64/{cpu.rs,context.rs,trap.rs}`, `kernel/src/sched/{mod.rs,thread.rs}`, `kernel/src/user/syscalls/{mod.rs,process.rs}`, `crates/sumi-abi/src/lib.rs`, `user/sumi-rt/src/lib.rs`

**Interfaces:**
- Produces:
  - `fpu::init_core()`, called from `cpu::init_core`:
    - sets CR4.OSFXSR, OSXMMEXCPT and, if XSAVE exists, OSXSAVE;
    - sets XCR0 = x87 | SSE | AVX, masked by CPUID 0xD's supported bits;
    - computes `fpu::area_size()` from CPUID 0xD (EBX for the enabled set), or 512 for FXSAVE.
  - `fpu::Area`: a 64-byte-aligned heap buffer of `area_size()`, initialised with `FNINIT`/MXCSR `0x1F80` defaults. `fpu::save(&mut Area)` and `fpu::restore(&Area)` use XSAVE/XRSTOR, or FXSAVE/FXRSTOR without XSAVE.
  - Every user thread owns an `Area` plus `fs_base: u64` and `gs_base: u64`. `schedule` saves them when switching away from a user thread and restores them when switching to one (FS base via `IA32_FS_BASE`; the user GS base via `IA32_KERNEL_GS_BASE` while in the kernel).
  - Charge `fpu::area_size()` (plus alignment) as `KernelBytes` with the thread, in `sched::USER_THREAD_BYTES`, which becomes a function.
  - `SYS_SET_FS_BASE = 33`: sets the caller's `fs_base` and the MSR. A non-canonical address or one ≥ `USER_TOP` gives `Invalid`. `sumi_rt::set_fs_base(addr)`.
  - #MF (16) and #XM (19) from ring 3 go through the ordinary user-fault kill path.

- [ ] **Step 1: Write the failing tests.** `fpu_tls` is a ring-3 program. Args come through its bootstrap channel as a seed. It:
  1. loads `xmm0..xmm15` with seed-derived values (inline asm, `movq xmm{n}, {r}` then `pinsrq`) and sets MXCSR to `0x1F80 | (seed & 0x6000)` (rounding bits);
  2. calls `set_fs_base(0x5000_0000 + seed * 0x1000)` and maps a page there holding the seed;
  3. loops 20 000 times. Each round it yields every 100 iterations, then checks every XMM register, MXCSR and an FS-relative read (`mov rax, fs:[0]` == seed), and records `cpu_current()`;
  4. checks that `set_fs_base(USER_TOP)` and `set_fs_base(0xFFFF_8000_0000_0000)` give `Invalid` (and leave FS unchanged);
  5. exits 0 only if every check passed and at least 2 distinct cores were seen.
  - `ktest!(fpu_state_is_per_process)`: 6 `fpu_tls` processes with distinct seeds, run concurrently. All exit 0.
  - `ktest!(simd_fault_kills_only_its_process)`: a program unmasks a divide-by-zero in MXCSR and runs `divss` by zero → `Killed { vector: 19 }`. A concurrent `fpu_tls` exits 0.
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: per-thread FPU/SSE state (XSAVE) and FS base`).

### Task 10: User threads, process-ending rules, priorities and job ceilings

**Files:**
- Create: `kernel/src/user/syscalls/thread.rs`, `user/testprogs/src/bin/{thread_rules.rs,thread_race.rs,prio_spin.rs}`
- Modify: `kernel/src/object/{mod.rs,wait.rs,job.rs}`, `kernel/src/sched/{mod.rs,thread.rs}`, `kernel/src/user/{process.rs,syscalls/mod.rs,syscalls/job.rs,syscalls/process.rs}`, `kernel/src/arch/x86_64/trap.rs`, `crates/sumi-abi/src/lib.rs`, `user/sumi-rt/src/lib.rs`

**Interfaces:**
- Produces (`sumi-abi`):
  - `SYS_THREAD_CREATE..=SYS_THREAD_SET_PRIORITY` (28–32), with full docs in the style of the existing ones (errors in order);
  - `THREAD_RIGHTS`, `PRIORITY_MIN`, `PRIORITY_DEFAULT`, `PRIORITY_MAX`;
  - `JobLimits { kernel_bytes, frames, processes, threads, max_priority }`;
  - `SYS_EXIT` doc: process exit.
- Produces (kernel):
  - `Object::Thread(Arc<Thread>)` with signal `SIG_EXITED`, raised after the thread is reaped (stack freed, charges released). `wait_one` and `waitset_add` accept it.
  - `Process` holds `threads: IrqSpinLock<ProcessThreads { live: Vec<Weak<Thread>>, ending: Option<ExitStatus> }>`. The `thread` and `start` fields generalise to it, and the `Prepared`/`KilledEarly`/`Started` logic of `Process::kill` applies per thread.
  - `thread_create`:
    1. charges a `Threads` unit, the kstack frames and `USER_THREAD_BYTES` to the job;
    2. under `threads`, refuses with `Invalid` if `ending` is set;
    3. places the thread (Task 7) and returns a handle with `THREAD_RIGHTS`.

    The new thread starts at its creator's priority, with `rdi = arg`, FS/GS base 0 and a default `fpu::Area`.
  - `thread_exit(code)`: marks the thread `Exited(code)`. If it is the last live thread, the process ends with `Exited(code)`.
  - `exit(code)`, a user fault, or `Process::kill`:
    - sets `ending` once (the first cause wins);
    - kills every other live thread (`kill_thread`, so a thread on another core gets `VECTOR_RESCHEDULE`);
    - the causing thread ends with its own status;
    - the killed siblings report `Killed { vector: KILL_BY_MANAGE }`.
  - `Process::ended`, with its release and `SIG_EXITED`, runs once, when the last thread is reaped.
  - `thread_set_priority`: `Invalid` if the priority > `PRIORITY_MAX`; `AccessDenied` if it > `Job::effective_max_priority()`, which is the minimum over the job and its ancestors, with the root at 31.
  - The job limit `threads` counts the subtree (new `ChargeKind::Threads`). Every user thread is charged one unit, a process's first thread included (`spawn` charges it with the process). `job_create` copies the new 40-byte `JobLimits`.
  - The `Thread` object's own bytes stay charged until its last `Arc` goes (a handle can outlive the thread), like `PROCESS_ARC_BYTES`.
  - A first thread starts at `min(PRIORITY_DEFAULT, effective_max_priority)`.
- Produces (`sumi-rt`): `thread_create(entry: extern "C" fn(usize) -> !, stack_top, arg)`, `thread_exit`, `thread_self`, `thread_status`, `thread_set_priority`, and `ThreadHandle::join() -> Result<ProcessStatus, Error>` (wait, status, close). Stacks come from `vmo_create` + `vmo_map` in a helper `sumi_rt::spawn_thread(stack_bytes, f, arg)`.

- [ ] **Step 1: Write the failing tests.**
  - Host layout tests: `JobLimits` is 40 bytes; the constants.
  - `thread_rules` (ring 3, exits 0 iff all hold):
    - create 8 threads that each add their index to a slot and `thread_exit(index)`; joining each gives `Exited(index)`;
    - `thread_status` with a process handle → `WrongType`; with a thread handle lacking `WAIT` (duplicated with fewer rights) → `AccessDenied`;
    - `thread_set_priority(self, 32)` → `Invalid`; `(self, 31)` under a job created with `max_priority: 20` → `AccessDenied`; `(self, 20)` → 0;
    - a detached thread (its handle closed at once) runs and sets a flag that the main thread later sees;
    - a job with `threads: 3` → the third `thread_create` (main + 2) gives `NoMemory`, and nothing leaks: usage is equal before and after the failed call.
  - `ktest!(fault_kills_whole_process)`: thread 2 dereferences null while thread 1 blocks in `wait_one`. The process gives `Killed { vector: 14 }`, and thread 1's status is `Killed { KILL_BY_MANAGE }`.
  - `ktest!(exit_ends_all_threads)`: 3 threads spin in ring 3 on different cores and one blocks in `wait_one`; main calls `exit(7)`. The process gives `Exited(7)` within 5 ticks, and the job's usage returns to the start.
  - `ktest!(last_thread_exit_ends_process)`: main `thread_exit(3)` while one thread runs; that thread later does `thread_exit(9)`. The process gives `Exited(9)`.
  - **Review Focus 1**, `create_racing_exit` (`thread_race` mode 0): 200 rounds. A child process's thread A loops `thread_create` while thread B calls `exit(0)`. Every round ends `Exited(0)`, no thread of the child is left in the registry, and usage is back to the start.
  - **Review Focus 5**, `exit_while_sibling_in_syscall` (`thread_race` mode 1): thread A does 64 KiB `channel_write`/`channel_read` round trips; thread B calls `exit(0)` mid-way. No panic, the end-of-process accounting is exact, and `Process::ended` ran after both threads were reaped (ktest hook order).
  - `ktest!(unmap_race_faults_cleanly)` (`thread_race` mode 2): thread A loops `channel_read` into a buffer page that thread B maps and unmaps in a loop (1000 rounds). Every read returns 0 or `Fault`; every message written is eventually read exactly once.
  - `ktest!(close_while_other_thread_waits)`: thread A `wait_one`s on h; thread B closes h. A gets `BadHandle`.
  - `ktest!(spinners_at_31_do_not_stop_teardown)`: four `prio_spin` threads at 31 (root-level job) occupy every core for 300 ms. Meanwhile `exit_zero` is spawned and waited for. It ends, `SIG_EXITED` is raised, and its job's usage returns to zero before the spinners stop.
  - Update `priority_wakes_within_a_tick` (Task 7) to set priorities through `thread_set_priority`. Drop the ktest-only helper.
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: user threads, thread handles, process-ending rules, priorities with job ceilings`).

### Task 11: Futex

**Files:**
- Create: `kernel/src/object/futex.rs`, `user/testprogs/src/bin/futex_rules.rs`
- Modify: `kernel/src/user/syscalls/{mod.rs,thread.rs}`, `kernel/src/sched/mod.rs`, `crates/sumi-abi/src/lib.rs`, `user/sumi-rt/src/lib.rs`

**Interfaces:**
- Produces (`sumi-abi`): `SYS_FUTEX_WAIT = 34`, `SYS_FUTEX_WAKE = 35`, `Error::ValueChanged = -11`, with docs.
- Produces (kernel):
  - `futex::BUCKETS: [IrqSpinLock<FutexBucket>; 64]`, hashed on `(pid, addr)`. Each bucket is an intrusive FIFO of waiter nodes on the waiters' kernel stacks; a node holds `(pid, addr, thread)`.
  - `futex_wait(addr, expected, deadline)`:
    - `Invalid` if `addr % 4 != 0` or `addr >= USER_TOP`;
    - under the bucket lock, `uaccess::read_u32(addr)` (`Fault` on error), then `ValueChanged` if it differs;
    - otherwise link the node and block through `block_on` with the bucket's list and the deadline (`TimedOut`). A kill → `Killed` path as in every wait.
  - `futex_wake(addr, count) -> u64`: under the bucket lock, unlink and wake up to `count` matching nodes, oldest first, and return the number.
- Produces (`sumi-rt`): `futex_wait`, `futex_wake`, and `sumi_rt::sync::Mutex<T>` with a three-state `AtomicU32` (0 unlocked, 1 locked, 2 locked with waiters). `lock` CASes and then waits; `unlock` swaps to 0 and wakes 1 if the old value was 2.

- [ ] **Step 1: Write the failing tests.** `futex_rules`, ring 3:
  - a wait with a mismatched value → `ValueChanged`;
  - a misaligned address → `Invalid`; an unmapped address → `Fault`;
  - a deadline 20 ms ahead → `TimedOut`;
  - waking 0 waiters → 0;
  - 3 waiters, `futex_wake(addr, 2)` → 2, then the third is still blocked (a wake of 1 → 1).
  - `ktest!(futex_mutex_counter_exact)`: one process, 4 threads × 20 000 increments of a shared counter under `sumi_rt::sync::Mutex`. The final value is 80 000, and at least 2 distinct `cpu_current()` values are seen.
  - **Review Focus 2**, `futex_no_lost_wakeup`: two threads ping-pong 5000 times on two futex words (set the word, then wake; wait while the word holds the old value). Finishes within 60 s.
  - `ktest!(kill_while_futex_waiting)`: a thread blocked in `futex_wait`; the process is killed. It ends, and the bucket is empty afterwards (a test hook counts nodes).
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: futex wait/wake and a futex-based mutex in sumi-rt`).

### Task 12: The demo, stress, soak and documents

**Files:**
- Create: `user/cores/{Cargo.toml,src/main.rs}`, `user/testprogs/src/bin/thread_storm.rs`
- Modify: `user/init/src/main.rs`, `kernel/src/user/mod.rs` (`init_bootstrap` gains `cores_elf`), `xtask/src/user.rs`, `docs/superpowers/plans/2026-12-06-sumi-foundations-followups.md`, `docs/superpowers/specs/2026-12-06-os-design.md` (§7 item 5: "done" note), module docs touched by the phase

**Interfaces:**
- Produces:
  - `cores`, a user program that init spawns after echo:
    - starts 4 threads (QEMU runs `-smp 4`);
    - each thread adds 1 to a `Mutex<u64>` 100 000 times and records `cpu_current()` at start and end;
    - main joins them all, then prints through the debug log `cores  4 threads on cores 0 1 2 3, counter 400000 exact` (the cores actually seen) and exits 0.
  - Init logs its exit code.
  - `thread_storm`: 8 processes × 4 threads mix channel traffic, futex mutexes, `thread_create`/join, map/unmap and kills for a bounded 20 s.
- The follow-ups file:
  - closes the phase 5 items;
  - moves what stays open to phase 6 or later, with a reason each (real-time, priority inheritance, shared futexes, affinity, AVX-512, user `wrfsbase`, tickless);
  - lists anything the reviews deferred.

- [ ] **Step 1: Write the failing tests.**
  - `ktest!(cores_demo_counts_exact)`: runs `cores`, captures its debug output, and checks `counter 400000 exact` plus ≥ 2 distinct cores.
  - `ktest!(thread_storm_survives)`: `thread_storm` exits 0, the job's usage returns to the start, and the free-frame count is unchanged.
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS.
- [ ] **Step 5: Soak.** Run `cargo xtask test` 10 times in a row (in the background; it is slow). Expected: 10/10 PASS. Record any failure with its capture and fix it before going on.
- [ ] **Step 6: Boot check.** `cargo xtask screenshot` (or `run`) shows the boot log lines `cpu  cores 1 2 3 up  ok`, the echo exchange, and the `cores` line.
- [ ] **Step 7:** Commit (`feat: cores demo; thread storm; phase 5 follow-ups closed`).
