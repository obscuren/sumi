# awk in Sumi

This is a vendored copy of the original awk, by Aho, Weinberger and Kernighan ("the one true awk"),
which Sumi ships as `/bin/awk`. It ran in Sumi on aarch64 on 25 December 2026, in the fude-ps boot
(`user/testprogs/files/awk.sh`), and not yet on x86_64. Upstream's files are here unchanged. What
Sumi adds is in `sumi/`: its patches, and three files that upstream makes during its own build.

- Upstream: https://github.com/onetrueawk/awk, tag `20261106`
- Commit: `72e9b56caddb4a6f8d1405315a5183c26b8650a4` (`awk --version` says `awk version 20261106`)
- Archive: https://github.com/onetrueawk/awk/archive/refs/tags/20261106.tar.gz, sha256
  `1b354fe6fa0089a959ef912085e7a064236d15a7d3c9e6ce86456c3b87d3f464`
- Vendored: 2026-12-25

## Left out

- `testdir/`, `bugs-fixed/` and `REGRESS`: upstream's tests, not needed to build awk. "Upstream's
  tests" below says how they ran.
- `ChangeLog`, `TODO`, `.gitignore`: no source and no manual.

`makefile` is here to be read. It never runs.

## Building

xtask builds awk (`xtask/src/awk.rs`). It copies the `.c` and `.h` files and those of `sumi/` to
`target/awk` (`target/sumi/aarch64/awk` for aarch64), applies the patches there in the order of
their numbers, and compiles the copy as it compiles every dynamic C program (`xtask/src/c.rs`). A
patch that does not apply stops the build. The host tests build the same sources for the Mac.

## Made files

Upstream makes these with `bison` and a small program of its own. Sumi's are made with Berkeley
Yacc, whose output is in the public domain, and are kept in `sumi/`, so that no build of Sumi needs
such a tool, and every build has the same parser. To make them again:

- Get `byacc-20260126.tgz` from https://invisible-island.net/archives/byacc/, sha256
  `b618c5fb44c2f5f048843db90f7d1b24f78f47b07913c8c7ba8c942d3eb24b00`. Extract it with `tar`, outside
  the repository, and keep the times of the files: after a plain `cp -R`, `make` makes byacc's own
  `btyaccpar.c` anew, and the parser comes out different (`0` for `NULL`). Then run its `configure`
  and `make`, without options and without installing. `yacc -V` says `2.0 20260126`. Nothing of
  byacc itself belongs in the repository: its `config.guess` and `config.sub` have another licence.
- `awkgram.tab.c` and `awkgram.tab.h`: `yacc -d -b awkgram awkgram.y`, in a copy of this folder. It
  reports 44 shift/reduce and 85 reduce/reduce conflicts, which belong to awk's grammar.
- `proctab.c`: `cc -I. maketab.c -o maketab && ./maketab awkgram.tab.h > proctab.c`, in the same
  folder. A host test makes it again and compares.

Compared with a parser from bison, programs that are right give the same output. After a syntax
error the first message is nearly always the same, and later ones can differ. Both take a program
about 10,000 levels deep and refuse a deeper one with status 2: this one says `yacc stack overflow`.

No patch changes `awkgram.y`. If one ever does, make all three anew.

## Patches

Each is marked `Sumi patch N` in the code. Patch 1 is for Sumi. The others mend faults of upstream
that the address checks of clang found: awk reads files from strangers. None has been sent to
upstream yet.

1. **`0001-no-commands.patch`** (`run.c`). `system()`, `cmd | getline` and `print | cmd` need
   `system` and `popen`, and Sumi's C library starts no processes. awk ends at once with
   `cannot run "CMD": awk cannot start other programs on Sumi yet` and status 2. What it printed
   before that is written first. `system("")`, an old way to flush, ends it too: use `fflush()`.
   The patch goes when `popen` and `system` work.
2. **`0002-printf-room.patch`** (`run.c`). `printf` wrote past its buffer when `%s` or `%c` padded
   text that is not ASCII, and read past the end of a format whose last character is a `%`. A
   negative precision counts as none, as in C.
3. **`0003-call-freed-cell.patch`** (`run.c`). A function whose last statement gives an element of
   one of its own arrays had that element read after it was freed.
4. **`0004-field-room.patch`** (`lib.c`). A line that fills the buffer for fields to its last byte
   was split one byte past the end. A tab-separated row of 8192 bytes was enough.
