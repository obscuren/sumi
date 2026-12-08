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
- **Futexes shared between processes** → phase 7 or later, when a service needs one (moved on by phase 6, pre-flight F44: its services are single-threaded event loops and talk over channels). Processes synchronise through channels; shared futexes (keyed by memory object and offset) can be added without changing the private ones.
- **Thread affinity (pinning)** → phase 16 or later, when a driver or a benchmark needs it (moved on by phase 6, pre-flight F44: every device interrupt goes to core 0, and no phase 6 driver needs pinning). The scheduler places and steals freely; nothing needs pinning yet.
- **AVX-512 state** → phase 7 (the `std` port, which decides how user code gets SSE) or phase 16 (real hardware). XCR0 enables x87, SSE and AVX only; AVX-512 would grow every thread's save area, and QEMU TCG does not model it.
- **User-mode `wrfsbase`/`wrgsbase` (CR4.FSGSBASE)** → phase 7 (the `std` port), if the cost of a `set_fs_base` call matters there. It would let user code set the GS base, which every kernel entry would then have to distrust; `set_fs_base` covers TLS meanwhile.
- **Tickless idle, CPU frequency, power management, hotplug** → phase 16 (real hardware). Under QEMU a 250 Hz tick costs nothing that matters.
- **`sumi_rt::spawn_thread` never reclaims stacks** → phase 7, before the `std` port builds `std::thread` on it. A program that starts threads forever grows its address space and job charge; `thread_storm` reuses one stack by hand.

**Deferred minors from the phase 5 task reviews** (each kept as is for now, with the reason)
- No test pins the paranoid-entry no-swap branch (an NMI from ring 0 with the kernel GS base, `int 2`). The swap branch is tested (`nmi_in_swapgs_window_finds_percpu`); the other is the plain path.
- `set_priority` now tells the thread's core (883c33d), but no test checks that raising a ready thread, or lowering a running one on another core, reschedules within less than a tick. The tick bounds it anyway.
- After `set_priority` on a thread popped but not yet running, the core's published `running` level is stale until it runs (at most a tick). No idle core is kicked when the `on_cpu` rule forces `last_cpu` (also within a tick).
- ~~`TimerQueue::insert` walks from the head~~ **Done in phase 6 Task 2 (pre-flight F9):** it walks from the tail, so a later deadline (the common case) is O(1). Left: timer objects (phase 6) let one program queue many deadlines on a core, and a hostile descending order still costs O(n) per insert with interrupts off on that core. A heap or a timer wheel when that matters.
- `WaiterList::for_each_waiter` is still `pub`; only `object::wait` itself calls it. (Phase 6 touched `wait.rs` and left it: harmless.)
- The AP clock check is one-sided: it warns only if an AP's clock reads behind core 0's start time.
- `idt::dispatch` takes the global `HANDLERS` `IrqSpinLock` on every interrupt of every core. An atomic per-vector table would avoid the shared line; not measurable under TCG.
- A late AP may register its idle thread in `THREADS` in the window between the second `STARTING` check and the `JOINING` CAS. The leak is bounded (one idle thread) and causes no collision.
- ~~`no_drop_under_spinlock` covers only `WaitSet::remove`~~ **Done in phase 6 Task 1 (pre-flight F5):** wait sets are gone, and it now covers `notify`'s upgrade of a port whose last other reference goes meanwhile. Left: `mutex_hands_off_in_order` is weak against barging; `mutex_across_cores` keeps a core index across a switch (test code only).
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
- **Done (cbbee11, phase 4 Task 8; the rest moot since phase 6).** Thread detach: every process started by `user::process::spawn` runs detached and the reaper thread reaps it. Kernel threads (`spawn_kernel`) are still joinable only, so `kmain` would leave a zombie if it returned; since phase 6 (pre-flight F44) `kmain_thread` waits for `mizu`, which never exits, so it never returns. If `mizu` ever ends, the boot is over anyway (the boot check fails on it).

## Phase 6: services — done

Closed by phase 6 (branch `phase6`); kept here as a record. Commits are on that branch.

**Carried from phase 4** (its final review)
- **Done (ca76579; the pin half in 673020e).** W^X across mappings (spec §8.3): a memory object counts its writable mappings, executable mappings and pins under one leaf lock (`Uses`), and refuses an executable mapping while a writable one or a pin exists, a writable one (or a write) while an executable one does, and a pin while an executable mapping does. Check and count are one step, so two spaces mapping at once cannot both pass.
- **Done (ca76579).** The root job cannot be killed (spec §8.4, ruling R24): `job_kill(root)` is refused. `mizu` holds the root job and never passes it on; everything else lives below `system`.
- **Done (08b10d5; the deadline on the success path in 17fffb4).** `sumi_rt::call` (spec §10.2): a fresh per-process `txid`, stale replies discarded with their handles closed, and the deadline checked after every message, so a channel that never runs dry still times out.
- **Done (ca76579).** Spawn refuses duplicate bootstrap names (spec §8.5), checked before any handle moves.
- **Done (ca76579).** `job_usage` (spec §8.6), copied out from a `JobLimits` byte image (`to_bytes`, ruling R12); supervisors read it after each exit.

**Carried from phase 5** (moved to phase 6 by its plan; pre-flight §5)
- **Done (0ee7bd1).** Wait sets are retired; their tests and `hoarder` moved to ports, and `no_drop_under_spinlock` now covers `notify`'s port upgrade (F5).
- **Done (7699d4f).** `TimerQueue::insert` walks from the tail (F9); the hostile descending order is under "Phase 6: services — deferred".
- **Moved on** (F44, each with its reason, recorded in the phase 5 lists above): shared futexes → phase 7 or later; thread affinity → phase 16 or later; the `kmain` zombie is moot (`kmain_thread` waits for `mizu`, which never exits).
- **Kept on phase 7** (F33): `spawn_thread`'s stacks are still never reclaimed; `vm::map_anywhere` is a separate allocator from `VM_BASE`.

**Fixed along the way**
- **Done (b2ec51e).** The `rearm_across_cores` flake: a test-only hook parks the tick's fire between taking a timer and checking its generation, so the re-arm race happens every run instead of by luck (the cause was timing under host load, not the kernel).
- **Done (final fix wave, minor 8).** Timer ktests that make a fire themselves (`take_as_tick`, a parked fire) arm with a far deadline (`FAR`, an hour) instead of 1 s, so a loaded host can no longer let the real tick fire the timer first: `closed_armed_timer_unlinks`, `stale_fire_ignored`, `stale_fire_posts_nothing` (its re-arm in the window could post to the armed observation before `port.len() == 0`) and `rearm_across_cores` (the margin at ~609 these follow-ups listed).

## Phase 6: services — deferred

**Moved to a later phase** (spec §16, with its reasons)
- **`klog` on real serial** (about 16 ms a line at 115200 baud) → phase 16 (see there).
- **Job suspend** (spec §3.5) → phase 7 (see there).
- **An admin check on `/svc/devices` `Restart`** → phase 7, once accounts exist (see there). **Done in the hardening round (f0f0690)** as a capability instead (agenda (d)).
- **ECAM, an IOMMU, spreading interrupts across cores, the I/O permission bitmap** (spec §6) → phase 16 (see there).
- **A per-process handle limit above 4096, or per-job handle quotas**, for services with many clients (spec §11.5): `ma`'s split budgets (spec §11.5) keep its table from filling meanwhile (true since 64-bit handle values, 12a003b: retired slots are a backstop of years). No phase yet: when a service needs more clients than `ma`'s pools allow. The 16 slot bits of a handle value leave room to raise the 4096 without another ABI change.
- **A charge that allocates no frames**, to replace deposits (spec §7.2): `ma` takes a deposit (real pages) from a client's quota for each derived view. No phase yet.
- **A watch protocol on directories** instead of open-and-retry (spec §13.1): clients of a restarted service or driver poll with `open_wait`. With the VFS (phase 10) or the desktop's Devices window (phase 8), whichever comes first.

