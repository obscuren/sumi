# Sumi Foundations (Phases 1–3) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Sumi boots in QEMU via UEFI/Limine, shows a styled boot log, manages memory, runs preemptive kernel threads, and runs a first userspace program that talks to the kernel through syscalls.

**Architecture:** A Cargo workspace with a host-side `xtask` (builds the image, runs QEMU, runs tests), a `no_std` kernel for `x86_64-unknown-none`, and small `no_std` library crates holding all logic that can be tested on the host (font, text console, frame allocator, ELF parsing, ABI). Kernel-only behaviour is tested by an in-kernel test harness (`ktest`) that boots in QEMU and reports through the serial port and the `isa-debug-exit` device.

**Tech Stack:** Rust 1.98 stable (no nightly features), Limine v11.2.1 (UEFI), QEMU 9.1 `qemu-system-x86_64` with edk2 firmware, crates: `limine` 0.6.5, `x86_64` 0.15.5 (`default-features = false, features = ["instructions"]`), `spin` 0.12, `linked_list_allocator` 0.10, `fontdue` 0.9 (build-time only).

**Spec:** `docs/superpowers/specs/2026-12-06-os-design.md` (phases 1–3 of section 7; sections 5.2, 5.6, 6).

## Global Constraints

- Name: **Sumi**; crates are prefixed `sumi-`; kernel binary is `sumi-kernel`.
- License: **MIT** (`LICENSE` at repo root). No GPL code copied in. Fonts must be OFL or more permissive.
- Rust: `rust-toolchain.toml` pins `channel = "1.98"` with targets `x86_64-unknown-none` and `aarch64-apple-darwin`. **No nightly features.** Interrupt and syscall entry are written with `core::arch::global_asm!` / `#[unsafe(naked)]` (stable since 1.88), not `extern "x86-interrupt"`.
- Architecture: x86_64 only. Kernel linked at `0xffffffff80000000`, `-C code-model=kernel -C relocation-model=static`.
- Boot: UEFI only, Limine `v11.2.1-binary` from `https://codeberg.org/Limine/Limine.git`, Limine base revision `BaseRevision::new()` (6).
- Never hardcode the HHDM offset; always read it from Limine's `HhdmRequest`. Under base revision ≥3 the HHDM does **not** cover MMIO (e.g. the Local APIC): map MMIO explicitly.
- Colors, fonts and spacing come only from `sumi-style`; no other crate hardcodes a color or font size.
- QEMU command line (xtask owns it): `qemu-system-x86_64 -machine q35 -cpu max -m 512M -smp 4 -no-reboot -serial stdio -device isa-debug-exit,iobase=0xf4,iosize=0x04 -drive if=pflash,format=raw,readonly=on,file=/opt/homebrew/share/qemu/edk2-x86_64-code.fd -drive if=pflash,format=raw,file=target/sumi/ovmf-vars.fd -drive format=raw,file=fat:rw:target/sumi/esp` plus `-display none` in test mode. `ovmf-vars.fd` is a copy of `/opt/homebrew/share/qemu/edk2-i386-vars.fd`.
- Test exit codes: kernel writes `0x10` (success) or `0x11` (failure) to port `0xf4`; QEMU exits with `33` / `35`.
- Only the bootstrap CPU runs code in this plan (SMP is phase 5), but per-CPU state lives behind the per-CPU structure from Task 10 onward, never in plain globals.

## Review Focus

1. **Framebuffers whose stride is larger than their width, or with non-standard channel order** (different QEMU resolutions, real GPUs later) must still render the log correctly → tests in Task 4.
2. **Memory-map entries that are unaligned, tiny, or include physical page 0** must never let the frame allocator hand out memory it does not own → tests in Task 7.
3. **A timer interrupt arriving while the log or scheduler lock is held** must not deadlock → test in Task 10 (two threads logging continuously under preemption).
4. **Hostile pointers passed to syscalls** (kernel addresses, non-canonical addresses, `ptr+len` overflow, unmapped pages) must return an error, never crash or leak the kernel → tests in Task 13.
5. **Kernel stack overflow** must end in a readable panic message on serial and a clean QEMU exit, not a silent triple-fault → `should_panic` test in Task 10 (the first task where code runs on a guarded kernel stack).

---

## File Structure

