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
- **An admin check on `/svc/devices` `Restart`** → phase 7, once accounts exist (see there).
- **ECAM, an IOMMU, spreading interrupts across cores, the I/O permission bitmap** (spec §6) → phase 16 (see there).
- **A per-process handle limit above 4096, or per-job handle quotas**, for services with many clients (spec §11.5): `ma`'s split budgets (spec §11.5) keep its table from filling meanwhile. No phase yet: when a service needs more clients than `ma`'s pools allow.
- **A charge that allocates no frames**, to replace deposits (spec §7.2): `ma` takes a deposit (real pages) from a client's quota for each derived view. No phase yet.
- **A watch protocol on directories** instead of open-and-retry (spec §13.1): clients of a restarted service or driver poll with `open_wait`. With the VFS (phase 10) or the desktop's Devices window (phase 8), whichever comes first.

**Kernel**
- **The most important item: handle slots retire for good, and one program can drive any long-lived server there** (Task 10, ledger; numbers corrected by the final review, I4). A slot's generation has 19 bits (`object/handle.rs`: `GENERATION_MAX` = 2^19 − 1, `SLOT_BITS` 13): after about 524 000 reuses the slot is retired for good, and with LIFO reuse of free slots one slot wears out before the next is touched. A message carries up to 16 handles, and a server reads each client message with a 16-handle buffer and closes what a malformed one brought, so **one garbage message reuses 16 slots**:
  - about **16.8 M** garbage messages (512 slots × 2^19 / 16) retire the 512 slots of `ma`'s `OWN_HANDLES` headroom, which breaks its pools' guarantee (spec §11.5);
  - about **134 M** (about 4080 slots × 2^19 / 16) retire its whole table. From then on every `channel_read` that carries a handle is `NoMemory`, and every `Open` carries one: `ma` stalls for good, and since it neither exits nor restarts, nothing notices;
  - at the 10–100 µs per message a TCG guest manages, that is minutes for the first and hours for the second; on real hardware, minutes.
  - **Every long-lived server is exposed**, not only `ma`: each reads client messages through `serve::Server` (serve.rs ~277) the same way. That includes **`mizu`'s `/boot` server**: any process whose view has `/boot` can do it on a `/boot` file connection, and once `mizu`'s table is retired it can neither serve `/boot` nor start or restart anything. `fudebako`, the drivers and `echo` likewise.
  - Benign use gets there too: every open through `ma` reuses one of its slots, and open-and-retry (`open_wait`) is how a client waits for a restarted service. About 2 × 10^9 opens over `ma`'s life: about 8 months at 100 opens/s, irrelevant now, real for the desktop.

  Not a memory-safety hole (a retired slot stays retired; no stale value revives) and not a crash (servers stall with `NoMemory`; `ma`'s stall does not spin); nothing on main runs a hostile program, since every program comes from the ramdisk. **It must be fixed before phase 7 runs programs that are not in the ramdisk.** FIFO reuse only levels the wear (the table then dies at once after about 2 × 10^9 handles) and is no fix. The options, a kernel ABI decision for the phase 7 design (agenda item a): wider handle values (64-bit: syscall arguments and returns are already `u64`; message handle arrays and `Packet.key` users would change), per-process tables that can be replaced, or recycling retired slots under an epoch that user space acknowledges.
- **Interrupt-context latency of a post is bounded only by kernel-byte pools** (Task 2, b75c524; bound corrected by the final review, minor 11). A timer's fire, and an interrupt object's post (Task 5), run `notify` in interrupt context. Two costs there grow with what a user can pile up:
  - if the port it upgraded loses its last other reference meanwhile, `Port::drop` runs in the tick and frees every queued user packet with interrupts off;
  - `notify` restarts its walk from the head after each batch of 16 posts (wait.rs ~965–1030), about n²/32 list steps for an object with n observations (processes and threads too, Task 1).

  How large n gets: one process can hold up to 64 × 4096 = **262 144 observations on one timer** (4096 duplicate handles, 64 observations each), about **2 × 10^9 list steps** with interrupts off, in one tick, on one core. Before the fix wave nothing below the root capped kernel bytes for apps, so only the root's 56 MiB pool bounded it. Since the final fix wave (I1) every child of `mizu` has a `kernel_bytes` cap: `apps` (and `tests`) 24 MiB, at roughly 300 bytes per observation about 80 000 observations, so still about **2 × 10^8 steps** (seconds to minutes of one core with interrupts off under TCG; other cores' TLB shootdowns and wake-ups toward it stall with it). A bounded stall, not a hang, but it needs a hostile program, so it needs a decision before phase 7 (design agenda item b).

  Sound (pre-flight F4), but a program can stretch one core's interrupts-off time. Fix sketch, not built: when interrupts are off, `Port::drop` appends its user list to a global `IrqSpinLock<LinkedList<UserPacket>>` that the reaper drains (an O(1) splice); `notify` keeps its place across batches, or splits armed and posted observations into two lists.