**Kernel**
- **Done in the hardening round (12a003b; agenda (a)).** Handle values are 64-bit with a 47-bit generation, so retirement is a backstop of years; `selftest`'s `garbage_handles` sends `ma` 65 536 garbage handles and then opens `/svc/echo`. The item as it stood:
  **The most important item: handle slots retire for good, and one program can drive any long-lived server there** (Task 10, ledger; numbers corrected by the final review, I4). A slot's generation has 19 bits (`object/handle.rs`: `GENERATION_MAX` = 2^19 − 1, `SLOT_BITS` 13): after about 524 000 reuses the slot is retired for good, and with LIFO reuse of free slots one slot wears out before the next is touched. A message carries up to 16 handles, and a server reads each client message with a 16-handle buffer and closes what a malformed one brought, so **one garbage message reuses 16 slots**:
  - about **16.8 M** garbage messages (512 slots × 2^19 / 16) retire the 512 slots of `ma`'s `OWN_HANDLES` headroom, which breaks its pools' guarantee (spec §11.5);
  - about **134 M** (about 4080 slots × 2^19 / 16) retire its whole table. From then on every `channel_read` that carries a handle is `NoMemory`, and every `Open` carries one: `ma` stalls for good, and since it neither exits nor restarts, nothing notices;
  - at the 10–100 µs per message a TCG guest manages, that is minutes for the first and hours for the second; on real hardware, minutes.
  - **Every long-lived server is exposed**, not only `ma`: each reads client messages through `serve::Server` (serve.rs ~277) the same way. That includes **`mizu`'s `/boot` server**: any process whose view has `/boot` can do it on a `/boot` file connection, and once `mizu`'s table is retired it can neither serve `/boot` nor start or restart anything. `fudebako`, the drivers and `echo` likewise.
  - Benign use gets there too: every open through `ma` reuses one of its slots, and open-and-retry (`open_wait`) is how a client waits for a restarted service. About 2 × 10^9 opens over `ma`'s life: about 8 months at 100 opens/s, irrelevant now, real for the desktop.

  Not a memory-safety hole (a retired slot stays retired; no stale value revives) and not a crash (servers stall with `NoMemory`; `ma`'s stall does not spin); nothing on main runs a hostile program, since every program comes from the ramdisk. **It must be fixed before phase 7 runs programs that are not in the ramdisk.** FIFO reuse only levels the wear (the table then dies at once after about 2 × 10^9 handles) and is no fix. The options, a kernel ABI decision for the phase 7 design (agenda item a): wider handle values (64-bit: syscall arguments and returns are already `u64`; message handle arrays and `Packet.key` users would change), per-process tables that can be replaced, or recycling retired slots under an epoch that user space acknowledges.
- **Done in the hardening round (86167a3, 8acf4a3, e7e9d48, dadc481, 5f33cce; agenda (b)).** Nothing walks an observer list or tears a port down in interrupt context: the per-core deferred-work thread does it, and every limit below is capped. The item as it stood:
  **Interrupt-context latency of a post is bounded only by kernel-byte pools** (Task 2, b75c524; bound corrected by the final review, minor 11). A timer's fire, and an interrupt object's post (Task 5), run `notify` in interrupt context. Two costs there grow with what a user can pile up:
  - if the port it upgraded loses its last other reference meanwhile, `Port::drop` runs in the tick and frees every queued user packet with interrupts off;
  - `notify` restarts its walk from the head after each batch of 16 posts (wait.rs ~965–1030), about n²/32 list steps for an object with n observations (processes and threads too, Task 1).

  How large n gets: one process can hold up to 64 × 4096 = **262 144 observations on one timer** (4096 duplicate handles, 64 observations each), about **2 × 10^9 list steps** with interrupts off, in one tick, on one core. Before the fix wave nothing below the root capped kernel bytes for apps, so only the root's 56 MiB pool bounded it. Since the final fix wave (I1) every child of `mizu` has a `kernel_bytes` cap: `apps` (and `tests`) 24 MiB, at roughly 300 bytes per observation about 80 000 observations, so still about **2 × 10^8 steps** (seconds to minutes of one core with interrupts off under TCG; other cores' TLB shootdowns and wake-ups toward it stall with it). A bounded stall, not a hang, but it needs a hostile program, so it needs a decision before phase 7 (design agenda item b).

  Sound (pre-flight F4), but a program can stretch one core's interrupts-off time. Fix sketch, not built: when interrupts are off, `Port::drop` appends its user list to a global `IrqSpinLock<LinkedList<UserPacket>>` that the reaper drains (an O(1) splice); `notify` keeps its place across batches, or splits armed and posted observations into two lists.