```
Cargo.toml                       workspace; default-members = host-testable crates + xtask
rust-toolchain.toml              pinned toolchain + targets
.cargo/config.toml               alias: xtask = "run --package xtask --"
LICENSE, .gitignore
assets/fonts/JetBrainsMono-Regular.ttf, assets/fonts/OFL.txt   placeholder typeface (OFL)
xtask/src/{main.rs, image.rs, qemu.rs, user.rs}               build/run/test orchestration
crates/sumi-style/src/lib.rs     palette, font size, margins (placeholder values)
crates/sumi-font/{build.rs, src/lib.rs}    build-time rasterised monospace glyph atlas
crates/sumi-fbcon/src/lib.rs     text console drawing onto a 32-bpp surface
crates/sumi-pmm/src/lib.rs       bitmap physical frame allocator
crates/sumi-elf/src/lib.rs       validating ELF64 loader-side parser
crates/sumi-abi/src/lib.rs       syscall numbers and error codes (shared kernel/user)
kernel/{build.rs, linker.ld}
kernel/src/main.rs               kmain: boot sequence
kernel/src/boot.rs               Limine requests + typed accessors
kernel/src/klog.rs, time.rs, panic.rs, qemu.rs, ktest.rs, sync.rs
kernel/src/arch/x86_64/{mod, serial, gdt, idt, trap, apic, pit, percpu, context, syscall}.rs
kernel/src/mm/{mod, pmm, vmm, heap, kstack}.rs
kernel/src/sched/{mod, thread}.rs
kernel/src/user/{mod, loader, usercopy, syscalls}.rs
user/sumi-rt/{src/lib.rs, user.ld}   userspace runtime: _start, syscalls, panic
user/init/src/main.rs            first userspace program
user/testprogs/src/bin/{fault_null.rs, bad_ptr.rs}   ktest fixtures
```

---

### Task 1: Workspace, xtask and a kernel that says hello on serial

**Files:**
- Create: `Cargo.toml`, `rust-toolchain.toml`, `.cargo/config.toml`, `.gitignore`, `LICENSE`
- Create: `xtask/Cargo.toml`, `xtask/src/{main.rs,image.rs,qemu.rs}`
- Create: `kernel/Cargo.toml`, `kernel/build.rs`, `kernel/linker.ld`, `kernel/src/{main.rs,boot.rs}`, `kernel/src/arch/x86_64/{mod.rs,serial.rs}`

**Interfaces:**
- Produces: `cargo xtask build` → `target/sumi/esp/` containing `EFI/BOOT/BOOTX64.EFI`, `boot/limine/limine.conf`, `boot/sumi-kernel`. `cargo xtask run [--cmdline "<s>"]` boots it interactively. `xtask::qemu::run(mode: Mode, cmdline: &str) -> std::process::ExitStatus` where `enum Mode { Interactive, Test }`.
- Produces: `arch::x86_64::serial::init()`, `serial::write_bytes(&[u8])` (COM1 `0x3F8`, 115200 8N1, own driver using `x86_64::instructions::port::Port`).
- Produces: `boot::{BASE_REVISION, hhdm_offset() -> u64, framebuffer() -> Option<limine::framebuffer::Framebuffer>, memory_map() -> &'static [&'static limine::memory_map::Entry], cmdline() -> &'static str, tsc_frequency() -> Option<u64>}` with requests placed between `RequestsStartMarker`/`RequestsEndMarker` in `.requests*` sections.

