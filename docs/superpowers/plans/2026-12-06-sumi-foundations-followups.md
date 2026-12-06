# Sumi foundations: open follow-ups by phase

The foundations plan (phases 1–3) was merged into `main` on 2026-12-06 after a clean final review. These items stayed open on purpose. Each one is filed under the phase whose plan has to deal with it.

**When planning a phase, add its section here to the plan's pre-flight scan.**

## Phase 4: IPC, handles, memory objects

**Syscall bodies run with IF=0 (ruling R28c).**
- `klog` holds its sink lock with interrupts off while it writes serial and the framebuffer.
- One `debug_write` of 4 KiB can expand to about 16 KiB of escaped text. On real hardware that is about 1.4 s with interrupts off.
- Fix: re-enable interrupts inside syscall bodies, format log text outside the lock, or rate-limit.

**Exit status needs structure.**
- A kill writes `-128 - vector` (and `Error::Fault` on the syscall path). A program can `exit(-142)` and look exactly like a #PF kill.
- The syscall-path kill also uses a different message from the trap-path kill.

**OOM on the spawn path still panics.**
- `kstack::alloc` and the `Box<Thread>` panic when memory runs out.
- Fix this before userspace can spawn processes.

**`vmm::map`/`unmap` panic on unaligned addresses.**
- Before map syscalls exist, add `MapError::Unaligned`.
- `UnmapError::InvalidFrameAddress → None` hides bugs.
- `vmm::init` has no guard against a second call.
- Tests are missing for AlreadyMapped and for `map_mmio` with length 0.

**Smaller items**
- The #BP handler logs through `kwarn!`, which takes the klog lock. An `int3` inside console code would deadlock. Use `try_lock` or serial.
- The breakpoint test uses `int3()` with `nomem`.
- Duplicated code:
  - `sched::spawn_user` repeats `spawn_kernel`'s tail.
  - The `len == 0` early return in usercopy appears twice.
  - `IrqOff` repeats `IrqSpinGuard`'s IF save/restore.
- The TF bit in the sysret RFLAGS mask is untested. Only #PF, #UD and #GP have user-fault tests; add #DE and `int3`→#GP.
- A failing host `cargo test` skips the kernel tests without saying so.
- The ktest slice is built from two separate statics (a pointer-provenance question).

## Phase 5: SMP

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

**FPU/SSE/MXCSR state and the user FS/GS base are not context-switched.** This must land before untrusted or concurrent programs run:
- Without it, state leaks across processes.
- One process can also get another killed through #MF or #XM.
- Today every program is built soft-float, so nothing can trigger this.

**`AddressSpace::drop` frees every frame mapped in the lower half.** That breaks as soon as memory is shared or MMIO is mapped into a process.

**There is no thread detach.** Unjoined threads stay zombies; for example, `kmain` leaves a 64 KiB zombie.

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

**Swap the placeholder style values** in `sumi-style` for the approved palette (`docs/superpowers/specs/2026-12-06-desktop-design.md`). This could also be done earlier as a small standalone change.

## Dev tooling (any time)

**xtask**
- `screenshot` leaves the HMP path unquoted.
- It detects completion by file existence plus a sleep.
- It is subject to the macOS limit on Unix socket path length.
- A half-cloned `target/limine` is not repaired.
- `packages.dedup()` relies on duplicate entries being adjacent.
- If xtask is SIGKILLed during a boot, its QEMU child can outlive the ESP lock.

**Comments**: the `pit.rs` `MAX_POLLS` comment overclaims the timing.

**Test vectors**: ktests permanently register vectors 0x40, 0x42 and 0xc8. Don't reuse them.
