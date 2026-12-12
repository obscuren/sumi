# musl in Sumi

This is a vendored copy of musl, the C library Sumi's C programs use (consoles spec §18.2).
It sits over `sumi-posix`, a Rust layer that answers musl's Linux system calls in Sumi's
terms (plan 7.5 Task 2). Licence: MIT, see `COPYRIGHT` (kept as upstream).

- Upstream: https://git.musl-libc.org/git/musl
- Release: tag `v1.2.6`, commit `9fa28ece75d8a2191de7c5bb53bed224c5947417` (2026-03-20), the
  newest 1.2.x release when vendored.
- Vendored: 2026-12-09, `git archive v1.2.6` of the clone fetched for phase 7.5
  (`.superpowers/fetched/musl`, owner-approved). That clone's own HEAD is
  `v1.2.6-73-g7813e911`, 73 commits past the tag: those are not vendored (ruling 75-L7).
  The first commit adding this folder is the release unchanged (`dist/config.mak` added past
  upstream's own `.gitignore`, as upstream tracks it); every Sumi change came after it.

## Building

Nothing here is built with `make` or `configure`. `cargo xtask musl` builds the sysroot
(`xtask/src/musl.rs`), and `cargo xtask test` builds and checks it on every run:

- `target/musl/include/`: the headers, laid out as musl's `make install-headers` does
  (`include/`, then `arch/generic/bits/` with `arch/x86_64/bits/` over it, then the two
  generated `bits/alltypes.h` and `bits/syscall.h`).
- `target/musl/lib/libc.a`: `src/*/*.c` and `src/malloc/mallocng/*.c`, each folder's
  `x86_64/*.[csS]` in place of the same-named `.c`, and `sumi/` over both, as below; the same
  1 349 objects musl's `Makefile` puts in `libc.a` for x86_64, with Sumi's six in place of
  upstream's six. Not built: the empty `libm.a`, `libpthread.a` and the rest (their code is
  in `libc.a`). A static program's start file is Sumi's, in `sumi-posix`.
- `target/musl/obj-pic/`, `target/musl/lib/libc.so` and the start files
  `target/musl/lib/{Scrt1.o,crt1.o,crti.o,crtn.o}` (phase 7.7 Task 6): see "The shared
  library" below.
- Compiled with the Mac's clang, `--target=x86_64-unknown-linux-musl`, the flags in
  `musl::CFLAGS` (the plan's, plus what musl's `Makefile` and `configure` give clang), and
  archived with the 1.98 toolchain's `llvm-ar` (GNU format). `cargo xtask doctor` checks both.
- Rebuilt only when this folder, the flags, clang's version or `xtask/src/musl.rs` change
  (the stamp `target/musl/.stamp`).

`libc.a` leaves undefined only `__sumi_syscall` (from `sumi-posix`) and the complex-number
helpers `__muldc3`, `__mulsc3` and `__mulxc3`. `libsumi_posix.a` carries Rust's
`compiler_builtins`, which defines the first two; it has no `__mulxc3` (`long double`
complex multiplication, x87), so a C program that multiplies `long double complex` values
does not link yet (no C program on Sumi does; the link drops the objects that would need it).

