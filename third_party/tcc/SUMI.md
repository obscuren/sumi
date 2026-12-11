# TCC in Sumi

This is a vendored copy of TinyCC (TCC), the C compiler Sumi ships (phase 7.8 spec). Every
change Sumi makes to upstream's files is listed under "Patches" below; Sumi's own files are in
`sumi/`.

- Upstream: https://repo.or.cz/tinycc.git, branch `mob`
- Commit: `79ba990875c3c316f8cd06672896063e38f40887` (`VERSION` says `0.9.28rc`)
- Vendored: 2026-12-11, `git archive 79ba990` of the local clone fetched for phase 7.8
  (`.superpowers/fetched/tinycc`, owner-approved), whose HEAD is that commit and whose tree
  was clean. The first commit adding this folder is the archive unchanged but for the
  left-out paths below.

## Left out

- `tests/`, `win32/`, `examples/`: not needed to build or run TCC on Sumi (ruling 78-D13).
- `.gitignore`: upstream's ignores `config*.h`, `*.a` and `*_.h`, which would hide Sumi's own
  `third_party/tcc/sumi/config.h` from git. It is not source.
- `.github/`: upstream's CI configuration. It is not source.

## Building

Nothing here is built with `configure` or `make`: neither ever runs. xtask builds TCC with its
own commands (`xtask/src/tcc.rs`, phase 7.8 Task 9), twice:

- **For Sumi** (`target/tcc/tcc`): the Mac's clang for Sumi's C target
  (`--target=x86_64-unknown-linux-musl` and the C programs' flags, `xtask/src/c.rs`), over
  `tcc.c` alone with `-DONE_SOURCE=1` (it includes `libtcc.c`, which includes the rest: one
  compilation unit), `-I third_party/tcc/sumi -I third_party/tcc` (so `tcc.h` includes Sumi's
  `config.h`), against musl's headers and `sumi-posix`'s. It is linked as any dynamic C
  program, against `libc.so` between musl's start files, and must pass the dynamic program's
  layout check.
- **For the Mac** (`target/tcc/host/tcc`, ruling 78-D10): the host's clang, `-O2
  -DONE_SOURCE=1`, the same `config.h`, and `-DCONFIG_SYSROOT="<root>/target/tcc/root"` (one
  argument with its own quotes: no shell reads it; xtask refuses a checkout path holding `"`
  or `\`). It is a cross compiler that writes x86-64 ELF and never runs code it compiles
  (on an Apple host `tcc.h` never defines `TCC_IS_NATIVE`). `target/tcc/root/sys/` is staged
  from the built files as the image holds them under `/sys`: `lib/{libc.so,crt1.o,crti.o,crtn.o}`,
  `lib/tcc/{libtcc1.a,include/}` and `include/` (musl's headers and `sumi-posix`'s). xtask's
  checks run it with `-B target/tcc/root/sys/lib/tcc`. Nothing it writes ships. The Mac build
  is compiled with `-Wno-pointer-sign`: upstream's fold of an x86 `long double` constant on an
  AArch64 host (`tccgen.c`, the "quad -> extended" case) passes a `char *` where `unsigned
  char *` is declared; the code is left as it is.

**`libtcc1.a`**, TCC's run-time library, is built by the same clang as the build for Sumi,
not by TCC: upstream's x86-64 Linux members `lib/libtcc1.c`, `stdatomic.c`, `builtin.c`,
`va_list.c`, `dsohandle.c`, `alloca.S`, `alloca-bt.S` and `atomic.S` (not `runmain`, `tcov`,
`bt-*` or `bcheck`: `-run`, backtraces and bounds checking are off), compiled with the C
programs' flags, `-fPIC` (it goes into libraries too) and `-Wa,--noexecstack`, then archived
with `llvm-ar --format=gnu rcs`: TCC reads an archive only through its GNU symbol index, and
with none it loads nothing and says nothing.

`cargo xtask tcc` builds both and runs xtask's checks (`tcc::check`); `cargo xtask test`
runs them once, after musl's. They are, by name: `tcc_imports_nothing_for_run` (the build
for Sumi imports none of `dlopen`, `dlsym`, `mprotect`, `sigaction`: patch 1),
`tcc_program_is_dynamic` (`user/c/tcctest/hello.c`, linked by the Mac's build, passes the
dynamic program's layout check: patches 2 and 3), `tcc_library_is_a_library` (`t.c` with
`-shared`, and with `-shared -nostdlib`, pass the library's: patches 2 and 3),
`tcc_program_has_no_copy_relocation` (`env.c` is `ET_DYN` with no `R_X86_64_COPY`),
`tcc_compiles_forty_headers` (`forty.c`, forty of musl's headers, compiles with `-c`) and
`tcc_refuses_run` (`-run` fails with `-run is not available in a cross compiler`).

## Configuration

`sumi/config.h`, written by hand in place of the one `configure` would write (pinned line by
line by xtask's host test `config_h_is_as_pinned`):

- `CONFIG_TCC_SUMI 1`: Sumi's build; the patches below are inside its `#ifdef` or `#ifndef`.
- `TCC_VERSION "0.9.28rc"`: upstream's `VERSION`.
- `TCC_TARGET_X86_64 1`: the one target, whatever the host.
- `CONFIG_TCC_MUSL 1`: musl is the C library (in this commit it changes only the version
  line and bounds checking, which is off).
- `CONFIG_TCC_PIE 1`: programs are position-independent (`ET_DYN`), as Sumi's loader and
  musl's linker take them.
- `CONFIG_TCC_BCHECK 0`, `CONFIG_TCC_BACKTRACE 0`: no bounds checking and no backtraces
  (both need run-time parts Sumi does not build).
- `CONFIG_TCC_SEMLOCK 0`: no semaphore around the compiler's state (TCC runs one compile per
  process).