- [ ] **Step 1:** `git init`; add `LICENSE` (MIT, "Copyright (c) 2026 the Sumi authors"), `.gitignore` (`/target`), toolchain file, workspace with members `xtask`, `kernel`, `crates/*`, `user/*` and `default-members = ["xtask", "crates/*"]`.
- [ ] **Step 2:** Write `kernel/linker.ld` (entry `kmain`, base `0xffffffff80000000`, page-aligned `.text`/`.rodata`/`.data`/`.bss`, `KEEP(*(.requests_start_marker)) KEEP(*(.requests)) KEEP(*(.requests_end_marker))`, and `__ktest_start`/`__ktest_end` around `KEEP(*(.ktest))` for Task 2). `kernel/build.rs` passes `-Tkernel/linker.ld` via `cargo:rustc-link-arg`.
- [ ] **Step 3:** Implement `kmain() -> !`: assert `BASE_REVISION.is_supported()`, `serial::init()`, write `"Sumi: hello from the kernel\n"`, then `hlt` loop.
- [ ] **Step 4:** Implement `xtask build`: `cargo build -p sumi-kernel --target x86_64-unknown-none --release --target-dir target/kernel` with `RUSTFLAGS="-C code-model=kernel -C relocation-model=static"` (kernel-only flags; user programs in Task 12 build into `target/user` without them, so the two never invalidate each other's cache); clone Limine `v11.2.1-binary` (depth 1) into `target/limine` if absent; assemble the ESP directory; write `limine.conf`:
  ```
  timeout: 0
  /Sumi
      protocol: limine
      path: boot():/boot/sumi-kernel
      cmdline: <cmdline>
  ```
  Copy `edk2-i386-vars.fd` to `target/sumi/ovmf-vars.fd` if absent.
- [ ] **Step 5:** Run `cargo xtask run`. Expected: serial output in the terminal contains `Sumi: hello from the kernel`. Quit with Ctrl+A X.
- [ ] **Step 6:** Commit (`git add -A && git commit -m "feat: boot Sumi kernel via Limine and print to serial"`), including the spec and this plan.

---

### Task 2: In-kernel test harness (`ktest`) and panic path

**Files:**
- Create: `kernel/src/{ktest.rs,panic.rs,qemu.rs}`; Modify: `kernel/src/main.rs`, `kernel/Cargo.toml` (feature `ktest`), `xtask/src/main.rs`

**Interfaces:**
- Produces: `ktest!(name, { body })` and `ktest!(should_panic name, { body })` macros that place a `static KTest { name: &'static str, should_panic: bool, f: fn() }` in section `.ktest` (`#[used] #[link_section = ".ktest"]`). Only compiled with `feature = "ktest"`.
- Produces: `ktest::run(cmdline: &str) -> !`. With no `ktest=` argument it runs every non-`should_panic` test, printing `test <name> ... ok` per test and `ktest: <n> passed` at the end, then `qemu::exit(Success)`. With `ktest=<name>` it runs only that test (used for `should_panic` tests).
- Produces: `qemu::exit(code: QemuExit) -> !`, `enum QemuExit { Success = 0x10, Failure = 0x11 }`.
- Produces: panic handler: prints `PANIC: <info>` to serial (and, once Task 5 exists, to the boot log). In ktest mode: if the running test is `should_panic`, prints `test <name> ... ok (panicked as expected)` and exits Success; otherwise prints `test <name> ... FAILED` and exits Failure. Outside ktest mode: halts forever.
- Produces: `cargo xtask test`: runs host tests (`cargo test`, i.e. the default members only; never `--workspace`, which would try to build the kernel and user crates for the host), builds the kernel with `--features ktest`, boots once in `Mode::Test` for all normal tests, then once per `should_panic` test with cmdline `ktest=<name>`; the list of `should_panic` names is printed by the kernel at the start of the full run as `ktest: should_panic <name>` lines. Each boot has a 120 s timeout (TCG is slow). Exit status 0 only if every boot exited 33.

- [ ] **Step 1: Write the tests** in `kernel/src/ktest.rs`:
  ```rust
  ktest!(harness_runs, { assert_eq!(1 + 1, 2); });
  ktest!(should_panic harness_catches_panic, { panic!("expected"); });
  ```
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL (harness not implemented).
- [ ] **Step 3:** Implement the harness, `qemu::exit`, the panic handler, and `xtask test` as specified above.
- [ ] **Step 4:** Run `cargo xtask test`. Expected: `test harness_runs ... ok`, `test harness_catches_panic ... ok (panicked as expected)`, overall exit 0.
- [ ] **Step 5:** Temporarily change `harness_runs` to `assert_eq!(1, 2)`; expected overall exit non-zero with `FAILED`. Revert.
- [ ] **Step 6:** Commit (`feat: add in-kernel test harness`).

---

### Task 3: Style and font crates (placeholder look)

**Files:**
- Create: `crates/sumi-style/{Cargo.toml,src/lib.rs}`, `crates/sumi-font/{Cargo.toml,build.rs,src/lib.rs}`
- Create: `assets/fonts/JetBrainsMono-Regular.ttf`, `assets/fonts/OFL.txt` (download from the JetBrains/JetBrainsMono GitHub repository, `fonts/ttf/` and `OFL.txt`)

**Interfaces:**
- Produces (`sumi-style`, `#![no_std]`): `#[derive(Clone, Copy, PartialEq, Eq, Debug)] pub struct Rgb(pub u8, pub u8, pub u8);` and placeholder constants (marked `// PLACEHOLDER until mockups`):
  `BG = Rgb(0x16,0x18,0x1C)`, `FG = Rgb(0xE6,0xE1,0xD6)`, `DIM = Rgb(0x7A,0x77,0x6F)`, `ACCENT = Rgb(0xC8,0x55,0x3D)`, `OK = Rgb(0x8F,0xB5,0x73)`, `WARN = Rgb(0xD9,0xA4,0x41)`, `ERROR = Rgb(0xE0,0x6C,0x5A)`, `FONT_PX: f32 = 16.0`, `CONSOLE_MARGIN_PX: usize = 16`.
- Produces (`sumi-font`, `#![no_std]`): `pub const CELL_W: usize; pub const CELL_H: usize; pub fn glyph(c: char) -> &'static [u8]` returning `CELL_W * CELL_H` alpha bytes (row-major, glyph already positioned inside its cell using the font's ascent). Covers U+0020..=U+007E and U+FFFD; anything else returns the U+FFFD glyph.
- `build.rs` uses `fontdue` (build-dependency) and `sumi-style` (build-dependency) to rasterise at `FONT_PX`. `CELL_W` = max advance width rounded up; `CELL_H` = `ceil(ascent - descent + line_gap)`. Writes `glyphs.rs` into `OUT_DIR`; `lib.rs` `include!`s it.

- [ ] **Step 1: Write the failing tests** in `crates/sumi-font/src/lib.rs`:
  `space_is_blank` (`glyph(' ')` all zero), `letters_have_ink` (`glyph('A')` has some byte > 128), `every_glyph_has_cell_size` (len == `CELL_W*CELL_H` for all covered chars), `unknown_falls_back` (`glyph('é') == glyph('\u{FFFD}')`), `descender_below_baseline` (`glyph('g')` has ink in the bottom quarter of the cell, `glyph('a')` has none there).
- [ ] **Step 2:** Run `cargo test -p sumi-font`. Expected: FAIL to compile.
- [ ] **Step 3:** Implement both crates.
- [ ] **Step 4:** Run `cargo test -p sumi-font -p sumi-style`. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: add placeholder style and build-time font atlas`).

---

### Task 4: Text console renderer (`sumi-fbcon`)

**Files:** Create `crates/sumi-fbcon/{Cargo.toml,src/lib.rs}`

**Interfaces:**
- Consumes: `sumi_style::Rgb`, `sumi_font::{glyph, CELL_W, CELL_H}`.
- Produces (`#![no_std]`):
  ```rust
  pub struct PixelFormat { pub red_shift: u8, pub green_shift: u8, pub blue_shift: u8 } // 32 bpp, 8 bits per channel
  pub struct Surface<'a> { pub pixels: &'a mut [u32], pub width: usize, pub height: usize, pub stride: usize, pub format: PixelFormat } // stride in pixels
  pub struct TextConsole<'a> { /* surface, cols, rows, cursor, fg, bg, margin */ }
  impl<'a> TextConsole<'a> {
      pub fn new(surface: Surface<'a>, margin: usize, fg: Rgb, bg: Rgb) -> Self; // clears to bg
      pub fn cols(&self) -> usize; pub fn rows(&self) -> usize;
      pub fn set_fg(&mut self, fg: Rgb);
      pub fn write_str(&mut self, s: &str);
  }
  impl core::fmt::Write for TextConsole<'_>
  ```
- Behaviour: glyph alpha is blended between `bg` and current `fg`; `\n` moves to the next line; `\t` advances to the next multiple of 8 columns; wrapping at `cols`; writing past the last row scrolls the text area up one cell row and clears the new last row to `bg`. Pixels outside the margin-inset text area and beyond `width` in each stride row are never written.

- [ ] **Step 1: Write the failing tests** (host, using a `Vec<u32>` surface):
  `new_clears_to_bg`, `draws_glyph_in_first_cell` (writing `"A"` changes pixels only inside cell (0,0)), `newline_moves_to_next_row`, `wraps_at_cols`, `scrolls_when_full` (fill `rows+1` lines `"0"..`; row 0 now shows what row 1 showed and last row is bg), `respects_stride` (**Review Focus 1**: `stride = width + 37`; the 37 padding pixels per row stay untouched after scrolling), `respects_pixel_format` (**Review Focus 1**: BGR shifts `{red:0,green:8,blue:16}` encode `Rgb(0xFF,0,0)` as `0x0000_00FF`), `tab_aligns_to_8`.
- [ ] **Step 2:** Run `cargo test -p sumi-fbcon`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test -p sumi-fbcon`. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: add framebuffer text console`).

---

### Task 5: Styled boot log with timestamps

**Files:**
- Create: `kernel/src/{klog.rs,time.rs}`, `kernel/src/arch/x86_64/pit.rs`; Modify: `kernel/src/main.rs`, `kernel/src/panic.rs`

**Interfaces:**
- Consumes: `boot::{framebuffer, tsc_frequency}`, `sumi_fbcon::TextConsole`, `sumi_style`.
- Produces: `time::init()` (TSC frequency from `boot::tsc_frequency()`, otherwise calibrated with PIT channel 2 over 10 ms), `time::nanos_since_boot() -> u64`.
- Produces: `klog::init()`, `enum Level { Debug, Info, Warn, Error }`, `klog::log(level, module: &str, args: fmt::Arguments)` and macros `kdebug!/kinfo!/kwarn!/kerror!` which pass `module_path!()`'s last segment. `klog::format_prefix(nanos: u64, out: &mut impl fmt::Write)` writes `[    1.234567] ` (5-wide seconds, 6-digit micros).
- Line format: `[    1.234567] <tag> <message>` where tag is the module name. Serial: plain text with ANSI colors (dim timestamp, level color for tag). Framebuffer: timestamp in `DIM`, tag in `ACCENT` (Info/Debug), `WARN` or `ERROR` by level, message in `FG`. If no 32-bpp framebuffer exists, log to serial only and say so once.
- The log is guarded by `sync::IrqSpinLock` (created in this task: `IrqSpinLock<T>::lock()` disables interrupts for the guard's lifetime and restores the previous state; built on `spin::Mutex`).
- Panic handler now also prints to the framebuffer in `ERROR`.
- `kmain` prints `Sumi <CARGO_PKG_VERSION>` as the first line, then `mem: <n> MiB usable in <k> regions` from the memory map.

- [ ] **Step 1: Write the failing ktests:** `prefix_formats_zero` (`format_prefix(0)` == `"[    0.000000] "`), `prefix_formats_seconds` (`format_prefix(1_234_567_890)` == `"[    1.234567] "`), `time_advances` (two reads 1 ms of busy-wait apart differ by ≥ 500_000 ns), `irq_lock_restores_state` (interrupts-enabled flag after guard drop equals before).
- [ ] **Step 2:** `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** `cargo xtask test` → PASS; `cargo xtask run` → QEMU window shows the styled log (banner, memory line).
- [ ] **Step 5:** Commit (`feat: styled boot log with timestamps`).

*Phase 1 complete: Sumi boots and shows its log.*

---

### Task 6: GDT, TSS and exception handling

**Files:** Create `kernel/src/arch/x86_64/{gdt.rs,idt.rs,trap.rs}`; Modify `kernel/src/main.rs`

**Interfaces:**
- Produces: `gdt::init()`: kernel code/data, user data/code (in the order `syscall/sysret` requires: kernel code, kernel data, user data, user code), TSS with IST1 = 16 KiB double-fault stack. `gdt::set_kernel_stack(top: u64)` sets `TSS.rsp0`.
- Produces: `#[repr(C)] pub struct TrapFrame { r15..rax (all 15 GPRs), vector: u64, error_code: u64, rip, cs, rflags, rsp, ss }` and one `global_asm!` stub per vector 0–255 that pushes a dummy error code where the CPU does not, pushes the vector, saves GPRs and calls `extern "C" fn trap_dispatch(frame: &mut TrapFrame)`.
- Produces: `idt::init()`; `idt::register(vector: u8, handler: fn(&mut TrapFrame))` for vectors ≥ 32. Exceptions 0–31 log `name`, `rip`, `error_code`, and for #PF `CR2`, then panic — except #BP (3), which logs and returns. #DF uses IST1.

- [ ] **Step 1: Write the failing ktest:** `breakpoint_returns` (execute `int3` twice; a counter incremented by the #BP path equals 2 and execution continues).
- [ ] **Step 2:** `cargo xtask test`. Expected: FAIL (triple fault / timeout).
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** `cargo xtask test`. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: GDT, TSS and exception handling`).

---

### Task 7: Physical frame allocator (`sumi-pmm`)

**Files:** Create `crates/sumi-pmm/{Cargo.toml,src/lib.rs}`, `kernel/src/mm/{mod.rs,pmm.rs}`

**Interfaces:**
- Produces (`#![no_std]`):
  ```rust
  pub const FRAME_SIZE: u64 = 4096;
  pub struct Region { pub start: u64, pub len: u64 }
  pub fn bitmap_words_needed(regions: &[Region]) -> usize;
  pub struct FrameAllocator<'a> { /* bitmap over [lowest, highest) */ }
  impl<'a> FrameAllocator<'a> {
      pub fn new(regions: &[Region], bitmap: &'a mut [u64]) -> Self; // marks only whole, aligned frames inside regions as free; never frame 0
      pub fn reserve(&mut self, start: u64, len: u64); // marks frames used (e.g. the bitmap itself)
      pub fn alloc(&mut self) -> Option<u64>;
      pub fn free(&mut self, addr: u64) -> Result<(), FreeError>; // FreeError::{NotAligned, NotManaged, NotAllocated}
      pub fn free_frames(&self) -> usize;
  }
  ```
- Kernel `mm::pmm::{init(), alloc_frame() -> Option<PhysAddr>, free_frame(PhysAddr)}`: builds regions from `USABLE` memory-map entries only, places the bitmap in the first usable region big enough (through the HHDM) and `reserve`s it; wrapped in `IrqSpinLock`. Logs `pmm: <n> MiB free`.

- [ ] **Step 1: Write the failing host tests** (**Review Focus 2**): `trims_unaligned_regions` (region `0x1001..0x5fff` yields only frames `0x2000,0x3000,0x4000`), `never_returns_frame_zero` (region starting at 0), `ignores_tiny_regions` (len < 4096 → 0 free frames), `no_double_allocation` (alloc all frames; all distinct; next alloc is `None`), `free_then_reuse`, `double_free_is_error` (`NotAllocated`), `free_foreign_is_error` (`NotManaged`), `reserve_removes_frames`.
- [ ] **Step 2:** `cargo test -p sumi-pmm`. Expected: FAIL.
- [ ] **Step 3:** Implement crate and kernel wrapper.
- [ ] **Step 4:** `cargo test -p sumi-pmm` → PASS; add ktest `pmm_alloc_free_roundtrip` (alloc → write through HHDM → free → `free_frames` unchanged) and run `cargo xtask test` → PASS.
- [ ] **Step 5:** Commit (`feat: physical frame allocator`).

---

### Task 8: Virtual memory, kernel heap and guarded kernel stacks

**Files:** Create `kernel/src/mm/{vmm.rs,heap.rs,kstack.rs}`; Modify `kernel/src/mm/mod.rs`, `kernel/src/main.rs`

**Interfaces:**
- Consumes: `x86_64::structures::paging::{OffsetPageTable, PageTableFlags, ...}`, `mm::pmm`.
- Produces: `vmm::init()`: allocates a new PML4, copies Limine's upper-half entries, **pre-allocates all 256 upper-half PML4 entries** (so every future address space shares the kernel half by copying them), switches CR3.
- Produces: `pub struct AddressSpace { pml4: PhysFrame }` with `kernel() -> &'static IrqSpinLock<AddressSpace>`, `new_user() -> AddressSpace` (lower half empty, upper half copied), `map(&mut self, virt: VirtAddr, phys: PhysAddr, flags: PageTableFlags) -> Result<(), MapError>`, `unmap(&mut self, virt) -> Option<PhysAddr>` (flushes TLB), `translate(&self, virt) -> Option<(PhysAddr, PageTableFlags)>`, `activate(&self)`.
- Produces: `vmm::map_mmio(phys: PhysAddr, len: usize) -> VirtAddr` (uncached, in window `0xFFFF_D000_0000_0000..`).
- Produces: kernel heap at `0xFFFF_E000_0000_0000`, 16 MiB, `linked_list_allocator::LockedHeap` as `#[global_allocator]`; `alloc` crate usable from here on.
- Produces: `kstack::alloc() -> KernelStack { top: VirtAddr }` (64 KiB mapped + 4 KiB unmapped guard below, in window `0xFFFF_E800_0000_0000..`), `kstack::free(KernelStack)`.

- [ ] **Step 1: Write the failing ktests:** `heap_box_and_vec` (Box and a 10 000-element Vec work), `map_translate_unmap` (map a fresh frame at a test VA; write via VA, read via HHDM; `translate` returns the frame; after `unmap`, `translate` is `None`), `user_space_shares_kernel_half` (`new_user()` upper-half PML4 entries equal the kernel's).
- [ ] **Step 2:** `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** `cargo xtask test`. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: virtual memory, kernel heap, guarded kernel stacks`).

---

### Task 9: Local APIC and timer

**Files:** Create `kernel/src/arch/x86_64/apic.rs`; Modify `kernel/src/time.rs`, `kernel/src/main.rs`

**Interfaces:**
- Produces: `apic::init()`: masks the legacy 8259 PICs, maps the Local APIC via `vmm::map_mmio` (address from `IA32_APIC_BASE`), enables it with spurious vector `0xFF`, calibrates the APIC timer against `time::nanos_since_boot()`, and starts it periodic at **250 Hz** on vector `0x20`. `apic::eoi()`.
- Produces: `time::ticks() -> u64` incremented by the timer handler; `time::on_tick(f: fn())` hook (one slot; the scheduler uses it in Task 10).
- `kmain` enables interrupts after `apic::init()` and logs `apic: timer 250 Hz`.

- [ ] **Step 1: Write the failing ktest:** `timer_ticks` (with interrupts enabled, `ticks()` increases by at least 5 within 100 ms of `nanos_since_boot` busy-wait).
- [ ] **Step 2:** `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** `cargo xtask test`. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: local APIC timer`).

*Phase 2 complete: interrupts, memory, heap, timer.*

---

### Task 10: Per-CPU data, kernel threads and the preemptive scheduler

**Files:** Create `kernel/src/arch/x86_64/{percpu.rs,context.rs}`, `kernel/src/sched/{mod.rs,thread.rs}`; Modify `kernel/src/main.rs`, `kernel/src/time.rs`

**Interfaces:**
- Produces: `#[repr(C)] pub struct PerCpu { self_ptr: *const PerCpu, kernel_rsp: u64, user_rsp_scratch: u64, cpu_id: u32, current: ..., run_queue: ... }` (field order of the first three is fixed: the syscall entry in Task 12 addresses them by offset `0`, `8`, `16`). `percpu::init_bsp()` sets `IA32_GS_BASE`; `percpu::current() -> &'static PerCpu`.
- Produces: `context::switch(old_rsp: *mut u64, new_rsp: u64)` (naked; saves rbx, rbp, r12–r15, rflags on the old stack).
- Produces: `pub type ThreadId = u64; pub enum ThreadState { Ready, Running, Blocked, Exited(i64) }`, `sched::spawn_kernel(entry: fn(), name: &'static str) -> ThreadId`, `sched::yield_now()`, `sched::exit(code: i64) -> !`, `sched::join(id: ThreadId) -> i64` (blocks until exited; reaps the thread and frees its kernel stack), `sched::live_threads() -> usize`.
- Policy: per-CPU round-robin run queue; time slice = 2 ticks (8 ms); preemption from the timer hook; idle thread runs `sti; hlt`. On every switch, `gdt::set_kernel_stack(next.kstack.top)` and `PerCpu.kernel_rsp` are updated.

- [ ] **Step 1: Write the failing ktests:** `yield_interleaves` (two threads appending to a shared log with `yield_now` produce `A B A B`), `preemption_without_yield` (a busy-looping thread does not starve a second thread that increments a counter), `join_returns_exit_code` (thread exits 42 → `join` returns 42), `exited_threads_are_reaped` (`live_threads()` returns to its prior value after spawning and joining 100 threads), **Review Focus 3:** `logging_under_preemption` (two threads each `kinfo!` 200 lines while preempted; both finish within 30 s, no deadlock), and **Review Focus 5:** `ktest!(should_panic kernel_stack_overflow, { spawn a kernel thread that recurses without bound, then join it })` — passes when the #DF handler (on IST1) panics with a message containing `double fault`.
- [ ] **Step 2:** `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** `cargo xtask test`. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: per-CPU data and preemptive kernel threads`).

---

### Task 11: ELF parser (`sumi-elf`)

**Files:** Create `crates/sumi-elf/{Cargo.toml,src/lib.rs}`

**Interfaces:**
- Produces (`#![no_std]`, uses `alloc`):
  ```rust
  pub const USER_TOP: u64 = 0x0000_8000_0000_0000;
  pub struct Segment { pub vaddr: u64, pub memsz: u64, pub file_offset: u64, pub filesz: u64, pub readable: bool, pub writable: bool, pub executable: bool }
  pub struct ElfImage { pub entry: u64, pub segments: alloc::vec::Vec<Segment> }
  pub enum ElfError { TooShort, BadMagic, Not64Bit, NotLittleEndian, NotX86_64, NotExecutable, SegmentOutOfFile, SegmentOverflow, SegmentNotUser, SegmentsOverlap, EntryNotExecutable, WritableAndExecutable }
  pub fn parse(bytes: &[u8]) -> Result<ElfImage, ElfError>;
  ```
- Only `PT_LOAD` segments are returned. Every segment must satisfy `filesz <= memsz`, `vaddr + memsz` without overflow and `<= USER_TOP`, file range inside `bytes`, no two segments overlapping in pages, and no segment both writable and executable.

- [ ] **Step 1: Write the failing host tests** with a test helper `fn build_elf(entry, &[SegSpec]) -> Vec<u8>` that emits a minimal ELF64: `parses_valid_image`, `rejects_short`, `rejects_wrong_machine`, `rejects_segment_beyond_file`, `rejects_vaddr_overflow` (`vaddr = u64::MAX - 10`), `rejects_kernel_half` (`vaddr = 0xffff_8000_0000_0000`), `rejects_overlap`, `rejects_wx`, `rejects_entry_outside_exec`.
- [ ] **Step 2:** `cargo test -p sumi-elf`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** `cargo test -p sumi-elf`. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: validating ELF64 parser`).

---

### Task 12: First userspace program

**Files:**
- Create: `crates/sumi-abi/{Cargo.toml,src/lib.rs}`, `kernel/src/arch/x86_64/syscall.rs`, `kernel/src/user/{mod.rs,loader.rs,usercopy.rs,syscalls.rs}`, `user/sumi-rt/{Cargo.toml,src/lib.rs,user.ld}`, `user/init/{Cargo.toml,src/main.rs}`, `xtask/src/user.rs`
- Modify: `kernel/build.rs`, `kernel/src/main.rs`, `kernel/src/sched/*`, `xtask/src/main.rs`

**Interfaces:**
- Produces (`sumi-abi`, `#![no_std]`): `SYS_DEBUG_WRITE: u64 = 1`, `SYS_EXIT: u64 = 2`, `SYS_YIELD: u64 = 3`; `#[repr(i64)] pub enum Error { BadSyscall = -1, Fault = -2, Invalid = -3 }`. Calling convention: number in `rax`, args in `rdi, rsi, rdx, r10, r8, r9`, result in `rax` (≥0 success, negative = `Error`). `rcx`/`r11` clobbered.
- Produces: `syscall::init()` (EFER.SCE, `STAR`, `LSTAR`, `SFMASK` clearing IF/DF/TF) and a naked entry: `swapgs`, save user rsp to `gs:[16]`, load `gs:[8]`, build a `SyscallFrame`, call `extern "C" fn syscall_dispatch(&mut SyscallFrame) -> i64`, restore, `swapgs`, `sysretq`.
- Produces: `usercopy::copy_from_user(dst: &mut [u8], src: u64) -> Result<(), Error>`: rejects any range not entirely below `USER_TOP`, `src + len` overflow, and any page not mapped `USER_ACCESSIBLE` (checked via `AddressSpace::translate` of the current process); copies inside a `stac`/`clac` pair (the only place in the kernel allowed to touch user memory).
- Produces: `arch::x86_64::enable_smep_smap()` called from `syscall::init()`: sets CR4.SMEP and CR4.SMAP when CPUID reports them (QEMU `-cpu max` does) and logs `cpu: SMEP on, SMAP on`; if missing, logs a `kwarn!` and `usercopy` skips `stac`/`clac`.
- Produces: `pub enum LoadError { Elf(sumi_elf::ElfError), OutOfMemory }`; `loader::spawn_user(elf: &[u8], name: &'static str) -> Result<ThreadId, LoadError>`: `sumi_elf::parse`, new `AddressSpace::new_user()`, map segments with W/X from the ELF flags (NX on non-executable), zero `memsz - filesz`, 64 KiB stack ending at `0x0000_7FFF_FFFF_F000` with an unmapped guard page below, thread enters ring 3 via `iretq`. Threads own an `Arc<Process>` holding the `AddressSpace`; the scheduler activates it on switch.
- Syscalls: `debug_write(ptr, len)` (len ≤ 4096, logged at Info with tag = process name), `exit(code)` → `sched::exit`, `yield`.
- Produces (`sumi-rt`): `_start` calling `extern "Rust" fn main() -> i64` then `exit`; `pub fn debug_write(&str)`, `pub fn exit(i64) -> !`, `pub fn yield_now()`; panic handler writes `panic: <msg>` and exits `101`. `user.ld` links at `0x0040_0000`.
- Produces (ktest builds only): `klog::capture<F: FnOnce()>(f: F) -> alloc::string::String` returning every log line emitted while `f` runs.
- xtask builds `user/*` for `x86_64-unknown-none` with `user.ld` into `--target-dir target/user`, then builds the kernel with env `SUMI_INIT_ELF=<path>`; kernel embeds it with `include_bytes!(env!("SUMI_INIT_ELF"))`.
- `user/init`: `debug_write("hello from userspace")`, returns 0. `kmain` spawns it and logs `init: exited with 0`.

- [ ] **Step 1: Write the failing ktests:** `ktest!(should_panic smap_blocks_kernel_access_to_user_memory, { map a user page in a fresh user AddressSpace, activate it, read it from kernel code without stac })` (passes when the resulting #PF panics), and `init_runs_and_exits` (`join(spawn_user(INIT_ELF))` == 0 and `klog::capture` around it contains `hello from userspace`).
- [ ] **Step 2:** `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** `cargo xtask test` → PASS; `cargo xtask run` → boot log ends with `init  hello from userspace` and `init: exited with 0`.
- [ ] **Step 5:** Commit (`feat: first userspace program with syscalls`).

---

### Task 13: Userspace faults and hostile pointers are contained

**Files:** Create `user/testprogs/{Cargo.toml,src/bin/fault_null.rs,src/bin/bad_ptr.rs}`; Modify `kernel/src/arch/x86_64/idt.rs`, `kernel/src/user/*`, `xtask/src/user.rs`, `kernel/build.rs`

**Interfaces:**
- Consumes: Task 12 interfaces.
- Produces: exceptions raised in ring 3 (checked via `TrapFrame.cs & 3 == 3`) log `<process>: killed by <exception> at <rip>` (plus `CR2` for #PF) and end the thread with exit code `-128 - vector`; the kernel never panics for a user fault.
- `fault_null`: reads address 0. `bad_ptr`: calls `debug_write` with (a) `0xffff_8000_0000_0000`, (b) non-canonical `0x0000_9000_0000_0000`, (c) `ptr = 0x7FFF_FFFF_F000, len = 0x2000` (ends above `USER_TOP`), (d) `ptr = u64::MAX - 8, len = 16`, (e) an unmapped user address `0x1000_0000`; returns 0 only if all five returned `Error::Fault`. xtask embeds them as `SUMI_TEST_FAULT_NULL_ELF` and `SUMI_TEST_BAD_PTR_ELF` (ktest builds only).

- [ ] **Step 1: Write the failing ktests:** `user_null_deref_is_killed` (`join` returns `-128 - 14`, and a following `spawn_user(INIT_ELF)` still returns 0), **Review Focus 4:** `hostile_pointers_rejected` (`join(bad_ptr)` == 0).
- [ ] **Step 2:** `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** `cargo xtask test`. Expected: PASS, all tests from Tasks 2–13.
- [ ] **Step 5:** Commit (`feat: contain userspace faults and hostile syscall pointers`).

*Phase 3 complete: threads, scheduler, userspace, syscalls. Next plan: phase 4 (IPC, handles, memory objects, credentials).*