- **A hostile descending order of timer deadlines** still costs O(n) per `TimerQueue::insert` with interrupts off (pre-flight F9): timer objects let one program queue many deadlines on a core. A heap or a timer wheel when it matters.
- **Untested last-`Arc<Timer>` drop inside the tick's fire** (Task 2, b75c524). Sketch: a ktest hook right after the fire upgrades its `Weak<Timer>`, closing the last handle there.
- **`wait.rs` is about 1500 lines** (Task 1, 7b2c1a1): the observation half could move to an `observe.rs`.
- **Ports and observations, test gaps** (Task 1, 7b2c1a1): no test of spawn's cancel of a moved handle's observations; the old `wait_rules` checks of a ring-3 kernel pointer (`Fault`) and of `reserved == 0` were lost with wait sets and not rewritten for `port_wait`.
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
- **Wording that overstates:**
  - this file's line on `ma`'s budgets still says they keep its handle table from filling; the handle-slot item under "Kernel" is the truth;
  - spec §11.5 (~line 390) says "every open is `NoMemory`", but when `ma` cannot read, the client gets no answer before its deadline;
  - the xtask doc comment at `main.rs` ~278 says escalation breakage "fails at once", which holds only for the listed exit codes and the first `flaky` instance.
- **A 124-column line** at `crates/sumi-ns/src/server.rs:22`.
- **`devdemo`'s retries wait for the next event** if its own timer `set` or watch call fails (`main.rs` ~255–271). A demo only.

## Phase 7: consoles

**Design agenda (owner talk before phase 7).** From the phase 6 final review (Recommendation 2): each is a decision for the owner, not a builder, and must be settled before the shell runs programs that are not in the ramdisk.
- **(a) Handle-value width, or slot recycling.** One program can retire any long-lived server's handle table, `ma`'s and `mizu`'s `/boot` server's included (see "Phase 6: services — deferred", Kernel, the first item): wider handle values, replaceable per-process tables, or recycling retired slots under an epoch user space acknowledges.
  **Decided by the owner (2026-12-07): 64-bit handle values**, 16 bits of slot and 48 of generation, as phase 7's first kernel change, before the std port and the minimal C library exist. Retirement stays as a backstop (about 9 years per 16-slot group at a million messages a second). Rejected: epoch recycling (no server can honestly promise it holds no stale value) and replaceable tables (machinery around a too-small number); FIFO reuse only spreads the wear.
- **(b) The `notify` restart cost, or a per-object observation cap.** `notify` in interrupt context costs about n²/32 list steps for n observations, still about 2 × 10^8 with the 24 MiB `kernel_bytes` caps (same section, the second item): keep its place across batches (a cursor, or posted observations moved to a second list), or cap live observations per object (e.g. 1024, `NoMemory` past it; no planned object has more than a handful of observers).
  **Decided by the owner (2026-12-07): deferred work plus hard limits plus a timer heap**, after comparing Zircon (timer interrupt queues a DPC; per-port observer limit; packet limits), Linux (bottom halves; per-user watch limits; wait-queue bookmarks added, then removed once long lists were bounded) and seL4 (bounded interrupts-off work, preemption points). One phase 7 kernel task:
  1. Interrupt handlers do constant work: the tick and device interrupts look at the head of their queue, mark what is due and wake a per-core high-priority deferred-work thread, which takes fired timers off, notifies observations and drops the last port references with interrupts on, preemptible between batches. No user-controlled cost runs in interrupt context.
  2. Hard limits, each an invariant with a test that fills it: 1024 live observations per object (`NoMemory` past it), a queued-packet limit per port (senders get `ShouldWait`), a timer limit per process.
  3. The per-core timer queue becomes a heap (O(log n) insert).
  4. A ktest builds the worst case with every limit full and checks the interrupts-off time of the tick stays under a fixed step budget.
