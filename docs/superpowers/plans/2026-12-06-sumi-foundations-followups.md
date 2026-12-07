# Sumi foundations: open follow-ups by phase

The foundations plan (phases 1–3) was merged into `main` on 2026-12-06 after a clean final review. These items stayed open on purpose. Each one is filed under the phase whose plan has to deal with it.

**When planning a phase, add its section here to the plan's pre-flight scan.**

## Phase 4: IPC, handles, memory objects — done

Closed by phase 4 (branch `phase4`); kept here as a record.

- **Done (d0043ff).** Syscall bodies run with interrupts on (ruling R28c); `klog` holds its sink lock for one line at a time. (Phase 6 carries the slow serial; see there.)
- **Done (588daa7).** Exit status has structure (`ExitStatus::{Exited, Killed}`), the trap and syscall kill paths log the same message, the spawn path returns errors instead of panicking on OOM, and `vmm::map`/`unmap` return `MapError::Unaligned`. `vmm::init` asserts it runs once.
- **Done (d0043ff).** The smaller items: #BP logs through serial only; the breakpoint test drops `nomem`; the `len == 0` duplicate and the `IrqOff` duplicate are gone; #DE, `int3` and the TF bit have tests; `xtask test` says when host tests failed; the ktest slice provenance is fixed. (`sched::spawn_user` is gone since the phase 4 final review.)
- **Left over, moved to "Dev tooling":** `UnmapError` still folds `InvalidFrameAddress` into `NotMapped`, and no test covers `map_mmio` with length 0 (it asserts).

## Phase 5: SMP — done

Closed by phase 5 (branch `phase5`); kept here as a record. Commits are on that branch.

**Carried from phase 4**
- **Done (f907325).** Fault-tolerant copy-out: user copies go through `uaccess` (a fault returns `Fault`), and `channel_read` and `spawn` follow a commit-point rule, so a sibling's unmap loses no message or handle.
- **Done (1ce7ffb).** `still_named` hands the `Arc<Process>` to its caller, which drops it after the readiness check; no last reference is dropped under a spinning lock.
- **Done (1ce7ffb).** The address-space lock is a sleeping `sync::Mutex`; it is still never taken with interrupts off.
- **Done (1ce7ffb).** The channel cycle walk keeps the `Arc<Core>`s it visits and drops them after the owner lock.
- **Done (778f04c).** Deadlines live in per-core timer queues; nothing scans the thread table.
- **Done (778f04c).** `clock_get`, and wait deadlines that are absolute times on that clock (ruling R16 replaced).
- **Done (1ce7ffb, 883c33d).** The global owner lock is taken only by a message that carries channel ends.
- **Done (1ce7ffb).** `wait_one` holds the channel's shared state, never the `End`; closing the handle ends the wait.
- **Done (4f558c3, 1befd73).** FPU/SSE/MXCSR state (XSAVE) and the FS base are per thread; null data selectors keep the FS base across a ring-3 `iretq`.
- **Done (61e7952).** Kernel clippy runs in `xtask test`, warnings as errors.

**Per-CPU state, scheduler, timekeeping, NMI, pmm, tests** — **done (61e7952 unless noted).** Per-core GDT, TSS, guarded IST stacks for #DF, NMI and #MC, ticks and SMAP flag; `syscall::init` on every core; `tss_segment_unchecked`. The switch hand-off: a thread still switching out is never run elsewhere (e41fbd3, the `on_cpu` rule in 883c33d). `TSC_HZ` is published after `BOOT_TSC`; the clock saturates (528eef0); `timer_ticks` has an upper bound; the APIC calibration asserts a non-zero count; the APIC base MSR's enable and x2APIC bits are checked; the tick hook is an `AtomicPtr`. NMI and #MC take a paranoid GS entry; why #DB needs no IST stack is in `trap.rs` (75ffb8e). `pmm::alloc` scans by word, the word boundary has tests, and `pmm::init` asserts it runs once. `logging_under_preemption` asserts the interleaving; the `kstack.rs` doc says what an overflow does and does not catch; `PerCpu.current` is private.

