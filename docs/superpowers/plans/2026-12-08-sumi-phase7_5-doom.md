# Sumi Phase 7.5 (the C library and Doom) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

> **A separate roadmap phase.** Phase 7.5 follows phase 7 (plans 7a–7e) and starts only after phase 7 has merged and the owner has said go. It is planned now because the spec (§18) is part of the phase 7 design.

**Goal:** C programs run on Sumi on musl over a Rust layer, `sumi-posix`, and Doom (the original C code, through doomgeneric) runs on a borrowed screen and gives the console back intact on quit or crash.

**Architecture:**
- **Task 1:** musl, vendored at a pinned release with one changed file, compiled by xtask with the Mac's clang into a sysroot.
- **Task 2:** `sumi-posix`: Sumi's start file, a descriptor table over Sumi handles, and the Linux calls musl makes for a small C program and for Doom; everything else `ENOSYS`.
- **Task 3:** Doom: doomgeneric fetched at a pinned commit into a git-ignored folder, its six platform functions in Rust on the borrow protocol, the WAD from a local config; a scripted boot test when a WAD is configured.
- **Task 4** closes the phase.

**Tech Stack:** musl (MIT); clang from Xcode's command-line tools; `rust-lld` and `llvm-ar` from rustup; the `std` toolchain of plan 7b (`sumi-posix` builds with `-Zbuild-std=core,alloc` for `x86_64-unknown-sumi`); doomgeneric (GPL-2.0, never committed).

**Spec:** `docs/superpowers/specs/2026-12-07-sumi-consoles-design.md` §18. Phase 7 must be done.

## Global Constraints

All Global Constraints of plans 7a–7e apply. In addition:

