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
`tcc_compiles_forty_headers` (`forty.c`, forty of musl's headers, compiles with `-c`),
`tcc_refuses_run` (`-run` fails with `-run is not available in a cross compiler`), and from
Task 11 the static ones: `tcc_static_is_fixed` (`hello.c -static` is `ET_EXEC` and passes the
fixed-address layout check; `__ehdr_start` is absolute, at the first `PT_LOAD`: patches 4 to
6), `tcc_static_start_defines_no_library_name`, `tcc_static_links_an_archive` (`a.c` and
`b.c` with `-c`, `tcc -ar`, `ab.c -static -lab`), `tcc_links_libm` (`m.c` with `-lm`, static
and dynamic) and `tcc_empty_relro_run_stays_empty` (patch 2), and from phase 7.6 Task 10
`static_data_rel_ro_is_in_relro` (`hello.c` and `relro_libc.c` with `-static`: every
`.data.rel.ro*` section that holds a byte lies inside `PT_GNU_RELRO`, musl's
`.data.rel.ro.stdout` among `relro_libc.c`'s: patch 7), and `tcc_reports_a_full_disk` (each
output, under a limit on a file's size: patch 8).

The Mac build's root also holds the static set: `lib/libc.a`, `lib/crt1-static.o` (below) and
musl's eight empty archives (`libm.a`, `libpthread.a`, `librt.a`, `libdl.a`, `libutil.a`,
`libcrypt.a`, `libresolv.a`, `libxnet.a`: each an archive with no member, made by `llvm-ar
--format=gnu rcs`; musl's functions are all in the C library, and these exist so that `-lm`
finds something).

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
in `tcc.h`, `libtcc.c`, `tccelf.c`, `tcc.c` and `tcctools.c` against this list (one region
each, but for patch 8).

1. **No `-run`** (`tcc.h`, around the block that defines `TCC_IS_NATIVE`; phase 7.8 Task 9).
   Built for Sumi, host and target are both x86-64, so upstream would make TCC "native": it
   would compile into its own memory and run the code there (`-run`), memory that is written
   and then executed, which Sumi never allows (invariant T8; the spec's anti-goals). Without
   `TCC_IS_NATIVE`, `-run` gives TCC's own error (`-run is not available in a cross
   compiler`), and `tccrun.c` and the `dlopen`/`dlsym` paths compile to nothing. The words
   are upstream's and misleading here: TCC on Sumi is a native compiler that only lacks
   `-run`. They are left as they are (the spec chose TCC's own message; new words would be a
   seventh patch for a message; the 7.8 final review, Minor 7).
2. **RELRO ends on a page** (`tccelf.c`, `layout_sections`; phase 7.8 Task 9, ruling 78-B3).
   After the last RELRO section, real padding (zeros in the file) up to the next page
   boundary, so the RELRO `PT_LOAD`'s size in the file and in memory reaches the page's end,
   and `PT_GNU_RELRO`'s with it; the data that follows starts on the next page. musl's
   linker and Sumi's start code round the run's end down: upstream's run, ending inside a
   page, would leave that last page writable, and Sumi's layout rule wants the whole run
   inside one writable `PT_LOAD` (the segment, not only the header). Costs up to a page of
   padding per file. Only a run that holds a byte is padded (phase 7.8 Task 11; Task 9's
   review, m1): an empty RELRO section starts no `PT_LOAD`, so padding after a run of only
   empty ones would stretch the segment before it (code or read-only data) to the page's end
   and make the header cover that segment's tail. `tcc_empty_relro_run_stays_empty` checks
   it.
3. **`PT_GNU_STACK` always** (`tccelf.c`, `layout_sections`; phase 7.8 Task 9). Upstream
   writes the header only when an input carries `.note.GNU-stack`, and makes the stack
   executable when one asks for it. Sumi's layout rule wants the header in every program and
   library (it is where a file's own main-stack size goes), and no stack is executable: the
   header is written for every program and library, `PF_R | PF_W`, never `PF_X`, whatever
   the inputs carry, with no size (`p_memsz` 0: the default 8 MiB main stack). With musl's
   start files (which carry the note) upstream writes the header anyway; a link without
   them (`-nostdlib`) showed the need.
4. **`-static` writes a fixed-address file** (`libtcc.c`, `tcc_set_output_type`; phase 7.8
   Task 11, ruling 78-D7). With `CONFIG_TCC_PIE` upstream marks every program `ET_DYN`, a
   static one too: it lays such a file out from address 0 with no dynamic section, a file
   nothing could relocate (seen on the Mac's build before the patch: `ET_DYN`, its first
   `PT_LOAD` at 0, no `PT_DYNAMIC`, its `.rela.*` sections in the first segment). With
   `static_link` set (`tcc.c` parses the arguments before it calls `tcc_set_output_type`)
   the `TCC_OUTPUT_DYN` mark is not added: the program is `ET_EXEC` at `ELF_START_ADDR`
   (0x400000, or `-Ttext`'s value), every relocation applied at the link. The kernel loads
   it where it says (invariant M9); its code and data have no random base.
5. **`-static` links Sumi's start file** (`tccelf.c`, `tccelf_add_crtbegin`; phase 7.8
   Task 11). musl's `crt1.o` enters musl's own start, which reads a stack a Linux kernel
   built; a static program on Sumi starts in `sumi-posix`'s `_start`, as clang's static C
   programs do. With `static_link` set, `crt1-static.o` (from the start-file folder,
   `/sys/lib`) is linked in place of `crt1.o`; the dynamic programs keep `crt1.o`. How the
   file is made: below.
6. **`__ehdr_start`** (`tccelf.c`, `tcc_add_linker_symbols`, beside `_etext`, `_edata`,
   `_end`; phase 7.8 Task 11, pre-flight A12). The linker defines it, as GNU ld and lld do:
   the address of the file's first byte in memory, where the first `PT_LOAD` begins and
   holds the ELF header and the program headers (`layout_sections`). `sumi-posix`'s static
   start reads its headers there (`AT_PHDR`, the RELRO run, `PT_TLS`). It is an **absolute**
   symbol whose value is the file's base, `ELF_START_ADDR` or `-Ttext`'s value
   (`set_global_sym(s1, "__ehdr_start", NULL, base)`: `set_linker_sym` would take a section,
   and no section starts at the ELF header), and it is defined only under `static_link` for
   a program (`TCC_OUTPUT_EXE`, which patch 4 leaves without the `ET_DYN` mark): only a
   fixed-address file knows its base at link time. `tcc_static_is_fixed` checks its value.
7. **`.data.rel.ro*` in the RELRO run** (`tccelf.c`, `sort_sections`; phase 7.6 Task 10,
   rulings 76-D48 and 76-C4). TCC files a section by its flags: a writable one is data
   (class `0x200`) whatever its name, and only TCC's own constant data that needs
   relocations, `.got`, the thread-local template and the constructor tables went into the
   RELRO run. clang writes constant data that needs relocating (tables of pointers, musl's
   `FILE *const stdout`) into sections named `.data.rel.ro` or `.data.rel.ro.<name>`, marked
   writable so a run-time linker can relocate them, and TCC laid those of `libc.a` and of the
   start file out as plain data: writable for a static program's whole life, at addresses
   known in advance (no random base, M9). The patch gives an allocated, writable, non-TLS
   section whose name starts with `.data.rel.ro` the RELRO class, after the constructor
   tables and before `.dynamic` (`0x46` of the read-only classes, made writable with the
   other RELRO sections by upstream's rule below it), so patch 2's page-end padding covers it
   and the start (a static program's own, or musl's linker for a dynamic one) makes it
   read-only after relocating. It covers every object TCC links that clang compiled:
   `libc.a`, `crt1-static.o`, and any static library added later. TCC's own objects name
   no section so unless the source asks (`__attribute__((section(".data.rel.ro…")))`, which
   GNU ld and lld also put in the run); their constants that need relocating are `.data.ro`
   (RELRO in a dynamic file, read-only data in a static one: ruling 78-B4).
   `static_data_rel_ro_is_in_relro` checks it on the Mac, the fude-tcc-static boot's `s7` on
   Sumi (a store into musl's `stdout` is killed at a page fault).
8. **A failed write is an error** (`tcc_close_output` in `libtcc.c`, declared in `tcc.h`;
   called in `tccelf.c`, `tcc_write_elf_file`; `tcctools.c`, `tcc_tool_ar` and
   `gen_makedeps`; `tcc.c`, `main`). Upstream looks at no write and no close: on a full disk
   it left a short program, library, object, archive, `-E` output or `-MD` file, said nothing
   and ended with 0. Now TCC names the file (with the reason, except for `-E`), and its status
   is not 0. A `-MD` file that cannot be opened now ends with a status that is not 0 too.
   **What is removed:** the short file, and only if the name is still the regular file TCC
   wrote (same device and file number). A device, a link and standard output stay, as does the
   object beside a failed `-MD` file. `-ar` also follows this rule when it fails for another
   reason, where upstream removed whatever had the name.
   **An earlier file of that name is lost**, as before the patch: TCC removes it (programs,
   libraries, objects) or empties it (`-ar`, `-E`, `-MD`) before it writes.
   `tcc_reports_a_full_disk` checks each output on the Mac.

## The static start file

`tcc -static` links `crt1-static.o`, `crti.o`, the objects, `libc.a`, `libtcc1.a` and
`crtn.o` (patch 5). `crt1-static.o` is Sumi's, not musl's: `sumi-posix` built for a static
program (`libsumi_posix.a`, the library clang's static C programs link), linked on the Mac
into one relocatable object by xtask (`xtask/src/tcc.rs`, `static_start`):

    rust-lld -flavor gnu -r --gc-sections -e _start -u __sumi_syscall \
        --strip-debug --discard-all -T third_party/musl/sumi/crt1-static.ld \
        -o target/tcc/crt1-static.o libsumi_posix.a

It keeps what `_start` and musl's system-call hook reach (about 96 KiB of code); the script
merges `.text.*` into `.text`, `.rodata.*`, `.data.rel.ro.*`, `.data.*`, `.bss.*` likewise,
`.init_array.*` into `.init_array` (TCC sets `__init_array_start` and `_end` around that
section alone), and drops `.eh_frame`; `--discard-all` drops the local symbols but the
section symbols the relocations use. Why one object: the Rust library and `libc.a` need each
other, and TCC searches one archive at a time; and TCC makes one output section per input
section name.

What was seen at the first link (phase 7.8 Task 11; the snags of ruling 78-B6, and one more):

- **Two definitions of one name** (`compiler_builtins` against `libtcc1.a`): none. The whole
  `libsumi_posix.a` defines six of `libtcc1.a`'s names (`__fixdfdi`, `__fixsfdi`,
  `__fixunsdfdi`, `__fixunssfdi`, `__floatundidf`, `__floatundisf`) and, weak, 84 of musl's
  (its math functions), but `--gc-sections` keeps none of them: `crt1-static.o` defines `_start`, `__sumi_syscall` and
  Rust's own mangled names, and nothing `libtcc1.a` or `libc.a` defines.
  `tcc_static_start_defines_no_library_name` keeps it so.
- **`.init_array.NNNNN`**: `sumi-posix` has none; the script merges them if it ever does.
- **Section symbols under the strip**: kept by `--discard-all`; the link with TCC resolves
  every relocation of the object.
- **A section per function from `libc.a`**: as expected, each pulled function of musl is an
  output section of its own, all in the one executable segment. Left as it is.
- **An undefined weak reference** (not in 78-B6's list): `_start` and musl's
  `static_init_tls` take `_DYNAMIC` weak, and in a static link TCC gives an undefined
  reference a PLT entry (`build_got_entries`, the `AUTO_GOTPLT_ENTRY` case), so `_start`
  handed the relocator the address of a PLT slot, code, as the program's dynamic table. The
  script defines `_DYNAMIC = 0` (absolute): a fixed-address file has no dynamic table, and a
  null one relocates nothing. No patch.

What a static TCC program holds and lacks: W^X; its RELRO run (the address table `.got`,
the thread-local template, the constructor tables, TCC's own constant data that needs
relocations and, since patch 7 (phase 7.6 Task 10), the `.data.rel.ro*` sections of `libc.a`
and of the start file) protected by its own start; a random stack, heap and mappings; and
**no random base for its code and data**. Until patch 7 those `.data.rel.ro` sections stayed
writable: TCC filed them as plain data (phase 7.8 spec §5.8, ruling 78-B4). A static hello
is about 142 KiB.

## Check against upstream

In a scratch folder outside the repository, extract the same archive, then compare:

    git -C <tinycc clone> archive 79ba990 | tar -x -C <scratch>
    diff -r -x tests -x win32 -x examples -x .gitignore -x .github -x SUMI.md <scratch> third_party/tcc

It prints exactly the patches listed above (`tcc.h`, `libtcc.c`, `tccelf.c`, `tcc.c`,
`tcctools.c`), `SUMI.md`'s own folder `sumi/` (`Only in third_party/tcc: sumi`), and nothing
else.

## Licences

- The compiler: LGPL 2.1 (`COPYING`; `RELICENSING` records upstream's relicensing of
  contributors' code). LGPL asks that changed files say so: that is what "Patches" is for.
- `lib/libtcc1.c`: GPL 2 or later with a link exception, so programs linked with `libtcc1.a`
  carry no GPL duty (see the header of that file).
- `lib/atomic.S`: GPL-3.0-or-later with the GCC Runtime Library Exception 3.1 (SPDX
  `GPL-3.0-or-later WITH GCC-exception-3.1`). It is kept in `libtcc1.a` (owner: "Sure keep it").
  The exception lets programs that are linked against it be licensed as their authors choose.
- `include/stdatomic.h`: Apache-2.0 with the LLVM exception (derived from clang's header).
- `lib/bcheck.c` (the bounds checker, not built for Sumi): LGPL 2 or later (its header).
- `lib/armeabi.c` (ARM's run-time helpers, not built for Sumi): MIT (its header).
- The rest of `include/` and `lib/` is under TCC's own licence (LGPL 2.1) unless a file's
  header says otherwise.

TCC ships in the image with its licence files; Sumi's own repository stays MIT.