- **(c) Memory reservations for `ma` and `mizu`, or pre-grown heaps.** A job limit is a cap, not a reservation (spec §12.3 as built): since the final fix wave the services that cannot be restarted keep their memory only because the caps of everything beside them sum to less than the root's pools, sized for QEMU's 512 MiB. The real fix: a guaranteed minimum per job, or `ma` and `mizu` growing their heaps to their caps' bound at start. Decide too whether each app gets its own cap inside `apps` (today a leak in one app can end the `apps` supervisor, which `mizu` then restarts).
  **Decided by the owner (2026-12-07): reservations plus caps**, after comparing seL4 (untyped memory handed out at boot), Genode (strict quota trading, client pays server), Linux cgroups v2 (`memory.max`/`memory.min`/`memory.low`) and Zircon (no job limits, pressure signals and kills):
  1. The kernel gives a job a `reserve` (guaranteed minimum) beside its `max`, for frames and kernel bytes; strict (no swap). Creating a job whose reservations exceed its parent's unreserved pool is refused; a job's charges come from its own reservation first, and a charge within it never fails. Replaces the hand-summed `caps_leave_room` check.
  2. `ma`'s, `mizu`'s and the drivers' reservations are computed from their internal budgets, pinned by a host test so they cannot drift.
  3. Caps may be fractions of the parent (`apps max:75%`), so one config fits 512 MiB and 16 GB; caps may then sum past 100%.
  4. Each app runs in its own job inside `apps`, with a default cap; the `apps` supervisor keeps a small reservation of its own.
  Rejected for now: pre-grown heaps (a one-off), Genode-style client payment everywhere (every server and protocol gets harder, shared caches cannot be charged fairly, idle quota, someone must size every program). Proposed, not yet confirmed: `ma`'s per-client budgets counted per job rather than per pid; client-paid memory raised again in the Kura talk, for the file system.
- **(d) The `Restart` admin check** on `/svc/devices` (below, "Moved here from phase 6"), once accounts exist.
  **Decided by the owner (2026-12-07): a capability, not a root check** (desktop design §8.12 A3; comparable to macOS Authorization Services' named rights, polkit's per-action policy, Fuchsia's capability routing). The owner rejected a uid-0 check: the design deliberately does not hide powers behind root.
  1. The device manager serves `/svc/devices` (`List`, live status: anyone whose view has it) and, separately, a control connection (`Restart`, later `Stop`) that is in no view but the privilege service's, not even root's. The driver service never checks user ids; holding the connection is the permission.
  2. The privilege service gives narrow grants: a program asks for one action ("restart driver `/dev/snd0`"); the service checks the stamped requester's `admin` membership, shows its own system-drawn prompt (in the terminal for the command line, A4), then obtains from the device manager a connection good for exactly that action, once, and hands it over. Root asks the same way (perhaps without a password).
  3. One policy file in the privilege service says what each action needs (e.g. driver restart: `admin` + password). The same pattern for every control protocol: `mizu`'s service control, the display manager, Settings pages.
  4. New invariant: services decide by capability; only the privilege service decides by user and group. Files are the planned exception (owner/group/mode from the stamp).
  Phase 7 without accounts: build the split; the test configuration hands the control connection directly to the test that kills a driver mid-I/O. The privilege service and its prompt arrive with accounts.

**Host tests: `cargo test`, not `cargo test --workspace`** (final review, Recommendation 3). `cargo test --workspace` does not build on the host: `sumi-rt` (and every user program on it) is target-only, with x86 `asm!`. The host check is plain `cargo test`, which runs the workspace's `default-members` (the `crates/sumi-*` and xtask); `cargo xtask test` runs exactly that. Either make `--workspace` work (exclude the target-only crates) or word the instructions as `cargo test`.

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

**Moved here from phase 6** (spec §16)
- **Job suspend** (spec §3.5) is not built. Its first users are the shell's job control (Ctrl+Z) and the debugger; nothing in phase 6 needed it.
- **An admin check on `/svc/devices` `Restart`**, once accounts exist (spec §13.1). In phase 6 anyone whose namespace holds `/svc/devices` may restart a driver.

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