- **The kernel is not bent for C** (spec §18.3): `sumi-posix` speaks Linux's numbers and struct layouts in user space only; no system call, object or ABI change in this phase.
- **Doom's source and the WAD never enter the repository** (spec §18.5): doomgeneric goes into `third_party-fetched/doomgeneric/` (git-ignored), the WAD path comes from `conf/doom.local` (git-ignored), and an image with Doom in it is a local build only. There is no shared image yet; the rule is written down in `docs/invariants.md` (T5) and the ignore rules are checked by `third_party_fetched_ignored`.
- **Host prerequisites** (checked by `cargo xtask doctor`, new in Task 1, which prints the missing ones and the command to fix each):
  - clang that can emit x86_64 ELF objects: Xcode's command-line tools (`xcode-select --install`); `clang --target=x86_64-unknown-linux-musl -c` must work.
  - `llvm-ar`: `rustup component add llvm-tools --toolchain 1.98` (the Mac's `ar` writes archives `rust-lld` may misread).
  - the pinned nightly of plan 7b with `rust-src`.
  - network, once, for Task 3: `git clone https://github.com/ozkl/doomgeneric` at the pinned commit (`cargo xtask fetch-doom`); afterwards offline.
  - a WAD the owner owns (`doom1.wad`, the shareware one, is enough), named in `conf/doom.local` as `wad = /path/to/doom1.wad`.
- **Build:** xtask drives clang and the linker with direct commands (decided, spec §18.6: no `cc` crate, which would be a new dependency and adds nothing for a fixed source list).

## Review Focus

1. **musl's start-up reading past `envp`**: `__libc_start_main` reads the auxiliary vector after the environment and `__init_tls` looks for `PT_TLS` through `AT_PHDR`; a missing or wrong vector crashes before `main` or gives threads no TLS. Test: host `auxv_layout` and boot `chello` (Task 2).
2. **A descriptor closed while another thread reads it**, or reused at once by `open` (C programs do this), must not reach the wrong handle: the table frees a slot only after the handle is closed and hands out the lowest free number, as POSIX says. Test: host `close_then_open_reuses_lowest` and `no_handle_reuse_while_in_use` (Task 2).
3. **`mmap` of anonymous memory and `munmap` of part of it** (musl's allocator does both): `sumi-posix` must track mappings by range and unmap only the asked pages, or a later allocation lands on live data. Test: host `munmap_middle_splits_range` (Task 2).
4. **Doom killed mid-frame** (Ctrl+Alt+Backspace takes the screen back; Doom has not opted into interrupts, so its job is killed) must leave the console as it was: the borrow ends when the channels close (D11). Test: boot `doom_taken_back` (Task 3).
5. **Doom's key mapping** must not leave a key "held" when a release is lost on switching away: `DG_GetKey` drops every held key on `LOST`. Test: host `keys_released_on_lost` (Task 3).

---

### Task 1: The musl sysroot

**Files:**
- Create: `third_party/musl/` (the release's source, `COPYRIGHT`), `third_party/musl/SUMI.md`, `xtask/src/{musl.rs,doctor.rs}`.
- Modify: `third_party/musl/arch/x86_64/syscall_arch.h` (the one change), `xtask/src/main.rs`, `docs/invariants.md`.

**Interfaces:**
- **Decided: vendored, not fetched.** musl is MIT, so it may live in the repository like brush; builds then need no network and the one changed file sits beside what it changes. The release: the newest musl 1.2.x on the day (`git clone https://git.musl-libc.org/git/musl`, the release tag), recorded in `SUMI.md`.
- The change (spec §18.2): every `__syscallN(n, …)` in `syscall_arch.h` calls `long __sumi_syscall(long n, long a, long b, long c, long d, long e, long f)` instead of the `syscall` instruction; `SUMI.md` lists it. `src/thread/x86_64/__set_thread_area.s`, `clone.s`, `syscall_cp.s` and `src/signal/x86_64/restore.s` also contain `syscall`: they are replaced by `.c` files in `third_party/musl/sumi/` calling `__sumi_syscall`, listed in `SUMI.md`.
- `xtask/src/musl.rs`: `build(out: &Path) -> Result<Sysroot>`: generates `obj/include/bits/alltypes.h` (from `arch/x86_64/bits/alltypes.h.in` + `include/alltypes.h.in` with `tools/mkalltypes.sed`'s rules, in Rust) and `bits/syscall.h` (`__NR_` → also `SYS_`), selects sources as musl's Makefile does (`src/*/*.c`, an `src/*/x86_64/*.[csS]` replacing its same-named `.c`, our `sumi/` overriding both), compiles each with `clang --target=x86_64-unknown-linux-musl -std=c99 -nostdinc -ffreestanding -fno-stack-protector -O2 -fPIE -msse2 -Iarch/x86_64 -Iarch/generic -Iobj/src/internal -Isrc/include -Isrc/internal -Iobj/include -Iinclude`, archives with `llvm-ar rcs` into `target/musl/lib/libc.a`, copies headers into `target/musl/include/`. Rebuilds only when the source tree's hash changes (a stamp file).
- `cargo xtask doctor`: checks each host prerequisite of the Global Constraints and prints `ok` or the fix.

- [ ] **Step 1: Write the failing tests.** Host (xtask): `musl_sources_select_arch_overrides` (on a fake tree: `src/string/memcpy.c` is replaced by `src/string/x86_64/memcpy.s`), `alltypes_generated` (the result defines `size_t` as `unsigned long`). Build check: `cargo xtask musl` builds `libc.a`; `llvm-nm target/musl/lib/libc.a | grep -c ' U __sumi_syscall'` is non-zero, and no object contains the `syscall` instruction (`llvm-objdump -d` over the archive, grep `\tsyscall`): xtask's `no_raw_syscalls` check.
- [ ] **Step 2:** Run `cargo test` and `cargo xtask musl`. Expected: FAIL (no command).
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run both and `cargo xtask doctor`. Expected: PASS; the doctor prints `ok` for each prerequisite present.
- [ ] **Step 5: Invariants.** New **T4. musl is pinned to one release; its only changes are `syscall_arch.h` and the files in `third_party/musl/sumi/`, listed in `SUMI.md`; no object in `libc.a` issues `syscall` itself** (`no_raw_syscalls`) **tested**.
- [ ] **Step 6:** Commit (`feat: a musl sysroot built by xtask`).

### Task 2: `sumi-posix` and C programs

**Files:**
- Create: `user-std/sumi-posix/{Cargo.toml,src/{lib.rs,start.rs,fd.rs,calls.rs,mem.rs,errno.rs}}`, `user-std/sumi-posix/tests/*.rs` (host tests of the pure parts), `user/c/hello/hello.c`, `xtask/src/c.rs`.
- Modify: `xtask/src/{main.rs,user.rs}`, `user/testconf/consoles.conf` (the login boot runs `chello`), `docs/invariants.md`.

**Interfaces:**
- `sumi-posix`: a `staticlib`, `no_std` + `alloc` on `sumi-rt` (spec §18.3), built with the `std` toolchain's `-Zbuild-std=core,alloc` for `x86_64-unknown-sumi` so C and Rust agree on SSE. Its pure parts (`fd.rs` table, `mem.rs` ranges, `start.rs` vector layout) are behind a `host` feature that builds them with `std` on the Mac for tests.
- `_start` (in `start.rs`, the start file, spec §18.2): reads the bootstrap and the start-up message (`sumi-rt`), builds on its stack `argc`, `argv`, `envp` and the auxiliary vector (`AT_PHDR`/`AT_PHENT`/`AT_PHNUM` from `__ehdr_start`, `AT_PAGESZ` 4096, `AT_RANDOM` 16 bytes from `random_get`, `AT_NULL`; Review Focus 1), opens descriptors 0–2 from `fd:0`–`fd:2` (streams, or `fd:N:file` files) and `tty`, then calls musl's `__libc_start_main(main, argc, argv, …)`.
- `__sumi_syscall(n, a…f) -> long`: a `match` on Linux x86_64 numbers; results negative `errno` as Linux's. The calls (spec §18.3's list; the final cut from Step 4's trace): `read 0`, `write 1`, `open 2`, `close 3`, `stat 4`, `fstat 5`, `lseek 8`, `mmap 9` (anonymous private only, by memory objects; files `ENODEV`), `munmap 11`, `brk 12` (always fails: musl's allocator falls back to `mmap`), `ioctl 16` (`TIOCGWINSZ` via `GET_SIZE` on `tty`, else `ENOTTY`), `readv 19`, `writev 20`, `nanosleep 35`, `getpid 39`, `exit 60`, `rename 82`, `mkdir 83`, `unlink 87`, `arch_prctl 158` (`ARCH_SET_FS` via `set_fs_base`), `set_tid_address 218`, `clock_gettime 228` (`CLOCK_MONOTONIC` and `CLOCK_REALTIME` with `/dev/rtc0` once), `exit_group 231`, `openat 257` (`AT_FDCWD` only), `getrandom 318`. Anything else: `ENOSYS`, logged once per number to stderr as `sumi-posix: no syscall N`. `rt_sigprocmask 14` and `rt_sigaction 13` return 0 and do nothing (musl calls them at start and in `abort`).
- `fd.rs`: `Table { slots: Vec<Option<Fd>> }` with `Fd::{Stream(Reader|Writer), File(conn, offset), Tty(job_conn)}`; `insert` takes the lowest free number; `close` closes the handle before freeing the slot (Review Focus 2).
- `mem.rs`: mappings as `BTreeMap<start, (len, vmo)>`; `munmap` of part splits the range and unmaps only those pages (Review Focus 3).
- `xtask/src/c.rs`: `build_c(name, sources) -> PathBuf`: clang with the sysroot's headers (`-nostdinc -isystem target/musl/include --target=x86_64-unknown-linux-musl -msse2 -O2 -fPIE`), links with `rust-lld -flavor gnu -static -pie --no-dynamic-linker -T user/user-std.ld` the objects, `libc.a` and `libsumi_posix.a`.
- `user/c/hello/hello.c`: prints `chello  argc 2 argv[1] x` with `printf`, reads `/boot/etc/console.conf` with `fopen`, `malloc`s 4 MiB and frees it, writes `/tmp/c.out` and exits 3.

- [ ] **Step 1: Write the failing tests.**
  - Host (`sumi-posix --features host`): Review Focus 1 `auxv_layout` (`argc`, `argv`, null, `envp`, null, pairs ending `AT_NULL`; `AT_PHDR` points at the program headers), Review Focus 2 `close_then_open_reuses_lowest`, `no_handle_reuse_while_in_use`, Review Focus 3 `munmap_middle_splits_range`, `brk_always_fails`, `unknown_syscall_enosys`, `errno_values_match_linux` (a table of the ones used).
  - Login boot: `chello x; echo $? > /tmp/chello.out` typed in Fude: `Expect(checker, "chello.out: 3")`, and `checker` finds `/tmp/c.out`; `chello`'s stdout line reaches the terminal (checked through `chello x > /tmp/chello2.out`: `Expect(checker, "chello2.out: chello  argc 2 argv[1] x")`).
- [ ] **Step 2:** Run the host tests and `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run them. Expected: PASS. Run `chello` with `SUMI_POSIX_TRACE=1` (prints each call number once) and record the list in the commit message.
- [ ] **Step 5: Invariants.** New **P4. `sumi-posix` answers Linux system calls in user space; the kernel knows nothing of Linux numbers** (no Linux number in `kernel/`; `no_raw_syscalls`) **convention**. New **P5. A descriptor's slot is freed only after its handle is closed, and `open` takes the lowest free number** (`fd::Table`; `no_handle_reuse_while_in_use`) **tested**.
- [ ] **Step 6:** Commit (`feat: sumi-posix and C programs on musl`).

### Task 3: Doom

**Files:**
- Create: `user-std/doom-sumi/{Cargo.toml,src/lib.rs}` (the six platform functions, a `staticlib`), `xtask/src/doom.rs`, `conf/doom.local.example`.
- Modify: `.gitignore` (`third_party-fetched/`, `conf/doom.local`), `xtask/src/{main.rs,image.rs,user.rs}`, `docs/invariants.md`.

**Interfaces:**
- `cargo xtask fetch-doom`: `git clone https://github.com/ozkl/doomgeneric third_party-fetched/doomgeneric` and `git checkout <pinned commit>` (the newest commit on the day, written into `xtask/src/doom.rs` as `DOOMGENERIC_COMMIT`); refuses if the folder exists at another commit. Needs network once.
- `doom-sumi` (spec §18.4; `no_std` + `alloc` on `sumi-rt`, linked with `sumi-posix`): `DG_Init` borrows the screen on `tty` (320×200, 32-bit, square by default; `SUMI_DOOM_ASPECT=4:3` asks for B), `DG_DrawFrame` copies `DG_ScreenBuffer` into the free buffer of the two and sends `PRESENT`, waiting for `PRESENTED` of the previous one; `DG_SleepMs` (`nanosleep`), `DG_GetTicksMs` (`clock_get`), `DG_GetKey` (the input channel's events mapped to Doom's key codes; on `LOST` every held key is reported released, Review Focus 5), `DG_SetWindowTitle` (nothing). `SUMI_DOOM_CRASH_AFTER=N` crashes after frame N (for the test).
- xtask `doom` step (only when `third_party-fetched/doomgeneric` exists and `conf/doom.local` names a WAD that exists): compiles doomgeneric's sources except other platforms' `doomgeneric_*.c`, links with `libdoom_sumi.a`, `libsumi_posix.a`, `libc.a`; puts `/boot/bin/doom` and the WAD at `/boot/share/doom/<name>.wad` into the **local** image only. Otherwise prints `xtask: doom skipped (no conf/doom.local or no fetched source)` and the Doom boot is skipped, not failed (spec §21: bounded in time; Step 2).
- The Doom boot (in `cargo xtask test` when configured, at most 300 s): the login boot's config; after login on console 2 Fude runs `doom -iwad /boot/share/doom/doom1.wad`; `Expect(dispd, "borrow on 2: 320x200 x 6,6")`; after 10 s (the title screen; spec §21 "boots to the title screen") a `cargo xtask screenshot`-style monitor `screendump` is taken and xtask checks the frame is not uniform; then the scripted quit: `sendkey esc`, `sendkey up` ×1 (onto "Quit Game"), `sendkey ret`, `sendkey y`; `Expect(dispd, "borrow on 2 ended (channels closed)")`, `Expect(dispd, "front 2 matches its buffer")`. Review Focus 4 `doom_taken_back`: Doom again, `sendkey ctrl-alt-backspace`, `Expect(dispd, "borrow on 2 ended (taken back)")`, `Expect(dispd, "front 2 matches its buffer")`; then `SUMI_DOOM_CRASH_AFTER=100 doom …`: `Expect(dispd, "borrow on 2 ended (channels closed)")`, `Expect(dispd, "front 2 matches its buffer")`.

- [ ] **Step 1: Write the failing tests.** Host (`doom-sumi`'s key map, pure): `keys_map_arrows_ctrl_space`, Review Focus 5 `keys_released_on_lost`. Host (xtask): `doom_skipped_without_config`. The Doom boot as in Interfaces.
- [ ] **Step 2:** Run `cargo test` and `cargo xtask test` without a WAD configured. Expected: host tests FAIL (no crate), and the suite prints `doom skipped`. Then, on a machine with the prerequisites: `cargo xtask fetch-doom`, write `conf/doom.local`, `cargo xtask test`. Expected: FAIL (no `doom-sumi`). A failure of `fetch-doom` (network) or a missing WAD is an environment blocker, not a code failure: the suite says `doom skipped` and passes.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run both, with and without `conf/doom.local`. Expected: PASS, and with the WAD the Doom boot passes.
- [ ] **Step 5: Invariants.** New **T5. Doom's GPL source and any WAD never enter the repository; images with them are local only** (`.gitignore`; xtask's `third_party_fetched_ignored` host test asserts `git check-ignore third_party-fetched/x conf/doom.local` succeeds) **tested**. D11 adds the Doom cases.
- [ ] **Step 6:** Commit (`feat: Doom on a borrowed screen`).

### Task 4: Close the phase

- [ ] **Step 1:** Follow-ups: what 7.5 built (commits); musl's release and doomgeneric's commit; the traced system call list; what C programs still lack (threads, `fork`, signals: phase 13); invariants "As of" line.
- [ ] **Step 2:** By eye: Doom on console 2 with `conf/doom.local`, play a minute, quit; the console is as it was; record a screenshot path in the commit message.
- [ ] **Step 3:** Run `cargo test`, the `user-std` tests and `cargo xtask test` three times (with the WAD configured). Expected: 3/3 PASS.
- [ ] **Step 4:** Commit (`docs: phase 7.5 as built`).
