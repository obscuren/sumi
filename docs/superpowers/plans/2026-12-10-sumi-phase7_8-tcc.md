# Sumi Phase 7.8 (TCC, and running code a user wrote) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A C file written on Sumi is compiled with `tcc` and run; programs and shared libraries in `/tmp` and the homes run and load, each from a frozen snapshot of its file and only with its execute bit; `tcc -static` works; and the room for all of it comes from holding the two boot modules in memory once.

**Architecture:**
- **Task 1:** the kernel makes the `sysimage` and `initrd` objects over the boot modules' own frames, frozen from birth (about 16 MiB back on the login boot).
- **Task 2:** the two kernel tests 7.7 left (a slice outlives its server's job; out-of-memory sweeps over shared and linked loads).
- **Task 3:** `vmo_freeze` and the code authority: a memory object nobody can write again gets a handle with `EXECUTE`, only for a holder of the new right `CODE`.
- **Task 4:** `spawn` asks `EXECUTE` of the program's and the linker's handle (can be cut).
- **Task 5:** the file request `GetSnapshot`; `ramfsd` answers it for a file with the execute bit; `std`'s `Command` asks for it; the tool `chmod`; the boot `fude-code`.
- **Task 6:** `sumi-posix` maps code from snapshots, honours `open`'s mode with a `umask`, answers `chmod`, `umask`, `readlink`.
- **Task 7:** TCC's source in `third_party/tcc`, unpatched.
- **Task 8:** the layout rules move from xtask into `sumi-elf`, with a kind for fixed-address files; `elfcheck` runs them on Sumi.
- **Task 9:** xtask builds TCC for Sumi and for the Mac, and `libtcc1.a`; patches 1 to 3.
- **Task 10:** TCC and the headers in the image; the boots `fude-tcc` and `fude-tcc-libs`.
- **Task 11:** static output: patches 4 to 6, the static start file, `libc.a`; the boot `fude-tcc-static`.
- **Task 12** closes the phase.

**Tech Stack:** Rust (kernel, `sumi-rt`, the `std` toolchain at `nightly-2026-12-01`, 1.98 stable for `no_std` and xtask), TCC `mob` 79ba990 (C, LGPL 2.1), the Mac's clang for `x86_64-unknown-linux-musl` and for the host, `rust-lld`, `llvm-ar`/`llvm-nm`/`llvm-readelf` of the installed LLVM tools, musl 1.2.6 (unchanged).

**Spec:** `docs/superpowers/specs/2026-12-10-sumi-phase7_8-tcc-design.md` as committed after the builder check (§5 the design, §6 tests, §7 invariants, §10 tasks, §13 rulings 78-C1–C8, 78-D1–D18, 78-B1–B10). Section numbers below (§5.3) are that document's. Read `.superpowers/phase7_8-builder-check.md` for the source lines behind each "(builder check)" mark, and the section "Phase 7.7" of `docs/superpowers/plans/2026-12-06-sumi-foundations-followups.md` before Task 1 (the entries this phase closes).

## Global Constraints

All Global Constraints of plans 7a–7e, 7.5, 7.5b and 7.7 apply. In addition, and restated where the controller asked:

- **Standing rules for implementers.** Never `cargo xtask build` or `cargo xtask run`. Never push, never merge. Nothing is downloaded or installed: TCC's source is **copied from the local clone** `/Users/jeffrey/dev/os/.superpowers/fetched/tinycc` (79ba990), never fetched. Never read, print or copy `conf/accounts.local` or `conf/doom.local`. Never `cargo fmt` at the repository root (format the files you changed, with the toolchain of their workspace). Never `git stash`. Work only in the worktree you were given.
- **Test commands** (what the tree has; there is no command for one boot alone):
  - host: `cargo test -p <crate>` (never `--workspace`); `user-std` crates: `cargo test --manifest-path user-std/Cargo.toml -p <crate> --target-dir target/user-std-host`; Fude: `cd fude && cargo +1.98 test --offline`;
  - one kernel test: `cargo xtask ktest <name>`; a new or changed concurrency ktest first with `--repeat 20`;
  - the boots without the kernel tests: `caffeinate -i cargo xtask test --boots`;
  - everything: `caffeinate -i cargo xtask test`. **One full suite per task** (three only at the close), never two xtask runs at once, and none at all while another session is using xtask.
- **Boot time.** No boot of this phase is planned past about 80 s; none may pass 100 s. Nothing is added to `fude`, `fude-pipes`, `fude-start`, `fude-term`, `fude-editor` or `fude-libs`. A new boot that measures over 80 s is split before the task is handed in. A boot step matches only the intended line under the right tag (`checker` lines as `name.out: text`; `checker` reads only `/tmp/*.out` and cuts a line at 128 bytes).
- **W^X, restated for this phase.** No page is writable and executable, ever. `EXECUTE` exists only on a handle to an object nobody can write again: the image (frozen at boot), a slice, and the handle `vmo_freeze` returns. No call adds a right to an existing handle. Nothing un-freezes.
- **Authority.** Never a uid-0 gate. The execute-bit rule has no root exception. Who may make code is the right `CODE` on the code authority; in the shipped and login configurations exactly one service is granted it, `ramfsd`.
- **The kernel** reads no path and no file mode, and parses nothing new.
- **Vendored trees.** musl's sources stay untouched. Every difference between `third_party/tcc` and upstream 79ba990 is listed in `third_party/tcc/SUMI.md`, each patch marked in the file with `CONFIG_TCC_SUMI`. TCC's `configure` and `Makefile` are never run. Changes to `third_party/rust-std-sumi` go in its `SUMI.md`.
- **QEMU keeps `-m 512M`.** If `reserves_fit` or `consoles_fit_the_memory` fail after a re-measure, stop and report; do not shrink a reserve on your own.
- **Commits** end with the co-author trailer of the model that wrote them.
- **Fixed names and numbers** (decided here; each is used verbatim in every task):
  - System call `SYS_VMO_FREEZE = 77`: `vmo_freeze(code, vmo) -> handle`. Right `rights::CODE = 1 << 13` (`rights::ALL = (1 << 14) - 1`). `CODE_AUTHORITY_RIGHTS = CODE | DUPLICATE | TRANSFER`. `VMO_FROZEN_RIGHTS = READ | MAP | EXECUTE | DUPLICATE | TRANSFER` (equal to `SYSIMAGE_RIGHTS`).
  - Bootstrap handle name `code_authority`; grant word `code_authority` (`Grant::CodeAuthority`).
  - File protocol: `file::GET_SNAPSHOT = 0x17`, messages `GetSnapshot` and `GetSnapshotReply { size: u64 }`.
  - Linux numbers newly answered by `sumi-posix`: `readlink` 89, `chmod` 90, `umask` 95. `fchmod` (91) stays unanswered.
  - TCC's compiled-in paths: `{B}` = `/sys/lib/tcc`; headers `{B}/include` then `/sys/include`; libraries `{B}` then `/sys/lib`; start files `/sys/lib`; the run-time linker named in programs `/sys/lib/ld-musl-x86_64.so.1`. The static start file is `/sys/lib/crt1-static.o`.
  - Image paths: `bin/tcc`, `bin/cc` (the same file), `bin/chmod`, `lib/tcc/libtcc1.a`, `lib/tcc/include/` (TCC's ten headers), `include/` (musl's headers and `sumi/interrupt.h`), `lib/libc.a`, `lib/crt1-static.o`, the eight empty archives `lib/lib{m,pthread,rt,dl,util,crypt,resolv,xnet}.a`; login image only: `bin/elfcheck`, `bin/cwait`, `share/test/tcc/`.
  - Boots: `fude-code` (Task 5, grows in 6), `fude-tcc` and `fude-tcc-libs` (Task 10), `fude-tcc-static` (Task 11). They extend `FUDE_BOOTS` (ruling 78-B8: one table, so the fude boots' common host checks run over them), 6 → 7 → 9 → 10 entries, the two tests that pin its length and names updated each time.
  - Refusals a person sees: `Command` for a file without the bit: the error kind `PermissionDenied`, text `<program>: permission denied`, the shell's status 126. Kernel log (`kwarn`, tag `user`) for Task 4: **`<name>: its file was not handed over as code (the handle has no EXECUTE)`** and **`<name>: its run-time linker was not handed over as code (the handle has no EXECUTE)`**.

## Review Focus

Five things a person using this will meet that the spec's own test list does not exercise; each has its test in the task named.

1. **A compile that fails.** `tcc` on a file with an error must print TCC's own message with the file and the line, end with status 1 and leave no output file. Task 10: boot step `t6`.
2. **`tcc x.c` and then `./a.out`.** No `-o`, a relative path, the working directory in `/tmp`: the commonest way anyone runs a compiler. Task 10: boot step `t3`.
3. **A file with the execute bit that is no program** (a text file, an empty file): a plain refusal and a status, no hang, and the snapshot made for it is given back. Task 5: `stdfs` case `tmp_snapshot_rules` and boot step `x5`.
4. **Starting a `/tmp` program many times.** Every start makes a snapshot paid by the starter; a handle kept in the starter would eat the session's cap start by start. After five starts and waits the starter's job is back where it was. Task 5: `stdfs` case `tmp_start`.
5. **The bytes after a file's end in its snapshot** are zeros, never whatever `ramfsd`'s heap held (they are mapped into every process that runs the file). Task 5: `stdfs` case `tmp_snapshot_rules`.

---

## Task 1: Kernel: the boot modules in place, frozen

**Kind: hard** (who owns a frame; the first object whose frames are not its job's).

**Files:**
- Create: `kernel/src/user/tests/modules.rs`, `user/testprogs/src/bin/frozen_rules.rs`
- Modify: `kernel/src/object/memory.rs`, `kernel/src/user/{mod.rs,tests/mod.rs or the file that lists the test modules}`, `kernel/src/boot.rs`, `xtask/src/{image.rs,user.rs}` (padding; the test program's embed), `docs/invariants.md`, the follow-ups file

**Interfaces:**
- Consumes: `boot::modules()` (`Module { path, bytes: &'static [u8] }`, in memory the frame allocator never takes), `user::{initrd_module, sysimage_module, initrd, sysimage}` (each copies its module into `MemoryObject::create(&Job::root(), len)` today), `MemoryObject` (`Kind::{Paged, OnTouch, Physical, Framebuffer, Slice}`; `Uses { mappings, writable, executable, pinned }` under one leaf lock), `MemoryObject::{mapped, pin, writer, slice, frame, has_all_frames}`, `pmm::free_frames()`, the slices tests' harness (`kernel/src/user/tests/slices.rs`: a ring-3 part started with chosen handles and rights).
- Produces:
  - `MemoryObject::over_module(bytes: &'static [u8]) -> Arc<MemoryObject>`: an object whose pages are the frames `bytes` lies in, `bytes.len()` rounded up to whole pages. It panics if `bytes` does not start on a page boundary (text: `module memory does not start on a page boundary`; a boot failure, as a missing module is). If the length is not a multiple of 4096 it zeroes the rest of the last page first. No job is charged a frame; the record's kernel bytes are charged to the root job as `create` charges them today. Dropping it frees no frame. It is **frozen from birth**.
  - The frozen state: `Uses` gains `frozen: bool`; `MemoryObject::is_frozen(&self) -> bool` (a slice answers for its parent). On a frozen object `writer()`, `mapped(Access::ReadWrite)` and `pin()` are `Err(Error::Invalid)`, whatever handle asked. Reading, read-only and executable mappings, `slice` and the loader's sharing work as on any paged object.
  - How borrowed frames are told from owned ones (a mark beside the frame list, or a kind of its own) is the implementer's, under two conditions: such an object may be the parent of a `Kind::Slice` (the image is sliced), and every place that asks "pages of its own, all there" (`has_all_frames`, `frame`, the loader, `vmo_read`) treats it as it treats `Kind::Paged`.
  - `user::initrd()` and `user::sysimage()` keep their signatures and make their object with `over_module`; nothing is copied. The kernel goes on reading the ramdisk in place (`Archive::new(bytes)`).
  - xtask pads both module files with zeros to a multiple of 4096 (the image already is one; the ramdisk gets the padding).
  - Expected on the login boot: the root job's **limit** does not move (`ROOT_FRAMES` 93 000 and `ROOT_FRAMES_FLOOR` stay); its usage falls by 2 669 + 1 389 frames.

- [ ] **Step 1: Write the failing tests.**
  - ktests (`modules.rs`):
    - `module_object_pages_are_the_modules`: for `sysimage()` and for `initrd().0`, `frame(p)` is the physical address of the module's byte `p * 4096` for the first, a middle and the last page; 64 bytes read through the object at an odd offset equal the module's.
    - `module_objects_charge_no_frames`: the root job's charged frames and `pmm::free_frames()` are the same before and after making both objects once more.
    - `dropping_a_module_object_frees_nothing`: make one, map it read-only (`mapped(Access::Read)`), slice it, drop everything: `pmm::free_frames()` unchanged and the module still reads the same bytes.
    - `module_objects_are_frozen`: `is_frozen()`; kernel side `writer()`, `mapped(Access::ReadWrite)`, `pin()` are `Err(Error::Invalid)`; and through the system calls, in `frozen_rules`, started with a handle to the image that the test forges with `SYSIMAGE_RIGHTS | rights::WRITE`: `vmo_write`, `vmo_map` with `MAP_WRITE`, `vmo_map_range` with `MAP_WRITE` and `dma_pin` each answer `Invalid`, and a `MAP_EXEC` mapping and a `vmo_read` still work.
    - `module_tail_reads_zero`: two frames the test takes from the allocator and fills with `0xee`; `over_module` on their first 5000 bytes; bytes 5000..8192 read 0 through the object; after the drop the test frees the two frames itself and `pmm::free_frames()` is back.
  - xtask host test: `both_modules_are_whole_pages` (the ramdisk and the image xtask writes have lengths that are multiples of 4096).
  - Must pass unchanged: `sysimage_handle_rights`, every `slice_*` ktest, `wx_counts_through_slices`, `executable_object_is_shared`, `shared_program_runs_and_leaves_nothing`.
- [ ] **Step 2: Run to see them fail.** `cargo xtask ktest module_objects_charge_no_frames` (FAIL: the frames are charged); `cargo test -p xtask both_modules_are_whole_pages` (FAIL for the ramdisk).
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to see them pass.** Each ktest by name; `cargo test -p xtask`; then `caffeinate -i cargo xtask test`. Read two lines of the login boot and put both in the report: `root job: … N frames` (N stays near 93 998: the limit did not move) and `uid 1001 is out of room; the heap can grow …` (3328 KiB before this task; expect the probe's ceiling, `4096 KiB or more`: check that the boot's step takes that form of the line).
- [ ] **Step 5: Invariants and follow-ups.** Amend **B2** (the modules are used in place, each held once, both objects frozen), **M5** (an object over boot-module frames frees none), **M6** (the image is frozen at boot: the object refuses every write, not only "no `WRITE` handle was made"), **M12** ("a holder of the parent with `WRITE` still writes it" is false for a frozen parent), **J13** (nobody pays for the image's pages: boot memory). Each with its test above. Follow-ups: close "the system image costs its size twice" with the two numbers.
- [ ] **Step 6: Commit.** `feat(kernel): the boot modules back their memory objects in place, frozen`

## Task 2: Kernel: the two tests 7.7 left

**Kind: hard** (kernel tests of failure paths; whatever they find is fixed here).

**Files:**
- Modify: `kernel/src/user/loader.rs` (its tests), `kernel/src/user/tests/slices.rs`, `docs/invariants.md` (M12, M13, B15: *Checked by*), the follow-ups file

**Interfaces:**
- Consumes: `test_hooks::{image_file, naming_a_linker}`; `loader::load(job, elf, interp)`; the helpers of `out_of_memory_is_reported` (`take_all_frames`, `give_back`); the pair `linker_gets_header_and_entry` uses (`interp_stub`); `MemoryObject::{slice, mappings}`; the jobs' charge counters the slices tests read.
- Produces: three ktests and no other code, unless one finds a defect: then the fix, in this task, in a commit of its own, named in the report.

- [ ] **Step 1: Write the tests.**
  - `slice_outlives_its_servers_job`: a process in job S holds an object and makes two slices of it; one slice's handle goes to a process in job C, which maps it read-only; S's job is killed and reaped. Then C's `vmo_read` and C's mapping read the right bytes; the parent's frames are still held (the free-frame count has not risen by them) and come back when C's handle and mapping are gone; and the kernel bytes charged to S and to C before, between and after are the numbers **M12** names (read the entry; assert each).
  - `shared_load_out_of_memory_sweep`: as `out_of_memory_is_reported` (every frame taken, one given back per round), loading from an `EXECUTE | MAP` slice (`image_file`). At every failing round: `pmm::free_frames()` equals the frames given back, the file object's `mappings()` is 0, and the job's charged frames and kernel bytes equal their values before the attempt. The round that succeeds, dropped, leaves the same.
  - `linked_load_out_of_memory_sweep`: the same with a run-time linker as the second object, both from slices.
- [ ] **Step 2: Run them.** Each by name. A failure here is a finding: report it before fixing.
- [ ] **Step 3: Break each once by hand.** For each test, make the one change in the code under test that it should catch (leave a mapping record behind on the loader's failure path; skip the slice's hold of its parent), see it fail, undo. Say in the report what was broken and what the test printed.
- [ ] **Step 4: Follow-ups (ruling 78-B5).** One entry, **"Documented: a stat pair does not survive a restart of `sysfsd`"**: the service id is drawn at each start, so a pair read before a restart never equals one read after; musl's linker would take a library loaded before for another file. No test (a `stdfs` step would have to kill `sysfsd` in the login boot, which every later step needs). Mark the two 7.7 entries these tests close.
- [ ] **Step 5: Full suite, then commit.** `caffeinate -i cargo xtask test`. `test(kernel): a slice outlives its server's job; out-of-memory sweeps over shared and linked loads`

## Task 3: Kernel: `vmo_freeze` and the code authority

**Kind: hard** (the one call that gives a handle a right its source lacked).

**Files:**
- Create: `user/testprogs/src/bin/{freeze_rules.rs,freeze_race.rs}`, `kernel/src/user/tests/freeze.rs`
- Modify: `crates/sumi-abi/src/lib.rs`, `kernel/src/object/{memory.rs,authority.rs,mod.rs}`, `kernel/src/user/{mod.rs,syscalls/mod.rs,syscalls/memory.rs}`, `user/sumi-sys/src/lib.rs`, `user/sumi-rt/src/lib.rs` (re-export), `user/init/src/main.rs`, `crates/sumi-config/src/{lib.rs,tests.rs}`, `xtask/src/user.rs` (the test programs' embeds), `docs/invariants.md`

**Interfaces:**
- Consumes: Task 1's `Uses.frozen` and `is_frozen`; `authority::{IdentityAuthority, HardwareAuthority}` and `Object::HardwareAuthority` (the model); `init_bootstrap`; `insert_vmo`; `Grant::SystemImage` and how `init` passes `sysimage` to a direct child (the model for the grant).
- Produces:
  - `sumi_abi`: `SYS_VMO_FREEZE = 77`, `rights::CODE`, `rights::ALL`, `CODE_AUTHORITY_RIGHTS`, `VMO_FROZEN_RIGHTS` (values in Global Constraints). `SYS_VM_PROTECT`'s doc: the clause "`EXECUTE` exists only on objects that never had `WRITE`" becomes "`EXECUTE` exists only on objects that can never be written again: the image, slices, and objects frozen by [`SYS_VMO_FREEZE`]" (ruling 78-B10).
  - `vmo_freeze(code, vmo) -> handle`. Checks, in this order; a call that fails has changed nothing:
    1. `code`: `BadHandle`; not the code authority, `WrongType`; without `CODE`, `AccessDenied`.
    2. `vmo`: `BadHandle`; not a memory object, `WrongType`; without all of `READ`, `WRITE` and `DUPLICATE`, `AccessDenied`.
    3. The object: `Invalid` for a slice, a fill-on-touch object, device memory, the framebuffer, and an object that is already frozen (decided: one freeze, one new handle; more handles come from `DUPLICATE`).
    4. Room: the new handle's slot is taken first (the error `vmo_slice` gives for a full table).
    5. `Busy` if the object has a writable mapping anywhere, a write under way or a pin. This check and setting the flag are one step under the `Uses` lock.
    Then it returns a **new** handle with `VMO_FROZEN_RIGHTS`. The caller's old handle stays (its `WRITE` is dead). Nothing is charged anew.
  - Kernel: `MemoryObject::freeze(&self) -> Result<(), Error>` (`Invalid` or `Busy` as above); `authority::CodeAuthority` and `authority::code_authority()`; `Object::CodeAuthority(&'static CodeAuthority)`; `init_bootstrap` adds `code_authority` (after `hardware_authority`) with `CODE_AUTHORITY_RIGHTS`; `test_hooks::code_authority() -> (Object, u32)`.
  - `sumi_sys::vmo_freeze(code: Handle, vmo: Handle) -> Result<Handle, Error>`, re-exported by `sumi_rt`.
  - `sumi-config`: `Grant::CodeAuthority`, word `code_authority`, for `init`'s direct children only (refused anywhere else, as `system_image` is). `init` keeps `code_authority` and gives each such child a duplicate with `CODE_AUTHORITY_RIGHTS` under that name, at every start. **No `.conf` grants it in this task** (Task 5 gives it to `ramfsd`, with its use).

- [ ] **Step 1: Write the failing tests.**
  - ktests (`freeze.rs`; ring-3 parts in `freeze_rules`):
    - `freeze_gives_an_execute_handle`: the new handle's rights are exactly `VMO_FROZEN_RIGHTS`; the old handle is still there.
    - `freeze_refusals_in_order`: each refusal above with its code, in the order above (a handle that fails two checks gets the earlier one's error); the handle count is unchanged after each.
    - `freeze_is_busy_while_writable`: `Busy` while a writable mapping exists in this process, in another process, while a kernel write is under way and while a pin exists; success once each is gone.
    - `frozen_is_never_written`: after the freeze, through the old handle and through a duplicate another process took before it: `vmo_write`, `vmo_map` and `vmo_map_range` with `MAP_WRITE` (with and without `MAP_REPLACE`) and `dma_pin` answer `Invalid`; a read-only mapping made before still reads.
    - `frozen_maps_executable`: the frozen handle maps with `MAP_EXEC`; a slice of it too; a slice made **before** the freeze from the writable handle has no `EXECUTE`.
    - `program_from_a_frozen_object_is_shared`: as `executable_object_is_shared`, from a frozen copy of the test program.
    - `freeze_charges_nothing`: the job's frames and kernel bytes are the same before and after (the handle slot apart).
    - `freeze_needs_the_authority`: no authority handle, another object in its place, the authority without `CODE`: refused, nothing frozen.
    - `freeze_races_writable_map` (`freeze_race`; `--repeat 20`; a round counts only with the two threads on different cores, as 7.7's race tests require): one thread calls `vmo_map` with `MAP_WRITE`, another `vmo_freeze`, on one object. Exactly one succeeds: never both, never neither. If the map won, a store through it works; if the freeze won, an executable mapping works.
    - The existing test of `init`'s bootstrap names gains `code_authority` with `CODE_AUTHORITY_RIGHTS`.
  - Host: `sumi-abi`: the system-call table test lists 77; `rights_all_holds_code`; `frozen_rights_have_no_write`. `sumi-config`: `code_authority_only_for_inits_children`; a config that grants it parses and round-trips the word.
- [ ] **Step 2: Run to see them fail.** `cargo test -p sumi-abi -p sumi-config` (do not build); `cargo xtask ktest freeze_gives_an_execute_handle` (FAIL: unknown system call 77).
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to see them pass.** The host tests; each ktest by name; the race with `--repeat 20`; then `caffeinate -i cargo xtask test`.
- [ ] **Step 5: Invariants.** New **M15** (a frozen object is never written again; only a holder of the code authority freezes; the rules above, each with its test). Amend **H2** (`vmo_freeze` returns a new handle with `EXECUTE` and without `WRITE`; no existing handle gains anything), **M6** (where `EXECUTE` exists), **M14** (an object becomes executable only after it is frozen, and is frozen only when no mapping, write or pin can write it, by counts that fall only after the shootdown), **B3** (`init`'s bootstrap set). Trust assumptions: nobody holds the authority yet but `init`.
- [ ] **Step 6: Commit.** `feat(kernel): vmo_freeze and the code authority`

## Task 4: Kernel and `init`: `spawn` asks `EXECUTE` (can be cut)

**Kind: hard** (wide in tests; every start in the system passes through it).

**Files:**
- Modify: `crates/sumi-abi/src/lib.rs` (`SYS_SPAWN`'s doc), `kernel/src/user/syscalls/process.rs`, `user/init/src/main.rs`, `user/sumi-rt/src/{file.rs,supervise.rs}`, `user/sysfsd/src/main.rs` (the changed signature), `third_party/rust-std-sumi/files/std/src/sys/pal/sumi/process.rs` and `SUMI.md`, every `user/testprogs` program that calls the `spawn` system call with an object it made, the ktests that start them, `docs/invariants.md`

**Interfaces:**
- Consumes: Task 3's `vmo_freeze`, `code_authority`, `test_hooks::code_authority`; `image_object` in `syscalls/process.rs` (today: needs `READ`; shares when the handle has `EXECUTE | MAP`); `sumi_rt::file::answer_get_vmo(header, data, handles)` (hands out `READ | MAP | DUPLICATE | TRANSFER`).
- Produces:
  - `spawn`: the program's handle, and the run-time linker's, must hold `READ` **and `EXECUTE`**; else `AccessDenied`, logged with the child's name (the two lines of Global Constraints). `MAP` decides, as now, whether pages are shared or copied. The kernel's own `process::spawn` (what ktests call directly) is unchanged.
  - `sumi_rt::file::answer_get_vmo(header, data, handles, code: Option<Handle>)`: with `Some(code)` the copy is frozen before it is sent and its handle has `VMO_FROZEN_RIGHTS`; with `None` it is as today. `init`'s `/boot` server passes its authority; `sysfsd` passes `None` (it holds none; its files are run from slices).
  - `init` freezes the copies it makes of the ramdisk's programs before it starts a child.
  - Cost stays as now (§5.5, builder check): whoever starts a program from a `/boot` copy passes `spawn` a **duplicate without `MAP`**, so the loader copies as it does today: `init`, `sumi-rt`'s supervise code and `std`'s `Command` on its `GetVmo` road. (One line each; a slice or a snapshot keeps `MAP` and is shared.)
  - Ring-3 test programs that spawn from objects of their own get the code authority in their bootstrap from the harness and freeze first.

- [ ] **Step 1: Count before building.** `grep -rn "spawn(" user/testprogs/src/bin user/init/src user/sumi-rt/src` and list every call of the system call from an object without `EXECUTE`. If more than 30 call sites in tests need an authority, stop and report: the controller decides whether the task is cut (§5.5; the reworded gap for `docs/invariants.md` is in the design).
- [ ] **Step 2: Write the failing tests.** ktests: `spawn_needs_execute_on_the_program` (a plain `vmo_create` object: `AccessDenied`, the first log line, no process, no charge left); `spawn_needs_execute_on_the_linker` (the second line); `spawn_from_a_frozen_copy_runs` (frozen, without `MAP`: runs, and no frame is shared with the copy); `boot_copies_are_frozen` (a `GetVmo` copy from `/boot` in the services boot's `selftest`: its handle has `EXECUTE` and no `WRITE`, a `vmo_write` is refused).
- [ ] **Step 3: Run to see them fail,** each by name.
- [ ] **Step 4: Implement,** callers first (they keep working before the kernel asks), the kernel's check last.
- [ ] **Step 5: Run to see them pass.** Each ktest; `cargo test -p sumi-abi`; then `caffeinate -i cargo xtask test`: every boot still starts its services, and `reserves_fit` and `consoles_fit_the_memory` pass with no reserve changed. If a test's frame count moved because its program is now shared from its copy, that caller passes the duplicate without `MAP` too.
- [ ] **Step 6: Invariants.** **M6**: `spawn` asks `EXECUTE` too, so code comes from the image, its slices and frozen objects by every road. **B15**: the refusal of an object without `EXECUTE`. Open gaps: "R1 for whole programs" is removed.
- [ ] **Step 7: Commit.** `feat(kernel): spawn runs only objects handed over as code`

## Task 5: Snapshots: `GetSnapshot`, `ramfsd`, `Command`, `chmod`

**Kind: hard** (from here on, code the system's authors did not write runs).

**Files:**
- Create: `user-std/tools/src/bin/chmod.rs`, `user-std/tools/tests/chmod.rs`, `user/c/cwait/cwait.c`
- Modify: `crates/sumi-proto/src/{file.rs,tests.rs}`, `crates/sumi-ramfs/src/{lib.rs,tests.rs}`, `user-std/ramfsd/src/main.rs`, `user/sumi-rt/src/file.rs`, `third_party/rust-std-sumi/files/std/src/sys/pal/sumi/{process.rs,ns.rs}` and `SUMI.md`, `user-std/tools/src/{lib.rs,specs.rs,platform.rs}`, `user-std/stdfs/src/main.rs`, `user/conf/services.conf`, `user/testconf/login.conf`, `crates/sumi-config/src/tests.rs`, `xtask/src/{user.rs,main.rs}`, `docs/invariants.md`, the follow-ups file

**Interfaces:**
- Consumes: Task 3's `vmo_freeze` and the grant; `sumi_ramfs::{Fs, Who, Ino, check, want, needs_heap_room}`; `ramfsd`'s `Conn { ino, who, read, write, .. }`, `file_request`, and `request` (which closes every handle that comes with a message today); `sumi_sys::{quota_create, vmo_create_charged, vmo_write}`; `std`'s `program_object(conn, name)` (`GetSlice`, then `GetVmo` on `Unsupported`), `ns::{get_slice, get_vmo}`; `std::fs::set_permissions` (the server's `SetMode`, a directory request that names a path); `stdfs`' `tmp_gives_no_object`, `settled_frames`, `open_raw`; `FUDE_BOOTS`, `fude_boot_script`, `fude_fail_on`.
- Produces:
  - `sumi_proto::file`: `GET_SNAPSHOT = 0x17`; `GetSnapshot` (empty body, one handle: a quota, as `GetVmo`); `GetSnapshotReply { size: u64 }` (the file's size; one handle, or none for an empty file). `sumi_rt::file::get_snapshot(conn, quota, deadline_ns) -> Result<(Option<Handle>, u64), Status>`.
  - `sumi_ramfs`: `want::EXECUTE: u16 = 1` (a file's `x`; the same bit as `SEARCH`); `Fs::snapshot_allowed(&self, ino: Ino, who: &Who) -> Result<u64, Status>`: the file's size if `who` has execute permission by `check`'s one rule, else `ACCESS_DENIED`; no uid is special. `needs_heap_room` answers true for `GET_SNAPSHOT`.
  - `ramfsd`, on a file connection: `ACCESS_DENIED` unless the connection may read; then `snapshot_allowed`; size 0 answers `GetSnapshotReply { size: 0 }` with no handle; else `vmo_create_charged(quota, size rounded up to pages)` (the kernel's `NoMemory` is sent on as `NO_SPACE`), the file's bytes written in (in pieces of at most `READ_MAX`; the object is born zeroed, so the bytes after the file's end are zeros), `vmo_freeze`, the writable handle and the quota closed, the frozen handle sent. Without a `code_authority` handle it answers `UNSUPPORTED`. `GetVmo` and `GetSlice` stay `UNSUPPORTED`. A snapshot is not counted in the owner's quarter.
  - Configuration: `ramfsd`'s section gains `grants = code_authority` in `user/conf/services.conf` and `user/testconf/login.conf`, and nowhere else.
  - `std`: `ns::get_snapshot(conn: Handle) -> io::Result<(Option<OwnedHandle>, u64)>` (a quota of the file's size in pages from the caller's own job, as `get_vmo` makes one); `program_object` asks `GetSlice`; on `Unsupported`, `GetSnapshot`; on `Unsupported` again, `GetVmo`. `PermissionDenied` from `GetSnapshot` ends the start with that kind (no fall-back); an empty file is `ElfError::TooShort`'s refusal, as today. `Command` closes its snapshot handle once the child is started (the child's mappings hold the object).
  - `chmod` (`/bin/chmod`, in every image the tools are in): `chmod MODE FILE...`; `MODE` is octal (`755`, up to `7777`) or one or more comma-separated `[ugoa]*[+-=][rwx]*` clauses (no `who` means `a`); errors in the tools' one wording. `tools::system::chmod_mode(spec: &str, old: u16) -> Result<u16, String>`.
  - `cwait` (`bin/cwait`, login image, dynamic C): prints `cwait: one`, flushes, sleeps one second, prints `cwait: two`, returns 0.
  - `stdfs`: `tmp_gives_no_object` becomes **`tmp_snapshot_rules`**; new **`tmp_start`**.
  - The boot **`fude-code`** (`FUDE_BOOTS` 6 → 7; login image).

- [ ] **Step 1: Write the failing tests.**
  - Host, `sumi-proto`: `get_snapshot_round_trips` (ordinal `0x17`; `(GetSnapshot::HANDLES, GetSnapshotReply::HANDLES) == (1, 1)`; sizes 0, 20, `u64::MAX`; a `GetSnapshot` does not decode as `GetVmo` or `GetSlice`, nor the replies as each other's).
  - Host, `sumi-ramfs`: `snapshot_needs_the_execute_bit` (owner: `0o644` denied, `0o744` allowed, `0o077` denied, since the owner's bits alone decide; a group member: `0o610` allowed, `0o601` denied; another: `0o601` allowed, `0o610` denied; a directory: refused); `snapshot_has_no_root_exception` (uid 0 that does not own a `0o700` file: denied; uid 0 owning a `0o644` file: denied); `snapshot_asks_for_heap_room`.
  - Host, `tools`: `chmod_mode_parses` (`755`; `+x` on `0o644` gives `0o755`; `u+x`, `go-w`, `a=r`, `u=rwx,go=rx`; `-x` on `0o755` gives `0o644`; refused: `8`, `77777`, `u+z`, an empty string); the tool against a temporary folder on the Mac (`chmod +x f` then the mode read back; a missing file: `chmod: f: not found`, status 1; no operand: status 2).
  - Host, `sumi-config`: the shipped and the login configuration each grant `code_authority` to exactly one service, `ramfsd`.
  - Boot (login), `stdfs`:
    - `tmp_snapshot_rules` (Review Focus 3 and 5): a copy of `/bin/chello` in `/tmp`, mode `0o644`: `GetSnapshot` is `ACCESS_DENIED`, and `Command` fails with `PermissionDenied`. Mode `0o755`: `GetSlice` and `GetVmo` are still `UNSUPPORTED`; `GetSnapshot` gives the file's size and a handle with exactly `VMO_FROZEN_RIGHTS`; a `vmo_write` and a `MAP_WRITE` mapping are refused; its pages hold the file's bytes and **zeros from the file's end to the page's end**; the quota's `quota_used` is the file's pages while the handle lives and 0 after it is closed. A quota one page too small: `NO_SPACE`, `quota_used` 0. A file of 5 bytes with the bit: a one-page snapshot; `Command` on it fails with `InvalidInput` and the job's settled frames are back. An empty file with the bit: size 0 and no handle; `Command` fails the same way.
    - `tmp_start` (Review Focus 4): the copy started with `Command` runs and prints `chello`'s line; started five times and waited for, the job's `settled_frames` after equal those before; the frames one running copy costs its starter are printed (`tmp_start: a started copy costs N frames`: measured, not asserted).
    - Both as `Expect(checker, "stdfs  <case> passed")`.
  - Boot `fude-code` (the kill line forbidden throughout):
    - `cd /tmp; cp /bin/chello c; chmod -x c; ./c 2> x1e.out; echo $? > x1.out` → `x1.out: 126`, and `x1e.out:` holds `permission denied` (pin Fude's whole line as it really is);
    - `chmod +x c; ./c one > x2.out` → `x2.out: chello  argc 2 argv[1] one tls 9`;
    - `cp /bin/chello ~/c; chmod +x ~/c; ~/c home > x3.out` → `x3.out: chello  argc 2 argv[1] home tls 9` (a home, not only `/tmp`);
    - `cp /bin/cwait w; chmod +x w; ./w > x4.out & cp /bin/chello w; wait; ./w new > x4n.out` → `x4.out: cwait: one` then `x4.out: cwait: two` (the old program finished from its snapshot after its file was overwritten), then `x4n.out: chello  argc 2 argv[1] new tls 9`. If `cp` over an existing file does not keep its mode, a `chmod +x w` goes before the last start; say which.
    - `echo hello > n; chmod +x n; ./n 2> x5e.out; echo $? > x5.out` (Review Focus 3): assert Fude's real status and line for a file that is no program, and say what they are;
    - `sudo /tmp/c 2> x6e.out; echo $? > x6.out`: refused as before (`privd` runs only programs below `/bin`, `/sys` and `/boot`); assert the real line.
  - xtask host tests: the two that pin `FUDE_BOOTS` (7 entries, `fude-code` last); `fude-code` passes the fude boots' common checks.
- [ ] **Step 2: Run to see them fail.** `cargo test -p sumi-proto -p sumi-ramfs` (do not build); the `tools` host tests.
- [ ] **Step 3: Implement.** `ramfsd` first, then `std`, then the tool and the boot. Record the `std` change in `third_party/rust-std-sumi/SUMI.md`.
- [ ] **Step 4: Run to see them pass.** The host tests; `cargo test -p xtask`; then `caffeinate -i cargo xtask test`. Report `fude-code`'s time and the room line.
- [ ] **Step 5: Invariants and follow-ups.** **F1** (what a file's execute bit means, and that `ramfsd` checks it for `GetSnapshot`, with no root exception), **F2** (a snapshot is the asker's memory, not the owner's quarter), **B15** (`Command`'s order of requests), **J13** (the asker's job pays for a snapshot), **M5** ("a program holds the file it runs" covers a snapshot), **M13** (unchanged; say so). Trust assumptions: `ramfsd` is trusted with the code authority. **A8** and the Open gaps: the `sudo` gap one step down is **reachable from now on** (§8; the owner accepted it until 7.6). Follow-ups: the same sentence at the top of 7.6's list; "code is loaded only from the image (R1)" closed for programs.
- [ ] **Step 6: Commit.** `feat(ramfsd): a file with its execute bit runs from a frozen snapshot`

## Task 6: `sumi-posix`: code from snapshots, modes, three calls

**Kind: hard** (the memory rules musl's linker leans on, opened for files a person wrote).

**Files:**
- Modify: `user-std/sumi-posix/src/{calls.rs,mem.rs,sys.rs,fd.rs}`, `user-std/sumi-posix/tests/{calls.rs,mem.rs}`, `xtask/src/main.rs` (`fude-code`'s library steps), `docs/invariants.md`

**Interfaces:**
- Consumes: Task 5's `GetSnapshot` and `sumi_rt::file::get_snapshot`; `trait Os` (`open(road, path, flags)`, `stat`, `file_object(conn)` for `GetSlice`, `mkdir`, `unlink`, `rename`), `Road`, `Posix { fds, mem, secure, has_sys, .. }`; the host tests' fake `Os`; the `SetMode` directory request; `sumi_sys::quota_create`.
- Produces:
  - `Os::file_snapshot(&mut self, conn: Handle) -> Result<Option<(Handle, u64)>, Errno>`: `GetSnapshot` with a quota of the file's size from the process's own job; `EACCES` when the server refuses, `ENOTSUP` from a server without the request, `None` for an empty file. `Os::set_mode(&mut self, road: Road, dir: &str, name: &str, mode: u16) -> Result<(), Errno>`.
  - **`mmap` of a file: one object per descriptor.** At the first mapping to read or to run, `file_object`; on `ENOTSUP`, `file_snapshot`. With either, every mapping of that descriptor comes from that one object: read-only and executable pages mapped in place, private writable ones copied **out of it** (not read from the file again). With neither (`EACCES` or `ENOTSUP` from both), mappings are copies read from the file as today and `PROT_EXEC` is `EACCES`. The object is kept with the descriptor and closed with it.
  - A marked start (`secure`) is unchanged: code only from a descriptor opened through `sys`; any other is refused **before its server is asked**.
  - Still refused: `PROT_WRITE | PROT_EXEC`, anonymous `PROT_EXEC`, `mprotect` that adds execute.
  - **`open` honours the mode.** `Posix` has a `umask` (`0o022` at start). `open` with `O_CREAT` first creates exclusively; on success it sets `mode & 0o777 & !umask` with `set_mode`; if the file was there (and `O_EXCL` was not asked) it opens it as before and the mode is not touched. `access` is unchanged (decided: `X_OK` does not read the bits in 7.8; nothing here calls it).
  - New calls: `chmod(path, mode)` → `set_mode` with `mode & 0o7777`; `umask(mask)` → sets `mask & 0o777`, returns the old; `readlink(path, ..)` → `EINVAL` for a path that exists, else `ENOENT` (musl's `realpath` then works, and TCC's `#pragma once` with it).
  - `LD_LIBRARY_PATH`, `LD_PRELOAD` and run paths may name `/tmp` and the homes for an unmarked program: nothing to build, it follows.

- [ ] **Step 1: Write the failing tests.**
  - Host (`sumi-posix`, the fake `Os` recording calls): `non_image_file_is_never_executable` becomes three: `snapshot_file_maps_executable_from_it` (a file whose server gives a snapshot: `PROT_READ | PROT_EXEC` maps pages of the snapshot, nothing is read from the file), `refused_snapshot_never_maps_executable` (`EACCES` from `file_snapshot`: `PROT_EXEC` is `EACCES`, and a read-only mapping is a copy), `data_segment_copies_from_the_same_object` (a later `PROT_READ | PROT_WRITE` private mapping of the same descriptor holds the snapshot's bytes even after the fake file's bytes changed). Also: `one_object_per_descriptor` (three mappings, one `file_object` and one `file_snapshot` call; closed with the descriptor); `open_creates_with_mode_and_umask` (`0o777` with the default mask sets `0o755`; after `umask(0o077)`, `0o700`); `open_existing_leaves_the_mode` (no `set_mode` call); `chmod_sets_the_mode`; `umask_returns_the_old`; `readlink_is_einval_or_enoent`. `secure_maps_code_only_from_sys` passes unchanged and gains one assertion: no `file_snapshot` call was recorded. `write_and_execute_refused` unchanged.
  - Boot `fude-code` gains (the image's test library `libgreet.so` and `cgreet` are 7.7's):
    - `cp /sys/lib/second/libgreet.so /tmp/libgreet.so; chmod -x /tmp/libgreet.so; LD_LIBRARY_PATH=/tmp cgreet > y1.out 2> y1e.out` → without the bit the copy does not load: assert what musl does (7.7's `g6` step saw it print an error and go on to the image's library: `y1.out: cgreet: first 5 uid 1002`);
    - `chmod +x /tmp/libgreet.so; LD_LIBRARY_PATH=/tmp cgreet > y2.out` → `y2.out: cgreet: second 5 uid 1002`;
    - `dlopen` of the copy by its path, with the bit and without (a new argument of `cgreet`, `cgreet dlopen-path <file>`, which prints `cgreet: dlopen-path <greet_name()>` or `cgreet: dlopen-path failed`): `y3.out: cgreet: dlopen-path second`, then after `chmod -x`, `y4.out: cgreet: dlopen-path failed`.
- [ ] **Step 2: Run to see them fail.** The `sumi-posix` host tests (do not build).
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to see them pass.** `cargo test --manifest-path user-std/Cargo.toml -p sumi-posix --target-dir target/user-std-host`; `cargo test -p xtask`; then `caffeinate -i cargo xtask test`. `fude-code` must stay well under 80 s; `fude-libs` (whose `g6` and `s9` steps copy a library to `/tmp` **without** the bit) must pass unchanged.
- [ ] **Step 5: Invariants.** **P4** (the new calls and the mode rule), **P9** and **P11** (a C program's executable pages come from the image or from a snapshot; one object per descriptor; a library is loaded from one moment of its file), **M6** (the C side), **A8** (what it locks is unchanged; tested by the new assertion). Follow-ups: R1 closed for libraries too; `fchmod` unanswered; a read-only mapping of a file with the bit costs a whole-file snapshot (78-D17).
- [ ] **Step 6: Commit.** `feat(sumi-posix): libraries load from snapshots; open honours its mode; chmod, umask, readlink`

## Task 7: TCC's source in the repository

**Kind: mechanical.**

**Files:**
- Create: `third_party/tcc/` (upstream's files), `third_party/tcc/SUMI.md`
- Modify: `docs/superpowers/specs/2026-12-06-os-design.md` (one line), `docs/invariants.md`

**Interfaces:**
- Consumes: the local clone `/Users/jeffrey/dev/os/.superpowers/fetched/tinycc` at 79ba990 (`git -C <clone> rev-parse HEAD` must begin `79ba990` and `git -C <clone> status --porcelain` must be empty; if not, stop and report). `third_party/musl/SUMI.md` as the model of such a file.
- Produces:
  - `third_party/tcc/`: `git -C <clone> archive 79ba990 | tar -x -C third_party/tcc`, then removed: `tests/`, `win32/`, `examples/` (ruling 78-D13) **and `.gitignore` and `.github/`** (upstream's `.gitignore` ignores `config*.h`, `*.a` and `*_.h`, which would hide Sumi's own `config.h` from git; neither is source). No file is edited in this task. `COPYING` and `RELICENSING` stay.
  - `third_party/tcc/SUMI.md`: the commit and where it came from; what was left out and why; a section "Configuration" and a section "Patches" (both empty until Task 9, saying so); the licences: the compiler LGPL 2.1; `lib/libtcc1.c` GPL 2+ with a link exception; **`lib/atomic.S` GPL-3.0-or-later with the GCC Runtime Library Exception 3.1, kept in `libtcc1.a`** (the owner: "Sure keep it"); `include/stdatomic.h` Apache-2.0 with the LLVM exception; and the recorded check below.
  - The overall design's line 79 ("its runtime `libtcc1` carries a link exception") names both exceptions.

- [ ] **Step 1: Copy,** as above.
- [ ] **Step 2: The recorded check.** In a scratch folder outside the repository: extract the same archive, then `diff -r -x tests -x win32 -x examples -x .gitignore -x .github -x SUMI.md <scratch> third_party/tcc` prints nothing. The command goes into `SUMI.md` word for word (after Tasks 9 and 11 it prints exactly the patches, and the folder `sumi/`).
- [ ] **Step 3: Check nothing is ignored.** `git status --short third_party/tcc | wc -l` and `git add -n third_party/tcc | wc -l` agree with `find third_party/tcc -type f | wc -l`.
- [ ] **Step 4: Invariants.** New **T8**: TCC is pinned to one commit, built without its own build system, every change is in `SUMI.md`, no `-run` (status **design** for the parts Tasks 9 and 11 build; the check of Step 2 is its test for the source).
- [ ] **Step 5: Commit.** `chore(third_party): TCC mob 79ba990, unpatched`

## Task 8: The layout rules in `sumi-elf`; `elfcheck`

**Kind: mechanical** (a move of tested code with no change in behaviour, one new kind, one small program).

**Files:**
- Create: `crates/sumi-elf/src/layout.rs`, `user-std/elfcheck/{Cargo.toml,src/main.rs}`
- Modify: `crates/sumi-elf/src/lib.rs`, `xtask/src/{pie.rs,c.rs,user.rs}`, `user-std/Cargo.toml`, `docs/invariants.md`

**Interfaces:**
- Consumes: `xtask/src/pie.rs`: `headers`, `interpreter`, `layout_naming(elf, kind, interp)`, the private `Kind::{Static, Dynamic, Linker}`, and their tests; `sumi_elf::parse`.
- Produces:
  - `sumi_elf::layout::Kind { Static, Dynamic, Linker, Fixed }` and `sumi_elf::layout::check(elf: &[u8], kind: Kind, interp: &str) -> Result<(), String>` (`alloc::string::String`; decided: the texts are the tested interface and stay word for word, so no new error type). `headers` and `interpreter` move with it.
  - **`Kind::Fixed`**, what `tcc -static` writes: `ET_EXEC` that `sumi_elf::parse` accepts as a fixed-address file (else `is not a fixed-address file (e_type N, not ET_EXEC)`); names no interpreter; has **no** `PT_DYNAMIC` (`has a dynamic section (PT_DYNAMIC): nothing relocates a fixed-address file`); its first `PT_LOAD` begins at the file's first byte and holds the program headers (the static start reads them at `__ehdr_start`); no two segments share a page, none is writable and executable; it has a `PT_GNU_RELRO` run inside one writable `PT_LOAD`, starting that segment (it may start inside a page, as for `Dynamic`) and ending on a page boundary; it has a `PT_GNU_STACK` header.
  - xtask: `pie::check_layout`, `check_layout_dynamic`, `check_layout_dynamic_naming`, `check_layout_linker`, `check_layout_library` keep their names, signatures and messages and call `sumi_elf::layout::check`; new `pie::check_layout_fixed(elf: &[u8]) -> Result<(), String>`. `check_image`, `IMAGE_CHECKS`, `dynamic_table` and the rest stay in xtask.
  - `elfcheck` (`std`; `bin/elfcheck`, login image only): `elfcheck <dynamic|library|static> <file>` prints `elfcheck: <file>: ok` and returns 0, or `elfcheck: <file>: <the rule's text>` and returns 1; a wrong command line returns 2. `dynamic` is `Kind::Dynamic` with `sumi_abi::INTERP_PATH`, `library` is `Kind::Linker`, `static` is `Kind::Fixed`.

- [ ] **Step 1: Move the tests first.** The layout tests of `pie.rs` (`the_scripts_layout_passes` through `check_layout_linker_wants_a_plain_file_at_zero`, with their file builders) move to `sumi-elf` with their assertions unchanged; the image tests stay.
- [ ] **Step 2: Write the new tests** (`sumi-elf`): `fixed_good_passes`; `fixed_refuses_a_pie`; `fixed_refuses_an_interpreter`; `fixed_refuses_a_dynamic_section`; `fixed_wants_its_headers_loaded`; `fixed_wants_a_page_ended_relro`; `fixed_wants_a_stack_header`; and xtask's `check_layout_fixed_takes_exit_zero` (the one fixed-address test program the tree builds, if its layout has a RELRO run; else a hand-built file, and say which).
- [ ] **Step 3: Run to see them fail.** `cargo test -p sumi-elf` (does not build).
- [ ] **Step 4: Implement.**
- [ ] **Step 5: Run to see them pass.** `cargo test -p sumi-elf -p xtask`; then `caffeinate -i cargo xtask test`: every image check prints the line it printed before (`xtask: image checks: … passed over N files of bin/ (M dynamic)`, N one higher on the login image for `elfcheck`).
- [ ] **Step 6: Invariants.** **M9** (fixed-address files are what tests build *and what `tcc -static` writes*; the rules of `Kind::Fixed`), **B16** (the rules now live in `sumi-elf`; one code for the build and for Sumi).
- [ ] **Step 7: Commit.** `refactor(sumi-elf): the layout rules are shared code; elfcheck runs them on Sumi`

## Task 9: xtask builds TCC, twice; patches 1 to 3

**Kind: hard** (a foreign linker's layout loop; the first sight of musl's headers under TCC).

**Files:**
- Create: `xtask/src/tcc.rs`, `third_party/tcc/sumi/config.h`, `user/c/tcctest/{hello.c,env.c,t.c,forty.c}`
- Modify: `xtask/src/main.rs` (the subcommand, the suite), `third_party/tcc/{tcc.h,tccelf.c}`, `third_party/tcc/SUMI.md`, `docs/invariants.md`

**Interfaces:**
- Consumes: Task 7's tree; Task 8's `pie::{check_layout_dynamic, check_layout_library, dynamic_table}`; `musl::{build, Sysroot { include, crt, libc, libc_so, .. }}`; `c::{C_FLAGS, POSIX_INCLUDE, dynamic_link_command}`; `doctor::{CLANG, C_TARGET}` and its `llvm-ar`; how `musl.rs` writes `libc.a` (`llvm-ar --format=gnu rcs`).
- Produces:
  - `third_party/tcc/sumi/config.h`, hand-written, each line pinned by a host test:
    ```c
    #define CONFIG_TCC_SUMI 1
    #define TCC_VERSION "0.9.28rc"
    #define TCC_TARGET_X86_64 1
    #define CONFIG_TCC_MUSL 1
    #define CONFIG_TCC_PIE 1
    #define CONFIG_TCC_BCHECK 0
    #define CONFIG_TCC_BACKTRACE 0
    #define CONFIG_TCC_SEMLOCK 0
    #define CONFIG_TCC_PREDEFS 0
    #define CONFIG_TCCDIR "/sys/lib/tcc"
    #define CONFIG_TCC_SYSINCLUDEPATHS "{B}/include:{R}/sys/include"
    #define CONFIG_TCC_LIBPATHS "{B}:{R}/sys/lib"
    #define CONFIG_TCC_CRTPREFIX "{R}/sys/lib"
    #define CONFIG_TCC_ELFINTERP "/sys/lib/ld-musl-x86_64.so.1"
    ```
    `{R}` is TCC's own substitution of `CONFIG_SYSROOT`, empty unless defined. Decided: the build for Sumi leaves it empty (the paths of Global Constraints); the Mac build is compiled with `-DCONFIG_SYSROOT="<root>/target/tcc/root"`, a staged copy of what the image holds under `/sys`, because the start files' folder cannot be given on TCC's command line.
  - `xtask::tcc`: `SOURCE = "third_party/tcc"`, `OUT = "target/tcc"`; `LIBTCC1: [&str; 8] = ["libtcc1.c", "stdatomic.c", "builtin.c", "va_list.c", "dsohandle.c", "alloca.S", "alloca-bt.S", "atomic.S"]`; `struct Built { tcc: PathBuf, libtcc1: PathBuf, include: PathBuf, host: PathBuf, host_root: PathBuf }`; `build(root: &Path, sysroot: &Sysroot) -> Result<Built, String>`; `compile_command(root, sysroot, out) -> Command` and `host_compile_command(root, out) -> Command` (so the flags are host-tested); `host(built: &Built) -> Command` (the Mac build with `-B <host_root>/sys/lib/tcc`); `check(root, built) -> Result<String, String>`.
    - For Sumi: `clang --target=x86_64-unknown-linux-musl`, `c::C_FLAGS`, `-DONE_SOURCE=1`, `-I third_party/tcc/sumi -I third_party/tcc`, musl's headers, over `tcc.c` alone; linked as any dynamic C program (`c::dynamic_link_command`) into `target/tcc/tcc`; it must pass `check_layout_dynamic`.
    - `libtcc1.a`: the eight files compiled by the same clang as position-independent code (flags the implementer's), archived with `llvm-ar --format=gnu rcs` (TCC reads an archive only through that index: builder check).
    - For the Mac: the host's clang, `-O2 -DONE_SOURCE=1`, the same `config.h`, `CONFIG_SYSROOT` as above, into `target/tcc/host/tcc`. `target/tcc/root/sys/` is staged from the built files: `lib/{libc.so,crt1.o,crti.o,crtn.o}`, `lib/tcc/{libtcc1.a,include/}`, `include/` (musl's and `sumi-posix`'s).
  - **Patches** (each inside `#ifdef CONFIG_TCC_SUMI` or its `#ifndef`, each a numbered entry in `SUMI.md` with its reason):
    1. **No `-run`** (`tcc.h`): `TCC_IS_NATIVE` is not defined under `CONFIG_TCC_SUMI`. `-run` then gives TCC's own error (`-run is not available in a cross compiler`) and `tccrun.c` compiles to nothing.
    2. **RELRO ends on a page** (`tccelf.c`, `layout_sections`): after the last RELRO section, real padding up to the next page boundary, so the RELRO `PT_LOAD`'s `p_filesz` and `p_memsz` reach the page's end and `PT_GNU_RELRO`'s with them (ruling 78-B3: the segment, not only the header; `pie.rs` wants the run inside one writable `PT_LOAD`).
    3. **`PT_GNU_STACK` always** (`tccelf.c`): written for every program and library, `PF_R | PF_W`, never `PF_X`, whatever the inputs carry; no size (`p_memsz` 0 is "the default", 8 MiB).
  - `cargo xtask tcc`: builds both and runs `tcc::check`; the suite runs the check once, as it runs musl's. `check` asserts:
    - the dynamic names `target/tcc/tcc` leaves undefined (`llvm-nm -D -u`) hold none of `dlopen`, `dlsym`, `mprotect`, `sigaction` (patch 1 on the build that runs on Sumi; the Mac build is never "native", so its refusal of `-run` would show nothing);
    - `hello.c` compiled and linked by the Mac build passes `check_layout_dynamic`, and `t.c` with `-shared` passes `check_layout_library`;
    - `env.c` (it prints `environ[0]` and writes to `stdout`) is `ET_DYN` and `dynamic_table` shows no `R_X86_64_COPY` (ruling 78-D12);
    - `forty.c` (the forty most used headers of musl, one `#include` each, and an empty `main`) compiles with `-c` (risk 1, seen on the Mac before any boot);
    - the Mac build with `-run` fails with TCC's message (cheap, and it pins the text the boot will look for).
  - Test sources: `hello.c` prints `hello from tcc: argc %d argv[1] %s tls %d` (a `static _Thread_local int` set to 9, as `chello`) and returns 0; `t.c` defines `int t_value(void)` returning 42 and a `const` table of one function pointer; `env.c` and `forty.c` as above.

- [ ] **Step 1: Write the failing tests.** Host (`cargo test -p xtask`): `tcc_is_one_unit_with_our_config` (`compile_command`: `-DONE_SOURCE=1`, `-I third_party/tcc/sumi`, the one source `tcc.c`); `host_build_stages_a_root` (`host_compile_command` defines `CONFIG_SYSROOT` ending `target/tcc/root`); `libtcc1_members` (the eight; none of `runmain`, `tcov`, `bt-`, `bcheck`); `config_h_is_as_pinned` (the fourteen lines above, read from the file); `every_patch_is_marked_and_listed` (the count of `CONFIG_TCC_SUMI` regions in `tcc.h` and `tccelf.c` equals the numbered patches in `SUMI.md`).
- [ ] **Step 2: Build unpatched and see the layout checks fail.** With the build wired and no patch applied, `cargo xtask tcc` must fail on `hello.c` with `does not end on a page boundary` or `has no PT_GNU_STACK header`. Put the two messages in the report (they are the proof that patches 2 and 3 are needed).
- [ ] **Step 3: Patch, one at a time,** re-running `cargo xtask tcc` after each.
- [ ] **Step 4: Run to see them pass.** `cargo test -p xtask`; `cargo xtask tcc`; then `caffeinate -i cargo xtask test` (nothing in an image changes yet).
- [ ] **Step 5: `SUMI.md` and invariants.** "Configuration" (the file, and that `configure` never runs), "Patches" 1 to 3, how `libtcc1.a` is built. **T8**: its built parts become **tested** (`cargo xtask tcc`'s checks by name).
- [ ] **Step 6: Commit.** `feat(xtask): TCC built for Sumi and for the Mac; -run off, RELRO page-ended, PT_GNU_STACK always`

## Task 10: TCC in the image; the boots `fude-tcc` and `fude-tcc-libs`

**Kind: hard** (the first compile on Sumi; time and memory under QEMU are unknown until it runs).

**Files:**
- Create: `user/c/tcctest/{uset.c,dl.c,relro.c,bad.c,wait.c}`
- Modify: `xtask/src/{image.rs,user.rs,tcc.rs,main.rs}`, `user-std/stdfs/src/main.rs`, `crates/sumi-config/src/tests.rs` and `xtask/src/main.rs` (`ROOT_FRAMES`, only if needed), `docs/invariants.md`, the follow-ups file

**Interfaces:**
- Consumes: Task 9's `tcc::Built`; Tasks 5 and 6 (programs and libraries from `/tmp`); Task 8's `elfcheck`; `image::{sysimage, CLibrary, c_library, library_files, HEADERS_IN_IMAGE, holds_c_library}`, `sumi_sysimg::Data::SameAs`; `stdfs`' `sys_tree` and `started_c_cost`; `FUDE_BOOTS`.
- Produces:
  - The image, wherever it holds the C library (shipped, login, Doom): `HEADERS_IN_IMAGE` goes (the headers are always in: `include/`, 218 files); `bin/tcc` (mode `0o755`) and `bin/cc` (`Data::SameAs`, one file); `lib/tcc/libtcc1.a`; `lib/tcc/include/` (TCC's ten headers, `tccdefs.h` among them). Login image only: `share/test/tcc/` holding every file of `user/c/tcctest/`. **Not** `libc.a`, `crt1-static.o` or the empty archives (ruling 78-B1: Task 11).
  - `ROOT_FRAMES` (`crates/sumi-config/src/tests.rs`) and `ROOT_FRAMES_FLOOR` (`xtask/src/main.rs`): read the login boot's `root job: … N frames`. Lower both, together, to N rounded down to a thousand **only if** N is under 93 000 (the estimate says about 93 560: no change here).
  - Test sources: `uset.c` (declares `int t_value(void);`, prints `uset: t says %d`); `dl.c` (`dlopen(argv[1])`, `dlsym` of `t_value`, prints `dl: t says %d`, or `dl: cannot load: <dlerror()>` and returns 1); `relro.c` (a `static void (*const table[1])(void)` that `main` stores to through a cast, then prints `relro: stored`); `bad.c` (its third line is a syntax error); `wait.c` (the source of `cwait`).
  - `stdfs`: `sys_tree` checks `/sys/include/stdio.h`, `/sys/include/sumi/interrupt.h`, `/sys/lib/tcc/include/tccdefs.h`, `/sys/lib/tcc/libtcc1.a`, and that `/bin/cc` and `/bin/tcc` stat to one file id. New case **`tcc_cost`**: `tcc -o /tmp/stdfs.h /sys/share/test/tcc/hello.c` started in a job of its own; it must return 0; printed, not asserted: `tcc_cost: N ms, F frames and K kernel bytes at most` (the job's usage, read while it runs as `started_c_cost` reads a started program's), and the handles if the job's report gives them.
  - The boots (`FUDE_BOOTS` 7 → 9; both allow the kill line only around their one crash, as `fude-libs` does).

- [ ] **Step 1: Write the failing tests.**
  - Host (xtask): `the_image_holds_the_compiler` (the paths above in the login and the shipped image; `bin/cc` and `bin/tcc` one stored file; no `lib/libc.a` yet); `the_headers_are_always_in`; `the_test_sources_are_in_the_login_image_only`; the two `FUDE_BOOTS` tests (9 entries).
  - Boot `fude-tcc`:
    - `t1`: `echo 'int main(void){return 7;}' > /tmp/r.c; tcc -o /tmp/r /tmp/r.c; /tmp/r; echo $? > /tmp/t1.out` → `t1.out: 7` (the milestone, with a redirect);
    - `t2`: `ls -l /tmp/r > /tmp/t2.out` → the line holds `rwxr-xr-x` (mode `0o755` with no `chmod`: TCC's `0777` through the `umask`);
    - `t3` (Review Focus 2): `cd /tmp; tcc r.c; ./a.out; echo $? > t3.out` → `t3.out: 7`;
    - `t4`: `tcc -o h /sys/share/test/tcc/hello.c; ./h one > t4.out; echo $? > t4s.out` → `t4.out: hello from tcc: argc 2 argv[1] one tls 9`, `t4s.out: 0`;
    - `t5`: `cc -c -o f.o /sys/share/test/tcc/forty.c; echo $? > t5.out` → `t5.out: 0` (forty headers; the name `cc`);
    - `t6` (Review Focus 1): `tcc -o b /sys/share/test/tcc/bad.c 2> t6e.out; echo $? > t6.out; ls b; echo $? > t6l.out` → `t6.out: 1`; `t6e.out:` holds `bad.c:3: error:`; `t6l.out:` at least 1;
    - `t7`: `chmod -x h; ./h 2> t7e.out; echo $? > t7.out` → `t7.out: 126`; `chmod +x h; ./h two > t8.out` → `t8.out: hello from tcc: argc 2 argv[1] two tls 9`;
    - `t9`: `tcc -o w /sys/share/test/tcc/wait.c; ./w > t9.out & cp h w; wait; ./w three > t9n.out` → `t9.out: cwait: one`, `t9.out: cwait: two`, then `t9n.out: hello from tcc: argc 2 argv[1] three tls 9`;
    - `t10`: `tcc -o k /sys/share/test/tcc/relro.c; ./k > t10.out` → the kernel's kill line for `k` (`killed by #PF page fault at 0x`) inside the allowed window, and no `t10.out: relro: stored` (RELRO: in a dynamic program the table has relative relocations);
    - `t11`: `elfcheck dynamic /tmp/h > t11.out` → `t11.out: elfcheck: /tmp/h: ok`;
    - `t12`: `tcc -run /tmp/r.c 2> t12e.out; echo $? > t12.out` → `t12e.out:` holds `-run is not available in a cross compiler`; `t12.out: 1`;
    - `t13`: `echo $FUDE_SESSION_KIB > t13.out` before `t4` and after it (measured: what the session is charged around a compile).
  - Boot `fude-tcc-libs`:
    - `l1`: `cd /tmp; tcc -shared -o libt.so /sys/share/test/tcc/t.c; echo $? > l1.out` → `l1.out: 0`;
    - `l2`: `tcc -o u /sys/share/test/tcc/uset.c -L/tmp -lt; LD_LIBRARY_PATH=/tmp ./u > l2.out` → `l2.out: uset: t says 42`;
    - `l3`: `./u 2> l3e.out; echo $? > l3.out` → without the variable the library is not found: musl's line and its status, as they really are (so `l2` proves something);
    - `l4`: `tcc -o ur /sys/share/test/tcc/uset.c -L/tmp -lt -Wl,-rpath,/tmp; ./ur > l4.out` → `l4.out: uset: t says 42`;
    - `l5`: `tcc -o d /sys/share/test/tcc/dl.c; ./d /tmp/libt.so > l5.out` → `l5.out: dl: t says 42`;
    - `l6`: `chmod -x libt.so; ./ur 2> l6e.out; echo $? > l6.out` → musl's line for a library it may not map (as 7.7's `GREET_NO_IMAGE` pins such a line) and its status; `./d /tmp/libt.so > l6d.out` → `l6d.out: dl: cannot load:`;
    - `l7`: `chmod +x libt.so; ./ur > l7.out` → `l7.out: uset: t says 42`;
    - `l8`: `elfcheck library /tmp/libt.so > l8.out` → `l8.out: elfcheck: /tmp/libt.so: ok`.
  - Boot (login): `stdfs  sys_tree passed`, `stdfs  tcc_cost passed`.
- [ ] **Step 2: Run to see them fail.** `cargo test -p xtask` (the image tests fail).
- [ ] **Step 3: Implement** the image first, then one boot at a time. A step group that is long to type may be a script in `share/test/tcc/` run with `fude <file>`; each still writes its own `*.out`.
- [ ] **Step 4: Run to see them pass.** `cargo test -p xtask`; `cargo xtask tcc`; then `caffeinate -i cargo xtask test`. Report: each new boot's time (over 80 s: split it, do not trim steps); the login boot's `root job` and room lines; `tcc_cost`'s line; the image's size by part (`tcc`, `libtcc1.a`, TCC's headers, musl's headers). If a compile dies at the session's cap, at the kernel-byte cap or at 4096 handles (risk 7), report the numbers; do not raise a cap on your own.
- [ ] **Step 5: Invariants and follow-ups.** **B16** and **T8** (what the image holds of the compiler; the checks run on TCC's output on Sumi), **M6** (`t10`). Follow-ups: close "the headers are not in the image" with what they cost now (a page of image is one page); the measurements.
- [ ] **Step 6: Commit.** `feat: tcc and the C headers in the image; C is compiled and run on Sumi`

## Task 11: Static output

**Kind: hard** (TCC's linker meets clang's and rustc's objects for the first time; the phase's risk).

**Files:**
- Create: `third_party/musl/sumi/crt1-static.ld`, `user/c/tcctest/{a.c,b.c,ab.c,m.c}`
- Modify: `third_party/tcc/{libtcc.c,tccelf.c}`, `third_party/tcc/SUMI.md`, `xtask/src/{tcc.rs,c.rs,image.rs,main.rs}`, `crates/sumi-config/src/tests.rs`, `docs/invariants.md`, the follow-ups file

**Interfaces:**
- Consumes: Task 9's two builds and `tcc::check`; Task 8's `pie::check_layout_fixed`; `c::build_rust_lib(root, toolchain, "sumi-posix", Link::Static)` (the library clang's static C programs link; its `_start` relocates nothing in a fixed-address file, protects the RELRO run, builds the vector and calls musl's `__libc_start_main`; it takes `__ehdr_start` and `_DYNAMIC` as weak); `Sysroot.libc` (`libc.a`).
- Produces:
  - **Patches 4 to 6** (marked and listed as the first three):
    4. **`-static` writes a fixed-address file** (`libtcc.c`, `tcc_set_output_type`): with `CONFIG_TCC_PIE`, the `ET_DYN` mark is not added when `static_link` is set.
    5. **`-static` links Sumi's start file** (`tccelf.c`, where `crt1.o` is added): `crt1-static.o` in place of `crt1.o` when `static_link` is set.
    6. **`__ehdr_start`** (`tccelf.c`, beside `_etext`, `_edata`, `_end`): defined by the linker as the address of the file's first byte in memory.
  - **`crt1-static.o`**: `sumi-posix`'s static library prelinked into one relocatable object. Starting point (the design leaves the how to the builder): `rust-lld -flavor gnu -r --gc-sections -e _start -u __sumi_syscall --strip-debug --discard-all -T third_party/musl/sumi/crt1-static.ld` over `libsumi_posix.a`, the script merging `.text.*` into `.text`, `.rodata.*`, `.data.rel.ro.*`, `.data.*`, `.bss.*` likewise, and `.init_array.*` into `.init_array`. `tcc::static_start(root, toolchain) -> Result<PathBuf, String>`.
  - The image gains `lib/crt1-static.o`, `lib/libc.a` and the eight empty archives (each an archive with no member, written by `llvm-ar --format=gnu rcs`), wherever it holds the C library. `target/tcc/root` gains the same.
  - `ROOT_FRAMES` and `ROOT_FRAMES_FLOOR` re-measured and lowered **together** to the login boot's N rounded down to a thousand (ruling 78-B1; the estimate is about 92 700, so 92 000).
  - `tcc::check` gains the static checks below; the boot **`fude-tcc-static`** (`FUDE_BOOTS` 9 → 10; one kill allowed).

- [ ] **Step 1: On the Mac build alone, see risk 8** (ruling 78-B2; no boot, nothing in an image). With patches 1 to 3 only: `tcc -static` on `hello.c`, against a staged `libc.a`. Report what comes out: the design reads that it is `ET_DYN` laid out from address 0 with no dynamic section (a file nothing could relocate). If the reading is wrong, stop and report before patching.
- [ ] **Step 2: Write the failing checks** (in `tcc::check`, run by `cargo xtask tcc`): a static `hello.c` links; it is `ET_EXEC`; it passes `check_layout_fixed`; `llvm-readelf -s` shows `__ehdr_start` at the first `PT_LOAD`'s address; it names no interpreter; `a.c` and `b.c` compiled with `-c`, archived with `tcc -ar rcs libab.a`, and `ab.c` linked `-static -L. -lab`; `m.c` (it calls `sqrt` on a value read from `argv`) links `-static -lm` and, dynamic, `-lm` (the empty archive is found and nothing is missing). Host tests: `the_empty_archives_are_archives` (each is the 8-byte archive magic and nothing else); `static_start_is_one_object` (`ET_REL`; defines `_start`; has one `.text` and no `.text.` section; no debug section); `every_patch_is_marked_and_listed` now counts six.
- [ ] **Step 3: Patch, build the start file, link.** The snags to expect (ruling 78-B6; all under risk 2), each to be seen before it is solved, and said in the report:
  - two strong definitions of one name (`compiler_builtins` inside `crt1-static.o` against a member of `libtcc1.a` pulled in for another name): if the Rust ones are weak there is nothing to do; else make them local in the prelink. Never rename a symbol of musl's;
  - `.init_array.NNNNN` sections outside `__init_array_start`/`_end`: the script's merge;
  - a strip that drops section symbols relocations use: `--discard-all` keeps them; check the link, not the flag;
  - a section per function from `libc.a`: harmless, leave it.
  If TCC cannot link the object after these, **stop and report**: static slips to a follow-up (risk 2's fall-back) and the task ends with patches 4 to 6 unshipped; do not write a seventh patch without the controller.
- [ ] **Step 4: The image, the constants, the boot.** `fude-tcc-static`:
  - `s1`: `cd /tmp; tcc -static -o hs /sys/share/test/tcc/hello.c; ./hs one > s1.out; echo $? > s1s.out` → `s1.out: hello from tcc: argc 2 argv[1] one tls 9` (the thread-local lies in TCC's RELRO run: it must still read 9 after the run is protected), `s1s.out: 0`;
  - `s2`: `wc -c < hs > s2.out` (measured: the size of a static hello; the design expects several hundred KiB);
  - `s3`: `tcc -c -o a.o /sys/share/test/tcc/a.c; tcc -c -o b.o /sys/share/test/tcc/b.c; tcc -ar rcs libab.a a.o b.o; tcc -static -o ab /sys/share/test/tcc/ab.c -L/tmp -lab; ./ab > s3.out` → `s3.out: ab: 3`;
  - `s4`: `tcc -static -o ms /sys/share/test/tcc/m.c -lm; ./ms 16 > s4.out` → `s4.out: m: 4`; `tcc -o md /sys/share/test/tcc/m.c -lm; ./md 16 > s4d.out` → `s4d.out: m: 4`;
  - `s5`: `tcc -static -o ks /sys/share/test/tcc/relro.c; ./ks > s5.out` → the kernel's kill line for `ks`, no `s5.out: relro: stored`. This shows **read-only data**, not the RELRO run (ruling 78-B4: in a static link the table needs no run-time relocation); the step's comment says so;
  - `s6`: `elfcheck static /tmp/hs > s6.out` → `s6.out: elfcheck: /tmp/hs: ok`.
  Host (xtask): `the_image_holds_the_static_set`; the two `FUDE_BOOTS` tests (10 entries).
- [ ] **Step 5: Run to see them pass.** `cargo test -p xtask -p sumi-config`; `cargo xtask tcc`; then `caffeinate -i cargo xtask test`. Report the boot's time, `s2`'s number, the new `ROOT_FRAMES`, the login boot's room line.
- [ ] **Step 6: `SUMI.md`, invariants, follow-ups.** `SUMI.md`: patches 4 to 6; how the start file is made. **M9** (what `tcc -static` writes; no random base for its code and data), **T8** (six patches). Follow-ups and Open gaps: **a static TCC program's library `.data.rel.ro` is not protected** (§5.8, §8: TCC files those sections as plain data; the RELRO run it does make is protected); the static program holds all of `sumi-posix`; close "the static link set on Sumi".
- [ ] **Step 7: Commit.** `feat(tcc): -static writes a fixed-address program that starts on Sumi`

## Task 12: Close

**Kind: mechanical** (documents and measurements), with three full runs.

**Files:**
- Modify: `docs/invariants.md`, `docs/superpowers/plans/2026-12-06-sumi-foundations-followups.md`

- [ ] **Step 1: Invariants.** The "As of:" line; every entry Tasks 1 to 11 added or amended read once more against the code (each self-contained, each naming functions and tests that exist): H2, M5, M6, M9, M12, M13, M14, M15, J13, B2, B3, B15, B16, F1, F2, P4, P9, P11, A8, T8, the trust assumptions, the Open gaps (§7 is the list to tick off).
- [ ] **Step 2: Follow-ups.** New section **"Phase 7.8: TCC, and code a user wrote"** before "Phase 16":
  - what stayed open: the `sudo` gap now reachable (also the first line of 7.6's list); no cache or sharing of snapshots (every start costs its file again); the `.data.rel.ro` gap of static TCC programs; static programs' fixed code address; `fchmod`; `access(X_OK)`; `-g` untested; a second library's code measured as one set of frames in two processes; a floor for the Doom boot; the stat pair across a restart of `sysfsd`; Task 4's gap if it was cut; every Minor finding the reviews left;
  - the measurements (§6), each with the boot or command that gave it: the room before and after Task 1; the image by part; the final `ROOT_FRAMES`; what `tcc hello.c` takes (`tcc_cost`, `t13`); the size of a dynamic and a static hello; what a started `/tmp` program costs its starter (`tmp_start`); every boot's time;
  - "What phase 7.8 built", one line a task;
  - every 7.7 entry this phase closed is struck through with the task that closed it.
- [ ] **Step 3: The rulings.** The report lists every ruling made while building (the controller keeps the rulings file, outside the worktree).
- [ ] **Step 4: Three full runs.** `caffeinate -i cargo xtask test`, three times in a row, all green, no boot over 80 s; the times of the third in the follow-ups.
- [ ] **Step 5: Commit.** `docs: phase 7.8 closed (invariants, follow-ups, measurements)`

---

## Spec coverage

| Spec | Task |
|---|---|
| §5.1 the modules in place, frozen from birth | 1 |
| §5.2 frozen state | 1 (internal), 3 (the call) |
| §5.2 `vmo_freeze`, the code authority, the grant; `SYS_VM_PROTECT`'s doc (78-B10) | 3 |
| §5.3 `GetSnapshot`, `ramfsd`, the execute bit, who pays, `chmod` | 5 |
| §5.4 `Command`'s order of requests | 5 |
| §5.4 `sumi-posix`: `mmap`, `open`'s mode, `chmod`, `umask`, `readlink` | 6 |
| §5.4 the boot `fude-code`; `cwait` (78-B9) | 5 (programs), 6 (libraries) |
| §5.5 `spawn` asks `EXECUTE` | 4 |
| §5.6 source, licences, `SUMI.md` | 7 |
| §5.6 the two builds, `config.h`, `libtcc1.a`, patches 1–3 (78-B3) | 9 |
| §5.6 patches 4–6 | 11 |
| §5.7 paths | 9 (`config.h`) |
| §5.7 what the image holds | 10, and 11 for the static set (78-B1) |
| §5.8 the static start, the Mac-first order (78-B2), the snags (78-B6), read-only data (78-B4) | 11 |
| §5.9 the two kernel tests; the stat pair (78-B5) | 2 |
| §5.9 risk 6 of 7.7 ruled out and pinned (78-D12) | 9 (`env.c`) |
| §5.9 the layout rules shared; `elfcheck` | 8 |
| §6 boots `fude-tcc`, `fude-tcc-libs` (78-B7), `FUDE_BOOTS` (78-B8) | 10 |
| §6 boot `fude-tcc-static` | 11 |
| §6 measurements | 1, 5, 10, 11 (taken), 12 (written) |
| §7 invariants | every task's invariants step; 12 reads them all |
| §8 the `sudo` gap recorded as reachable | 5, 12 |
| §9 done-when | 12 (item 2 is the owner's to try on `cargo xtask run`) |
| `ROOT_FRAMES` and its floor (78-B1) | 10 if needed, 11 at the latest |

## Notes for the controller

**Which model.**

| Task | Tier | Why |
|---|---|---|
| 1 modules in place | Fable | frame ownership in the kernel; a wrong drop frees boot memory |
| 2 the two kernel tests | Fable | failure-path kernel tests; a finding must be judged, not patched around |
| 3 `vmo_freeze` | Fable | the W^X rule's one new door; a race test |
| 4 `spawn` asks `EXECUTE` | Fable | every start in the system; wide |
| 5 snapshots | Fable | the security boundary of the phase lands here |
| 6 `sumi-posix` | Fable | musl's linker against new memory rules; the marked start must not move |
| 7 TCC's source | Sonnet | a copy, a check, a document |
| 8 layout rules, `elfcheck` | Sonnet | a move with tests that must not change |
| 9 xtask builds TCC | Fable | patch 2 sits in TCC's layout loop; first contact with musl's headers |
| 10 TCC in the image | Fable | the first compile on Sumi; time and caps unknown |
| 11 static output | Fable | the phase's risk; has a stop-and-report exit |
| 12 close | Sonnet | documents; three runs |

**Merging to main.**

- **Alone, in order:** 1, 2 (2 may also go first), 3. After Task 3 nothing can call `vmo_freeze`: no configuration grants the authority and only `init` holds it.
- **4 may merge alone** (it only refuses more).
- **5 and 6 merge together, and not before 4.** User code first runs when Task 5 lands. Its two rules (the execute bit, the snapshot) are both in Task 5, and Task 6 makes them whole for libraries ("programs and libraries alike" is the owner's decision; `fude-code` is born in 5 and finished in 6). Without Task 4 on main, a program a person wrote could hand the kernel any readable object through a raw `spawn` call, with no bit and no snapshot. If Task 4 is cut, cut it **before** 5 and 6 merge and put the reworded gap (§5.5) into `docs/invariants.md` in the same merge.
- **7, 8, 9 alone**, in any order after 3 (9 after 7 and 8). None changes an image.
- **10 alone, after 5, 6, 8 and 9.** It puts a compiler into the shipped image; the bit and the snapshot rule are on main by then.
- **11 alone** (or not at all: its fall-back is that static slips), **then 12.**

**Assumptions I could not verify (nothing was built or run for this plan):**

1. **Fude's behaviour in four places**: its status and line for a start refused with `PermissionDenied` (the design says 126); for a file with the bit that is no program (`x5`); `&` followed by `wait` on one line (`x4`, `t9`); `~` in a command's path (`x3`). Each step says "assert what is true and say which".
2. **`cp` over an existing file** writes in place and keeps the mode (`x4`, `t9`); and `ls -l` prints a mode as `rwxr-xr-x` (`t2`).
3. **The login boot's room line** will most likely read `4096 KiB or more` after Task 1 (`probe_room` stops at 4 MiB). Whether the boot's step parses that form was not read.
4. **A clang-built `tcc` needs no compiler-rt name.** A dynamic C program links against `libc.so` only, which exports musl's list and no `__udivti3` and its kin. If the link leaves one undefined: find which and why first; the fix is TCC's own `lib/libtcc1.c` compiled in beside `tcc.o`, not a new export of `libc.so`.
5. **`rust-lld -r` with a `SECTIONS` script, `--gc-sections` and `-e`** produces one object with merged sections. The fall-back is the same link without `--gc-sections` (a larger start file).
6. **TCC takes an 8-byte archive with no member** for `-lm` (read: `tcc_load_archive` returns 0 at the end of the file).
7. **The job report gives `tcc_cost` what it prints** (frames and kernel bytes while a job runs; perhaps not handles).
8. **musl's headers under TCC** (risk 1): first seen in Task 9's `forty.c`, on the Mac.
9. **TCC's speed under QEMU** (risk 3): first seen in Task 10. The two compiler boots hold about fourteen and six compiles; if one compile costs many seconds, the boots are split again, never trimmed.
10. **musl's `realpath`** takes `EINVAL` from `readlink` as "not a link" (the designer's reading).
11. **Limine's modules** start on a page boundary and own their last page (boot.rs says so; Task 1 asserts the first and relies on the second for the tail it zeroes, which xtask's padding makes empty).

**Where the spec, the brief and the code disagree, and what the plan does:**

1. **The test commands.** The tree has `cargo xtask ktest <name>` (not `cargo xtask test --ktest`) and no command for one boot alone; `cargo xtask test --boots` runs every boot without the kernel tests. The plan uses what exists. A `--boot <name>` option would save minutes per task in Tasks 5, 6, 10 and 11; it is not in this plan.
2. **Upstream's `.gitignore`** ignores `config*.h`, `*.a` and `*_.h`. Kept, it would hide `third_party/tcc/sumi/config.h` from git. Task 7 leaves it and `.github/` out, beside the three folders the design names, and says so in `SUMI.md`.
3. **The Mac build cannot be pointed at the start files** by an option (the folder is compiled in). So `config.h` writes the three path lists with TCC's `{R}`, empty on Sumi and a staged root on the Mac; and there is a subcommand `cargo xtask tcc`, as there is `cargo xtask musl`.
4. **"`-run` is refused", tested with the Mac build, would show nothing** about patch 1: the Mac build is never native. Task 9 checks the names the Sumi binary imports instead, and the boot (`t12`) checks the message on Sumi.
5. **§5.5 says the supervisors and `Command` change nothing; the builder check says the loader shares on rights alone.** To keep what a service costs, the three starters of `/boot` copies pass a duplicate without `MAP` (one line each). `sysfsd`'s `GetVmo` copies stay unfrozen (it holds no authority; nothing starts from them).
6. **`ramfsd`'s grant line** is added in Task 5, with its use, not in Task 3: so Task 3 can merge alone with no service holding the authority.
7. **The `sudo` gap** is written down as reachable in Task 5, when it becomes so, not only at the close.
8. **`chmod`** goes wherever the tools go (every image), though the design lists it with the files of the session images.
9. **Left to the builder in §12, decided here** because other tasks depend on them: a second `vmo_freeze` is `Invalid`; `access(X_OK)` does not read the bits; the layout rules keep their `String` errors; `elfcheck` is its own program; the rules of `Kind::Fixed`; the stat pair gets a line in the follow-ups and no `stdfs` step; the boots extend `FUDE_BOOTS`.
10. **Steps the design does not list**, from Review Focus and from "a step that would pass without it proves nothing": `t3`, `t5` under the name `cc`, `t6`, `x3`, `x5`, `x6`, `l3`, `s4`, and `stdfs`' `tmp_start` and `tcc_cost`.

**Risks** (the design's §11 stands; what the plan adds):

1. **Task 11 can end without static.** Its Step 3 has an exit. Everything before it is whole without it; the follow-ups then say static is owed.
2. **Task 5 is where a mistake costs most.** A wrong check there runs a file that should not run, or leaks `ramfsd`'s heap into a snapshot's last page. Give its review the strongest model too, and read `tmp_snapshot_rules` against §5.3 line by line.
3. **Task 1's numbers are the phase's budget.** If the usage does not fall by about 4 058 frames on the login boot, stop before Task 10: the headers alone do not fit otherwise.
4. **Four more boots** in every full run. With three jobs the suite grows by about a minute and a half; the Close's three runs by four or five.
5. **`fude-libs` after Task 6.** Its steps `g6` and `s9` rest on "a copy in `/tmp` is never code". They still pass only because `cp` leaves the copy without the bit (or the step does not set it). If `cp` keeps the image file's `0o755`, those two steps now load the copy: then they get a `chmod -x`, and the report says so.
6. **The first hostile ring-3 code.** From Task 5 on, any system call can be made with any arguments by a program a person wrote. The kernel's tests attack it from ring 3 already; a finding here is a kernel bug to fix first, not a reason to fence the feature.