5. **`0005-regex-room.patch`** (`b.c`). Regular expressions wrote past their buffers for some
   lengths of a character class. `[[.` and `[[=` without an end are an error, and a `\` at the
   end of an expression stands for itself.
6. **`0006-for-in-names.patch`** (`run.c`). `for (k in a)` read freed memory if its body deleted
   other elements of `a`. It goes by a list of the names now and leaves out those that are gone.
   Elements that the body adds are not visited. POSIX leaves both open. The list is a copy of all
   names, so an array that nearly fills the memory can be read in full and still fail in the loop at
   `END`, with `out of space`.
7. **`0007-numeric-rs-convfmt.patch`** (`lib.c`, `tran.c`). `RS`, `CONVFMT` or `OFMT` set to a
   number made awk read a text that is not there.
8. **`0008-token-room.patch`** (`lex.c`). Names, numbers and strings of some lengths in a program
   were written one or a few bytes past their buffer.
9. **`0009-too-large-for-int.patch`** (`run.c`, `lib.c`, `proto.h`). Sizes and numbers that do not
   fit in an `int`. Joining texts to 2 GiB or more wrote past the buffer, and ends awk with a
   message now. `substr` keeps its limits before the cast, so `substr($0, 2, 1e10)` is the rest of
   the line on both processors. A width in `printf` of a billion or more and a field number such as
   `$2147483647` end awk with a message.

## What is known and left

- A program that deletes or splits an array, or sets a variable, in one argument of an expression
  whose other argument is an element of it can still read freed memory. It takes such a
  program: strange rows alone did not do it in the tests.
- Numbers too large for the whole number they are cast to are left in `%c`, `%d`, `%u`, `%x`, `NF`,
  `exit`, `^` and `srand`. C leaves the result undefined, and the processors differ:
  `printf "%x", -1` gives `0` on aarch64 and `ffffffffffffffff` on x86_64. It is some number, not
  a stray access.
- Memory is what the terminal has: 16 MiB for all programs of one desktop terminal together
  (`user-std/appd/src/guest.rs`). A program that goes row by row needs room for the longest row
  only, whatever the size of the file. One that keeps rows or many names in an array can run out,
  and ends with a message.
- Recursion without an end stops at the end of the stack, as a crash of awk.
- `CONVFMT` and `OFMT` are given to C's `printf`. A program can put a `%s` in them and crash itself.

So a program from a stranger is as unsafe as any program. Give it no more rights than it needs
(`only`). Rows from a stranger are what the patches are for.

## Upstream's tests

These ran on the Mac only. In Sumi, awk ran the script of the fude-ps boot, on aarch64 and not yet
on x86_64.

`testdir` of the same archive ran on the Mac against these sources and patches, and against
upstream's without them. All give the same but those that start other programs, which end with the
message of patch 1: `space` and `system-status` in `T.arnold`, `T.close`, `T.getline`, `T.redir`,
`T.system`, one case each of `T.split`, two of `T.beebe`, `numeric-fs`, `numeric-rs`, `space` and
`system-status` in `bugs-fixed`, and `p.48`, `p.50`, `t.in`, `t.in1` and `t.pipe`. `system-status`
also differs without the patches: the Mac gives another number for a core dump.

To run them again, build the patched copy with clang, extract `testdir` and `bugs-fixed` beside
it, and start `REGRESS`. Some of the scripts (`T.csv`, `T.expr`, `T.utf`, `T.re` and others) use
`system()` themselves: these need an unpatched awk for the script and the patched one for the test.

## Check against upstream

Extract the archive in a scratch folder outside the repository, then compare:

    diff -r <scratch>/awk-20261106 third_party/awk

It prints `Only in` lines for what is left out, for `SUMI.md` and for `sumi`, and nothing else.

## Licence

`LICENSE` is upstream's: the notice of Lucent Technologies. It permits use, changes and copies as
long as the notice goes with them. The image has it as `/sys/share/awk/LICENSE`. What byacc adds
to `awkgram.tab.c` is in the public domain.

## Updating

Replace upstream's files with those of the new tag, make the three files in `sumi/` anew, and
rebase each patch. Drop one that upstream has mended. Then change the top of this file, run the host
tests of xtask and upstream's own tests, and boot fude-ps.
