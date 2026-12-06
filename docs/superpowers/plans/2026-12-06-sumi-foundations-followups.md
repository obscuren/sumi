# Sumi foundations: open follow-ups by phase

The foundations plan (phases 1–3) was merged into `main` on 2026-12-06 after a clean final review. These items stayed open on purpose. Each one is filed under the phase whose plan has to deal with it.

**When planning a phase, add its section here to the plan's pre-flight scan.**

## Phase 4: IPC, handles, memory objects — done

Closed by phase 4 (branch `phase4`); kept here as a record.

- **Done (d0043ff).** Syscall bodies run with interrupts on (ruling R28c); `klog` holds its sink lock for one line at a time. (Phase 6 carries the slow serial; see there.)
- **Done (588daa7).** Exit status has structure (`ExitStatus::{Exited, Killed}`), the trap and syscall kill paths log the same message, the spawn path returns errors instead of panicking on OOM, and `vmm::map`/`unmap` return `MapError::Unaligned`. `vmm::init` asserts it runs once.
- **Done (d0043ff).** The smaller items: #BP logs through serial only; the breakpoint test drops `nomem`; the `len == 0` duplicate and the `IrqOff` duplicate are gone; #DE, `int3` and the TF bit have tests; `xtask test` says when host tests failed; the ktest slice provenance is fixed. (`sched::spawn_user` is gone since the phase 4 final review.)
- **Left over, moved to "Dev tooling":** `UnmapError` still folds `InvalidFrameAddress` into `NotMapped`, and no test covers `map_mmio` with length 0 (it asserts).

## Phase 5: SMP

**Carried from phase 4** (its final review; see `.superpowers/sdd/2026-12-06-sumi-phase4-ipc/progress.md`):
- **Fault-tolerant copy-out.** `channel_read` copies to user memory after the message left its queue, and `spawn` writes the process handle (`kernel/src/user/syscalls/process.rs`, the `copy_to_user(out, ..)` after `start`) after the commit. Both rely on the ranges, checked before, staying mapped: true while a process has one thread. Once threads can unmap, a fault there must not lose the message or the handle.
- **`still_named` may drop the last `Arc<Process>`** under SMP (a wait-set readiness check), so a process could be torn down inside it.
- **The address-space `SpinLock` should become a sleeping lock** once processes have several threads (it spins while a preempted holder waits for the CPU). Its rule stays: never taken with interrupts off (the `space` field of `Process`).
- **The channel cycle walk may drop the last channel reference** under the global owner lock (`OWNER_LOCK`) under SMP. No teardown work happens there today, so it is safe, but it is a drop under an interrupts-off lock.
- **Deadline scanning needs a timer queue.** When the earliest deadline passes, the scheduler scans the whole thread table.
- **Relative timeouts (ruling R16).** `wait_one` and `waitset_wait` take a timeout relative to the call because there is no clock syscall. An absolute clock syscall would change that ABI.
- **The global owner lock is taken by every channel read and write.** Take it only when a message carries channel ends.
- **`wait_one` holds a strong `Arc<End>` while blocked.** With one thread per process nobody else can close the end meanwhile; with several threads this breaks the reasoning of ruling R15 (waits never keep an object open).
- **FPU/SSE/MXCSR state and the user FS/GS base are not context-switched.** (Moved here from "Before phase 6"; one entry.) This must land before untrusted or concurrent programs run:
  - Without it, state leaks across processes.
  - One process can also get another killed through #MF or #XM.
  - Today every program is built soft-float, so nothing can trigger this.
- **Kernel-target clippy is not run** by the host build (`cargo clippy --all-targets` skips the kernel crate). It runs clean of errors now, with a few old warnings (`klog.rs`, `kstack.rs`, `wait.rs`); add it to `xtask test` or CI.

**Per-CPU state**

These all need to become per-CPU:
- the TSS (`gdt::set_kernel_stack` writes one global TSS);
- the #DF IST1 stack, which is a static with no guard page (make it a guarded kstack);
- `TICKS`;
- the SMAP flag.

Also:
- `syscall::init` (CR4, STAR, LSTAR, SFMASK) must run on every AP.
- `Descriptor::tss_segment` takes a `&'static TSS`; use `tss_segment_unchecked`.

**Scheduler**
- A thread that is still switching out could be picked up and run by another CPU.
- The sched module doc describes this; fix it with a handoff.

**Timekeeping**
- `time.rs` stores `TSC_HZ` before `BOOT_TSC`; swap the order.
- `timer_ticks` has no upper bound.
- The APIC calibration uses `.max(1)`; assert or warn instead.
- The APIC base MSR's x2APIC and enable bits are not checked.
- `on_tick` uses a transmute; an `AtomicPtr` would be cleaner.

**NMI and #MC**
- They run with the user GS base in a few short windows, documented at trap.rs:12–15.
- Add a paranoid `GS_BASE` check as soon as either handler stops being fatal or touches per-CPU data.
- #DB has no IST stack. That is safe only while the kernel never programs debug registers.

**pmm**
- `alloc` scans bit by bit.
- Tests are missing at the 64-frame word boundary.
- `pmm::init` silently replaces its state when called twice.

**Tests and docs**
- `logging_under_preemption` doesn't assert that the threads interleaved.
- The `kstack.rs` doc claims more than the code guarantees.
- `PerCpu.current` is `pub` while `kernel_rsp` is private with a setter.

## Before phase 6: untrusted or concurrent user programs

- **Moved to phase 5:** FPU/SSE/MXCSR and FS/GS context switching (see there).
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