- ~~**A hostile descending order of timer deadlines** still costs O(n) per `TimerQueue::insert` with interrupts off (pre-flight F9)~~ **Done in the hardening round (86167a3, e7e9d48):** the per-core timer queue is a binary heap (`heap_insert_is_logarithmic`), and a process has at most 1024 timer objects.
- **Untested last-`Arc<Timer>` drop inside a fire** (Task 2, b75c524). Since the hardening round (8acf4a3) a fire runs in the deferred-work thread, not the tick, and `Timer::drop` asserts interrupts are on in all builds, so the drop is in thread context; still no test closes the last handle in that window (`port_last_dropped_by_deferred_thread` does it for a port). Sketch: a ktest hook right after the fire upgrades its `Weak<Timer>`, closing the last handle there.
- **`wait.rs` is about 1500 lines** (Task 1, 7b2c1a1): the observation half could move to an `observe.rs`.
- **Ports and observations, test gaps** (Task 1, 7b2c1a1): ~~no test of spawn's cancel of a moved handle's observations~~ (done in the hardening round, 4fc3cc6: `moving_handles_cancels_outside_the_table_lock` moves 64 observed handles in a spawn); the old `wait_rules` checks of a ring-3 kernel pointer (`Fault`) and of `reserved == 0` were lost with wait sets and not rewritten for `port_wait`.
- **Channel notify race test covers only write → read → observe** (Task 3, 2abc848): the `WRITABLE` withdraw and close notifies take the same path untested.
- **A killed job is reported `Invalid` even when its quota is also full** (Task 3, 2abc848): `vmo_create_charged` checks the kill first. Spec §7 is silent; harmless.
- **W^X tests** (Task 4, ca76579): no concurrent W^X ktest (it would guard a future refactor of the single check-and-count); `grant_execute`'s `WrongType` path is untested; the `Uses` decrements are unchecked (a wrap fails safe: it refuses).
- **`acpi::bytes` makes one permanent uncached `map_mmio` per read** (Task 5, 7fa0f53): a huge XSDT could exhaust the MMIO window (a boot assert), and a table straddling the HHDM gets an uncached alias. Map each table once, or cap the root's entries.
- **MAXPHYADDR ignores the memory-encryption reduction** (Task 6, 17074bb): AMD SME/SEV (`Fn8000_001F` EBX[11:6]) and Intel TME-MK lower the usable physical address width. Real hardware only (phase 16).
- **`unmap_object` and address-space teardown walk a user-sized physical mapping with no kill check** (Task 6, 17074bb): completion is required there, so the walk's length is bounded only by the mapping's size (itself bounded by the MMIO object and the job).
- **ECAM** (Task 6, 17074bb): the MCFG window joins `kernel_owns` once the kernel adopts ECAM; until then an authority holder may map it (spec-acceptable, §6.5/§6.6: the kernel uses port I/O for configuration).
- **No ktest of the real overflow rejection inside `ioapic::add`** (Task 6, 17074bb): a MADT whose `gsi_base + lines` overflows is rejected, but only the arithmetic is tested.
- **DMA bookkeeping uncharged** (Task 6, 17074bb): a DMA object's pins `Vec` keeps spare capacity, and its `CLAIMED` entry is not charged. Bounded by the pins.
- **A rejected I/O APIC's `map_mmio` mapping leaks at boot** (Task 6, 17074bb). Once, bounded.
- **Comment wraps** (Task 6, 17074bb): odd short wraps at `dma.rs` ~15–17 and `memory.rs` ~767.
- **Module pages are never reclaimed** (Task 7, abc3dcb): the ramdisk stays resident twice (its module pages and `mizu`'s copy, about 1.2 MiB). Needs `pmm` support for reclaiming a module.
- **The `rearm_across_cores` fix leaves small nits** (flake fix, b2ec51e): `REARMED_ON` is recorded before `set`, across a preemption point (harmless); the comment at `timer.rs` ~636–638 overclaims ("neither is queued again"); it could also assert that the stale fire posts no observation. (Its 1 s re-arm deadline is fixed: see "Fixed along the way".)

**User runtime and protocols**
- **`vm::map_anywhere` with a size smaller than the object wedges the bump pointer** (Task 8, 17fffb4): document it or return `Invalid`.
- **`ended_within` duplicates `ended`** (Task 8, 17fffb4): `ended` could call `ended_within(p, 30)`.
- **`DeviceInfo::check` does not tie `n_mmio` to the memory-BAR count** (Task 8, 17fffb4): `fudebako` is trusted to build it right.
- **The heap's `GROW_TRIES` and its post-loop retry read unclearly** (Task 8, 17fffb4).
- **The `call_rules` flood test is probabilistic** (Task 8, 17fffb4): it caught the success-path mutation in 7 of 8 boots; it can only false-pass on broken code.
- **A node connection to a service also answers service requests** (Task 11, e94d465): a `NODE` open (now only on `outgoing`, ca3c3a0) gives a connection the service's handler also serves; harmless, since only the supervisor gets one.
- **`serve::Server`'s stall-and-retry path is untested** (Task 11, e94d465).
- **Small helpers are duplicated across programs** (Task 11, e94d465): close-all, sleep, open-kind dispatch. A few lines each; could move to `sumi-rt`.

**The namespace service (`ma`, `sumi-ns`)**
- **Split `sumi-ns`'s `tests.rs`** (Task 10, bd90147): about 1600 lines.
- **`ns_rules` check 43 uses admin as the live owner** (Task 10, bd90147): the host test covers the rule with a real scope holder.
- **A failed reply write on the admin or a scope connection is dropped and logged while the caller waits** (Task 10, bd90147): the caller (`ns::status_call`, with a deadline since Task 11, a80fd5e) times out; it can only happen if the caller filled its own queue or job.
- **A parent view's deposit is freed while derived views keep its nodes alive** (Task 10, ruled): a charging inaccuracy, not a DoS, since `ma`'s heap is bounded by the live-node budgets (spec §11.5). Tie deposits to node lifetime later.
- **Byte charges understate `ma`'s real heap by 1.33–1.63×** (Task 10, bd90147): all budgets full is about 24 MiB of the 32 MiB job, so it fits; document it or scale the per-node charge.
- **`State::check`'s +1 slack is not tied to `/boot`** (Task 10, bd90147): the invariant check allows one unpaid mount without checking it is `/boot`'s.

**Supervisors and configuration**
- **A child's keep must lie inside a parent's keep** (Task 9, 0327695): a known restriction, stricter than spec §12.3 (an ancestor keep such as `ns = /` copying the parent's view is refused). No planned config needs it.

**The device manager and drivers**
- **`fudebako` waits out `Busy` inside its loop** (Tasks 12 and 13, ed13ef3 and ea6cf5a): `retry_busy` blocks the single loop for up to 2 s per create (about 8 s for `i8042`'s four objects), so `/svc/devices` and other drivers' exits go unserved meanwhile. Bounded and spec-allowed; make it timer-driven (the `Children` restart timer). After 2 s the device is not logged "given up" as §13.1 words it: the start failure counts as a crash, so the policy retries and gives up only at its cap (more lenient than the spec, harmless).
- **A stopped driver is listed as `GAVE_UP`** (Task 12, 9ecaa73): the devices protocol has no `STOPPED` state. Add one for phase 8's Devices window.
- **Residual input-path gaps in `i8042`** (Task 12, 9ecaa73): keystrokes typed during the mouse bring-up are dropped, and a lost break leaves the key down, so its next make is reported as an autorepeat (value 2); a mouse hot-plug (`AA 00`) is fed to the mouse decoder, which takes 0xAA as a packet start and gives one garbage packet.
- **`i8042`'s keyboard-stall log line can mislead** (Task 12 fix round, task-12-rereview-1): on a keyboard-only stall the final line says the rest "waits for the next interrupt", but with the controller's output buffer still full IRQ1 gives no new edge, so only an IRQ12 (or nothing) resumes the keyboard. It needs 9 `port_queue` failures in a row and 4.6 KB of continuous controller output, so it is practically unreachable, and it is logged, not silent. Wording at most.
- **Non-virtio PCI matches are logged and not started** (Task 13, ea6cf5a): §13.1's generic PCI path; virtio is the only one needed now.
- **`sumi-virtio`** (912360b): `Caps::parse` checks a capability's length before its BAR, so a capability naming BAR 6 or 7 fails the parse instead of being ignored (virtio §4.1.4; stricter); a device queue size of 0 becomes 1 instead of "queue unavailable"; `SplitQueue::new` panics on a misaligned page (a programming error, kept and documented).

**Tests and tooling**
- **The target clippy warning in `fpu_tls.rs`** (`is_multiple_of`, from phase 5): user programs' clippy is not part of `xtask test`, so it was never caught. Fix it and run target clippy in the suite.
- **The comment at `sumi-initrd` `tests.rs` ~333 says "last slash"** where the split takes the first slash that leaves a short enough name (Task 7, abc3dcb).

**Left after the final review's fix wave** (final-fix re-review, db72619; small, none blocks anything)
- **`caps_leave_room` checks hand copies** (`crates/sumi-config` tests.rs ~668–675): `ma`'s limits, the root's frames and the kernel heap size are copied by hand, so a change at the source is not caught. Take them from the source (export the constants) or derive them. Also `selftest.rs` ~145 says "about 340" frames where 411 was measured.
  **Partly done in the hardening round (0b16ab3):** `caps_leave_room` is gone, replaced by `reserves_fit`; `ma`'s caps and reserve now come from `sumi_ns` (`MA_CAP_*`, `ma_reserve()`), which `mizu`'s `MA_LIMITS` uses too. The root's pools (98 000 frames, 56 MiB) are still a hand copy: see "Left open by the hardening round" under phase 7.
- **Wording that overstates:**
  - ~~this file's line on `ma`'s budgets still says they keep its handle table from filling~~ (true since 12a003b, and said so there);
  - ~~spec §11.5 (~line 390) says "every open is `NoMemory`"~~ (reworded by the hardening docs: the client gets no answer before its deadline);
  - the xtask doc comment at `main.rs` ~278 says escalation breakage "fails at once", which holds only for the listed exit codes and the first `flaky` instance.
- ~~**A 124-column line** at `crates/sumi-ns/src/server.rs:22`.~~ Rewrapped by the hardening docs, with the comment's retirement claim.
- **`devdemo`'s retries wait for the next event** if its own timer `set` or watch call fails (`main.rs` ~255–271). A demo only.

## Phase 7: consoles

**Design agenda (owner talk before phase 7).** From the phase 6 final review (Recommendation 2): each is a decision for the owner, not a builder, and must be settled before the shell runs programs that are not in the ramdisk.
- **(a) Handle-value width, or slot recycling.** One program can retire any long-lived server's handle table, `ma`'s and `mizu`'s `/boot` server's included (see "Phase 6: services — deferred", Kernel, the first item): wider handle values, replaceable per-process tables, or recycling retired slots under an epoch user space acknowledges.
  **Decided by the owner (2026-12-07): 64-bit handle values**, 16 bits of slot and 48 of generation, as phase 7's first kernel change, before the std port and the minimal C library exist. Retirement stays as a backstop (about 9 years per 16-slot group at a million messages a second). Rejected: epoch recycling (no server can honestly promise it holds no stale value) and replaceable tables (machinery around a too-small number); FIFO reuse only spreads the wear.
  **Built in the hardening round (12a003b)**, design `../specs/2026-12-07-sumi-hardening-design.md` §2. One change from the decision: **47 bits of generation, not 48** (a ruling at planning), so bit 63 of a handle value is always clear and a handle is always a non-negative system call result; the "negative is an error" rule stays. Retirement therefore lasts about 4.5 years per 16-slot group at a million messages a second, not 9. `Handle(pub u64)`; message handle arrays, `SpawnArgs`, `SpawnIdentity` and `channel_create`'s pair widened; `selftest` `garbage_handles` checks a server survives 65 536 garbage handles (invariants H3, H8). Nothing left over.
- **(b) The `notify` restart cost, or a per-object observation cap.** `notify` in interrupt context costs about n²/32 list steps for n observations, still about 2 × 10^8 with the 24 MiB `kernel_bytes` caps (same section, the second item): keep its place across batches (a cursor, or posted observations moved to a second list), or cap live observations per object (e.g. 1024, `NoMemory` past it; no planned object has more than a handful of observers).
  **Decided by the owner (2026-12-07): deferred work plus hard limits plus a timer heap**, after comparing Zircon (timer interrupt queues a DPC; per-port observer limit; packet limits), Linux (bottom halves; per-user watch limits; wait-queue bookmarks added, then removed once long lists were bounded) and seL4 (bounded interrupts-off work, preemption points). One phase 7 kernel task:
  1. Interrupt handlers do constant work: the tick and device interrupts look at the head of their queue, mark what is due and wake a per-core high-priority deferred-work thread, which takes fired timers off, notifies observations and drops the last port references with interrupts on, preemptible between batches. No user-controlled cost runs in interrupt context.
  2. Hard limits, each an invariant with a test that fills it: 1024 live observations per object (`NoMemory` past it), a queued-packet limit per port (senders get `ShouldWait`), a timer limit per process.
  3. The per-core timer queue becomes a heap (O(log n) insert).
  4. A ktest builds the worst case with every limit full and checks the interrupts-off time of the tick stays under a fixed step budget.
  **Built in the hardening round** (design §3): the timer heap (86167a3); the per-core deferred-work thread (8acf4a3); the limits, 1024 live observations per object, 4096 queued user packets per port (`ShouldWait`) and 1024 timers per process, with the budget test `interrupts_off_budget` (e7e9d48; budgets 8 steps for the tick, 8 for a device interrupt, 1088 per lock hold). Beyond the decision, from its reviews:
  - the waiter wakes were bounded too: a wake takes at most 16 waiters per hold of a list's lock, a port's waiters are woken after the observer list's lock, and a process's teardown cancels its handles' observations one handle at a time (dadc481);
  - that batched wake opened a lost wakeup between a waiter linking and recording its wait, which hung `mutex_across_cores`; the record now comes first (5f33cce, `wake_between_link_and_record`);
  - a thread the deferred-work thread wakes goes back to its own core instead of to whichever core looks idle (99c97ff; `panic_halts_other_cores` went from 5 s to 0.04 s);
  - the same bound in system calls: a futex wake walks its bucket 16 nodes per hold, a port's takers are woken through a waiter list of their own, and a channel write or read and a message or spawn that moves handles wake and cancel after the table lock (4fc3cc6).

  Invariants S13, L5, L6, L7, W1, W2, W4, W7, W8. Left over: the gaps L7 still lists, moved below to "Left open by the hardening round".
- **(c) Memory reservations for `ma` and `mizu`, or pre-grown heaps.** A job limit is a cap, not a reservation (spec §12.3 as built): since the final fix wave the services that cannot be restarted keep their memory only because the caps of everything beside them sum to less than the root's pools, sized for QEMU's 512 MiB. The real fix: a guaranteed minimum per job, or `ma` and `mizu` growing their heaps to their caps' bound at start. Decide too whether each app gets its own cap inside `apps` (today a leak in one app can end the `apps` supervisor, which `mizu` then restarts).
  **Decided by the owner (2026-12-07): reservations plus caps**, after comparing seL4 (untyped memory handed out at boot), Genode (strict quota trading, client pays server), Linux cgroups v2 (`memory.max`/`memory.min`/`memory.low`) and Zircon (no job limits, pressure signals and kills):
  1. The kernel gives a job a `reserve` (guaranteed minimum) beside its `max`, for frames and kernel bytes; strict (no swap). Creating a job whose reservations exceed its parent's unreserved pool is refused; a job's charges come from its own reservation first, and a charge within it never fails. Replaces the hand-summed `caps_leave_room` check.
  2. `ma`'s, `mizu`'s and the drivers' reservations are computed from their internal budgets, pinned by a host test so they cannot drift.
  3. Caps may be fractions of the parent (`apps max:75%`), so one config fits 512 MiB and 16 GB; caps may then sum past 100%.
  4. Each app runs in its own job inside `apps`, with a default cap; the `apps` supervisor keeps a small reservation of its own.
  Rejected for now: pre-grown heaps (a one-off), Genode-style client payment everywhere (every server and protocol gets harder, shared caches cannot be charged fairly, idle quota, someone must size every program). Proposed, not yet confirmed: `ma`'s per-client budgets counted per job rather than per pid; client-paid memory raised again in the Kura talk, for the file system.
  **Built in the hardening round** (design §4): reserves, the claim rule and `job_info` (0432fe4); apps, the app id in the stamp and `ma`'s allowances per app, with `ma_reserve()` computed from its budgets (4defd7e); a child in its supervisor's app (a driver) gets no `ns` connection (e9278d7); the config's reserves and `%` caps, a 50% default cap per child and each supervisor's process in a reserved leaf job, `mizu` protected by capping `system`, `caps_leave_room` replaced by `reserves_fit` (0b16ab3); and `start_steps` doing the steps the supervisor pays for itself before the child's job (f30d596, which made the leaf's frames reserve testable; services spec §12.2 amended). The proposal above was settled differently: `ma`'s budgets are counted **per app**, not per job, since a program holding a job handle could make sub-jobs, each with a fresh allowance (design §4.6, decided by the owner for this round). Drivers run inside `fudebako`'s app (a coordinator ruling: `fudebako` holds no `APP`). Invariants J1, J9, J10, J11, I4, N5, N6, N7, V5, V6. Left over, below under "Left open by the hardening round": `reserves_fit`'s hand copies and unchecked shares, `mizu`'s reserve unchecked at run time, the one global accounts lock. Client-paid memory stays for the Kura talk.
- **(d) The `Restart` admin check** on `/svc/devices` (below, "Moved here from phase 6"), once accounts exist.
  **Decided by the owner (2026-12-07): a capability, not a root check** (desktop design §8.12 A3; comparable to macOS Authorization Services' named rights, polkit's per-action policy, Fuchsia's capability routing). The owner rejected a uid-0 check: the design deliberately does not hide powers behind root.
  1. The device manager serves `/svc/devices` (`List`, live status: anyone whose view has it) and, separately, a control connection (`Restart`, later `Stop`) that is in no view but the privilege service's, not even root's. The driver service never checks user ids; holding the connection is the permission.
  2. The privilege service gives narrow grants: a program asks for one action ("restart driver `/dev/snd0`"); the service checks the stamped requester's `admin` membership, shows its own system-drawn prompt (in the terminal for the command line, A4), then obtains from the device manager a connection good for exactly that action, once, and hands it over. Root asks the same way (perhaps without a password).
  3. One policy file in the privilege service says what each action needs (e.g. driver restart: `admin` + password). The same pattern for every control protocol: `mizu`'s service control, the display manager, Settings pages.
  4. New invariant: services decide by capability; only the privilege service decides by user and group. Files are the planned exception (owner/group/mode from the stamp).
  Phase 7 without accounts: build the split; the test configuration hands the control connection directly to the test that kills a driver mid-I/O. The privilege service and its prompt arrive with accounts.
  **Built in the hardening round (f0f0690)** (design §5): `/svc/devices` only lists; the control connection is published at **`/admin/devices`** (a ruling at planning, not the design's `/svc/devices-admin`: the app views keep `/svc` whole and live, so anything under it would be in every app's view); `Grant { name, action }` gives a channel good for one restart of one driver; the test configuration gives `/admin/devices` to `tests` and `selftest`. A ruling for the owner: a grant is spent only by a **successful** restart, so a `Restart` that finds the driver not running (`UNAVAILABLE`) leaves it usable; it still kills at most once. If "once" should mean one attempt, any `Restart` spends it (one line in `fudebako`). Invariants D6, N10. Left over: the privilege service, its policy file and its prompt (with accounts); `Stop` (with phase 8's Devices window); and the shared allowance of `/admin/devices` holders, below.

**Left open by the hardening round** (branch `hardening`, 2026-12-07; invariants "Open gaps")
- **Every holder of `/admin/devices` shares one allowance of 64, `ma`'s** (Task 8, f0f0690). A control connection reaches `fudebako` as an `Open("")` that `ma` forwarded on the `admin` node connection, and `fudebako` drops `on_behalf_of` on any connection but `outgoing` (N4), so it counts for `ma`'s app: all control connections together are at most 64, whoever opened them. Harmless now (only `tests` and `selftest` hold the path), but once the privilege service hands the path or its grants out, one holder could use up the 64 and lock out the rest, the privilege service included. **Must be fixed before the privilege service arrives.** Sketch: count a control connection for its opener's app, by trusting `on_behalf_of` on node connections a supervisor bound (only `ma` holds their other end, as for `outgoing`), or by having the privilege service open its own connection directly rather than through `ma`.
- ~~**The kernel heap is a user-fragmentable walk with interrupts off, under an unfair lock** (final review I1, 2026-12-08)~~ **Built in phase 7a Task 3** (aa5497d, "feat: bounded kernel heap: size-class slabs and a buddy allocator"): `linked_list_allocator` is gone from the kernel. Requests up to 2048 bytes are objects of eight size classes (16 to 2048) carved lazily from 4 KiB slab pages, each page with its own free list, the partial pages on a doubly linked list per class; larger requests and the slab pages come from a buddy allocator over the 64 MiB region (orders 0 to 14, doubly linked free lists, a bitmap per order, a mask of non-empty orders; all metadata static, outside the region). Every allocation and free takes at most 31 steps, its worst case, within the budget `HEAP_STEP_BUDGET` of 32 that the tests assert, behind the ticket `IrqSpinLock`, a leaf; only tried once a panic has begun. `heap_steps_bounded_when_fragmented` (10 000 holes: at most 1 step measured; the old allocator, its walks counted, took up to 453) and `heap_worst_case_steps_add_up` check it; L7 no longer names an exception. A block is rounded up to its class or order (up to 2×), so jobs are charged the rounded block (`heap::charged_size`; fix commit "fix: charge jobs the heap's rounded block size", `charges_cover_the_heap_taken`); one handle now costs `nsd` at most 800 of its 1024 kernel bytes (596 before). Left: the physical-range claims, a doubling `Vec`, are charged per element, not for their spare capacity (trust assumption 9).
- ~~**A job pins far more heap than it is charged** (Task 3 review: freeing all but one object per slab page, a job under a 256 KiB cap pinned 1 863 680 bytes for 187 008 charged)~~ **Built in phase 7a Task 3b** ("fix: jobs own their slab pages; charges cover the heap they pin"; coordinator's rulings A, then H): a job owns the slab pages and blocks its objects come from (owner in the side table, per-class partial lists in the job), allocated inside a charging scope (a per-thread context, as Linux's `current->active_memcg`) that first charges its headroom, the most pages it can take, through the claim walk; a page's charge is released before its job's page count drops, so the pages a job holds never pass its charge (J1). Overrunning a headroom is a kernel bug, counted and failed, and the harness fails a test that leaves the count above 0. A job's pages hold it; its last page hands the reference to the deferred-work thread, so `Job::drop` never runs inside a free. Usage is page-granular; `job_create` refuses a kernel-bytes cap below 64 KiB (`JOB_KERNEL_BYTES_MIN`, also refused by sumi-config). Left:
  - The kernel reserve is measured (the harness logs each test's peak of the kernel's own pages: 24 KiB at boot, at most 516 KiB in any test but those allocating outside scopes on purpose), not asserted; and a kernel block above a page can be refused when the free pages are scattered (the reserve counts pages, not contiguous blocks). ~~Audit the kernel's own large allocations~~ **Done in the Task 3b fix round:** the kernel-stack free list was the one infallible doubling list a user could reach (two jobs scattering the free pages, then many threads made and ended, panicked in `handle_alloc_error`); it is now reserved up front, fallibly, in `kstack::alloc`, and every fixed-size object's block is asserted at compile time to fit a page. A new infallible large block would bring the panic back: only review catches it.
  - ~~A closed job whose last page has just gone lives, with its reserve claimed, until the deferred-work thread drops it~~ **Done in the Task 3b fix round:** a job's reserve is given back at its death (killed, or its last holder gone: handles, listed processes, live child jobs), not when its struct drops; its pages keep their real charge (J9; `job_rules` checks 41–49).
  - A `Weak` to an object keeps the object's block, and its job's charge, until it is dropped (an observation's weak port, a job's weak entry in its parent's list).
  - The services boot does not log the kernel's peak; measure it once a shell can ask.
- **L7 beyond the locks it covers** (Task 8b, 4fc3cc6; final review). Listed once, in `docs/invariants.md` "Open gaps" ("L7 beyond these locks"), not repeated here: ~~the kernel heap (above)~~ (built in phase 7a Task 3); a growing handle table's copy; `OWNER_LOCK`'s cycle check; a futex wake's whole walk across its bucket; `preempt` shown constant by reading only, and no other spinning lock audited; a ticket-lock wait growing with cores and with a descheduled virtual core; the deferred-work thread not pinned (final review M2: one core's users can keep another core busy at level 32); and `ObserverList::notify` with no "linked before it began" cutoff (final review M3: one notify can be stretched by re-arming on other cores). For M2 and M3 the fix is a pin and a cutoff, or a recorded reason not to; neither is urgent.
- **`reserves_fit` and `mizu`'s reserve rest on hand numbers** (Task 7, 0b16ab3). The check sums the shipped reserves against a hand copy of the root's pools under QEMU's 512 MiB (98 000 frames, 56 MiB); `MIZU_RESERVE_*` (2048 frames, 4 MiB) is a margin over a measurement (about 520 frames, under 1 MiB) that nothing checks at run time; and only exact reserves and caps are checked: a share (`%`) reserve, a share cap or the default 50% cap is not summed or compared with its children's reserves. Derive the pools, log `mizu`'s use against its reserve, and resolve shares against the pools in the check.
- **`job::ACCOUNTS` is one global lock** (Task 5, 0432fe4; a planning ruling): every charge and release on every core takes it (since the Task 8b fix round a fair ticket lock, as every `IrqSpinLock`, so no core is passed over, but they all queue on it). Correctness over scalability for now; revisit when charges contend (more cores, a busy desktop).
- **Smaller items the final review left open** (triage in the round's final review, 2026-12-08; none blocks phase 7):
  - Tests: `selftest`'s `garbage_handles` cannot tell the old handle layout from the new (its 4096 rounds stay far below the old retirement point; the ktests `generation_passes_19_bits` and `high_generation_values_survive_the_result_path` carry the evidence, so it is a smoke check of `ma`'s close path); `garbage_handles` leaks its 16 duplicates if encoding the header fails (it cannot); the deferred-work thread's test gate stops on any timer batch or interrupt pop of its core, not only the test's own, so an unrelated timer or thread node can disturb `port_closed_mid_batch` and `irq_posts_from_the_deferred_thread` (no flake recorded); `Server::adopt`'s rollback when `wait_async` fails is unreachable from ring 3 and untested (a host test needs a fake `wait_async`); `fudebako`'s access decisions are checked only at ring 3 (`devices_split`, `grant_once`): **host-test the table before the privilege service** (a pure `decide` in a host crate); `lock_counting` (ktest-only) copies `IrqSpinLock::lock`'s body rather than sharing it.
  - Watch: the `hogs` boot's stop path (about 4000 handles under `STOP_NS` and `DRAIN_NS` of 1 s, three TCG boots at once) and `tick_check_steals_from_a_busy_core` (failed once under parallel load); both may have been orphaned QEMUs loading the host, which the fix wave's kill-on-drop guard removes. Re-run with `--jobs 1` if either fails again.
  - Code shape: `job_create` repeats `lookup`'s type-then-rights check inline to keep the rights (a `lookup` variant returning them would keep the order in one place; the order is right as written); the `LIST` arm is duplicated in `fudebako`'s `Control::admin` and `request`.
  - Warnings: the non-ktest kernel build has two dead-code warnings in `klog.rs` (`PanicScreen::cells`/`chars`, `whole`), and target clippy on the user programs one `manual_is_multiple_of` in `testprogs`' `fpu_tls.rs` (phase 5 code, a lint newer than it); both from before the round.
  - xtask (see also "Dev tooling"): a boot task that panics is reported as `xtask: a test boot panicked: ...` without its name, and its kept transcript is lost (catching the panic inside `boot()` would keep both; the QEMU it ran is killed since the fix wave); two boots running at once are not checked to have different directory names; `cargo xtask ktest --repeat n` allows `120 s × n` uncapped; `run_boots` and `boot()` have no host test; stale `target/sumi/boots/panic.*` directories are never cleaned.

**The phase 7 design talk (2026-12-07): every outstanding question settled.** Spec: `../specs/2026-12-07-sumi-consoles-design.md` (approved by the owner after a builder check). Agenda items (a)–(d) above were built in the hardening round; phase 7 starts after that round merges, since it relies on the `APP` right, job reserves and `devd`'s control grants. In short:
- **Screens:** one `consoled` per console; `dispd` alone reads keyboard and mouse, owns the switch keys, F12, the take-back key, the status row and the admin box. Copy changed rectangles first; **the copy-cost measurement is the plan's first task** (owner's go given; targets: a ×6 Doom frame ≤ 20 ms, a full-screen scroll ≤ 30 ms, a switch ≤ 100 ms under TCG). F6 shows `6 —` until phase 8.
- **Log:** a kernel ring with levels and unforgeable tags plus a log-reader object; F12 is `consoled` in read-only log mode; a user-space log service later on top. Session programs never get a debug-log handle.
- **Panic screen:** a report page with red only in the status row; halt and wait for a key by default, `sumi.panic=reboot:N`; the report kept across a warm restart, shown as a boot-log warning and by `bootlog --panic`.
- **Borrowing the whole screen:** asked on the job terminal connection; buffers, raw input and a control channel from `dispd`; ends when the channels close; Ctrl+Alt+Backspace takes it back. Square pixels ×6 by default, 4:3 tall pixels as an option. The status row is hidden while borrowed; a real admin box brings it back, and Ctrl+Alt+Backspace is the check against a fake one.
- **Terminal emulator:** `alacritty_terminal` vendored in `third_party/` and trimmed (no pty, event loop, vi mode or search), behind `sumi-term` (keys, line discipline, theme, damage, renderer). `TERM=xterm-256color`.
- **Start-up and streams:** the start-up message carries arguments, environment and the working directory (a path string); standard names `fd:N`, `tty`, `ctl`, `job`, `ns`. A **kernel stream object** (Zircon socket) for pipes.
- **Terminal and job control:** the console is the terminal (line discipline there); session and job connections; key input only to the foreground job (its `OpenInput` stream, else stdin); Ctrl+C goes to the shell, which interrupts opted-in programs or kills the job; **Ctrl+Z is kernel job suspend with Zircon-style tokens**; hang-up kills the session's job.
- **Fude:** brush's `sumi` branch on the WASI model; launcher with a job per pipeline, stream pipes, `ctl` channels, suspend tokens; `only` folders through `nsd` views. Day-one tools: a small Sumi set on `std` (uutils later, one true awk after the C library). **`ramfsd`** keeps `/tmp` and home folders in RAM until Kura.
- **`std`:** a pinned nightly for `std` programs only (`x86_64-unknown-sumi`, SSE, `-Zbuild-std`, Sumi's files overlaid on its library); the kernel, `sumi-rt` and the `no_std` services stay on 1.98 stable. Upstream a tier 3 target around phase 12.
- **Accounts and privilege:** `accountd` keeps the hashes to itself (query, verify and admin connections; Argon2id measured under TCG); the first account comes from a host-side file into the ramdisk; root cannot log in. `logind` holds the identity authority, runs the login and starts sessions; consoles never hold it. `privd` gives one-action grants from a policy file (`remember=5m`); its prompt is drawn by `dispd`; `sudo cmd` is the `run-as-root` action. `■ login` / `■ admin` in the status row, set only by `logind` and `privd` through screen tickets.
- **Apps:** one app per login session; a capped job per pipeline; the shell has no `APP`.
- **Phase 7.5:** musl over a Rust `sumi-posix` (its `syscall_arch.h` is the only change); Doom's platform functions in Rust on screen borrowing; Doom's GPL source fetched at build time, never committed.
- **Names:** services named for what they do (`dispd`, `consoled`, `accountd`, `logind`, `privd`, `ramfsd`); phase 6's `mizu`, `bunchin`, `ma`, `fudebako` become `init`, `supervisor`, `nsd`, `devd` (a mechanical rename early in phase 7); ink names only for Fude, Kami, Kura, Suzuri (`docs/names.md`).
- **Deferred:** a log service (phase 9/10); panic backtrace and QR code; mouse selection and the clipboard, fallback fonts (phase 9); reedline on Sumi; uutils (phase 12–13); trimming Fude's tree and `cargo vendor` (as needed at the port); `nohup`/`disown`; first-boot account setup and all persistence (phase 10); upstreaming the target (≈ phase 12); F6 and borrowing from Suzuri (phase 8); the kitty keyboard protocol.
- **Note for phase 8:** desktop apps come from a launcher service holding `APP`; the owner wants a way to start a real app from the shell (`open Files`, `app run claude`) through it, which then needs a per-user limit on apps.
- **Superseded here:** desktop §8.12 A4's "sudo asks in the terminal" (the admin box is drawn by `dispd` on consoles too); Fude spec §7's open questions (day-one tools; interrupt and suspend delivery); the services spec's provisional names.

**The copy-cost measurement (plan 7a Task 1, 2026-12-08): copy, as planned.** Spec §6.4 asked for the cost of copying at 1920×1200 under TCG before choosing between copying and mapping. `sumi-blit` (`copy_rect`, `scale_blit` with whole-row duplication, `scale_blit_indexed`, `crc32`) built for ring 3 (`x86_64-unknown-none`: soft float, no SSE, release), run by `blit_cost` on QEMU TCG (`-smp 4`, multi-threaded TCG) on the owner's Apple Silicon Mac; median of 5 runs per case, every copy checked by CRC. Three runs, `cargo xtask ktest sumi_kernel::user::tests::blit_cost --repeat 3` on an idle machine:

| Run | frame 1920×1170 (= switch) | line 1920×17 | scroll (whole area) | ×6 320×200 | ×6 indexed |
|---|---|---|---|---|---|
| 1 | 2.9 ms | 0.0 ms | 3.0 ms | 3.7 ms | 3.7 ms |
| 2 | 3.0 ms | 0.0 ms | 3.0 ms | 3.7 ms | 3.7 ms |
| 3 | 3.0 ms | 0.0 ms | 3.0 ms | 3.7 ms | 3.7 ms |

Against the targets: a ×6 frame 3.7 ms (target ≤ 20 ms), a full-screen scroll 3.0 ms (≤ 30 ms), a switch 3.0 ms (≤ 100 ms): every target met with a margin of 5× or more. A boot of 30 runs stayed within 2.7–3.0 ms (frame, scroll) and 3.5–3.7 ms (×6), and the `blit-cost` boot of `cargo xtask test`, beside two other QEMUs, read 3.0, 0.1, 3.2, 4.0 and 4.0 ms. The kernel clock was checked against the wall clock (30 runs against 3: 0.26 s a run by both). **Decision: copy changed rectangles, as planned** (spec §6.4); no revocable framebuffer views, and nothing else changes in plans 7b–7e.
- How it is measured: `scroll` is the whole 1920×1170 area again, in two rects, as from a console buffer kept as a ring of rows (its rows from one text line down to the top, its first line below them); `line` copies into a band cleared first, so a copy that did nothing fails its CRC; the ×6 cases compare with the same scaling done once into the source object (pre-flight ruling F16).
- Only the measurement's boot runs at 1920×1200 (pre-flight ruling F17 as amended): xtask's `resolution:` for a `ktest=` boot of `blit_cost` (the `blit-cost` boot of `cargo xtask test`, and `cargo xtask ktest`); every other boot keeps OVMF's 1280×800, which the normal boot check now pins (`fb  1280x800`). OVMF set the mode Limine asked for; QEMU's `-device VGA,xres=…` fallback was not needed. The full test boot skips `blit_cost` with a line saying so. Suite time: 60.3 s before, 49.3 s after (the boots 39.2 s and 38.4 s; the full ktest boot remains the longest, the `blit-cost` boot takes 2.7 s beside it).
- `test_hooks::framebuffer_object` (ktest builds) maps the framebuffer as a physical object, bypassing `kernel_owns` (invariant X3's noted exception); Task 5's framebuffer object replaces it and `blit_cost` moves to `framebuffer_claim`.

**What phase 7a built** (branch `phase7`, 2026-12-08; invariants "As of" lists the entries each task touched). The kernel stage under phase 7's consoles:
- Task 1, copy cost: `sumi-blit` and the `blit_cost` measurement (ae9d028); copy, as planned (above).
- Task 2, renames: `mizu`, `bunchin`, `ma`, `fudebako` became `init`, `supervisor`, `nsd`, `devd` (5fa61bf).
- Task 3, a bounded kernel heap: size-class slabs and a buddy allocator, every operation at most 31 steps in its worst case (the budget the tests assert, `HEAP_STEP_BUDGET`, is 32); L7 names no exception any more (aa5497d; a8d414a charges jobs the rounded block). **The heap item under "Left open by the hardening round" is closed by this task's code** (its text above is struck through with the commit), not by Task 9.
- Task 3b, per-job slab pages: a job owns its slab pages and is charged them up front; kernel stacks and a dead job's reserve handled at once (c4a461c, 3358bed).
- Task 4, the log ring: 512 slots, levels, unforgeable tags, log readers, `log_write`, `log_reader_create`, `log_read` (695dda7; f439f3a: one time per message, no control characters in process names).
- Task 5, the framebuffer object: one claim, handover and take-back, the surface contract validated (b37d409; 735f0a0: the claim ends exactly once, no byte mapped past the screen).
- Task 6, the panic page: one report page, `sumi.panic=`, the restart paths and the report kept across a warm restart (a0b00a0; 1fbc6dd: the keyboard is drained before the wait, nested panics restart).
- Task 7, the stream object that pipes are built on (d04e5e9; 039a5a3: one call moves at most one ring's worth).
- Task 8, job suspend tokens (f5ae852; df999e2: each core nudged once; 7cbb8e5: a batched kill runs at the kernel level to its end; 53bda0a: a kill is raised before it marks anything).
- Closed in the follow-ups by 7a: the surface contract, `debug_write`'s sanitising gaps and job suspend (each struck through below). Still open: the "Open gaps" in `docs/invariants.md` that Tasks 6 to 8 added (B13's fixed page address under QEMU only, and the rest listed there).
- The final review's fix wave: whoever sees an exit and closes what it held finds the job's usage back at once (c022650; J7: the reaper never holds a signal's last reference, log readers are the kernel's); a job's kill and a suspend token's walks run at the kernel level to their end (de76842; S11); one `log_read` reads only what was published when it began (44d1a16; B11).
- **Open: a stream turn can invert priorities.** A thread killed while it waits for a stream's reader or writer turn (a sleeping Mutex, not ended by a kill) waits for the holder's call to end, at most 16 rounds (L6 item 8). That bound holds only once the holder runs: a holder at a low level, in another job, can be kept off every core by higher-level spinners of a third job, and then the killed waiter, and a kill of its job that waits for it, wait as long. The same holds for any sleeping lock shared across jobs at different levels; the fix is a ceiling or inheritance for the turn (as `raise_ceiling` does for an address-space lock), or a turn wait that a kill ends.
- **Open: `FIRMWARE_FB` pins OVMF's display mode** (xtask/src/main.rs, `"1280x800"`, the normal boot's `fb` step; Task 1). It is the mode OVMF picks when Limine asks for none, so a QEMU or OVMF upgrade that picks another fails the normal boot check on a line that is not a fault. Read the mode from the firmware's own report, or accept any mode there and check it only in the copy-cost boot, which asks for its own.
- **Due in 7b: a test that kills a process holding a live framebuffer mapping** (Task 5 review, deferred M5). The take-back runs when the framebuffer object's last handle and last mapping go; no test kills the claimant while its mapping is live, which is exactly what the console's display manager meets when it crashes. Add it with 7b's `dispd`.
- **Open, for 7c or later: the kept panic report is cut at 4064 bytes** (the page's text, B13), so `bootlog --panic` can lose most of the "last log lines" when the records are long. Either raise the kept size (more than one page), or print the report's fixed head first and keep fewer, shorter records.

**Found in plan 7b** (branch `phase7`, 2026-12-08)
- **Open: a detached `std` thread's stack stays mapped** (plan 7b Task 5, ruling G11). `std::thread`'s stack and thread-local area are one memory object in `std`'s own region (`0x6800_0000_0000` up), unmapped when the thread is joined. A thread whose `JoinHandle` is dropped is never joined: it runs on, and its object stays mapped (and charged to the job) for the process's life, as `sumi_rt::spawn_thread`'s stacks do. The region's addresses are never handed out again in 7b, joined or not (24 TiB of them). A program that detaches threads forever grows its job's charge; the fix is a thread that hands its own area back as it ends (an exit call that unmaps, or a reaper thread), with reuse of the region's addresses.

**Host tests: `cargo test`, not `cargo test --workspace`** (final review, Recommendation 3). `cargo test --workspace` does not build on the host: `sumi-rt` (and every user program on it) is target-only, with x86 `asm!`. The host check is plain `cargo test`, which runs the workspace's `default-members` (the `crates/sumi-*` and xtask); `cargo xtask test` runs exactly that. Either make `--workspace` work (exclude the target-only crates) or word the instructions as `cargo test`. Since the hardening round (2376f42), `cargo xtask test` runs its QEMU boots in parallel, at most 3 at once (`--jobs <n>`; `--jobs 1` runs them one after another) and reports each boot's time, and `cargo xtask ktest <name> --repeat <n>` runs one ktest n times in one boot: the suite went from about 112 s to about 45 s.

~~**The framebuffer's surface contract is not validated.** Check `width <= stride`, the shift ranges, and `2*margin` overflow. A quirky framebuffer would panic at boot.~~ **Built in phase 7a Task 5** (b37d409): `boot::Framebuffer::validate` checks the contract, and `klog` treats a framebuffer that breaks it as no framebuffer (B8).

~~**`debug_write` sanitizing gaps**~~ **Built in phase 7a Task 4** (695dda7; B10): the text of every log record is sanitised further, so a backslash is escaped (the text `\x0a` no longer looks like an escaped newline) and line and paragraph separators and format characters (bidi overrides) are escaped too.
- ~~A literal backslash isn't escaped, so the text `\x0a` looks the same as an escaped newline.~~
- ~~The Zl, Zp and Cf characters (bidi overrides) pass through.~~

**Font and console test gaps**
- No test pins the blend endpoints.
- `wraps_at_cols` uses a loose assert.
- Remainder pixels are never checked.
- The `respects_stride` pattern collides past 64K pixels.
- `unknown_falls_back` tests only 'é'.
- The glyph range is duplicated between `sumi-font`'s build.rs and lib.rs.

**When there is no framebuffer**, the banner isn't the first log line.

**For plan 7c: the log-reader cap is system-wide** (phase 7a Task 4 review, Minor 1). At most 16 log readers (`LOG_READERS_MAX`) are alive in the whole system, whoever made them, so `/svc/log` must not mint one kernel reader per client: any user running `bootlog` could then use up all 16 and lock out `logscreen` and the rest. Share the service's readers among its clients, or make the cap per holder of the log source, before the source reaches anything that serves users.

**Moved here from phase 6** (spec §16)
- ~~**Job suspend** (spec §3.5) is not built. Its first users are the shell's job control (Ctrl+Z) and the debugger; nothing in phase 6 needed it.~~ **Built in phase 7a Task 8** (f5ae852, df999e2, 7cbb8e5, 53bda0a): job suspend tokens (J12; S11, L5, L6, L7 amended). The shell's job control (7c) is its first user.
- ~~**An admin check on `/svc/devices` `Restart`**, once accounts exist (spec §13.1). In phase 6 anyone whose namespace holds `/svc/devices` may restart a driver.~~ **Done in the hardening round (f0f0690)** as a capability: agenda (d) above.

**Found in phase 6**: the console font has no glyph for `→` or `…`, which `fudebako` and `devdemo` log (`fudebako  i8042 → /dev/kbd0 /dev/mouse0`, `devdemo  blk0: 8192 sectors, sector 0 "SUMI…"`): the framebuffer shows a replacement mark; serial shows them.


## Phase 16: real hardware

**Carried from phase 5** (QEMU TCG does not model these):
- **AMD "SYSRET SS attributes" erratum (ruling S12).** `sysret` with a null SS can leave ring 3 with an unusable SS on AMD CPUs (Linux `X86_BUG_SYSRET_SS_ATTRS`). Reload SS with `KERNEL_DS` on a switch when it is null, as Linux does on AMD.
- **#XM delivery is untested (ruling S18).** TCG never raises #XM; an unmasked SSE exception only sets the flag. Test it on KVM or hardware. Also make `simd_fault_kills_only_its_process` accept `Killed { vector: 19 }` or `Exited(2)` under TCG, so a QEMU that does deliver #XM still passes.
- **Intel null-selector behaviour.** Fixed in phase 5 (1befd73) by loading null DS/ES/FS/GS. Verify on hardware that a ring-3 `iretq` keeps the FS base.
- **TSC.** The clock assumes an invariant TSC synchronised across cores (spec §5.1); the AP check only warns. Revisit with the target PC.

**Moved here from phase 6** (spec §16)
- **`klog` costs about 16 ms per line on real serial** (a 115200-baud UART). QEMU's UART is not rate-limited, so the cost never shows in the VM; buffering it means a second log path through panics, best built with the real machine in front of us.
- **ECAM, an IOMMU, spreading interrupts across cores, the I/O permission bitmap** (services spec §6). Without an IOMMU, `fudebako` and every driver can reach all physical memory through DMA, so they are trusted system code.
- **MAXPHYADDR and memory encryption** (see "Phase 6: services — deferred", Kernel).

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
