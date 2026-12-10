# Sumi Phase 7.7 (shared libraries and the system image) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** C programs on Sumi link against one shared `libc.so` whose code pages every process shares, loaded by musl's own run-time linker from a read-only system image served as `/sys` and `/bin`; RELRO is enforced for every program; `LD_LIBRARY_PATH` and `LD_PRELOAD` work, and are without effect for a program started through a broker.

**Architecture:**
- **Task 1:** the system image as a file (Sumi's own format, host-tested), built by `cargo xtask` and loaded as a second boot module; the kernel makes it one memory object and gives `init` the first real `EXECUTE` handle; memory-object slices.
- **Task 2:** mappings by page range (map, replace, unmap) and the call that lowers protection; the three runtimes protect their RELRO.
- **Task 3:** `sysfsd` serves the image as `/sys` and `/bin`; the file protocol gains "the object behind this file" (`GET_SLICE`) and stat's file id and service id.
- **Task 4:** Fude, the tools and the session test programs move from `/boot/bin` to `/sys/bin` (the wide rename).
- **Task 5:** the kernel's loader shares read-only and executable segments of an `EXECUTE` object, takes a run-time linker as a second object and enters it with two registers; `std`'s `Command` fetches slices and the interpreter.
- **Task 6:** `libc.so` (musl `-fPIC`, its `ldso/dynlink.c`, `sumi-posix` inside), Sumi's `_dlstart`, the start files, T5 restated; `chello` runs dynamic.
- **Task 7:** `sumi-posix` grows file `mmap`, real `mprotect`, `pread`, `poll`, `/dev/null`; a program with its own library, `dlopen`, `LD_LIBRARY_PATH`, `LD_PRELOAD`.
- **Task 8:** the broker's three locks: `privd` strips `LD_*`, marks the start, supplies `/sys`.
- **Task 9:** C is dynamic unless it says static; the build checks; Doom stays static.
- **Task 10** closes the phase.

**Tech Stack:** Rust (kernel, `sumi-rt`, the `std` toolchain of plan 7b at `nightly-2026-12-01`), `rust-lld` (`-shared`, `-pie`, `-z pack-relative-relocs`, `--dynamic-list`), musl 1.2.6 with clang (unchanged sources; `ldso/dynlink.c` and `crt/` now built too), `llvm-objdump` and `llvm-readelf` from the installed LLVM tools.

**Spec:** `docs/superpowers/specs/2026-12-10-sumi-phase7_7-shared-libraries-design.md` (§4.1 image and `/bin`, §4.2 kernel, §4.3 `libc.so` and `sumi-posix`, §4.4 who starts a dynamic program, §4.5 the `LD_*` rules, §5 tests, §6 done-when, §9 rulings R1–R4). Every [proposed] mark there stands as a ruling. Phase 7.5b must be merged (it is: `478a5e4`). Read `docs/superpowers/plans/2026-12-06-sumi-foundations-followups.md` section "Phase 7.5b" before Task 2 (the RELRO item and L3).

## Global Constraints

All Global Constraints of plans 7a–7e, 7.5 and 7.5b apply. In addition:

- **Vendored trees.** No musl source is edited outside `third_party/musl/sumi/` and `arch/x86_64/syscall_arch.h`. Every change to other vendored trees (`third_party/brush`, `crossterm`, `reedline`, `rust-std-sumi`) is written down in that tree's `SUMI.md`.
- **Authority.** Never a uid-0 gate: authority is handles and narrow capabilities.
- **The kernel** resolves no path and parses only ELF and the ramdisk's tar. It does not read the path in `PT_INTERP` and does not know the image's format.
- **W^X.** Memory is never writable and executable, and never becomes executable after being writable. `EXECUTE` exists only on the image object and its slices (and the ktest hook `grant_execute`); an object with `EXECUTE` has no `WRITE` handle and never had one. Protection only goes down.
- **Offline.** Nothing is downloaded or installed: everything builds offline from what is in the tree and the installed toolchains.
- **Runs.** Implementers never run `cargo xtask build` or `run`, never push or merge; one full `cargo xtask test` per change, with `caffeinate -i`, never two xtask runs at once. New or changed concurrency ktests are run with `--repeat 20` first.
- **Private files.** `conf/accounts.local` and `conf/doom.local` are never read, printed or copied by an agent (xtask itself may read `doom.local`).
- **Commits** end with the co-author trailer of the model that wrote them.
- **Fixed names and numbers** (decided here; each is used verbatim in every task):
  - System calls: `SYS_VMO_SLICE = 73`, `SYS_VMO_MAP_RANGE = 74`, `SYS_VM_UNMAP = 75`, `SYS_VM_PROTECT = 76`. Map flag `MAP_REPLACE = 4` (beside `MAP_WRITE = 1`, `MAP_EXEC = 2`).
  - Paths: the interpreter is `/sys/lib/ld-musl-x86_64.so.1` (`sumi_abi::INTERP_PATH`); the path file `/sys/etc/ld-musl-x86_64.path` holds the one line `/sys/lib`; programs live in `/sys/bin`, seen as `/bin`; `PATH=/bin`.
  - Boot module: `boot/sumi.sysimg`; bootstrap handle name `sysimage`; grant word `system_image`; service `sysfsd` at `/boot/bin/sysfsd`.
  - File protocol: `GET_SLICE = 0x16`. Start-up message version `3`, `FLAG_SECURE = 1`. Bootstrap handle `sys` (the broker's `/sys` connection). Start exit code `EXIT_RELRO = 104`.
  - Messages (kernel `kwarn`, tag `user`, and `Command`'s error with the same text after `<program>: `): **`<name>: needs a run-time linker, and none was given`**; **`<name>: its run-time linker is not a position-independent file without a linker of its own`**; **`<name>: its headers are not in a loaded segment; a run-time linker could not read them`**. `Command` alone: **`<program>: its run-time linker is <path>; Sumi has only /sys/lib/ld-musl-x86_64.so.1`**.
- **Boots.** Each fude boot stays under 100 s. The session tests of this phase go in a new boot, `fude-libs`, on the login image. A boot step matches only the intended line under the right tag (`checker` lines as `name.out: text`).
- **Rule for the rename (Task 4 on):** a program named by a `program =` line of any `.conf`, or started by path from a service or a services-boot test program, stays in `/boot/bin`; every other program of an image lives in `/sys/bin`.

## Review Focus

Five failure modes the tasks' main tests would not catch by themselves; each has its test in the task named.

1. **A segment shared wrongly.** A read-only segment with `memsz > filesz`, or whose file offset and address are not congruent modulo the page size, must be copied, never mapped from the object (a process would read another file's bytes as its zeroes, or code at the wrong offset). Task 5: ktest `share_only_whole_file_pages`.
2. **A range call racing another core.** `vm_unmap`, `vm_protect` or a replacing `vmo_map_range` while another thread of the process reads or writes the range: after the call returns no core may still use the old translation. Task 2: ktests `range_unmap_races_access` and `protect_races_write`, `--repeat 20`.
3. **One library taken for two, or two for one.** musl tells files apart by `st_dev`/`st_ino`. `/bin/x` and `/sys/bin/x` (and the image's two names of `libc.so`) must give one pair; two different files, and files of two services, never the same pair. Task 3: host test `ids_follow_the_data`; Task 7: boot step `g3.out` (`dlopen` by two paths gives one handle).
4. **A fixed mapping that clobbers.** `mmap(MAP_FIXED)` outside a range the program reserved, or `vmo_map_range(MAP_REPLACE)` over pages the loader made (the program's own segments, `libc.so`), must fail with nothing changed. Task 2: ktest `replace_never_takes_loaded_pages`; Task 7: host test `fixed_only_inside_a_reservation`.
5. **The broker's locks leaking.** A variable such as `LD_AUDIT` or an empty `LD_PRELOAD=` passing `privd`; a marked start that still opens `/sys/lib/...` or `/bin/...` through the asker's view; a marked start without a `sys` handle that falls back to the asker's view. Task 8: host tests `strips_every_ld_variable`, `secure_opens_the_image_through_sys`, `secure_without_sys_fails_closed`.

---

## Task 1: The image file, its boot module, and slices

**Kind: hard** (kernel memory objects; the first real `EXECUTE` handle).

**Files:**
- Create: `crates/sumi-sysimg/{Cargo.toml,src/lib.rs}` (`no_std`; the writer behind feature `alloc`); `user/testprogs/src/bin/slice_rules.rs`
- Modify: `Cargo.toml` (workspace member), `crates/sumi-abi/src/lib.rs`, `kernel/src/object/memory.rs`, `kernel/src/mm/vmm.rs`, `kernel/src/user/{mod.rs,syscalls/mod.rs,syscalls/memory.rs}`, `kernel/src/main.rs`, `user/sumi-sys/src/lib.rs`, `user/init/src/main.rs`, `xtask/src/{image.rs,main.rs}`, `crates/sumi-config/src/tests.rs`, `docs/invariants.md`

**Interfaces:**
- Consumes: `MemoryObject` (`Kind::{Paged, OnTouch, Physical, Framebuffer}`, `Uses`), `user::initrd()` (the ramdisk module copied into an object charged to the root job, `INITRD_RIGHTS`), `xtask::image::{ramdisk, limine_conf, Image}`.
- Produces:
  - **The image format** (`sumi_sysimg`), little-endian. Header, 32 bytes: magic `b"SUMISYS1"`, `version: u32 = 1`, `entries: u32`, `table_len: u64` (header + entry table + names, in bytes), `total_len: u64` (the whole image; a multiple of 4096). Entry, 32 bytes: `name_off: u32` (from the image's start), `name_len: u16`, `kind: u16` (`1` file, `2` directory), `offset: u64`, `len: u64`, `mode: u16`, six zero bytes. Names follow the table. A name is the full path without a leading slash (`bin/fude`); entries are sorted bytewise, strictly ascending, so a directory stands before what is in it; the root is implicit; every other directory has its own entry. A file's bytes start on a page boundary at or after `table_len` rounded up, and are padded with zeros to the next boundary; an empty file has `offset = 0`. Limits: `ENTRIES_MAX = 4096`, `NAME_MAX = 255`, `IMAGE_MAX = 256 MiB`. Decided: two entries may name the same bytes (the same `offset` and `len` as an earlier file), so that `lib/libc.so` and `lib/ld-musl-x86_64.so.1` are one file; reason: musl must see one file, and the megabyte is not stored twice.
  - `sumi_sysimg::Image::parse(table: &[u8]) -> Result<Image<'_>, Bad>` (reads only `table_len` bytes; `Header::parse(&[u8; 32])` first, so a reader can map just the table), `Image::entries() -> impl Iterator<Item = Entry<'_>>`, `Entry { path: &str, kind, offset, len, mode }`, `Entry::file_id() -> u64` (a non-empty file: `offset / 4096 + 1`; a directory or empty file: `1 << 63 | index + 1`), and with `alloc`: `write(files: &[Source]) -> Result<Vec<u8>, Bad>` with `Source { path: String, mode: u16, data: Data }` and `Data::{Bytes(Vec<u8>), SameAs(usize)}` (`SameAs(i)` names the bytes of `files[i]`); it sorts, adds missing directories with mode `0o755`, stores each `Bytes` once, and its output always passes `parse`.
  - `parse` refuses, each with its own `Bad` variant: a short header; a wrong magic; a version other than 1; `entries > ENTRIES_MAX`; `table_len` below `32 + 32 * entries`, above `total_len`, or above the bytes given; `total_len` not a multiple of 4096 or above `IMAGE_MAX`; a name outside the names region; an empty name, one over `NAME_MAX`, not UTF-8, with a NUL, a leading or trailing `/`, an empty part, `.` or `..`; names not strictly ascending (so no duplicate); an entry whose parent directory is missing or is a file; a kind other than 1 or 2; a directory with a non-zero `offset` or `len`; non-zero reserved bytes; mode bits above `0o7777`; a file offset not page-aligned, below the table's end rounded up, or with `offset + len` rounded up past `total_len`; a file that overlaps an earlier one without being the same `(offset, len)`.
  - `SYS_VMO_SLICE = 73`: `vmo_slice(h, offset, len) -> handle`: a new memory object that is the pages `offset..offset + len` of `h`'s object. It shares the parent's frames, keeps the parent alive, and can never be written, mapped writable or pinned. The new handle's rights are `h`'s rights `& (READ | MAP | EXECUTE | DUPLICATE | TRANSFER)`. Needs `DUPLICATE` on `h` (`AccessDenied` without). `Invalid`: `offset` or `len` not a multiple of 4096, `len == 0`, the range outside the object, or an object that is fill-on-touch, physical or the framebuffer. `NoMemory`: the record does not fit the caller's job's kernel bytes. A slice of a slice is a slice of the root object (decided: flattened, so depth is always 1). `sumi_sys::vmo_slice(h: Handle, offset: u64, len: u64) -> Result<Handle, Error>`.
  - In the kernel: `Kind::Slice { parent: Arc<MemoryObject>, first_page: usize, pages: usize }`; mapping counts (`Uses`) are the root's, so the W^X rule sees a slice's executable mapping and the parent's writable one as mappings of one object. `vmo_read` on a slice reads the range; `vmo_write`, `writer()`, `pin()` are `Invalid`.
  - The module: the kernel takes the boot module whose path ends `/sumi.sysimg`, copies it into one `MemoryObject` charged to the **root job** (as the ramdisk; the module's own memory stays too, so the image costs its size twice), and gives `init` the bootstrap handle **`sysimage`** with `SYSIMAGE_RIGHTS = READ | MAP | EXECUTE | DUPLICATE | TRANSFER`. Decided: a missing image module is a boot panic, as a missing ramdisk is (B2's twin); reason: no login can work without it.
  - `init` reads the header through `vmo_read` and logs under its tag **`system image: <n> KiB, <m> entries`**, or `system image: unusable (<Bad>)` and goes on (the services that need it will fail visibly).
  - xtask: `image::sysimage(ramdisk: Ramdisk, …) -> Vec<u8>` built with `sumi_sysimg::write`; in this task it holds the directory `bin` and the made file `etc/image` (`sumi system image 1\n`). `SYSIMG = "boot/sumi.sysimg"`; `limine_conf` gets a second `module_path: boot():/boot/sumi.sysimg`; `Image { kernel, initrd, sysimg }`. Every ramdisk kind gets an image.
  - `crates/sumi-config/src/tests.rs`: `ROOT_FRAMES` is re-measured (the login boot's `root job: 56 MiB kernel heap, N frames` line) and lowered to the measured number rounded down to a thousand. If `reserves_fit` or `consoles_fit_the_memory` then fail, stop and report; do not shrink a reserve on your own.

- [ ] **Step 1: Write the failing tests.**
  - Host (`crates/sumi-sysimg`): `round_trip` (write three files and two directories, parse, every entry's path, kind, mode and bytes come back; padding between files is zero); `refuses_each_malformed_table` (one case per `Bad` variant above, each made by patching a good image; the test asserts the exact variant); `aliases_share_bytes` (two names of one source have equal `offset` and `file_id`, the image holds the bytes once); `ids_differ_between_files`.
  - ktests: `slice_rights_never_grow` (a slice of a handle without `EXECUTE` has none; none has `WRITE`; no `DUPLICATE` on the parent is `AccessDenied`); `slice_reads_its_range_only` (`vmo_read` past the slice is `Invalid`; bytes equal the parent's at the offset); `slice_never_written` (`vmo_write`, a `MAP_WRITE` map and a pin are refused); `slice_of_slice_is_flat`; `slice_outlives_parent_handle` (the parent's last handle closed, the slice still reads the bytes; after the slice's last handle and mapping go, the root job's frame count is back); `slice_bad_ranges` (unaligned, empty, past the end, of a fill-on-touch object: `Invalid`); `slice_charges_its_record` (a job with no kernel bytes left gets `NoMemory`, nothing leaked); `sysimage_handle_rights` (init's `sysimage` handle has exactly `SYSIMAGE_RIGHTS`); `wx_counts_through_slices` (parent mapped writable in a test process: an executable map of its slice is refused, and the other way round).
  - User rules: `slice_rules` (testprogs; the user-side view of the same refusals, error codes asserted) run by its ktest.
  - xtask host tests: `limine_conf_names_both_modules`; `every_ramdisk_has_an_image`.
  - Boot: the normal boot check gains `Expect(init, "system image: ")`, and forbids `system image: unusable`.
- [ ] **Step 2: Run to see them fail.** `cargo test -p sumi-sysimg` (does not build); `cargo xtask ktest slice_rights_never_grow` (FAIL: unknown system call 73).
- [ ] **Step 3: Implement** the crate, the kernel's `Kind::Slice`, the system call, the module and handle, `init`'s line, xtask's image and module, `ROOT_FRAMES`.
- [ ] **Step 4: Run to see them pass.** `cargo test -p sumi-sysimg -p sumi-abi -p sumi-config`; each ktest by name; then `caffeinate -i cargo xtask test`.
- [ ] **Step 5: Invariants.** New entries (next free numbers in group M): slices (rights never grow, never written, parent kept alive, flat; tests above). Amend **M5** (`EXECUTE` now exists on the image object and its slices, never with `WRITE`; `sysimage_handle_rights`, `wx_counts_through_slices`), **B2** (two modules; both must be there), **J13** if it lists what the root job pays for (the image's copy).
- [ ] **Step 6: Commit.** `feat(kernel): memory-object slices and the system image module`

## Task 2: Mappings by page range, lowering protection, RELRO in the three runtimes

**Kind: hard** (kernel address spaces, TLB shootdown, W^X).

**Files:**
- Create: `user/testprogs/src/bin/{range_rules.rs,range_race.rs,relro_write.rs}`
- Modify: `crates/sumi-abi/src/lib.rs`, `kernel/src/mm/vmm.rs`, `kernel/src/object/memory.rs`, `kernel/src/user/syscalls/{mod.rs,memory.rs}`, `user/sumi-sys/src/lib.rs`, `crates/sumi-elf/src/{lib.rs,reloc.rs}`, `user/sumi-rt/src/{lib.rs,vm.rs}` (its start code), `third_party/rust-std-sumi/files/std/src/sys/pal/sumi/` (start code) and `SUMI.md`, `user-std/sumi-posix/src/{start.rs,mem.rs,calls.rs}`, `third_party/musl/sumi/c.ld`, `xtask/src/pie.rs`, `user-std/stacktest/src/main.rs`, `xtask/src/main.rs`, `docs/invariants.md`, the follow-ups file

**Interfaces:**
- Consumes: `AddressSpace { mappings: LinkedList<Mapping> }`, `Mapping { start, object, main_stack }` (one record covers a whole object), the loader's own pages (`map_new`, no record), `sumi_elf::reloc::relocate`, `EXIT_BAD_RELOCATION = 103`, `sumi_rt::vm::{Ranges, map_anywhere, unmap}`.
- Produces:
  - `Mapping { start, object, first_page, pages, access, main_stack }`: a record covers a page range of an object and has one access (`R`, `RW` or `RX`). A record can be split; each part keeps the object alive and counts in its `Uses` by its own access.
  - `SYS_VMO_MAP_RANGE = 74`: `vmo_map_range(h, addr, offset, len, flags) -> 0`: maps the object's pages `offset..offset + len` at `addr`. Rights as `vmo_map` (`MAP` and `READ`; `WRITE` for `MAP_WRITE`; `EXECUTE` for `MAP_EXEC`); the object-wide W^X rule as `vmo_map`. `MAP_REPLACE`: pages of *object mappings* already in the range are unmapped first, in the same hold of the address-space lock (no other thread sees a hole); without it a range with any mapped page is `Invalid`. `Invalid` also: `addr`, `offset` or `len` unaligned, `len == 0`, the range outside user space or outside the object, `MAP_WRITE | MAP_EXEC`, unknown flag bits, a fill-on-touch object unless the range is the whole object (decided: fill-on-touch mappings are never split, so M8's fill and give-back logic stays as it is), a range that touches a page the loader made (with or without `MAP_REPLACE`) or part of a fill-on-touch mapping. `NoMemory`: page tables or records the job cannot pay; nothing changed.
  - `SYS_VM_UNMAP = 75`: `vm_unmap(addr, len) -> 0`: removes the range's pages from every object mapping, splitting records. Pages of the range that are not mapped are no error. `Invalid` (nothing changed): unaligned, empty, outside user space, a page the loader made, part of a fill-on-touch mapping (the whole of one is fine). `NoMemory`: a split needs a record the job cannot pay. Frames go back when the object's last mapping and handle go (so an eager anonymous object unmapped in part still holds its frames; see the follow-up in Step 5).
  - `SYS_VM_PROTECT = 76`: `vm_protect(addr, len) -> 0`: every page of the range loses write, for good. Execute is not changed (an executable page is already not writable). `Invalid` with nothing changed unless: aligned, not empty, in user space, every page mapped (a loader page or an object mapping), no page in a fill-on-touch mapping. Records are split; a record made read-only stops counting as a writable mapping of its object. There is no call that adds a right to a mapped page: "a page that was writable is never made executable" holds because `EXECUTE` exists only on objects that never had `WRITE`.
  - All three shoot down the TLB on every core the process runs on before they return.
  - `sumi_sys::{vmo_map_range(h, addr, offset, len, flags), vm_unmap(addr, len), vm_protect(addr, len)} -> Result<(), Error>`. `sumi_rt::vm::{reserve(size) -> Option<u64>, release(addr, size), unmap_range(addr, size)}` (`reserve` takes addresses from the zone and maps nothing).
  - `sumi_elf::reloc::relro_pages(ehdr: *const u8) -> Option<(usize, usize)>`: the whole pages inside the file's `PT_GNU_RELRO` run, as addresses; `sumi_elf::reloc::EXIT_RELRO: i32 = 104`. Each runtime's start, after `relocate`: `vm_protect` on that range; a failure ends the program with 104.
  - Layout: every program's RELRO run starts and ends on a page boundary. `rust-lld`'s default layout does that; where a linker script lays the file out (`third_party/musl/sumi/c.ld`, and any script under `user/`), align after the last RELRO section. `xtask::pie::check_layout` now also refuses a file whose `PT_GNU_RELRO` does not start its writable segment or does not end on a page boundary, and a file without one.
  - `sumi-posix`'s partial `munmap` now calls `vm_unmap` and gives the addresses back to `sumi_rt::vm` (today it only marks pages free).

- [ ] **Step 1: Write the failing tests.**
  - ktests: `map_range_places_pages` (three pages of a six-page object at a chosen address read the right bytes; the pages before and after stay unmapped); `map_range_refusals` (each `Invalid` case; no right, `AccessDenied`); `replace_swaps_pages` (a range of one object's mapping replaced by another's: old bytes gone, neighbours intact, the first object's frames freed when its last page goes); `replace_never_takes_loaded_pages` (Review Focus 4: a range over the test program's own text, with `MAP_REPLACE`: `Invalid`, the program still runs); `unmap_middle_splits` (the middle third unmapped: a touch there faults, both ends still read; `vm_unmap` of an already unmapped range is 0); `unmap_refusals`; `protect_only_down` (after `vm_protect` a write faults and kills, a read works; there is no way back: a `MAP_WRITE` replace of an object mapping page is a new mapping and allowed, of a loader page refused); `protect_keeps_execute`; `protected_record_stops_counting` (an object's only writable mapping made read-only: its count of writable mappings is 0 again, and it still cannot be mapped executable, because its handle has no `EXECUTE`); `shared_page_never_writable` (a slice of the image mapped in two processes: neither can map it `MAP_WRITE`, `vm_protect` on it is 0 and changes nothing); `range_unmap_races_access` and `protect_races_write` (Review Focus 2, `range_race`: one thread loops reading or writing a page while another unmaps or protects it on another core; after the call returns the next access faults, never succeeds; `--repeat 20`); `on_touch_never_split` (range map, unmap and protect inside a fill-on-touch object or the main stack: `Invalid`); `relro_write_is_killed` (`relro_write`, a `no_std` program, writes into its own RELRO after start: `user relro_write: killed by #PF page fault at 0x`); `relro_protect_failure_exits_104` if it can be provoked without a hook, else leave it to the host test.
  - Host: `sumi-elf` `relro_pages_whole_pages_only`, `relro_pages_none_without_the_header`; `sumi-posix` `partial_munmap_unmaps` (fake `Space` records an `unmap_range` call; a later `mmap` may get the addresses again); xtask `check_layout_wants_page_aligned_relro`.
  - Boot (`fude-start`, which already allows kills): `stacktest relro` (a `std` program writes through a raw pointer into a `static` that holds a function pointer): the kernel's kill line for `stacktest` (`killed by #PF page fault at 0x`, matched as that boot matches its other kill) inside the boot's window that allows a kill, and `echo $? > /tmp/rr.out` after it with the code a killed program gives there. The C program's RELRO kill is in Task 7's boot (static C is covered here by `check_layout` and the ktest).
- [ ] **Step 2: Run to see them fail.** `cargo xtask ktest map_range_places_pages` (FAIL: unknown system call 74); `cargo test -p sumi-elf` (does not build).
- [ ] **Step 3: Implement** the records and the three calls, the wrappers, `relro_pages`, the three runtimes' protect, the layout check, `munmap`. Record the `std` change in `third_party/rust-std-sumi/SUMI.md`.
- [ ] **Step 4: Run to see them pass.** Each ktest by name; the two races with `--repeat 20`; `cargo test -p sumi-elf -p sumi-abi`; `cargo test --manifest-path user-std/Cargo.toml -p sumi-posix --target-dir target/user-std-host`; then `caffeinate -i cargo xtask test`.
- [ ] **Step 5: Invariants and follow-ups.** New M entries: mappings by range (what may be replaced or unmapped; loader pages and fill-on-touch never); protection only goes down. Amend **M6**: RELRO is enforced in every runtime (the "documented gap" text goes; tests `relro_write_is_killed`, the `fude-start` step, `check_layout`). Follow-ups: close "RELRO is not enforced (M6)"; amend **L3** to what is true now (a partial `munmap` frees the addresses and the mapping; the frames of an eager object go with its last page) and say what would close it (fill-on-touch anonymous `mmap` with `vm_give_back`, which changes out-of-memory from `ENOMEM` to a kill at touch: the owner's call).
- [ ] **Step 6: Commit.** `feat(kernel): mappings by page range and vm_protect; RELRO enforced`

## Task 3: `sysfsd`, `GET_SLICE`, file ids, `/sys` and `/bin` in the views

**Kind: hard** (a new service and two protocol changes; no kernel work).

**Files:**
- Create: `user/sysfsd/{Cargo.toml,src/main.rs}`
- Modify: `Cargo.toml`, `crates/sumi-proto/src/file.rs`, `crates/sumi-bootfs/src/lib.rs`, `crates/sumi-ramfs/src/lib.rs` and `user-std/ramfsd/src/main.rs` (ids), every other server that builds a `StatReply` (the compiler names them), `user/init/src/main.rs`, `user/sumi-rt/src/file.rs`, `crates/sumi-config/src/{lib.rs,tests.rs}`, `user/supervisor` only if grants pass through it (they do not: `init`'s direct children only), `user/conf/services.conf`, `user/testconf/login.conf`, `user-std/logind/src/session.rs`, `fude/src/narrow.rs`, `user-std/sumi-posix/src/calls.rs` (`kstat`), `user-std/stdfs/src/main.rs`, `xtask/src/{user.rs,main.rs}`, `docs/invariants.md`

**Interfaces:**
- Consumes: Task 1's `sumi_sysimg`, `sysimage` handle, `vmo_slice`; Task 2's `vmo_map_range`; `sumi_bootfs::{Tree, Response, status_reply, get_vmo_reply}`; `sumi_rt::serve::{Handler, OpenRequest, Reply, Server}`; `ramfsd`'s two published nodes (`publish = tmp:/tmp home:/home`, `roots`).
- Produces:
  - `file::GET_SLICE: u32 = 0x16`: an empty request with no handle; the reply is `GetSliceReply { size: u64 }` (the file's length in bytes) and one handle to the object behind the file: a slice, page-rounded, with `READ | MAP | EXECUTE | DUPLICATE | TRANSFER`. An empty file answers `size 0` and no handle. A server that does not share (init's `/boot`, `ramfsd`) answers `UNSUPPORTED`; a directory `BAD_MESSAGE` as `GET_VMO` does today. `sumi_rt::file::get_slice(conn, deadline_ns) -> Result<(Option<Handle>, u64), Status>`.
  - `StatReply` gains `file_id: u64` and `service_id: u64` after `mtime_ns` (`LEN = HEADER_LEN + 46`; decode takes exactly the new length: every program of an image is built together). Two opens give the same pair exactly when they reach the same file. `service_id`: a non-zero random number each server draws once at start (`random_get`); reason: no registry to keep. `file_id`: `sysfsd` `Entry::file_id()`; `/boot` the node's index + 1; `ramfsd` its `Ino`. `sumi-posix`'s `kstat` puts them in `st_dev` and `st_ino`.
  - `sysfsd`: decided: it reuses `sumi_bootfs::Tree` through a second constructor, `Tree::from_files(impl Iterator<Item = (&str, Kind, u16, &[u8], u64 /*file id*/)>)`, and `Tree::request` answers `GET_SLICE` with a new `Response::Slice { header, node }` only for a tree made so (reason: one host-tested read-only tree and one behaviour for `/boot` and `/sys`). It takes `sysimage` from its bootstrap, maps the first page (`vmo_map_range`), reads the header, maps the whole image read-only, parses the table, and serves `sys` (the root) and `bin` (the tree's `bin`) as `ramfsd` serves its two nodes. `GET_SLICE` is `vmo_slice(image, entry.offset, round_up(entry.len))`; `GET_VMO` is answered as `init` does (a copy charged to the quota: the code moves to `sumi_rt::file::answer_get_vmo`, used by both). Every open that would write is refused. It logs `serving <m> entries, <n> KiB`. Exit codes: 1 no `sysimage` handle; 2 the image does not parse (logged with the `Bad` variant); 3 no port or server.
  - sumi-config: `Grant::SystemImage`, word `system_image`, `init`'s direct children only; `init` keeps `sysimage` and gives each such child a duplicate (with `SYSIMAGE_RIGHTS`) named `sysimage`, at every start.
  - Config, in `user/conf/services.conf` and `user/testconf/login.conf`, before `ramfsd` (ruling H2: a view keeps only what exists when it is derived):
    ```
    [service sysfsd]
    parent = init
    program = /boot/bin/sysfsd
    restart = always
    grants = system_image
    ns = /boot
    publish = sys:/sys bin:/bin
    limits = frames:512 max_priority:16 reserve_frames:128 reserve_kernel_bytes:512K
    ```
    Its job may hold: the image handle (read, map, execute; no write), its own heap, and `/boot` (which every service's view has); no authority handle, no `/dev`, no `/svc`. `user/testconf/services.conf` and `consoles.conf` get no `sysfsd` (decided: no program of those boots lives in the image; their images still exist and `init` logs them).
  - Views: `logind`'s line gains `/sys /bin` in `ns` (both configs) and its session `KEEP` gains `/sys` and `/bin`; Fude's `ALWAYS_KEPT` becomes `["/boot", "/sys", "/bin", "/svc/accounts"]`. `privd`'s `ns` gains `/sys /bin` in Task 4.
  - The shared pages cost `sysfsd` nothing: the image is the root job's. `reserves_fit` and `consoles_fit_the_memory` must pass with the new node.

- [ ] **Step 1: Write the failing tests.**
  - Host: `sumi-proto` `stat_reply_round_trips_ids`, `get_slice_reply_round_trips`; `sumi-bootfs` `tree_from_files_serves_like_the_archive` (the same reads, listings and refusals for both constructors), `get_slice_only_for_a_sharing_tree` (`UNSUPPORTED` on an archive tree), `ids_follow_the_data` (Review Focus 3: two names of one file stat to one `file_id`; `bin/x` reached through the `bin` node and through the root too; two files differ; a directory and an empty file differ from every file); `sumi-config` `system_image_only_for_inits_children`, and the fit tests with the new node; `fude` `only_always_keeps_sys_and_bin`; `logind` `session_keeps_sys_and_bin`.
  - Boot (login): `stdfs` (run in `test`'s session; `checker` logs its lines as `stdfs  …`) gains four cases, each `Expect(checker, "stdfs  <case> passed")` before the existing `stdfs  all passed`: `sys_tree` (reads `/sys/etc/image`: `sumi system image 1`; `/bin` and `/sys/bin` list the same names), `sys_read_only` (creating `/sys/x` and `/bin/x` fails), `sys_ids` (two opens of `/sys/etc/image` stat to one pair with a non-zero service id; `/sys/etc` differs; a file of `/tmp` has another service id; it needs `std`'s metadata to carry the two ids, or the raw protocol through `std::os::sumi` handles as `sessiontest`'s protocol cases do), `sys_slice` (`GET_SLICE` on `/sys/etc/image`: 20 bytes, an object of one page; mapped read-only it reads the text; a `MAP_WRITE` map and a `vmo_write` are refused; `GET_SLICE` on `/boot/etc/console.conf` is `UNSUPPORTED`). `Expect(sysfsd, "serving ")` in the normal and login boots.
- [ ] **Step 2: Run to see them fail.** `cargo test -p sumi-proto -p sumi-bootfs -p sumi-config` (do not build).
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to see them pass.** The host tests above; `cd fude && cargo +1.98 test --offline`; the `user-std` host tests; then `caffeinate -i cargo xtask test`.
- [ ] **Step 5: Invariants.** New N entry: `/sys` and `/bin` are `sysfsd`'s read-only nodes over the image; a file's object is a slice without `WRITE`; `GET_VMO` still copies. New P or N entry: stat's ids (same pair, same file). Amend **N2**/**N8** where they list what a session's view and a narrowed view keep.
- [ ] **Step 6: Commit.** `feat(sysfsd): the system image as /sys and /bin; GET_SLICE and stat ids`

## Task 4: Fude, the tools and the session test programs move to `/sys/bin`

**Kind: mechanical** (about 375 mentions of `/boot/bin`; the rule is in Global Constraints).

**Files:**
- Modify: `xtask/src/{user.rs,image.rs,accounts.rs,doom.rs,completions.rs,pie.rs,main.rs}`, `user-std/logind/src/{dialogue.rs,session.rs}`, `user-std/privd/src/{lib.rs,program.rs,tests.rs}`, `user/conf/services.conf`, `user/testconf/{login.conf,accounts}`, `conf/doom.local.example`, `fude/src/` (completions path, six mentions), `user/c/hello/hello.c` only where a path moved, the test programs' own mentions, `third_party/brush/SUMI.md`, `docs/` (invariants, names, the specs' current-state paragraphs are left alone; only living documents change), boot scripts in `xtask/src/main.rs`

**Interfaces:**
- Consumes: Task 3's `/sys` and `/bin`; `xtask::user::{PROGRAMS, Program { initrd: Option<(&str, In)> }, bin_names}`.
- Produces:
  - `Program.place: Option<(Where, &str, In)>` with `Where::{Boot, Sys}`: `Boot` files go in the ramdisk as today, `Sys` files in the image at the same relative path (`bin/fude` → `/sys/bin/fude`). By the rule: the services, drivers, `init`, `supervisor`, `nsd`, `cores`, `devdemo`, the `echo` service, `checker`, `verifytest`, every `In::Services` and `In::Consoles` test program stay `Boot`; Fude, the tools, `chello`, `cterm`, `cstack`, `sessiontest`, `ttytest`, `stdfs`, `stacktest`, `bigstack`, `filler`, `fakelogin`, `fakebox` become `Sys` unless a `.conf` names them (check each with `grep -rn "bin/<name>" user/conf user/testconf`).
  - `PATH=/bin` (`logind` `dialogue.rs`); the login shell is `/bin/fude` (`xtask/src/accounts.rs` `ROOT_SHELL`), the test accounts' shells `/bin/sessiontest` and `/bin/fude`.
  - `privd::program_path`: a bare name is `/bin/<name>`; a path must be below `/bin/`, `/sys/` or `/boot/` with no `..`, `.` or empty part. `privd::SHELLS = ["/bin/fude"]`. `privd`'s `ns` gains `/sys /bin` in both configs.
  - Fude's completions and Doom's WAD move to `/sys/share/…` (the same relative paths under `share/`).
  - `pie::every_image_program_is_pie` checks `bin/` of the ramdisk and of the image.
  - sumi-config's rule "`program` lies below `/boot`" stays: services are never in the image.

- [ ] **Step 1: Write the failing tests.**
  - Host: xtask `no_session_program_in_the_ramdisk` (every `Sys` program is absent from every ramdisk and present in the image; every program a `.conf` names is `Boot`), the existing `every_tool_is_a_program_in_every_ramdisk` and `fude_is_in_the_ramdisks_people_log_in_to` restated for the image; `privd` `program_path_takes_bin_sys_and_boot` (`ls` → `/bin/ls`; `/sys/bin/ls`, `/boot/bin/devctl` kept; `/tmp/x`, `/bin/../x`, `/admin/x` refused) and `shell_is_bin_fude`; `logind` `path_is_bin`.
  - Boots: every step that types or expects a `/boot/bin/…` path of a moved program is changed first; the login boot expects the shell `/bin/fude`; the `fude` boot gains `Type("echo $PATH > /tmp/path.out\n")`, `Expect(checker, "path.out: /bin")` and `Type("ls /boot/bin/fude; echo $? > /tmp/nb.out\n")`, `ExpectAtLeast(checker, "nb.out: ", 1)`.
- [ ] **Step 2: Run to see them fail.** `cargo test -p xtask`; the `user-std` host tests.
- [ ] **Step 3: Implement** the table, then the rename, one crate at a time; `grep -rn "/boot/bin" --include=*.rs --include=*.conf --include=*.c . | grep -v third_party/` must then show only programs that stayed.
- [ ] **Step 4: Run to see them pass.** `cargo test`; the `user-std` host tests; `cd fude && cargo +1.98 test --offline`; `cargo xtask fude-check`; then `caffeinate -i cargo xtask test`. Programs are still fetched by `GET_VMO` (a copy) until Task 5.
- [ ] **Step 5: Invariants.** Amend every entry that names `/boot/bin/fude`, `PATH` or `privd`'s program rule (A5, A6, P-entries); spec §6 item 3 ("no program in the images lives in `/boot` except the services and their helpers") becomes an entry with `no_session_program_in_the_ramdisk` as its test.
- [ ] **Step 6: Commit.** `refactor: Fude, the tools and the session test programs live in /sys/bin`

## Task 5: The loader shares, takes a run-time linker, and `std` fetches both

**Kind: hard** (the kernel's loader; the start of every program changes shape).

**Files:**
- Create: `user/testprogs/src/bin/interp_stub.rs` (the program with a `PT_INTERP` is made in the ktest, as `interp_refused_with_message` does today: an embedded test program whose `PT_PHDR` header is patched into `PT_INTERP`)
- Modify: `crates/sumi-abi/src/lib.rs` (`SpawnArgs`, `layout`, `INTERP_PATH`), `crates/sumi-elf/src/lib.rs`, `kernel/src/user/{loader.rs,process.rs,mod.rs,syscalls/process.rs}`, `kernel/src/sched/mod.rs`, `user/sumi-sys/src/lib.rs`, every caller of `sumi_sys::spawn` (the compiler names them: `sumi-rt`'s supervise code, `init`, the test programs, `std`), `third_party/rust-std-sumi/files/std/src/sys/pal/sumi/{process.rs,ns.rs}` and `SUMI.md`, `xtask/src/main.rs`, `docs/invariants.md`

**Interfaces:**
- Consumes: Task 1's slices and `SYSIMAGE_RIGHTS`; Task 2's mapping records with a page range and an access; Task 3's `GET_SLICE`; `loader::load(job, elf) -> Loaded { space, entry, base, stack_top }`, `random_pair()`, `process::prepare`, `sched::new_user_thread(process, rip, rsp, arg, priority)`, `UserEntry { rip, rsp, arg }`; `sumi_elf::{parse_headers, ElfImage, ElfError::NeedsInterpreter}`; `layout::{IMAGE_BASE, RANDOM_PAGES, random_start}`.
- Produces:
  - `SpawnArgs` gains a last field **`interp_vmo: u64`** (0: none; a handle needs `READ`), 96 → 104 bytes; `SpawnArgs::from_bytes` reads it. `sumi_sys::spawn(job, elf, interp: Option<Handle>, handles, names, name, identity, startup)`. On error every handle stays with the caller, as today.
  - `sumi_elf`: `ElfImage` gains `interp: bool` (a `PT_INTERP` is no longer `parse_headers`' error) and `headers_vaddr: Option<u64>` (the address of the `PT_LOAD` with file offset 0 that holds the whole program header table); `pub fn interp_range(head: &[u8]) -> Result<Option<(u64, u64)>, ElfError>` (file offset and length of the `PT_INTERP` string, at most 256 bytes, for `std`); `ElfError::NeedsInterpreter`'s text is the first message of Global Constraints.
  - The loader: `load(job, elf, interp)`. Rules: a file with `PT_INTERP` and no second object is refused (first message); a second object with a file that has no `PT_INTERP` is ignored (decided: `Command` passes one only when the headers ask); the linker must be `ET_DYN` without `PT_INTERP` of its own (second message); a program with a linker whose headers are not in a loaded segment is refused (third message). Both files pass every check of today. Three random numbers now: the program's base, the stack top, the linker's base in a new zone **`layout::INTERP_BASE = 0x0000_0400_0000_0000`** (4 TiB; `random_start(INTERP_BASE, r)`, the same 28 bits; `INTERP_SPAN_MAX = 1 << 30`), added to `zones_do_not_overlap`.
  - Sharing: when the handle of an object given to `spawn` (program or linker) carries `EXECUTE` and `MAP`, every segment that is not writable, has `filesz == memsz` and `file_offset % 4096 == vaddr % 4096` is mapped from the object's pages (an `R` or `RX` record; the first and last page show the file's neighbouring bytes, as on Linux); every other segment is copied into fresh frames as today. An object without `EXECUTE` is copied whole. Shared pages are charged to nobody but the image's owner (the root job); the child's job pays page tables and its copied pages.
  - Entry: `new_user_thread` takes `args: [u64; 3]` (`rdi`, `rsi`, `rdx`). `rdi` is what it is today. With a linker the first thread enters the **linker's** entry with **`rsi` = the address of the program's ELF header in memory** (its base + `headers_vaddr`) and **`rdx` = the program's entry address**. Without one, `rsi = rdx = 0`. Decided: the header's address rather than `AT_PHDR`'s three values, so the linker's start reads `e_phoff`, `e_phentsize`, `e_phnum` itself and an `ET_EXEC` program works the same way (7.8's compiler may make them). The kernel builds no auxiliary vector.
  - `std`'s `Command::spawn`: fetches the program with `GET_SLICE`, falling back to `GET_VMO` on `UNSUPPORTED` (`/boot`); reads `interp_range`; a path other than `sumi_abi::INTERP_PATH` is the fourth message; else it opens that path through its own view, takes its slice (`GET_SLICE` only, no fallback) and passes it as `interp`. Supervisors and `init` (`sumi-rt`) pass `None`: a dynamic service gets the first message in the log.

- [ ] **Step 1: Write the failing tests.**
  - Host: `sumi-abi` `spawn_args_layout` (104 bytes, `interp_vmo` at 96), `zones_do_not_overlap` with the new zone; `sumi-elf` `interp_is_a_field_not_an_error`, `interp_range_finds_the_string` (and refuses one past the file or over 256 bytes), `headers_vaddr_only_when_loaded`.
  - ktests: `missing_linker_refused_with_message` (replaces `interp_refused_with_message`: the log line, and `spawn` returns `Invalid` as today); `linker_must_be_plain_pie` (a linker that is `ET_EXEC` or has `PT_INTERP`: second message); `linker_gets_header_and_entry` (`interp_stub` checks `\x7fELF` at `rsi`, that `rdx` lies inside the program's image, logs both, then jumps to `rdx`; the patched program then runs and exits with its own code: the test sees that code and the stub's line); `two_bases_differ` (twenty starts: the program's and the linker's bases are in their zones and never equal; the linker's differs between starts); `no_linker_registers_are_zero`; `executable_object_is_shared` (a program started from an `EXECUTE` slice: the job's frame count after the start is lower than the same program from a copy by at least its text's pages; two processes of it read the same physical frame for a text page); `share_only_whole_file_pages` (Review Focus 1: a hand-made file with a read-only segment of `memsz > filesz`, and one whose offset is not congruent: both run and read zeroes or the right bytes, and both were copied: frame count as for a copy); `shared_text_never_writable` (the started process cannot `vmo_map_range` over its shared text and `vm_protect` on it changes nothing); `copied_without_execute` (the same file from a plain object: no shared frame).
  - Boot (login): `stdfs` case `sys_start` (`Command::new("/bin/id")` runs and prints the session's uid; `Command::new("id")` finds it through `PATH`): `Expect(checker, "stdfs  sys_start passed")`. The `fude` boots run every tool from the image as before, now from slices. The fourth message's boot test is Task 9's (it needs a C file naming another linker).
- [ ] **Step 2: Run to see them fail.** `cargo test -p sumi-abi -p sumi-elf` (do not build); `cargo xtask ktest linker_gets_header_and_entry` (FAIL).
- [ ] **Step 3: Implement.** Record the `std` changes in `third_party/rust-std-sumi/SUMI.md`.
- [ ] **Step 4: Run to see them pass.** The host tests; each ktest by name; then `caffeinate -i cargo xtask test`. Read the login boot's room line: `uid 1001 is out of room; the heap can grow <n>` must stay at or above 2048 (sharing should raise it).
- [ ] **Step 5: Invariants.** Amend **M9** (three random places; the linker's zone), **B1** (what the first thread gets: the two registers, no vector from the kernel), **J13** (shared pages are the image owner's), **M5** (a shared segment is `R` or `RX` and never writable; tests above). New entry: `spawn`'s second object and the three refusals.
- [ ] **Step 6: Commit.** `feat(kernel): the loader shares image segments and enters a run-time linker`

## Task 6: `libc.so`, its start-up, the start files; `chello` runs dynamic

**Kind: hard** (the run-time linker's first stage, replaced by Sumi's).

**Files:**
- Create: `user-std/sumi-posix/src/dlstart.rs` (feature `dso`), `user/c/hello` is built twice (no new source)
- Modify: `user-std/sumi-posix/{Cargo.toml,src/lib.rs,src/start.rs}`, `xtask/src/{musl.rs,c.rs,user.rs,image.rs,pie.rs,main.rs}`, `docs/invariants.md`

**Interfaces:**
- Consumes: Task 5's entry registers and `std`'s interpreter fetch; `sumi-posix`'s `start()` (`Vector::build(args, env, random, headers)`, `sys::install`, `enter`), `sumi_elf::reloc::{relocate, relro_pages}`; musl's `ldso/dynlink.c` (`hidden void __dls2(unsigned char *base, size_t *sp)`: it skips relative relocations for itself, sets up the thread pointer through `__dls2b`, and goes on to `__dls3`), `dynamic.list`, `crt/{Scrt1.c,crt1.c,crti.c,crtn.c,x86_64/*.s}`; xtask `musl::{sources, compile_all, build, check, no_raw_syscalls, Sysroot}`, `c::{build_c, link_command, build_rust_lib, check_elf}`.
- Produces:
  - `cargo xtask musl` also builds, under `target/musl/`: `obj-pic/` (musl's sources of `sources()` plus `ldso/dynlink.c`, compiled `-fPIC`; **not** `ldso/dlstart.c`: Sumi's entry replaces it, and no musl file is edited), `lib/libc.so`, and the start files `lib/{Scrt1.o,crt1.o,crti.o,crtn.o}` (musl's `crt/`, `-DCRT`, `Scrt1.o` `-fPIC`). `Sysroot` gains `libc_so` and `crt`.
  - `libc.so`'s link: `rust-lld -flavor gnu -shared -e _dlstart --dynamic-list=third_party/musl/dynamic.list --exclude-libs=ALL -z text -z relro -z now -z pack-relative-relocs --gc-sections -soname=libc.so` over `obj-pic/*.o` and a second build of `sumi-posix` (`--features dso`, `RUSTFLAGS=-C relocation-model=pic`, its own target directory `target/user-c-dso`; `c::build_rust_lib` takes the feature and directory). musl's `dynamic.list` is the whole list of symbols that may be bound outside `libc.so`.
  - The image holds `lib/ld-musl-x86_64.so.1` and `lib/libc.so` (one file, two names: Task 1's alias), `etc/ld-musl-x86_64.path` (`/sys/lib\n`), `lib/{Scrt1.o,crt1.o,crti.o,crtn.o}`, and `include/` (musl's installed headers and `user-std/sumi-posix/include/`).
  - **T5 restated:** `musl::check` runs `no_raw_syscalls` over the objects of `libc.a` and over `obj-pic/` (before the link; `sumi-posix` inside `libc.so` does hold `syscall`). New check `libc_so_binds_inside`: every relocation of `libc.so` that is not relative names a symbol of `dynamic.list` (`llvm-readelf -r`), and the file has no `DT_TEXTREL` and no `DT_NEEDED`.
  - `sumi-posix` feature `dso`: no `_start`; **`_dlstart`** (naked) keeps `rdi`, `rsi`, `rdx`, and calls `dl_start`: (1) `relocate` on `libc.so` itself (found through `__ehdr_start`; relative only, which is all it has before stage 2 by the check above); a bad table exits 103; (2) `rsi == 0` or no `\x7fELF` there: it writes `libc.so: run a program, not the library` to the debug log and exits 126 (decided: `libc.so` as a command is the rejected approach of spec §3.1); (3) everything `start()` does today (bootstrap handles, descriptors, working directory, `sys::install`); (4) the vector: `argc`, `argv`, `envp`, then `AT_PHDR`, `AT_PHENT`, `AT_PHNUM` of the **program** (from the header at `rsi`), `AT_BASE` (`libc.so`'s `__ehdr_start`), `AT_ENTRY` (`rdx`), `AT_PAGESZ`, `AT_RANDOM`, `AT_UID` = `AT_EUID` and `AT_GID` = `AT_EGID` (the process's own uid and gid; only that each pair is equal matters to musl), `AT_SECURE` (0 until Task 8), `AT_NULL`; (5) the words are copied **onto the main stack** below the current frame, 16-byte aligned at `argc` (the strings stay on the heap); (6) `__dls2(base, sp)` is called and never returns. musl's stage 3 protects `libc.so`'s RELRO and the program's through `mprotect`, which in this task becomes `vm_protect` for `PROT_READ` on a range that is not an `mmap` of `sumi-posix`'s own (the full rules are Task 7's).
  - `sumi-posix` gains `getuid`, `geteuid`, `getgid`, `getegid` (Linux 102, 107, 104, 108; it has none today), answered from the stamp the kernel puts on a message the process sends itself (`Stamp { uid, gid }`, read once at start as `sumi_sys::own_pid` reads the pid).
  - `Vector::build` gains the entries above behind one argument (`Dynamic { phdr, phent, phnum, base, entry, secure }`); the static start passes none and its vector is as today (on the heap: ruling 75b-T4-m1 stands for static programs).
  - xtask `c.rs`: `enum Link { Dynamic, Static }` on each C program. `Static` is today's link. `Dynamic`: `rust-lld -flavor gnu -pie --dynamic-linker=/sys/lib/ld-musl-x86_64.so.1 -z text -z relro -z now -z pack-relative-relocs --gc-sections --strip-all Scrt1.o crti.o <objects> libc.so crtn.o`, **without `c.ld`** (decided: `rust-lld`'s default layout has `PT_PHDR`, `PT_INTERP` and a page-ended RELRO; the static script would leave the dynamic sections as orphans). `check_elf` for a dynamic file: `pie::check_layout_dynamic` (as `check_layout`, but it must name exactly `INTERP_PATH`, and its first `PT_LOAD` has offset 0 and holds the program headers).
  - Programs: `chello` becomes `Link::Dynamic`; **`chello-static`** is the same source, `Link::Static`, at `/sys/bin/chello-static`. `cterm` and `cstack` stay static until Task 9.
  - A sixth fude boot, **`fude-libs`** (`FUDE_BOOTS` grows to 6; login image; `FUDE_LIBS` script), which this task starts with the two `chello` runs.

- [ ] **Step 1: Write the failing tests.**
  - Host: `sumi-posix` `dynamic_vector_describes_the_program` (the vector built from a fake header: `AT_PHDR = ehdr + e_phoff`, `AT_PHNUM`, `AT_BASE`, `AT_ENTRY`, both identity pairs present and equal, so musl's `(aux[0] & 0x7800) == 0x7800` holds), `static_vector_is_unchanged`, `getuid_and_geteuid_answer_the_stamp`, `vector_words_fit_and_align` (4096 arguments and variables: the word count, and `argc` 16-byte aligned); xtask `libc_so_link_command` (the flags above; no `dlstart` object among the inputs), `dynamic_link_names_the_interpreter`, `raw_syscalls_checked_for_both_builds` (`scanned_all` over both object sets), `non_relative_relocations_need_the_list` (a made-up `readelf` listing with a relocation against `foo` fails, against `environ` passes), `fude_libs_is_a_fude_boot` (the boots' common host checks run over it).
  - Build checks (run by `cargo xtask musl` and the suite): `libc_so_binds_inside` on the real file; `check_layout_dynamic` on `chello`; `check_layout` on `chello-static`.
  - Boot `fude-libs`: `Type("chello one > /tmp/d1.out\n")`, `Expect(checker, "d1.out: chello  argc 2 argv[1] one tls 9")` (the thread-local shows `PT_TLS` was found through the program's `AT_PHDR`); `Type("chello-static one > /tmp/d2.out\n")`, `Expect(checker, "d2.out: chello  argc 2 argv[1] one tls 9")`; `Type("/sys/lib/libc.so; echo $? > /tmp/d3.out\n")`, `Expect(checker, "d3.out: 126")` if Fude can start it at all, else its own refusal's code (assert what is true and say which). The `fude` boot's existing `chello` steps now run the dynamic one unchanged.
- [ ] **Step 2: Run to see them fail.** `cargo test -p xtask` (does not build); the `user-std` host tests.
- [ ] **Step 3: Implement.** If the link leaves a non-relative relocation outside the list, find which symbol and why before changing a flag (see the notes at the end); `-Bsymbolic` on top of the list is allowed, a changed musl source is not.
- [ ] **Step 4: Run to see them pass.** `cargo xtask musl`; the host tests; then `caffeinate -i cargo xtask test`. `fude-libs` must take well under 100 s.
- [ ] **Step 5: Invariants.** Amend **T5** (the restated check and `libc_so_binds_inside`), **P4**/**P6** where they describe the C start (the dynamic start; the vector on the stack; `AT_PHDR` is the program's), **T2** if it lists what `cargo xtask musl` builds. New entry: the only run-time linker is `libc.so`, entered by the kernel, never run as a command.
- [ ] **Step 6: Commit.** `feat(libc): libc.so with sumi-posix inside is the run-time linker; chello is dynamic`

## Task 7: File `mmap`, `mprotect`, `pread`, `poll` and `/dev/null` in `sumi-posix`; libraries

**Kind: hard** (the memory rules musl's linker leans on).

**Files:**
- Create: `user/c/greet/{greet.h,greet.c}` (`libgreet.so`), `user/c/shout/shout.c` (`libshout.so`), `user/c/cgreet/cgreet.c`
- Modify: `user-std/sumi-posix/src/{mem.rs,calls.rs,fd.rs,sys.rs}`, `user/sumi-rt/src/vm.rs` if a helper is missing, `xtask/src/{c.rs,user.rs,image.rs,main.rs}`, `docs/invariants.md`

**Interfaces:**
- Consumes: Task 2's calls and `sumi_rt::vm::{reserve, release, unmap_range}`; Task 3's `GET_SLICE` and stat ids; Task 6's `libc.so` and `Link::Dynamic`; `mem::Mappings` over `trait Space`; `Posix::{mmap, open, node_stat}`, `Fd::{Stream, File, Interrupt}`.
- Produces (Linux numbers stay in `sumi-posix`; the kernel knows none):
  - `mmap(addr, len, prot, flags, fd, off)`:
    - a file, `PROT_READ` with or without `PROT_EXEC`, `MAP_PRIVATE`: pages of the file's object (`GET_SLICE`, kept with the descriptor). Without `MAP_FIXED` the whole of `len` is reserved (`vm::reserve`) and the pages the file has are mapped by range; the rest of the reservation stays unmapped for later fixed calls (musl's `map_library` asks for a library's whole span first). A file that is not in the image (`UNSUPPORTED`): a private copy, and `PROT_EXEC` is then `EACCES`.
    - a file, `PROT_READ | PROT_WRITE`, `MAP_PRIVATE`: a fresh object with the file's bytes read in.
    - `MAP_FIXED`: only when the whole range lies inside one reservation this process made (`EINVAL` otherwise, nothing changed); it replaces what is there (`MAP_REPLACE`). Anonymous fixed mappings too (a library's zero pages).
    - refused as today or newly: `MAP_SHARED` with `PROT_WRITE` on a file (`EACCES`), `PROT_WRITE | PROT_EXEC` (`EACCES`), anonymous `PROT_EXEC` (`EACCES`).
    - `munmap` of a reservation or part of it: `vm_unmap`, and the addresses go back when the whole reservation is gone.
  - Decided: libraries live in the existing `VM_BASE` zone, placed by `sumi_rt::vm` (its start is random per process, 28 bits: M9); reason: no second allocator and no new zone.
  - `mprotect(addr, len, prot)`: `PROT_READ` alone on private writable memory (a library's data, the program's own RELRO) is `vm_protect`, and the range is remembered: a later `PROT_WRITE` there is `EACCES`. `PROT_NONE` and `PROT_READ | PROT_WRITE` on anonymous memory return 0 and change nothing (musl's allocator). Anything with `PROT_EXEC`, and `PROT_WRITE` on a file's shared pages, is `EACCES`.
  - `pread64` (17) on a file; `poll` (7): with timeout 0 only (anything else `ENOSYS`: waiting is phase 13), `POLLNVAL` for a closed descriptor, else the asked events; `open("/dev/null")` is answered inside `sumi-posix` (`Fd::Null`: reads give 0, writes take all, `fstat` a character device).
  - `fstat`/`stat` fill `st_dev` and `st_ino` from the stat reply's ids (Task 3 wired `kstat`; here the tests on musl's use).
  - Test files in the image: `lib/libgreet.so` (`greet_name()` gives `first`, `greet_add(a, b)`, and a `const` table of function pointers so it has RELRO), `lib/second/libgreet.so` (the same source with `-DGREET_SECOND`: `second`), `lib/libshout.so` (its own `greet_name()`: `preloaded`), `bin/cgreet` (dynamic, linked against `libgreet.so`; with no argument prints `cgreet: <greet_name()> <greet_add(2, 3)> uid <getuid()>`; `dlopen`: opens `libgreet.so` and `/sys/lib/libgreet.so`, prints `cgreet: dlopen <name> same <0|1>`; `relro`: writes into its own `const` pointer table). xtask `c::build_so` links a library `-shared -z text -z relro -z now` against `libc.so`. All Login-image only.

- [ ] **Step 1: Write the failing tests.**
  - Host (`sumi-posix`, fake `Os`/`Space` recording calls): `file_map_reserves_the_span_and_maps_what_exists`; `fixed_only_inside_a_reservation` (Review Focus 4: outside any, across two, over an anonymous `mmap` that is no reservation: `EINVAL`, no call made); `private_writable_file_map_copies`; `non_image_file_is_never_executable`; `write_and_execute_refused`; `mprotect_read_is_final` (then `PROT_WRITE`: `EACCES`); `mprotect_none_and_back_changes_nothing`; `pread_does_not_move_the_offset`; `poll_reports_closed_descriptors`, `poll_with_a_timeout_is_enosys`; `dev_null_reads_empty_and_swallows`; `stat_ids_reach_st_dev_and_st_ino`; `unmapping_a_reservation_frees_its_addresses`.
  - Boot `fude-libs` (the kill line allowed only around the `relro` step, as `fude-term` does):
    - `cgreet > /tmp/g1.out` → `Expect(checker, "g1.out: cgreet: first 5 uid 1002")`;
    - `cgreet dlopen > /tmp/g3.out` → `Expect(checker, "g3.out: cgreet: dlopen first same 1")` (Review Focus 3);
    - `LD_LIBRARY_PATH=/sys/lib/second cgreet > /tmp/g4.out` → `g4.out: cgreet: second 5 uid 1002`;
    - `LD_PRELOAD=/sys/lib/libshout.so cgreet > /tmp/g5.out` → `g5.out: cgreet: preloaded 5 uid 1002`;
    - `LD_PRELOAD=/tmp/x.so cgreet > /tmp/g6.out 2> /tmp/g6.err; echo $? >> /tmp/g6.out` after `cp /sys/lib/libshout.so /tmp/x.so` → the program does not run preloaded code from `/tmp` (R1): assert what musl does (it prints an error and goes on, so `g6.out: cgreet: first 5 uid 1002`);
    - `only /tmp -- cgreet > /tmp/g7.out` → `g7.out: cgreet: first 5 uid 1002` (the narrowed view keeps `/sys` and `/bin`: Task 3);
    - `cgreet relro` → the kernel's kill line for `cgreet` (`killed by #PF page fault at 0x`), matched as `fude-term` matches its crashes.
- [ ] **Step 2: Run to see them fail.** The `sumi-posix` host tests (do not build).
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to see them pass.** `cargo test --manifest-path user-std/Cargo.toml -p sumi-posix --target-dir target/user-std-host`; then `caffeinate -i cargo xtask test`.
- [ ] **Step 5: Invariants.** New P entries: what `mmap` and `mprotect` give a C program and what they refuse, each with its test; code is loaded only from the image (R1; `g6.out`, `non_image_file_is_never_executable`). Amend **M6** with the C program's RELRO test.
- [ ] **Step 6: Commit.** `feat(sumi-posix): file mmap, mprotect, pread and poll; libraries load`

## Task 8: The broker's three locks

**Kind: hard** (security rules; small code).

**Files:**
- Modify: `crates/sumi-proto/src/startup.rs`, `third_party/rust-std-sumi/files/std/src/os/sumi/process.rs` and `sys/pal/sumi/process.rs`, `SUMI.md`, `user-std/privd/src/{lib.rs,program.rs,tests.rs}`, `user-std/sumi-posix/src/{start.rs,dlstart.rs,calls.rs,sys.rs}`, `user-std/stacktest/src/main.rs`, `xtask/src/main.rs`, `docs/invariants.md`

**Interfaces:**
- Consumes: the start-up message (`b"SU"`, version 2, …, `terminal: u8`), `Startup { args, env, cwd, terminal }`; `privd`'s `run_as_root` (it passes the asker's `ns` and environment on); `CommandExt::{handle, terminal, identity, job}`; Task 6's `AT_SECURE`; Task 7's `open`.
- Produces:
  - Start-up message **version 3**: one byte `flags` after `terminal`; bit 0 `FLAG_SECURE` ("the environment comes from someone with less authority"); bits 1–7 set is `BAD_MESSAGE`. Versions 1 and 2 still decode (`flags = 0`); `encode` writes 3. `Startup` gains `flags: u8`.
  - `std`: `CommandExt::secure(&mut self) -> &mut Command` sets the flag for that child. It is not inherited: a marked program's own children are started unmarked.
  - `privd`: `privd::strip_ld(env)` removes every variable whose name starts with `LD_` (exact case: musl reads no other); `run_as_root` applies it, calls `.secure()`, and gives the child a directory connection to `/sys` opened in **`privd`'s own view**, as the named handle **`sys`**.
  - `sumi-posix`: `FLAG_SECURE` becomes `AT_SECURE = 1` in the dynamic vector (musl then ignores `LD_LIBRARY_PATH` and `LD_PRELOAD`, and checks descriptors 0–2 with `poll`, opening `/dev/null` for a closed one: Task 7). With the flag set, every path at or below `/sys` is opened relative to the `sys` handle, and every path at or below `/bin` as `bin/…` relative to it; with the flag set and no `sys` handle those opens fail with `EACCES` (decided: fail closed). Everything else goes through the process's own view, as today (R4). A static program does the same routing.
  - An invariant for whoever writes the next broker: strip `LD_*`, set the mark, supply `/sys`.

- [ ] **Step 1: Write the failing tests.**
  - Host: `sumi-proto` `startup_v3_round_trips_flags`, `startup_v2_still_decodes`, `unknown_flag_bits_refused`; `privd` `strips_every_ld_variable` (Review Focus 5: `LD_PRELOAD`, `LD_LIBRARY_PATH`, `LD_AUDIT`, `LD_` and `LD_PRELOAD=` with an empty value go; `ld_preload`, `XLD_PRELOAD`, `PATH` stay); `sumi-posix` `secure_sets_at_secure`, `secure_opens_the_image_through_sys` (`/sys/lib/x`, `/bin/x`, `/sys` itself and `/bin/../bin/x` after resolving go to `sys`; `/tmp/x` and `/system/x` do not), `secure_without_sys_fails_closed`, `unmarked_start_ignores_a_sys_handle`.
  - Boot `fude-libs` (sudo's password typed as the `fude` boot does):
    - `LD_PRELOAD=/sys/lib/libshout.so sudo cgreet > /tmp/s1.out` → `Expect(checker, "s1.out: cgreet: first 5 uid 0")`;
    - `LD_LIBRARY_PATH=/sys/lib/second sudo cgreet > /tmp/s2.out` → `s2.out: cgreet: first 5 uid 0`;
    - the second lock alone: `stacktest secure` starts `/bin/cgreet` itself with both variables set, `.secure()` and its own `/sys` as `sys` → `Expect(checker, "s3.out: cgreet: first 5 uid 1002")`; and the same start without the mark → `s4.out: cgreet: preloaded 5 uid 1002` (so the test would notice a mark that does nothing);
    - `stacktest secure-nosys`: marked, no `sys` handle → the program cannot load: `Expect(checker, "s5.out: exit 127")` (assert the code musl's linker really gives and say so).
- [ ] **Step 2: Run to see them fail.** `cargo test -p sumi-proto` (does not build); the `user-std` host tests.
- [ ] **Step 3: Implement.** Record the `std` change in `SUMI.md`.
- [ ] **Step 4: Run to see them pass.** The host tests; then `caffeinate -i cargo xtask test`.
- [ ] **Step 5: Invariants.** New A entry (the three locks, each with its test; the mark is the starter's to set; not inherited). Amend **A6** (what `privd` passes on: the environment without `LD_*`). Follow-ups: R4 (a root program's other files still come through the asker's view; a marked program's children load through that view too) for 7.6.
- [ ] **Step 6: Commit.** `feat(privd): LD_* stripped, the start marked, /sys supplied`

## Task 9: C is dynamic unless it says static; the build checks; Doom stays static

**Kind: mechanical** (build wiring and checks; no new mechanism).

**Files:**
- Create: `user/c/cother/cother.c`
- Modify: `xtask/src/{c.rs,user.rs,doom.rs,pie.rs,image.rs,main.rs}`, `docs/invariants.md`

**Interfaces:**
- Consumes: Task 6's `Link`, `check_layout_dynamic`; Task 5's fourth message; `doom::build`.
- Produces:
  - `Link::Dynamic` is the default of the C programs' table; `cterm` and `cstack` become dynamic; `chello-static` and Doom say `Link::Static` (Doom's glue is a Rust library holding its own `sumi-posix`: spec §5).
  - `cother`: a dynamic program linked with `--dynamic-linker=/sys/lib/ld-other.so.1`, installed at `/sys/share/test/cother` (Login image only; outside `bin/`, so the check below does not meet it).
  - `cargo xtask` checks, run by the suite over every image: `every_sys_bin_file_is_pie` (every file of the image's `bin/` is `ET_DYN`); `interpreters_are_the_one_path` (a file of `bin/` with `PT_INTERP` names exactly `INTERP_PATH`); `libc_so_has_no_raw_syscall` (Task 6's restated T5, named in the suite's output); `first_load_holds_the_headers` (every dynamic file).

- [ ] **Step 1: Write the failing tests.**
  - Host (xtask): `c_programs_are_dynamic_by_default`, `doom_links_static` (its link command has `-static` and `--no-dynamic-linker`), `another_interpreter_fails_the_check` (a patched `chello` in `bin/`), `an_et_exec_in_sys_bin_fails_the_check`.
  - Boots: `fude-libs`: `/sys/share/test/cother; echo $? > /tmp/o1.out` → Fude's error line holds `its run-time linker is /sys/lib/ld-other.so.1; Sumi has only /sys/lib/ld-musl-x86_64.so.1` (matched where the boot sees Fude's errors: redirect `2> /tmp/o1.err` and `Expect(checker, "o1.err: ")` with that text) and `o1.out: 126` or `127` (assert Fude's real code). `fude-term` and `fude-start`: the `cterm` and `cstack` steps pass unchanged with the dynamic builds. `cargo xtask doom-boot` (when `conf/doom.local` is there; the agent does not read it): Doom runs, static.
- [ ] **Step 2: Run to see them fail.** `cargo test -p xtask`.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to see them pass.** `cargo test -p xtask`; `caffeinate -i cargo xtask test`; then `caffeinate -i cargo xtask doom-boot` if Doom is configured (say in the report whether it was).
- [ ] **Step 5: Invariants.** Amend the entry on what `xtask` checks of every image (the four checks); the C build's default.
- [ ] **Step 6: Commit.** `feat(xtask): C programs link dynamic by default; image checks`

## Task 10: Close

**Kind: mechanical** (documents and measurements), with three full runs.

**Files:**
- Modify: `docs/invariants.md`, `docs/superpowers/plans/2026-12-06-sumi-foundations-followups.md`, `docs/names.md` (`sysfsd`), `xtask/src/main.rs` only for a measurement step

- [ ] **Step 1: Measurements** (spec §5), each from a boot's log, written into the follow-ups section with the command that gave it:
  - one Fude against two: in `fude-libs`, `echo $FUDE_SESSION_KIB > /tmp/m1.out`, then inside `fude -c 'echo $FUDE_SESSION_KIB > /tmp/m2.out'`; the difference is what a second Fude costs; the same from main (`478a5e4`'s numbers in the 7.5b section, or one run of the old tree) beside it;
  - dynamic `chello` against `chello-static`: `chello` gains an argument `hold` (it sleeps two seconds before it ends); `chello hold & echo $FUDE_SESSION_KIB > /tmp/m3.out; wait`, the same for `chello-static` (`m4.out`), and the charge with neither running (`m5.out`; the variable is computed each time it is read); both differences;
  - `ROOT_FRAMES` as measured, the image's size, and each fude boot's time (all under 100 s).
- [ ] **Step 2: Invariants.** "As of:" line; every entry added or amended in Tasks 1–9 read once more against the code (each self-contained, each with its tests); the "Open gaps" list (RELRO goes; R1, R4, L3 as they stand).
- [ ] **Step 3: Follow-ups.** New section **"Phase 7.7: shared libraries and the system image"** before "Phase 16": what stayed open (code only from the image (R1, for 7.8); other files through the asker's view (R4, 7.6); L3's remainder; a real `/dev/null`; `poll` with a wait; the image costing its size twice; a dynamic Doom; `/bin` as a union when `/apps` comes; the static link set on Sumi (7.8)), every Minor finding the reviews left, and the measurements.
- [ ] **Step 4: Three full runs.** `caffeinate -i cargo xtask test`, three times in a row, all green; `addresses_differ_across_boots` passes in each.
- [ ] **Step 5: Commit.** `docs: phase 7.7 closed (invariants, follow-ups, measurements)`

---

## Spec coverage

| Spec | Task |
|---|---|
| §4.1 image, format, module, `EXECUTE` handle | 1 |
| §4.1 `sysfsd`, `/sys`, `/bin`, the object behind a file, views | 3 |
| §4.1 what lives where, `PATH`, shells, `privd`'s program rule | 4 (start files, headers, path file: 6) |
| §4.2 (1) slices | 1 |
| §4.2 (2) range mappings, (3) lowering protection, RELRO in three runtimes | 2 |
| §4.2 (4) loading, the two registers, sharing | 5 |
| §4.3 `libc.so`, T5, start-up, the vector | 6 |
| §4.3 file ids | 3 (protocol), 7 (musl's use) |
| §4.3 `poll`, `/dev/null`, `mmap`, `mprotect`, `pread` | 7 |
| §4.3 linking dynamic by default | 6 (`Link`), 9 (default) |
| §4.4 `std` fetches the interpreter; services cannot be dynamic | 5 |
| §4.5 the three locks | 8 |
| §5 boots: dynamic and static `chello` | 6 |
| §5 boots: own library, `dlopen`, `LD_LIBRARY_PATH`, `LD_PRELOAD`, inside `only`, a C program's RELRO | 7 |
| §5 boots: a Rust program's RELRO | 2 |
| §5 boots: no effect under `sudo` | 8 |
| §5 boots: another interpreter refused; Doom static | 9 |
| §5 kernel tests | 1, 2, 5 |
| §5 measurements | 10 |
| §5 image format host tests | 1 |
| §5 xtask checks | 6, 9 |
| §6 done-when | 10 (item 3: 4; item 4: every task's Step 5) |

## Notes for the controller

**Assumptions I could not verify (no build was run for this plan):**

1. **`__dls2` entered directly.** Read in `third_party/musl/ldso/dynlink.c`: `__dls2(base, sp)` is `hidden` and not `static`, so `sumi-posix` inside `libc.so` can call it; it skips relative relocations for the linker itself (`do_relocs`, and `do_relr_relocs` returns at once for `&ldso`), so Sumi's own `relocate` before it is safe and nothing is applied twice. Not proven by a link. If it fails, the fallback is a `_dlstart_c` of Sumi's own with musl's signature, still without editing musl.
2. **What the link leaves in `libc.so`.** The plan links with musl's own `--dynamic-list` (as musl's `configure` does) and checks that every non-relative relocation names a listed symbol. Unverified: that `rust-lld` treats `--dynamic-list` in a `-shared` link as binding everything else inside; and that `sumi-posix` reaches none of the listed symbols (`environ`, `malloc`, `stdin`, …) before stage 2 has run. `sumi-posix` uses `sumi-rt`'s heap, not `malloc`, and no crate in it has a thread-local, which is why I expect it to hold. Rust code inside a `-shared` link is built `relocation-model=pic` in its own target directory; whether the target file's `tls-model: local-exec` and `relro-level` need an override there is unverified.
3. **`rust-lld`'s default layout for the dynamic programs** (no `c.ld`) is assumed to satisfy the kernel's rule that no two segments share a page, to end RELRO on a page boundary, and to put the program headers in the first `PT_LOAD` at offset 0. Task 6's `check_layout_dynamic` tells at build time.
4. **musl's stage 3 protects `libc.so`'s own RELRO** through `mprotect` (I read that the RELRO `mprotect` is skipped only while `head == &ldso`, in stage 2). If it does not, `_dlstart` must protect it itself after stage 2's relocations, which it cannot (it never gets control back): then a `__dls2b`-time hook is needed and this note becomes a finding.
5. **`std` and an unknown named handle.** `privd` gives every program it starts the `sys` handle. I did not check what `std`'s start does with a bootstrap name it does not know (keep, or close). If it refuses, `privd` gives `sys` only when the program's headers name an interpreter.
6. **A node without authority.** `sysfsd`'s config line uses `ns = /boot` because every service has it; I did not check whether sumi-config takes a node with no `ns` at all, which would be tighter.
7. **The patched test program of Task 5** turns its `PT_PHDR` header into `PT_INTERP` (as today's ktest does), so its "interpreter path" is the header table's bytes. That is fine for the kernel, which never reads the path; it also means the patched file's headers must still lie in its first segment for `headers_vaddr` (true for `rust-lld`'s output unless the test programs' linker script drops them; if it does, the ktest uses a program linked without that script).
8. **`sudo`'s password dialogue in a boot**: Task 8 says "as the `fude` boot does"; I did not read those steps, and each `sudo` in `fude-libs` may cost a dialogue's seconds (the grant may be remembered after the first).
9. **Exit codes asserted "as they really are"** (`d3.out`, `o1.out`, `s5.out`, `g6.out`): musl's and Fude's exact behaviour there is the implementer's to observe once and then pin.

**Where the spec and the code disagree, and what the plan does:**

1. **Partial `munmap` (spec §4.2 item 2: "it also fixes the open item").** Range unmapping makes the mapping and the addresses go, but anonymous memory is one eagerly committed object per `mmap`, and the kernel frees an object's frames only with the object. So a partial `munmap` still frees no frames until the last page goes. The plan amends follow-up L3 instead of closing it. Closing it needs fill-on-touch anonymous `mmap` plus `vm_give_back`, which turns `ENOMEM` into a kill at first touch; "heaps stay eager" was the owner's ruling in 7.5b, so I did not take it.
2. **The image costs its size twice.** The spec says the kernel copies the module "as it does for the ramdisk". The module's own memory stays reserved too. Programs only move from the ramdisk to the image, so the sum barely changes (plus `libc.so`, the headers at a page each, the start files: I estimate 4–6 MiB in all, counted twice). `ROOT_FRAMES` (94 000 today) must be re-measured in Task 1 and again after Task 6; if the reserves no longer fit under QEMU's 512 MiB the implementer stops and reports. Making the object from the module's own frames would halve the cost and is a kernel change the spec does not ask for.
3. **Today only `/boot` can start a program at all**: `ramfsd` answers `GET_VMO` with `UNSUPPORTED`. So "code only from the image" (R1) is already true for whole programs, and stays true: `/boot` by copy, the image by slice.
4. **The spec's task order** has the image format in its Task 3; the kernel's module needs the bytes in Task 1, so the format crate and xtask's writer moved there. `std`'s part of spec Task 7 moved to Task 5 so that Task 6 can start a dynamic program. The new boot is born in Task 6 and grows in 7–9, so each task has its own boot test; spec Task 9 is smaller for it.
5. **`/dev/null` and `poll`** are answered only inside `sumi-posix` (the spec's call). A Rust program opening `/dev/null` still fails.

**Risks:**

1. **Task 6 is the phase's risk.** If `libc.so` cannot be linked to need only relative relocations before stage 2, or Rust PIC code inside a `-shared` link misbehaves, the fallback is a thin C-callable boundary: `sumi-posix` built as today and reached from musl through the one system-call entry only. That boundary exists already (`syscall_arch.h`); the cost is finding the stray symbol.
2. **Memory under QEMU's 512 MiB.** See above; the login boot's room line (`uid 1001 is out of room; the heap can grow <n>`, at least 2048) is the canary, read in Tasks 1, 5 and 6.
3. **Boot time.** Five fude boots sit at 49–88 s. The new tests are all in `fude-libs`; the rename in Task 4 and the dynamic `chello` in Task 6 touch the old boots and must not lengthen them. One 7.5b run already broke 100 s under load.
4. **The kernel's W^X counting with split records** (Task 2) is the subtle kernel part: a record made read-only must stop counting as writable, and a slice's counts must be the root's. The ktests `wx_counts_through_slices`, `shared_page_never_writable` and `protect_only_down` are the guard; give Tasks 1, 2 and 5 to the strongest model.
5. **The mark is not inherited** and `sys` is not passed on by a marked program to its children: `sudo fude` then starts dynamic programs whose libraries come through the asker's view again. That is R4's ground (7.6), recorded in Task 8's follow-up; say so to the owner if it should be closed now (it needs `std` to pass `sys` and the mark on, about a day).
6. **`ET_EXEC` dynamic programs and copy relocations** (TCC, 7.8) are kept possible by the entry registers (the header's address) and by linking `libc.so` with musl's full dynamic list; no test in 7.7 runs one.
7. **Services and consoles test images** get a system image (the kernel wants the module) but no `sysfsd`; if a later test there needs a tool from `/bin`, the node must be added to that config.