**Phase 5 work closed in Task 12** (the last task)
- A thread killed while in user mode ends at its next system-call entry, before the call runs (spec §8.2), not only on the way out.
- `ThreadHandle::join` closes the handle on every path.
- `futex_rules` checks "oldest first" by behaviour (indexed waiters linked in a known order); `fault_kills_whole_process` waits until thread 1 is blocked.
- The full lock order (ruling S13 plus the thread-list edges of Task 10) is in `sched`'s "Locks", `process`'s module docs and spec §6.
- Boot order: `fpu::init_core` runs before `percpu::init` (unlike spec §5.1's list, so that `PerCpu` records the SMAP flag after CR4 is set). Harmless; noted in spec §5.1.
- The `cores` demo runs at boot (`cores  4 threads on cores 0 1 2 3, counter 400000 exact`); `thread_storm_survives` and a 10× soak passed.

**Left open on purpose: moved to a later phase** (the spec's non-goals, §2 and §8.4)
- **Real-time scheduling** (deadlines, CPU budgets, reservations) → when audio or video arrive (no phase yet; after the desktop, phases 8–9). Nothing needs timing guarantees before then, and it needs its own design.
- **Priority inheritance for mutexes** → with real-time scheduling. Today a low-priority holder can delay a high-priority waiter (priority inversion), for example on a user futex mutex (`sumi_rt::Mutex`) or on the address-space lock between a process's own threads. Job ceilings do *not* bound this: a program can be given level 31 by the default ceiling and use it to keep a low-priority holder off every core. What phase 5 guarantees instead (controller ruling S21, from the final review): **no user priority can stall the kernel's own threads through a lock.** The one sleeping kernel lock a kernel thread waits for that user threads hold is a process's address-space lock (the reaper takes it to release an ended process), and a thread holding *another* process's address-space lock (`Process::with_space`, i.e. `process_read_memory`) runs at the kernel's level (32) from before it takes the lock until after it lets go: a priority ceiling for that one lock (`sched::raise_ceiling`), not inheritance. A process's own threads never hold their own lock when the reaper needs it (it releases a process only after all its threads are reaped), and a killed holder runs at 32 anyway. General priority inheritance (user futex mutexes, user-vs-user waits on any lock) stays a non-goal until real-time scheduling.
- **Futexes shared between processes** → phase 6 or later, when a service needs one. Processes synchronise through channels; shared futexes (keyed by memory object and offset) can be added without changing the private ones.
- **Thread affinity (pinning)** → when a driver or a benchmark needs it (phase 6 drivers at the earliest). The scheduler places and steals freely; nothing needs pinning yet.
- **AVX-512 state** → phase 7 (the `std` port, which decides how user code gets SSE) or phase 16 (real hardware). XCR0 enables x87, SSE and AVX only; AVX-512 would grow every thread's save area, and QEMU TCG does not model it.
- **User-mode `wrfsbase`/`wrgsbase` (CR4.FSGSBASE)** → phase 7 (the `std` port), if the cost of a `set_fs_base` call matters there. It would let user code set the GS base, which every kernel entry would then have to distrust; `set_fs_base` covers TLS meanwhile.
- **Tickless idle, CPU frequency, power management, hotplug** → phase 16 (real hardware). Under QEMU a 250 Hz tick costs nothing that matters.
- **`sumi_rt::spawn_thread` never reclaims stacks** → phase 7, before the `std` port builds `std::thread` on it. A program that starts threads forever grows its address space and job charge; `thread_storm` reuses one stack by hand.

**Deferred minors from the phase 5 task reviews** (each kept as is for now, with the reason)
- No test pins the paranoid-entry no-swap branch (an NMI from ring 0 with the kernel GS base, `int 2`). The swap branch is tested (`nmi_in_swapgs_window_finds_percpu`); the other is the plain path.
- `set_priority` now tells the thread's core (883c33d), but no test checks that raising a ready thread, or lowering a running one on another core, reschedules within less than a tick. The tick bounds it anyway.
- After `set_priority` on a thread popped but not yet running, the core's published `running` level is stale until it runs (at most a tick). No idle core is kicked when the `on_cpu` rule forces `last_cpu` (also within a tick).
- ~~`TimerQueue::insert` walks from the head~~ **Done in phase 6 Task 2 (pre-flight F9):** it walks from the tail, so a later deadline (the common case) is O(1). Left: timer objects (phase 6) let one program queue many deadlines on a core, and a hostile descending order still costs O(n) per insert with interrupts off on that core. A heap or a timer wheel when that matters.
- `WaiterList::for_each_waiter` is still `pub`; only `object::wait` itself calls it.
- The AP clock check is one-sided: it warns only if an AP's clock reads behind core 0's start time.
- `idt::dispatch` takes the global `HANDLERS` `IrqSpinLock` on every interrupt of every core. An atomic per-vector table would avoid the shared line; not measurable under TCG.
- A late AP may register its idle thread in `THREADS` in the window between the second `STARTING` check and the `JOINING` CAS. The leak is bounded (one idle thread) and causes no collision.
- `no_drop_under_spinlock` covers only `WaitSet::remove`; `mutex_hands_off_in_order` is weak against barging; `mutex_across_cores` keeps a core index across a switch (test code only).
- `sched/mod.rs` is about 2300 lines; its ktest helpers could move to `sched/testing.rs`.
- `switch_handoff_stress` cannot detect the removal of the `on_cpu` rule; the argument for the rule is kept in the module docs.
- `tick_check_steals_from_a_busy_core`: `assert!(!hog_done)` is vacuous; the 8 ms bound has about 2× margin under TCG (it held through the soak); the third spinner's placement relies on the `least_loaded` tie-break.
- In `channel_read`, a losing reader's `Peeked` buffer keeps up to 64 KiB of payload uncharged for a moment; `Arc::new(bytes)` is infallible on the user path (phase 4 practice).
- The FPU isolation tests miss the AVX upper halves, the x87 registers and tag word, and `KERNEL_GS_BASE`.
- The Task 10 race tests (`create_racing_exit`, `exit_while_sibling_in_syscall`) do not assert that the race happened; they log `REFUSED_ENDING` and `KILLED_IN_SYSCALL`.
- `exit_ends_all_threads` records the core each spinner started on, not the one it spins on at exit.
- The S7 test (`spinners_at_31_do_not_stop_teardown`) kills through the kernel `Arc`, not a user handle. Equivalent: `process_kill` calls the same `Process::kill`.
- No multi-core test covers the `map_object` rollback shootdown.
- `futex_no_lost_wakeup` logs the cores its two threads ran on but does not assert they differ.
- `futex_mutex_counter_exact` cannot detect a missing kernel futex: the mutex would fall back to spinning and still count exactly.
- Checked and already fixed, so not carried: `smap_enabled()` without interrupts off (a core whose SMAP support differs is left out by `cpu::init_core`, and the doc says why the answer holds); `CoreSched::check_now` (now read by `preempt_if_asked`).

## Before phase 6: untrusted or concurrent user programs

- **Done in phase 5:** FPU/SSE/MXCSR and FS base context switching (see there).
- **Done (f9f4109, phase 4 Task 7).** `AddressSpace::drop` no longer frees every lower-half frame: address spaces record their memory-object mappings, and dropping one unmaps object pages without freeing them.
- **Mostly done (cbbee11, phase 4 Task 8).** Thread detach: every process started by `user::process::spawn` runs detached and the reaper thread reaps it. Left: kernel threads (`spawn_kernel`) are still joinable only, so `kmain` still leaves a zombie when it returns.

## Phase 6: services

**Carried from phase 4** (its final review):
- **W^X across mappings.** W^X holds per mapping only. Once `EXECUTE` can be granted (spawn from a memory object, ELF in memory objects), one object could be mapped RW in one space and RX in another.
- **`klog` costs about 16 ms per line on real serial** (a 115200-baud UART). Logging needs buffered or interrupt-driven serial.
- **Root-job `MANAGE` (ruling R24).** `job_kill(root)` is allowed and ends every process, init included. The process service must guard who gets `MANAGE` on the root job.
- **A `sumi_rt::call` request/reply helper** for the synchronous call path of spec §3.4.
- **`Bootstrap::take` with duplicate names** (`sumi-rt`) only ever finds the first entry with a name, so a second handle passed under the same name can never be taken (it is closed with the rest at exit). Decide whether spawn refuses duplicate names.
- **Job "suspend" (spec §3.5) is not built.**

**Found in phase 6 Task 2** (timers; review fix round 1):
- **Interrupt-context latency of a post is bounded only by job charge.** A timer's fire (and, from Task 5, an interrupt object's post) runs `notify` in interrupt context. Two costs there grow with what a user can pile up:
  - if the port it upgraded loses its last other reference meanwhile, `Port::drop` runs in the tick and frees every queued user packet with interrupts off;
  - `notify` restarts its walk from the head after each batch of 16 posts, O(n²/16) for an object with many observations.
  Sound (pre-flight F4), but a program can stretch one core's interrupts-off time. Fix sketch, not built: when interrupts are off, `Port::drop` appends its user list to a global `IrqSpinLock<LinkedList<UserPacket>>` that the reaper drains (an O(1) splice); `notify` keeps its place across batches, or splits armed and posted observations into two lists.

## Phase 7: consoles

**The framebuffer's surface contract is not validated.** Check `width <= stride`, the shift ranges, and `2*margin` overflow. A quirky framebuffer would panic at boot.

**`debug_write` sanitizing gaps**
- A literal backslash isn't escaped, so the text `\x0a` looks the same as an escaped newline.
- The Zl, Zp and Cf characters (bidi overrides) pass through.

**Font and console test gaps**
- No test pins the blend endpoints.
- `wraps_at_cols` uses a loose assert.
- Remainder pixels are never checked.
- The `respects_stride` pattern collides past 64K pixels.
- `unknown_falls_back` tests only 'é'.
- The glyph range is duplicated between `sumi-font`'s build.rs and lib.rs.

**When there is no framebuffer**, the banner isn't the first log line.


## Phase 16: real hardware

**Carried from phase 5** (QEMU TCG does not model these):
- **AMD "SYSRET SS attributes" erratum (ruling S12).** `sysret` with a null SS can leave ring 3 with an unusable SS on AMD CPUs (Linux `X86_BUG_SYSRET_SS_ATTRS`). Reload SS with `KERNEL_DS` on a switch when it is null, as Linux does on AMD.
- **#XM delivery is untested (ruling S18).** TCG never raises #XM; an unmasked SSE exception only sets the flag. Test it on KVM or hardware. Also make `simd_fault_kills_only_its_process` accept `Killed { vector: 19 }` or `Exited(2)` under TCG, so a QEMU that does deliver #XM still passes.
- **Intel null-selector behaviour.** Fixed in phase 5 (1befd73) by loading null DS/ES/FS/GS. Verify on hardware that a ring-3 `iretq` keeps the FS base.
- **TSC.** The clock assumes an invariant TSC synchronised across cores (spec §5.1); the AP check only warns. Revisit with the target PC.

## Dev tooling (any time)

**xtask**
- `screenshot` leaves the HMP path unquoted.
- It detects completion by file existence plus a sleep.
- It is subject to the macOS limit on Unix socket path length.
- A half-cloned `target/limine` is not repaired.
- `packages.dedup()` relies on duplicate entries being adjacent.
- If xtask is SIGKILLed during a boot, its QEMU child can outlive the ESP lock.

**Comments**: the `pit.rs` `MAX_POLLS` comment overclaims the timing.

**vmm (left over from phase 4)**: `UnmapError` folds `InvalidFrameAddress` into `NotMapped`, which hides bugs; no test covers `map_mmio` with length 0 (it asserts).

**Test vectors**: ktests permanently register vectors 0x40, 0x42 and 0xc8. Don't reuse them.