- `CONFIG_TCC_PREDEFS 0`: the predefined macros are read at run time from `tccdefs.h` in
  `{B}/include` instead of a header generated by a program built on the Mac.
- `CONFIG_TCCDIR "/sys/lib/tcc"`: `{B}`, TCC's own folder (`libtcc1.a`, `include/`).
- `CONFIG_TCC_SYSINCLUDEPATHS "{B}/include:{R}/sys/include"`: TCC's own headers first, then
  musl's and `sumi-posix`'s.
- `CONFIG_TCC_LIBPATHS "{B}:{R}/sys/lib"` and `CONFIG_TCC_CRTPREFIX "{R}/sys/lib"`: libraries
  and start files where the image holds them.
- `CONFIG_TCC_ELFINTERP "/sys/lib/ld-musl-x86_64.so.1"`: the one run-time linker Sumi has.

`{R}` is TCC's own substitution of `CONFIG_SYSROOT`: empty for the build that runs on Sumi,
the staged root for the Mac's build (above).

## Patches

Each is a region inside `#ifdef CONFIG_TCC_SUMI` (or its `#ifndef`) whose opening line says
`Sumi patch <n>`; xtask's host test `every_patch_is_marked_and_listed` matches those regions
in `tcc.h`, `libtcc.c` and `tccelf.c` against this list.

1. **No `-run`** (`tcc.h`, around the block that defines `TCC_IS_NATIVE`; phase 7.8 Task 9).
   Built for Sumi, host and target are both x86-64, so upstream would make TCC "native": it
   would compile into its own memory and run the code there (`-run`), memory that is written
   and then executed, which Sumi never allows (invariant T8; the spec's anti-goals). Without
   `TCC_IS_NATIVE`, `-run` gives TCC's own error (`-run is not available in a cross
   compiler`), and `tccrun.c` and the `dlopen`/`dlsym` paths compile to nothing.
2. **RELRO ends on a page** (`tccelf.c`, `layout_sections`; phase 7.8 Task 9, ruling 78-B3).
   After the last RELRO section, real padding (zeros in the file) up to the next page
   boundary, so the RELRO `PT_LOAD`'s size in the file and in memory reaches the page's end,
   and `PT_GNU_RELRO`'s with it; the data that follows starts on the next page. musl's
   linker and Sumi's start code round the run's end down: upstream's run, ending inside a
   page, would leave that last page writable, and Sumi's layout rule wants the whole run
   inside one writable `PT_LOAD` (the segment, not only the header). Costs up to a page of
   padding per file.
3. **`PT_GNU_STACK` always** (`tccelf.c`, `layout_sections`; phase 7.8 Task 9). Upstream
   writes the header only when an input carries `.note.GNU-stack`, and makes the stack
   executable when one asks for it. Sumi's layout rule wants the header in every program and
   library (it is where a file's own main-stack size goes), and no stack is executable: the
   header is written for every program and library, `PF_R | PF_W`, never `PF_X`, whatever
   the inputs carry, with no size (`p_memsz` 0: the default 8 MiB main stack). With musl's
   start files (which carry the note) upstream writes the header anyway; a link without
   them (`-nostdlib`) showed the need.

## Check against upstream

In a scratch folder outside the repository, extract the same archive, then compare:

    git -C <tinycc clone> archive 79ba990 | tar -x -C <scratch>
    diff -r -x tests -x win32 -x examples -x .gitignore -x .github -x SUMI.md <scratch> third_party/tcc

It prints exactly the patches listed above (`tcc.h`, `tccelf.c`; from Task 11 `libtcc.c`
too), `SUMI.md`'s own folder `sumi/` (`Only in third_party/tcc: sumi`), and nothing else.

## Licences

- The compiler: LGPL 2.1 (`COPYING`; `RELICENSING` records upstream's relicensing of
  contributors' code). LGPL asks that changed files say so: that is what "Patches" is for.
- `lib/libtcc1.c`: GPL 2 or later with a link exception, so programs linked with `libtcc1.a`
  carry no GPL duty (see the header of that file).
- `lib/atomic.S`: GPL-3.0-or-later with the GCC Runtime Library Exception 3.1 (SPDX
  `GPL-3.0-or-later WITH GCC-exception-3.1`). It is kept in `libtcc1.a` (owner: "Sure keep it").
  The exception lets programs that are linked against it be licensed as their authors choose.
- `include/stdatomic.h`: Apache-2.0 with the LLVM exception (derived from clang's header).
- The rest of `include/` and `lib/` is under TCC's own licence unless a file's header says
  otherwise.

TCC ships in the image with its licence files; Sumi's own repository stays MIT.