C programs are linked by `xtask/src/c.rs` with **`sumi/c.ld`**, Sumi's linker script (not
musl's: musl has none), as static-pie files (`-static -pie --no-dynamic-linker -z text
-z pack-relative-relocs`; phase 7.5b Task 4). The script has no `PHDRS` and starts at
`. = SIZEOF_HEADERS;`, with the section order of `user/sumi-rt/user.ld` and
`third_party/rust-std-sumi/user-std.ld`, so the ELF header is the first thing in the image
(`__ehdr_start` is the load base: `sumi-posix`'s `_start` relocates the program with it, then
gives musl `AT_PHDR` = `__ehdr_start + e_phoff`; musl's `static_init_tls` finds the base through
`PT_DYNAMIC` and `_DYNAMIC`, and `PT_TLS` through the headers). `.init_array`/`.fini_array` are
kept with the symbols musl walks. The fixed-address link and the script that mapped the
headers by hand (rulings 75-L1, 75-L2) are gone. musl's own static-pie start (`crt/rcrt1.c`,
`_dlstart`) is not used: `crt/` is not built.

musl itself, like every C program, is compiled `-fPIE -fstack-clash-protection` (`musl::CFLAGS`,
`c::C_FLAGS`): a function with a large frame probes each page of it in turn, so it cannot
jump over the guard page below a stack that fills in on touch. A change of the flags rebuilds
`libc.a` by its stamp.

### The shared library (phase 7.7 Task 6)

A dynamic C program holds neither musl nor `sumi-posix`: both are in `libc.so`, which is
also musl's run-time linker, as upstream builds it. The same `cargo xtask musl` makes it,
from more of this folder than `libc.a` uses, and still with no file of musl's changed:

- **`obj-pic/`**: every source of `libc.a` again and **`ldso/dynlink.c`** (musl's linker:
  its second and third stage, `__dls2`, `__dls2b`, `__dls3`, and `dlopen`), 1 350 objects,
  compiled with the same flags but `-fPIC` in place of `-fPIE` (`musl::cflags`), as musl's
  `Makefile` compiles `$(LOBJS)` and `$(LDSO_OBJS)`.
- **`ldso/dlstart.c` is not built.** It is the linker's first stage: it reads the stack as
  Linux's kernel leaves it (argument count, vectors, auxiliary vector) and relocates
  `libc.so`. Sumi's kernel puts nothing on the stack (invariant B15), so `sumi-posix`
  defines the entry instead: `_dlstart` (`user-std/sumi-posix/src/dlstart.rs`, the feature
  `dso`) relocates `libc.so`'s relative relocations, does what a static program's start
  does, builds the vector on the main stack and calls `__dls2(base, sp)`, which is musl's,
  unchanged. `-DSHARED`, which upstream passes only to `dlstart.c`'s users (`crt/rcrt1.c`,
  `ldso/dlstart.c`), is not needed.
- **`lib/libc.so`**: `rust-lld -flavor gnu -shared -e _dlstart
  --dynamic-list=dynamic.list --exclude-libs=ALL -z text -z relro -z now
  -z pack-relative-relocs --gc-sections --no-undefined --strip-all -soname=libc.so` over
  the objects of `obj-pic/` (all but one, below) and `sumi-posix` built for it
  (`--features dso`, position-independent, `target/user-c-dso`). Stripped of its static
  symbol table it has 800 176 bytes (1 025 528 with it); the dynamic symbols stay. `dynamic.list` is upstream's file: the 34
  symbols a program may define itself (`environ`, `malloc`, `stdout`, …). The linker binds
  every other reference inside the file, so what is left to bind at run time is 22
  relocations, each against a symbol of the list (16 `R_X86_64_GLOB_DAT`, 6
  `R_X86_64_JUMP_SLOT`), and musl's second stage looks up only `__dls2b` and `__dls3` by
  name. `--no-undefined` is what upstream's `configure` adds: a symbol nobody defines is a
  failed build, not a program that stops at its start.
- **`src/complex/cpowl.c` is compiled and checked but not linked into `libc.so`**
  (`musl::NOT_IN_LIBC_SO`): it calls `__mulxc3`, which nothing Sumi builds defines (see
  above). In `libc.a` the member is only pulled in by a program that calls `cpowl`; in a
  shared object every reference is bound when the program starts, so the one missing
  symbol would stop every dynamic program. A program that calls `cpowl` does not link,
  static or dynamic, until Sumi has a `__mulxc3`.
- **The start files**, from `crt/` as upstream builds them (`-DCRT`; `Scrt1.o` `-fPIC`):
  `Scrt1.o` (`crt/Scrt1.c`, the entry of a dynamic program), `crt1.o` (`crt/crt1.c`),
  `crti.o` and `crtn.o` (`crt/x86_64/crti.s`, `crtn.s`). A dynamic program is linked
  `rust-lld -flavor gnu -pie --dynamic-linker=/sys/lib/ld-musl-x86_64.so.1 -z text -z relro
  -z now -z pack-relative-relocs --gc-sections --strip-all Scrt1.o crti.o <objects> libc.so
  crtn.o`, with no linker script (`xtask/src/c.rs`). `crt1.o` is built for a compiler on
  Sumi to use (phase 7.8); Sumi's own static programs still start in `sumi-posix`.
- On Sumi the library is `/sys/lib/libc.so`, with the second name
  `/sys/lib/ld-musl-x86_64.so.1` (one file), and `/sys/etc/ld-musl-x86_64.path` holds
  `/sys/lib`: musl's linker takes that file's name from its own (`<prefix>/etc/…`) and
  looks for libraries only where it says. The start files are in `/sys/lib` too. The
  headers are **not** in the image yet (`HEADERS_IN_IMAGE` in `xtask/src/image.rs`, ruling
  77-T6-headers): they would be `/sys/include`, 218 files in 276 pages, for a compiler
  that runs on Sumi (phase 7.8); C programs are compiled on the build machine against
  `target/musl/include`.

## Sumi's changes

musl makes every system call through one header; Sumi's copy calls a function there
instead, and replaces the six assembly files that make a system call themselves. Nothing
else of musl's is changed; Sumi adds one file of its own, the C programs' linker script
(8), and one small edit of `src/time/__tz.c` (9). Each replacement says at its top what it replaces and why.

1. **`arch/x86_64/syscall_arch.h`**: each `__syscall0` … `__syscall6` calls
   `long __sumi_syscall(long n, long a, long b, long c, long d, long e, long f)` (unused
   arguments 0) instead of the `syscall` instruction. The rest of the file is upstream's.
2. **`sumi/thread/__set_thread_area.c`** replaces `src/thread/x86_64/__set_thread_area.s`:
   `arch_prctl(ARCH_SET_FS, p)` (158, 0x1002) through the hook; runs before the thread
   pointer is set, so it touches no `errno`.
3. **`sumi/thread/clone.c`** replaces `src/thread/x86_64/clone.s`: `clone` (56) through the
   hook; a call cannot return twice, so this cannot start a thread that runs `func`; a 0
   answer is refused as `-ENOSYS`.
4. **`sumi/thread/__unmapself.c`** replaces `src/thread/x86_64/__unmapself.s`: musl's own
   generic `src/thread/__unmapself.c` (moves to a static stack, then `munmap` and `exit`
   through the hook).
5. **`sumi/thread/syscall_cp.c`** replaces `src/thread/x86_64/syscall_cp.s`: the
   cancellation-point call through the hook; a pending cancel is still seen before it;
   `__cp_begin` and `__cp_end` mark an empty range (Sumi sends no signals, so
   `pthread_cancel`'s handler never runs).
6. **`sumi/signal/restore.c`** replaces `src/signal/x86_64/restore.s`: `rt_sigreturn` (15)
   through the hook, with the stack realigned; if the hook comes back, it traps.
7. **`sumi/process/vfork.c`** replaces `src/process/x86_64/vfork.s`: `fork` (57) through the
   hook, as musl's generic `src/process/vfork.c` does.

8. **`sumi/c.ld`**, new: the C programs' linker script, a static-pie one (above). Not part of
   `libc.a`.

9. **`src/time/__tz.c`**, `do_tzset` (phase 7.6 Task 3, fix round 1, ruling 76-T3-dst): a `TZ`
   with a summer name and no `,start,end` (`CET-1CEST`, `EST5EDT`) gets POSIX's default rules
   `M3.2.0,M11.1.0`, as glibc and tzcode do and as `sumi-tz` (the tools' `date`, `ls -l`,
   `dispd`) does. Upstream leaves both rules zero, so summer time lasted the whole year but
   one hour and a C program's `localtime` disagreed with `date` by an hour. Marked `Sumi` in
   the source. Checked by the boot `fude-tools` (step z7: a C program and `date` under
   `TZ=CET-1CEST` at a winter and a summer instant). The "release plus the changes" diff below
   also shows this file.

A file `sumi/<dir>/<name>.c` stands for `src/<dir>/<name>`: it replaces both that `.c` and
`src/<dir>/x86_64/<name>.*`. Only `.c` files under `sumi/` are compiled into `libc.a`.

## What `__sumi_syscall` must do (for `sumi-posix`)

- Take Linux x86_64 numbers (`bits/syscall.h`) and Linux argument layouts; return what
  Linux returns: a value, or `-errno` in -4095..-1. musl turns that into `errno`.
- Work before the thread pointer is set: `__init_tls` calls `__set_thread_area`, so
  `arch_prctl` (158) is answered without touching thread-local storage.
- Never answer 0 to `clone` (56): that is the child's answer, which no call can give.
- The auxiliary vector the start file builds must not contain `AT_SYSINFO_EHDR`: musl is
  built with `VDSO_USEFUL`, so it would look for a vDSO there, and Sumi has none.

## Checks

- `no_raw_syscalls` (`musl::check`). When it runs: in `cargo xtask musl`, in every
  `cargo xtask test` before the kernel's tests, and, since the phase 7.7 fix wave, whenever
  an image that holds the C library is made (`image::c_library`: `cargo xtask build` and
  `run`, the boots of `test` and `test --boots`, the Doom boot); it takes about a second.
  `llvm-objdump -d` over `libc.a` finds no `syscall`, `sysenter` or `int $0x80` in any of
  its members (it must disassemble as many objects as `llvm-ar t` lists); `llvm-nm`
  finds `__sumi_syscall` called (263 objects) and `malloc` and `__libc_start_main` defined;
  the installed headers compile a probe (`size_t` is `unsigned long`, Linux numbers).
  Invariant T5 in `docs/invariants.md`.
  Since phase 7.7 Task 6 the same check runs over the 1 350 objects of `obj-pic/`: the
  objects as they are before the link (`sumi-posix`, inside `libc.so`, is where the
  `syscall` instructions are). The check itself runs after `libc.so` is linked (the build
  links, then the check reads the objects, which stay on disk); an earlier wording here
  said "before they are linked", which was true of the objects and not of the order.
  Since the phase 7.7 fix wave it also runs over the four start files (`Scrt1.o`, `crt1.o`,
  `crti.o`, `crtn.o`), which are linked into every C program and are in neither build.
- `libc_so_binds_inside` (`musl::check`, the same runs; phase 7.7 Task 6): xtask reads
  `libc.so`'s dynamic section itself (`pie::dynamic_table`): every relocation that is not
  relative names a symbol of `dynamic.list`, and the file has no `DT_NEEDED` and no
  `DT_TEXTREL`; and it must have found at least one relocation against a symbol and one
  relative one, plain or packed (the fix wave's lower bound: a file whose tables were not
  read would otherwise pass with nothing looked at). With it: the file's layout (`pie::check_layout_linker`), an entry point,
  and that it exports `__dls2b`, `__dls3`, `__libc_start_main` and `malloc`.
- Host tests in `xtask/src/c.rs`: `c_flags_probe_the_stack`, `link_is_static_pie`,
  `dynamic_link_names_the_interpreter`, `c_linker_script_is_position_independent`,
  `c_elf_check_wants_a_static_pie_and_sane_tls`.
- Host tests in `xtask/src/musl.rs`: `musl_sources_select_arch_overrides`,
  `alltypes_generated`, `syscall_h_also_defines_sys_names`,
  `raw_syscalls_are_found_in_a_disassembly`, `no_raw_syscalls_scans_every_member`,
  `raw_syscalls_checked_for_both_builds`, `libc_so_link_command`,
  `start_files_are_musls_own`, `dynamic_list_is_parsed`,
  `non_relative_relocations_need_the_list`, `a_table_that_was_not_found_fails_the_check`,
  `the_start_files_are_scanned_too`.

To see that the vendoring commit (`03c197f`) holds the release unchanged, compare git tree
ids: the tag's tree is `327fcb21f2dab7b27c3c8b11f74c04fe13883526`, and

    git rev-parse 03c197f:third_party/musl

prints the same (as does `git -C <musl clone> rev-parse 'v1.2.6^{tree}'`). To see that this
folder is the release plus the changes above:

    git -C <musl clone> archive v1.2.6 | tar -x -C /tmp/musl-v1.2.6
    diff -r /tmp/musl-v1.2.6 third_party/musl

shows only `arch/x86_64/syscall_arch.h`, `src/time/__tz.c`, `sumi/` and this file. All are by hand.

## Updating

1. Fetch the new release tag (network; the owner's OK), check its `WHATSNEW`.
2. Replace this folder with `git archive <tag>` of it, in a commit of its own; keep this
   file and `sumi/`.
3. Redo change 1 in the new `syscall_arch.h` and change 9 in the new `src/time/__tz.c`
   (`do_tzset`'s rule string; a release that leaves it out loses the time zone's summer
   rule, phase 7.6's final fix wave); look for new `syscall` instructions
   (`grep -rlw syscall src/*/x86_64`) and give each its `sumi/` file.
4. `cargo xtask musl` (its `no_raw_syscalls` names any missed, in either build; its
   `libc_so_binds_inside` names a relocation a new release leaves outside `dynamic.list`;
   a new undefined symbol fails the link of `libc.so`), then `cargo xtask test`. Read the
   new `ldso/dlstart.c` and `ldso/dynlink.c` against `sumi-posix`'s `dlstart.rs`: what
   `__dls2` expects of its caller is Sumi's to keep.
5. Update the release above, the tag's tree id under Checks, and the invariant T5 (its
   tree id and *Where*).
