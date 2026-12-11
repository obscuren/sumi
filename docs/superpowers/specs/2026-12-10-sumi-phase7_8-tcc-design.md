# Phase 7.8: TCC, and running code a user wrote (design)

Written 2026-12-10. The owner has answered every design question and given the go to write the
spec and the plan and to build without further input (section 13), so this document records
decisions; it asks nothing. It builds on the system as phase 7.7 leaves it (branch `phase7_7`,
8a68ca2, about to merge) and on the fact-finding report `.superpowers/phase7_8-groundwork.md`
(TCC `mob` at 79ba990 read against Sumi's code). Each decision is marked **[decided]** (the
owner's), **[ruling C]** (the controller's, adopted), **[ruling D]** (mine, made here),
**[ruling B]** (from the builder check, below) or **[builder]** (left to the plan or the
implementer). Every ruling is listed in section 13 with what it costs if it is wrong. Where a
claim about TCC or Sumi was checked against the source for this document it says "(read)";
nothing here was built or run.

**After the builder check** (2026-12-10, `.superpowers/phase7_8-builder-check.md`, read-only
against f7f0b78). Its verdict: nothing blocks planning, and nothing is left for the owner. What
the project already answers is written into the sections it belongs to, marked "(builder
check)". Its ten minor items are taken as the checker proposes them, all accepted by the
controller: rulings 78-B1 to 78-B10 in section 13, with the text and the task list changed to
match.

## 1. Why

- **The milestone.** The overall design's 7.8: "Sumi builds C on itself". A C file is written
  on Sumi, compiled with TCC and run. The owner also wants libraries: a program with its own
  `tcc -shared` library, loaded at start and by `dlopen`, and static programs too.
- **Code a user wrote has never run on Sumi.** Until now every instruction a session runs came
  from the read-only system image (7.7's ruling R1). `ramfsd` hands out no memory object of a
  file, so nothing in `/tmp` or a home can start. A compiler is pointless under that rule, so
  7.8 has to say how a file a person wrote becomes code, and who may make it so.
- **There is no room.** The login boot has 3328 KiB left when a user's quarter of `ramfsd` is
  full; the C headers alone take 1104 KiB of image and cost twice that, because the kernel
  keeps the system image and the ramdisk in memory twice. The compiler, its library and the
  static link set do not fit until that is fixed.

## 2. Goals, non-goals, anti-goals

**Goals**

1. `tcc` runs on Sumi: `tcc -o /tmp/h hello.c; /tmp/h` works in a session, with musl's headers
   in `/sys/include` and the libraries in `/sys/lib`. [decided]
2. Programs TCC writes are dynamic by default and pass the same layout checks clang's do.
   `tcc -static` writes a program that starts too. [decided]
3. A program or shared library in `/tmp` or a home runs and loads: as a program, as a
   `DT_NEEDED` library, by `dlopen`, through `LD_LIBRARY_PATH`. [decided]
4. Such a file becomes code only as a **frozen snapshot**: a memory object nobody can write
   again. Writing the file later never changes what already runs. [decided]
5. It needs its execute bit. `chmod +x` works, and TCC sets the bit on what it writes. [decided]
6. The system image and the ramdisk are held in memory once (about 16 MiB back on the login
   boot). [ruling C]
7. The two kernel tests 7.7 left open exist. [ruling C]

**Non-goals**

- No `tcc -run`. [decided] No bounds checking (`-b`), backtraces (`-bt`), coverage
  (`-ftest-coverage`), no `-m32`/`-m64`. [ruling C]
- No fix of the `sudo` view gap: 7.6 closes it (section 8). [decided]
- No `fork`, `exec`, signals or threads in C: phase 13, as before.
- No sharing of one snapshot between two starts of the same file, and no cache of snapshots
  (section 5.3). Later, with numbers.
- No "no-exec" views or mounts. The grant that lets `ramfsd` make code is one line of
  configuration; finer rules come when a service needs them.
- No static position-independent output from TCC (section 4.3).
- No editor: files are written with a redirect; kibi is 7.6.
- No debugger. `-g` is left as upstream has it and is not tested.

**Anti-goals** (the design fails if any becomes true)

- A page is executable while anything can still write it, or is written after it became
  executable.
- A program turns its own memory into code without a holder of the code authority (so no
  `-run`, no JIT, by construction and not by a missing option).
- The kernel reads a path or a file mode. The execute bit is a file server's business.
- A rule is gated on uid 0. The execute-bit rule has no root exception; who may make code is
  a capability.
- TCC's source differs from upstream in a way `third_party/tcc/SUMI.md` does not list, or
  TCC's `configure` script runs on the build machine.
- A boot takes more than 100 s; no boot of this phase is planned past 80 s.

## 3. Constraints

- QEMU keeps `-m 512M`. The room is found, not bought: the first real machine is a Raspberry
  Pi. [ruling C]
- TCC is LGPL 2.1, the one exception to "MIT-compatible only" (overall design §3). Its source
  is in the repository with its licence; every change is written down.
- The kernel resolves no path and parses nothing new (B1). musl's sources stay untouched (T5).
- `sumi-posix` answers Linux calls; C programs still cannot start programs.
- Boot times at 7.7's close: fude 85 s, fude-pipes 87 s, fude-libs 65 s. Nothing is added to
  an existing fude boot; 7.8's steps get boots of their own.
- The owner's standing rules: no root gates; narrow capabilities; descriptive service names;
  invariants kept in `docs/invariants.md`, each entry self-contained.

## 4. Approaches

### 4.1 How a file a user wrote becomes code

Facts (read): the kernel maps executable only from a handle with `EXECUTE`, which exists on the
system image and its slices alone. `spawn` is looser: it copies any readable object into
executable frames. What keeps `/tmp/a.out` from starting is user space: `ramfsd` answers
`GetVmo` and `GetSlice` with `UNSUPPORTED`.

- **A. Run by copy.** `ramfsd` answers `GetVmo` with a copy; `Command` already falls back to
  it. Small. But libraries stay unusable (a copy's handle has no `EXECUTE`), nothing checks
  the execute bit, and "whatever bytes a starter hands in" becomes the rule for good.
- **B. Frozen snapshots and a narrow right. [decided]** The file is copied into a new memory
  object, the object is *frozen* (never written again), and the kernel gives a handle with
  `EXECUTE` to it, but only to a caller that holds a new authority. Only file servers hold it.
  Programs and libraries then go one road, the one the image's files go already: an object
  with `EXECUTE`, mapped in place.
- **C. Let any program mark its own memory executable** after freezing it. Simplest kernel
  rule, and what Linux allows by default. Rejected: it is `tcc -run` by another name; a
  program with a bug then needs no file and no permission to run injected bytes.

B is close to what Fuchsia does (a memory object becomes executable only through a special
resource that a few system components hold). It keeps the question "may this become
code?" at the server that knows the file's owner and mode.

### 4.2 Where the room comes from

Facts (read): the boot loader's modules lie in memory the frame allocator never takes.
`user::sysimage()` and `user::initrd()` each copy their module into a fresh object charged to
the root job. Login boot: 10 676 KiB and 5 556 KiB, twice.

- **a. An object over the module's own frames. [ruling D, within ruling C]** No copy is made.
  The object's pages are the module's pages; they are charged to nobody and never freed.
- **b. Keep the copy, then give the module's frames to the allocator.** Same gain. But the
  kernel still reads the ramdisk module after the copy (it loads `init` from it) and the tests
  read the image module; the allocator's bitmap was built without those frames; the root job's
  frame limit is counted before the copy that needs the root job; and for a moment both copies
  still exist, which is the peak a small machine cares about.
- **c. Raise QEMU's `-m`.** Ruled out (section 3).

### 4.3 Static output

Facts (read): TCC has no static position-independent mode. With PIE configured in, `-static`
still marks the file `ET_DYN`, laid out from address 0, and writes no dynamic section: nothing
could relocate it, so that file cannot run. musl's `crt1.o` expects the stack Linux leaves.

- **Fixed address, Sumi's own start. [ruling D, the owner asked for one of the two]** `-static`
  writes an `ET_EXEC` file at TCC's usual 0x400000. Its start code is `sumi-posix`'s existing
  static `_start`, shipped as a start file. The kernel, `relro_pages` and `sumi-posix` already
  accept fixed-address files (M9).
- **Teach TCC static-pie.** Every absolute address and every address-table entry would need a
  relative relocation, plus `_DYNAMIC`: a new output mode in TCC's linker that upstream does
  not have and Sumi would carry alone. Rejected for now.

Why the first: it uses the oldest path in TCC's linker and needs three small patches. What it
costs: a static program TCC builds has its code at a known address (its stack, heap and
mappings are still random). Dynamic stays the default and is position-independent.

### 4.4 Whether `spawn` keeps running any readable object

- **Leave it.** Then "only a snapshot becomes code" is true for mappings and a convention for
  whole programs, resting on "every starter is image code", as today.
- **`spawn` asks `EXECUTE`. [ruling D]** A program's object, and its run-time linker's, must
  carry `EXECUTE`. Then the kernel makes code only from the image, its slices and frozen
  objects, by every road. It costs a change in `init` (it freezes the ramdisk programs it
  copies out) and in the kernel tests that spawn from plain objects. It is a task of its own
  (section 10, Task 4) that can be cut without touching the rest.

## 5. The design

### 5.1 Room: the modules in place

- The kernel makes the `sysimage` and `initrd` objects **over the modules' own frames**. They
  are ordinary paged objects whose frame list names the module's pages, with two differences:
  no job is charged for the frames, and dropping the object frees none of them. [ruling D]
- Both objects are **frozen from birth** (5.2): the object itself refuses every write, writable
  mapping and pin, whatever a handle says. Today that rests on "no handle with `WRITE` was
  ever made".
- A module must start on a page boundary and its pages must hold nothing else (boot.rs says
  both; the kernel now asserts it). If a module does not end on a page boundary the kernel
  zeroes the rest of its last page before it makes the object; xtask pads both files to whole
  pages so there is nothing to zero.
- Nothing else changes: slices, sharing, `sysfsd` and `init` see the same objects with the same
  rights. The kernel goes on reading the ramdisk in place to load `init`.
- **Numbers.** The root job's *limit* does not move (it never counted the modules). Its *usage*
  falls by the two copies: 2 669 + 1 389 frames on the login boot, about 15.9 MiB. From now on
  a page of image costs one page, not two. Because the limit still falls by a page for every
  page the image grows, `ROOT_FRAMES` (93 000) and its floor (`ROOT_FRAMES_FLOOR`, kept equal)
  are measured again and lowered together in whichever task takes the login boot's root job
  under the floor, **Task 11 at the latest**, and will be a smaller number with more real room
  behind it. [ruling B, 78-B1] The arithmetic (builder check): the login root has 93 998
  frames; Task 10's files (headers 1 104 KiB, `tcc` at most 450, the rest at most 150) take
  about 430, to about 93 560, still over the floor; Task 11's `libc.a` (2 446 KiB) and static
  start file (300 to 900 KiB) take about 850 more, to about 92 700, under it. The login
  configuration still fits at 92 000 (`consoles_fit_the_memory` takes 77 824 frames; half the
  root for the reserves is 46 000). The close records the final number.
- **Tests.** ktests: the image object's frames are the module's; the root job is charged
  nothing for either object; dropping the last handle and mapping frees no frame; a write, a
  writable mapping and a pin are refused through a forged `WRITE` handle. The login boot's
  room line is recorded before and after.

### 5.2 The kernel: frozen objects and the code authority

Three additions. The call's number and argument order are the plan's; the rules are fixed.

1. **A frozen state.** A memory object with pages of its own can be *frozen*. The flag lives
   with the object's use counts, under the same lock. A frozen object refuses a kernel write
   (`vmo_write`), a writable mapping and a DMA pin for good (`Invalid`), whatever rights a
   handle has. There is no way back. It is a state, not a new kind: slicing, reading, mapping
   and the loader's sharing work on it as on the image.
2. **`vmo_freeze(code, vmo)`.** Freezes `vmo` and returns a **new handle** to it with `READ`,
   `MAP`, `EXECUTE`, `DUPLICATE` and `TRANSFER`, never `WRITE`.
   - `code` must be the code authority with the right `CODE` (below).
   - `vmo` needs `READ`, `WRITE` and `DUPLICATE`: only someone who could write it may end all
     writing, and the result is a second handle.
   - The object must have pages of its own, all there: not a slice, not fill-on-touch, not
     device memory or the framebuffer (`Invalid`).
   - It must have no writable mapping, no write under way and no pin at that instant (`Busy`).
     The check and the flag are one step under the lock. A writable mapping stops counting
     only after its pages are out of every TLB (M14's order), so when the check passes no core
     can still write the pages.
   - A call that fails has changed nothing (the handle slot is taken first).
   - The caller's old handle stays; its `WRITE` is dead. Nothing is charged anew: the frames
     stay charged to whoever made the object.
3. **The code authority.** A kernel object like the hardware and identity authorities. `init`
   gets one handle to it at boot, `code_authority`, with a new right bit **`CODE`** ("on the
   code authority: may freeze a memory object into code"). `init` passes a duplicate to a
   direct child whose configuration says `grants = code_authority`; `sumi-config` refuses the
   grant anywhere else, as for `system_image`. In the shipped and login configurations
   exactly one service has it: `ramfsd`. [ruling D]

What holds afterwards:

- A handle with `EXECUTE` names an object nobody can write: the image (frozen at boot), a slice
  (never written), or an object frozen through the authority.
- No call adds a right to an existing handle. `vmo_freeze` is the one call that returns a
  handle with a right its source lacked, and it gives `EXECUTE` only in exchange for the end
  of every write.
- A program without the authority cannot make code from memory it wrote. It writes a file and
  asks the file's server.
- A configuration without the grant is a system on which no user code runs; nothing else needs
  changing.

One sentence of the ABI's own text becomes false and is reworded with the call (Task 3):
`SYS_VM_PROTECT`'s doc in `sumi-abi` says "`EXECUTE` exists only on objects that never had
`WRITE`". After `vmo_freeze` it reads: `EXECUTE` exists only on objects that can never be
written again (the image, slices, frozen objects). [ruling B, 78-B10]

Where the flag lives (builder check, read): the counts of writable mappings, writes under way,
executable mappings and pins are one record under one leaf lock (`Uses`,
kernel/src/object/memory.rs), and a mapping leaves the counts only after its pages are out of
every TLB. So the frozen flag has its home there and the `Busy` check is sound as written.

Tests (ktests, with a ring-3 test program as for slices): rights of the new handle; every
refusal and the order of the checks; `Busy` while a writable mapping, a write or a pin exists,
and success once they are gone; after the freeze `vmo_write`, `MAP_WRITE` and `dma_pin` are
`Invalid` through the old handle; the frozen object maps executable, a slice of it too; a
program loaded from it shares its pages; no authority, or one without `CODE`, is refused; a
race test (one thread maps writable while another freezes: exactly one wins).

### 5.3 `ramfsd`: snapshots and the execute bit

- `ramfsd` is granted `code_authority`.
- **A new file request, `GetSnapshot`.** [ruling D] It carries a **quota**, like `GetVmo`. The
  reply carries the file's size and one handle: a frozen copy of the file as it is at that
  moment, whole pages, zeros after the file's end, with `READ | MAP | EXECUTE | DUPLICATE |
  TRANSFER`. An empty file gives no handle, as with `GetSlice`.
  - Why not `GetSlice`: that request means "the file's own pages, nothing copied, no quota".
    A file of `ramfsd` lives in its heap, so a snapshot is a copy and somebody must pay.
  - Why not `GetVmo`: that request means "a copy, for any use" and `Command` falls back to it
    for `/boot`. Giving it a permission check on one server would make one request mean two
    things. `ramfsd` goes on answering `GetVmo` and `GetSlice` with `UNSUPPORTED`.
- **How it is made.** `vmo_create_charged(quota, size)`, the file's pages written in,
  `vmo_freeze`, the writable handle closed, the frozen one sent. `ramfsd` serves one request at
  a time (builder check: it runs one thread; nothing in it starts another), so the copy is the
  file at one instant. A quota too small is the kernel's `NoMemory`, sent on as `NO_SPACE`.
- **Who may ask: the execute bit.** [decided: the bit is required; ruling D: who checks]
  `ramfsd` answers only on a file connection that may read, and only if the connection's
  identity has **execute** permission on the file by F1's one rule (the owner's bits for the
  owner, else the group's, else the others'). Otherwise `ACCESS_DENIED`. Root is not special
  (N10). The kernel knows nothing of modes.
  - The bit means: "this file, which a user can write, may become code". It is asked for
    programs and libraries alike. (Linux asks it for programs only; the owner asked for
    both.)
  - Files of the image and the ramdisk are not asked for it: they are code by being in a
    read-only image, as in 7.7. `/sys/lib`'s libraries stay mode 0644 and load.
- **Who pays.** The asker, through its quota: the frames and the object's record are charged to
  the asker's job until the last handle and mapping of the snapshot are gone. A snapshot is
  not counted in the file owner's quarter (F2): it is not `ramfsd`'s memory.
- **No cache.** Every `GetSnapshot` makes a new object. Two starts of one file are two
  snapshots. Simple, and each is paid by whoever asked; sharing them needs an answer to "who
  pays for a snapshot three sessions map", which can wait for numbers.
- **Later writes.** The file can be written, cut, renamed or removed while programs run from a
  snapshot of it; they keep the old bytes. No write is refused (Linux refuses with `ETXTBSY`;
  the effect on running code is the same).
- **Modes.** A new file is 0644 as before. `SetMode` exists already (the owner alone may
  change a mode). It is a directory request that names a path (builder check:
  crates/sumi-proto/src/dir.rs), so whoever has the path can ask; no new request is needed
  for `chmod` or for `open`'s mode (5.4). A small tool `chmod` (octal modes and
  `[ugoa][+-=][rwx]`) joins `/bin`.
- Without the grant (`code_authority` missing from its handles) `ramfsd` answers
  `UNSUPPORTED`, and the system behaves as 7.7 did.

Tests: host tests in `sumi-ramfs` for the permission rule (owner, group, others, root without
the bit); `sumi-proto` codec tests; and in a boot (5.4).

### 5.4 `std`'s `Command` and `sumi-posix`

**`Command`** asks for a program's file in this order: `GetSlice` (the image: shared, nothing
copied); on `Unsupported`, `GetSnapshot` with a quota of the file's size; on `Unsupported`
again, `GetVmo` (`/boot`). `AccessDenied` from `GetSnapshot` is the end: the error is
permission denied, the shell's status 126, and there is no fall-back. The other two file
servers need no change for this order (builder check): `init`'s `/boot` and `sysfsd` are
`sumi-bootfs` trees, which answer any request they do not know with `UNSUPPORTED`, and the
quota that came with a `GetSnapshot` is closed with the message. The run-time linker is
fetched as before, with `GetSlice` alone, from the one path. The kernel shares a snapshot's
read-only and executable segments exactly as it shares the image's (its handle has `EXECUTE`
and `MAP`), and copies the writable ones.

So a started user program costs its starter's job the snapshot (the file's size in pages) for
as long as it runs, and its own job the writable pages.

**`sumi-posix`**

- **`mmap` of a file.** One object per descriptor. At the first mapping to read or to run,
  `sumi-posix` asks the file's server for the file's own object (`GetSlice`), and if there is
  none for a snapshot (`GetSnapshot`, with a quota from its own job: `quota_create(pages)`
  charges the caller's job and needs no job handle, builder check). With either, every
  mapping of that descriptor comes from that one object: read-only and executable pages
  mapped in place, private writable ones copied out of it. With neither (no execute bit, or a
  server that has neither request) mappings are copies read from the file as today, and
  `PROT_EXEC` is `EACCES`. So a library is loaded from one moment of its file. [ruling D]
- A marked start (A8, `sudo`) is unchanged: code only from a descriptor opened through `sys`;
  any other is refused before its server is asked.
- `PROT_WRITE | PROT_EXEC`, anonymous `PROT_EXEC` and `mprotect` adding execute stay refused.
- **`open` honours the mode.** A file that `open(O_CREAT, mode)` creates gets
  `mode & ~umask`. `sumi-posix` creates it exclusively first and sets the mode when that
  succeeds; if the file was there, it opens it and the mode is not touched (as POSIX says).
  The process has a `umask`, 022 at start. TCC's 0777 becomes 0755. [ruling D] `sumi-posix`
  has the path when `open` runs, and `SetMode` takes a path, so create-exclusive-then-`SetMode`
  needs nothing new from any server (builder check).
- **New calls:** `chmod` (the server's `SetMode`), `umask`, and `readlink` (`EINVAL` for a
  path that exists, since Sumi has no links, else `ENOENT`: musl's `realpath` then works, and
  TCC's `#pragma once` with it). `fchmod` stays unanswered.
- `LD_LIBRARY_PATH`, `LD_PRELOAD` and run paths may now name `/tmp` and homes, for an
  unmarked program.

Tests. Host tests of `sumi-posix`: `non_image_file_is_never_executable` becomes three (a file
with a snapshot maps executable from it; one refused a snapshot never does; the data segment
is copied from the same object); the mode and `umask` rules; the three calls;
`secure_maps_code_only_from_sys` stays as it is. A new boot **`fude-code`**, with no compiler
in it: a copy of `/bin/chello` in `/tmp` does not start without the bit (126, the message) and
starts with it; a copy of the image's test library in `/tmp` loads through `LD_LIBRARY_PATH`
and by `dlopen` with the bit and not without; a program that prints, waits and prints again
has its file overwritten in place between the two lines and prints the old second line, and a
new start prints the new one; `GetVmo` and `GetSlice` on a `/tmp` file are still
`UNSUPPORTED` (`stdfs`' case, renamed); the frames a started copy costs are printed.

The tools for that boot are mostly there (builder check): `/bin/cp` makes the copy and the
overwrite in place. No program prints, waits and prints yet, so one is chosen [ruling B,
78-B9]: a small C test program of the login image, `cwait`. The copy of it in `/tmp` is
overwritten with another program of the image (`chello`), so the old text and the new are
told apart without a second build.

### 5.5 `spawn` asks `EXECUTE` (Task 4, can be cut)

- `spawn` refuses a program object, or a run-time linker object, whose handle lacks `EXECUTE`
  (`AccessDenied`, logged with the child's name). `MAP` decides, as now, whether pages are
  shared or copied.
- `init` freezes the copies it makes of the ramdisk's programs before it starts its children,
  and its `/boot` server freezes each `GetVmo` copy. `init` holds the code authority anyway.
  The supervisors and `Command` change nothing: the handles they are given now carry
  `EXECUTE`.
- The kernel tests' ring-3 programs that spawn from objects of their own get a code authority
  from the test harness.
- Services must cost what they cost today: whether `/boot`'s copies are handed out so that
  the loader copies them (as now) or shares from them is the builder's, by measurement; the
  default is "as now", so no reserve moves.
  - The mechanism (builder check, read): the loader decides on the handle's rights alone. It
    shares when the handle has `EXECUTE` and `MAP` and copies otherwise. A frozen copy's
    handle has both, so it would be shared by default. To keep "as now", the handle given to
    `spawn` is a duplicate **without `MAP`**: `EXECUTE` passes the new check, and the loader
    copies.
  - Nothing a receiver could do before is lost by the freeze: `GetVmo`'s copies already
    carry no `WRITE` (`answer_get_vmo` hands out `READ | MAP | DUPLICATE | TRANSFER`).
- If the count of affected tests is too high, the task is dropped. Then the open gap "R1 for
  whole programs" stays in `docs/invariants.md`, reworded: the kernel still runs whatever
  object a holder of a job with `SPAWN` hands in, and no user-written program is given such a
  job.

### 5.6 TCC: source, build, patches

**Source.** [decided] `third_party/tcc/` holds upstream's tree at `mob` 79ba990 without
`tests/`, `win32/` and `examples/` (ruling D: nothing Sumi builds reads them; the other
targets' code generators stay, for the ARM port). `COPYING` (LGPL 2.1) and `RELICENSING` stay.
`third_party/tcc/SUMI.md` records the commit, what was left out, the configuration, every
patch with its reason, and the licences: LGPL 2.1 for the compiler; `lib/libtcc1.c` GPL 2+
with a link exception; **`lib/atomic.S` GPL-3.0-or-later with the GCC Runtime Library
Exception 3.1, kept in `libtcc1.a`** [decided]; `include/stdatomic.h` Apache-2.0 with the LLVM
exception. The overall design's line "its runtime `libtcc1` carries a link exception" is
amended to name both exceptions.

**Build.** [ruling C] `cargo xtask` compiles `tcc.c` as one unit (`ONE_SOURCE`) with the Mac's
clang for Sumi's C target, with a hand-written `config.h` in `third_party/tcc/sumi/`, and links
it as an ordinary dynamic C program, `/sys/bin/tcc`. TCC's `configure` and `Makefile` are
never run. `libtcc1.a` is built on the Mac too: clang compiles upstream's x86-64 list
(`libtcc1.c`, `stdatomic.c`, `builtin.c`, `va_list.c`, `dsohandle.c`, `alloca.S`,
`alloca-bt.S`, `atomic.S`; not `runmain`, `tcov`, `bt-*`, `bcheck`) as position-independent
code, and xtask archives them.

**Archives need a symbol index** (builder check, read). TCC reads an archive through its GNU
symbol index only: the first member must be `/` or `/SYM64/`. With no index it loads nothing
and says nothing, and the fault shows up later as an unresolved name. So `libtcc1.a`, and
every archive of 5.7, is written the way `libc.a` already is: `llvm-ar --format=gnu rcs`.

`config.h` says: target x86-64; musl; PIE on; bounds checking, backtraces and the semaphore
lock off; predefined macros read at run time from TCC's own `tccdefs.h` instead of a
generated header (ruling D: no generator has to run on the Mac); and the paths of 5.7.

**A second build, for the Mac.** [ruling D] xtask also compiles the same source as a cross
compiler that runs on the Mac and writes x86-64 ELF (it is not "native", so it has no `-run`
either). Only xtask's host tests use it: they compile small programs against the files the
image will hold and run the layout checks on the result in seconds. Nothing it writes ships
(a cross TCC on a machine without 80-bit `long double` folds such constants less exactly).
The Mac build needs no patch to lose `-run` (builder check, read): with the x86-64 target set
on an Apple host, `tcc.h` does not define `TCC_IS_NATIVE`. Patch 1 matters for the build that
runs on Sumi alone, where the host and the target are both x86-64.

**Patches** (each a marked change in the file, listed in `SUMI.md`):

1. **No `-run`.** [decided; ruling C] `tcc.h` does not define `TCC_IS_NATIVE` under Sumi's
   configuration. `-run` then gives TCC's own error, and `tccrun.c` and the `dlopen` path
   compile to nothing.
2. **RELRO ends on a page.** [ruling C] The linker pads after the last RELRO section, and the
   `PT_GNU_RELRO` header's size reaches the page's end. musl and Sumi's starts round the end
   down, so an unpadded run leaves its last page writable.
   - What has to grow is the **segment**, not only the header. [ruling B, 78-B3] TCC gives
     the RELRO sections a `PT_LOAD` of their own (read: the RELRO mark is among the flags
     that start a new header) and the data that follows starts on the next page. Sumi's
     layout rule wants the whole `PT_GNU_RELRO` run inside one writable `PT_LOAD`. So the
     padding is real bytes after the last RELRO section: the RELRO `PT_LOAD`'s size in the
     file and in memory reaches the page's end, and the `PT_GNU_RELRO` header's with it.
3. **`PT_GNU_STACK` always, read-write.** [ruling C] Written for every program and library,
   never executable, whatever the inputs carry. The patch gives the header **no size**
   (builder check): TCC writes `p_memsz` 0, which `sumi-elf` reads as "asked for nothing", so
   a TCC program gets the default 8 MiB main stack.
4. **`-static` writes a fixed-address file.** [ruling D] With PIE on, `-static` drops the
   `ET_DYN` mark (4.3).
5. **`-static` links Sumi's start file** in place of `crt1.o` (5.8). [ruling D]
6. **`__ehdr_start`.** [ruling D] The linker defines it, the address of the file's first byte
   in memory, as GNU ld and lld do. `sumi-posix`'s static start reads its headers there.

Left as upstream, untested: `-g` (TCC writes debug sections; nothing on Sumi reads them).
Kept and tested: `tcc -ar`, `-c`, `-E`, `-shared`, `-static`, `-l`, `-L`, `-I`, `-Wl,-rpath`.
Failing with TCC's own message: `-run`, `-b`, `-bt`, `-m32`.

No patch is needed for the `PT_PHDR` rule (builder check, read): a program with an
interpreter gets `PT_PHDR` and `PT_INTERP` from TCC as it is, and a `-shared` library gets no
`PT_PHDR`, which the library rule does not ask for. Patches 2 and 3 are the only ones the
dynamic layout checks need.

Tests (host, with the Mac build): `-run` is refused; a dynamic hello passes
`check_layout_dynamic` and a `-shared` library `check_layout_library` (which they fail without
patches 2 and 3); the dynamic output is `ET_DYN` and holds no copy relocation (5.9); the
vendored tree's patched files differ from upstream only where `SUMI.md` says (checked by
hand, as T7).

### 5.7 Paths and what the image holds

Compiled into `tcc` [ruling C]:

| What | Where |
|---|---|
| TCC's own folder (`{B}`) | `/sys/lib/tcc` (`libtcc1.a`, `include/`) |
| Headers | `/sys/lib/tcc/include`, then `/sys/include` |
| Libraries | `/sys/lib/tcc`, then `/sys/lib` |
| Start files | `/sys/lib` |
| Run-time linker named in programs | `/sys/lib/ld-musl-x86_64.so.1` |

`C_INCLUDE_PATH`, `CPATH`, `LIBRARY_PATH`, `-B`, `-I` and `-L` work as upstream.

New in the image (shipped, login and Doom images; not services, consoles or the kernel-test
build):

- `bin/tcc`, and `bin/cc` as a second name of the same file; `bin/chmod`.
- `lib/tcc/libtcc1.a`; `lib/tcc/include/` (TCC's ten headers, `tccdefs.h` among them).
- `include/`: musl's 217 headers and `sumi/interrupt.h` (`HEADERS_IN_IMAGE` goes on; `stdfs`'
  `sys_tree` checks them again).
- `lib/libc.a` (musl's, as built) and `lib/crt1-static.o` (5.8).
- `lib/libm.a`, `libpthread.a`, `librt.a`, `libdl.a`, `libutil.a`, `libcrypt.a`,
  `libresolv.a`, `libxnet.a`: empty archives, as musl installs them, so `-lm` works.
- Login image only: `share/test/tcc/` (the test sources) and the checker of 5.9.

Which task adds what [ruling B, 78-B1]: Task 10 adds everything above **except** `libc.a`,
`crt1-static.o` and the eight empty archives. Those three come with Task 11, which builds the
start file and is the first to link against them. (Between the two tasks `-lm` finds no
`libm.a`; no step of Task 10 uses it.)

Already there: `libc.so` under its two names, `crt1.o`, `Scrt1.o`, `crti.o`, `crtn.o`, the
linker's path file. TCC links `crt1.o`, `crti.o`, the objects, `-lc` (it finds `libc.so`),
`libtcc1.a`, `crtn.o`; musl takes the name `libc.so` for itself.

Size, estimated until built: headers 1 104 KiB (measured); `libc.a` 2 446 KiB (measured);
`tcc` 300 to 450 KiB; the static start file 300 to 900 KiB; the rest under 150 KiB. About
5 MiB, held once, against 15.9 MiB given back.

### 5.8 The static start

- **The start file** `/sys/lib/crt1-static.o` is `sumi-posix` built for a static program (the
  build clang's static C programs use today), linked on the Mac into **one relocatable
  object**: everything `_start` and musl's system-call hook reach, sections merged by name
  (`.text.*` into `.text`, and so on), debug information and local symbols stripped. It
  defines `_start`, which does what it does for `chello-static` now: relocates nothing in a
  fixed-address file, protects the RELRO run, reads the bootstrap message, builds the
  start-up vector on the heap and calls musl's `__libc_start_main`. [ruling D]
  - Why one object and not `libsumi_posix.a`: the Rust library and `libc.a` need each other,
    and TCC searches one archive at a time (read: it loops inside an archive, not across
    two). And TCC makes one output section per input section name (read), so thousands of
    `.text.<function>` sections would each become a section of the program.
- `tcc -static` then links `crt1-static.o`, `crti.o`, the objects, `libc.a`, `libtcc1.a`,
  `crtn.o` into an `ET_EXEC` file at 0x400000 with no interpreter. `Command` starts it like
  any program; the kernel accepts it (M9).
- What a static TCC program has and lacks: W^X, RELRO protected by its own start, a random
  stack, heap and mappings; **no random base for its own code and data**; and all of
  `sumi-posix` inside it, since TCC drops no unused section (expect several hundred KiB for
  hello; measured in Task 11).

- **What the RELRO run of a static TCC program covers** [ruling B, 78-B4] (read). Less than
  in a file clang links. TCC puts in the run: the address table (`.got`), the start and end
  arrays, thread-local data, and its own constant data *when that needs run-time
  relocations*. It files clang's `.data.rel.ro*` sections as plain data. So in a static TCC
  program the `.data.rel.ro` of `libc.a` and of the start file **stays writable**. This is a
  property of the static output, weaker like its fixed code address (section 8); nothing
  that gets built changes.
  - A constant table of pointers in a static TCC program needs no run-time relocation (the
    addresses are fixed), so TCC puts it in read-only data, not in the run. The boot step
    below therefore shows **read-only data**, and is worded so. The dynamic step in `fude-tcc`
    does show RELRO: there the table has relative relocations.
- **The work starts on the Mac** [ruling B, 78-B2]. Whether TCC's linker can take clang's and
  rustc's objects at all (risk 2) is first seen in Task 11, because the start file and
  patches 4 to 6 are made there. So Task 11 begins with the Mac build and no boot: (1) see
  risk 8's claim, that an unpatched `-static` with PIE writes a file that cannot start; (2)
  patch; (3) link a static hello and run the fixed-address check. Only then the image and
  the boot.
- **Snags to expect in that first link** [ruling B, 78-B6], all under risk 2, none a change
  of design:
  - Two strong definitions of one name: `compiler_builtins` inside the start file against a
    member of `libtcc1.a` that TCC pulls in for another name. TCC stops on that.
  - TCC merges input sections by exact name only. `.init_array.NNNNN` priority sections
    would fall outside `__init_array_start` and `_end`, which TCC sets on `.init_array`
    alone; the prelink merges them, as it merges `.text.*`.
  - Stripping the local symbols of a relocatable object must keep the section symbols its
    relocations use.
  - `libc.a` is built with a section per function, so each function of a member TCC pulls
    becomes an output section of its own. Harmless (they all land in the one executable
    segment); merging the start file's sections is tidiness, not a need.

Tests: host (Mac build): a static hello links, is `ET_EXEC`, passes the fixed-address layout
rules (5.9). Boot **`fude-tcc-static`**: static hello compiled, run, its output and status
checked; `tcc -c` twice, `tcc -ar` into a library, a static program linked against it; a
static program that stores to a constant table is killed by a page fault (read-only data,
78-B4); the checker passes the file.

### 5.9 What 7.7 left, and the checks on TCC's output

- **Two kernel tests** (Task 2). [ruling C] (1) A server makes slices of an object and maps
  one into a client; the server's job ends; the client's slice and mapping still read the
  right bytes, and the kernel bytes charged to each job are what M12 says. A stat pair held
  across a restart of `sysfsd` is **not** part of the kernel test [ruling B, 78-B5]: it
  needs a real `sysfsd` and musl's linker, which the kernel-test harness has not. It is
  written down in the follow-ups as documented behaviour (after a restart the server id is
  new, so a pair read before and one read after never match), or as a `stdfs` step if that
  is cheap. (2) An
  out-of-memory sweep over a shared load and over a load with a run-time linker, as the
  existing sweep does for a copied load: at every failing step nothing stays mapped, counted
  or charged.
- **Plan risk 6 of 7.7** (an `ET_EXEC` dynamic program, copy relocations). [ruling D] Ruled
  out, not built: TCC is configured for PIE, so every dynamic program it writes is `ET_DYN`
  and it makes no copy relocation (read: `bind_exe_dynsyms` skips them for PIE); `ET_EXEC`
  comes only from `-static`, which has no linker. A host test pins both facts on a program
  that reads `environ` and `stdout`. The follow-up entry is closed with that reason.
- **The layout rules become shared code.** [ruling D] The rules of `xtask/src/pie.rs`
  (`layout_naming`) move into `sumi-elf` (host-tested as they are now; xtask calls them and
  keeps its messages), with one new kind for a fixed-address static file. A small test
  program in the login image, `elfcheck`, runs them on a file on Sumi. So the boots check
  what TCC wrote *on Sumi* with the very rules the image is built under.
- Still open after 7.8, as recorded: a second library's code measured as one set of frames in
  two processes (TCC is one file, there is no large library yet); a floor for the Doom boot.

## 6. What the tests show

Boots, each planned under 80 s, split further if a measurement says so:

- **`fude-code`** (Tasks 5 and 6): section 5.4. No compiler.
- The compiler's steps are **two boots from the start** [ruling B, 78-B7]. A login and a
  logout alone are a large share of a fude boot (`fude-term`: 53 s for a short list), and the
  list below is about ten groups of typed lines (7.7 measured about 13 s for 230 typed
  characters and three boxes). Long command lines may also live as scripts in
  `/sys/share/test/tcc`.
- **`fude-tcc`** (Task 10): compile and run.
  - `echo 'int main(void){return 7;}' > /tmp/r.c; tcc -o /tmp/r /tmp/r.c; /tmp/r; echo $?`
    gives 7: the milestone, with a redirect;
  - hello with `<stdio.h>` from `/sys/share/test/tcc`, its line and status;
  - a file that includes the forty most used headers compiles;
  - `chmod -x` on the program: refused, 126; `chmod +x`: it works again; a file TCC wrote has
    mode 0755 without any `chmod`;
  - a running TCC-built program whose file is overwritten keeps printing the old text;
  - a TCC-built program that stores to a constant table of function pointers is killed
    (RELRO: the table has relative relocations);
  - `elfcheck` passes the program; `tcc -run x.c` is refused with TCC's message.
- **`fude-tcc-libs`** (Task 10): libraries.
  - `tcc -shared -o /tmp/libt.so t.c`; a program linked `-L/tmp -lt` runs with
    `LD_LIBRARY_PATH=/tmp` and, linked with `-Wl,-rpath,/tmp`, without it; another loads the
    library with `dlopen` and calls it;
  - `chmod -x` on the library: the load fails with musl's message; `chmod +x`: it loads
    again;
  - `elfcheck` passes the library.
- **`fude-tcc-static`** (Task 11): section 5.8.
- The four new boots join the table of fude boots, `FUDE_BOOTS` (a fixed array of six whose
  length two tests assert; both change with it), or get a table of their own with the same
  common checks. [ruling B, 78-B8] The plan says which.
- The login boot: `stdfs`' cases (headers present; snapshot rules through the raw requests).

Kernel tests: 5.1, 5.2, 5.5, and the two of 5.9. Host tests: `sumi-ramfs`, `sumi-proto`,
`sumi-posix`, `sumi-elf` (the moved rules and the new kind), `sumi-config` (the grant), xtask
(TCC's two builds, the image's new files, the patches' effects).

Measured and written down at the close: the room before and after Task 1; the image by part;
`ROOT_FRAMES`; what `tcc hello.c` takes in time, frames, kernel bytes and handles; the size of
a dynamic and a static hello; what a started `/tmp` program costs its starter; every boot's
time.

## 7. Invariants to add and amend

- **H2** (rights only shrink): one sentence more. `vmo_freeze` returns a new handle with
  `EXECUTE` and without `WRITE`; no existing handle gains anything.
- **M5**: an object over boot-module frames frees none; "a program holds the file it runs"
  now also covers a snapshot.
- **M6**, rewritten where it says where `EXECUTE` exists: on the image (frozen at boot), on
  slices, and on the handle `vmo_freeze` returns; a frozen object is never written. With Task
  4: `spawn` asks `EXECUTE` too, so code comes from such objects by every road.
- **M12**: a slice of a frozen object; "a holder of the parent with `WRITE` still writes it"
  is false for a frozen parent.
- **M13**: unchanged. The loader's records of a snapshot's shared segments are loader pages
  like the image's.
- **M14**: "a writable page never becomes executable" is restated: an object becomes
  executable only after it is frozen, and it is frozen only when no mapping, write or pin can
  write it, by counts that fall only after the shootdown.
- **New M15**: a frozen object is never written again, and only a holder of the code authority
  freezes (the rules of 5.2).
- **M9**: fixed-address files are what tests build *and what `tcc -static` writes*.
- **J13**: who pays for shared pages: nobody for the image (boot memory), the asker's job for a
  snapshot.
- **B2**: the modules are used in place, each held once, both objects frozen.
- **B3**: `init`'s bootstrap set gains `code_authority`.
- **B15**: `Command`'s order of requests; with Task 4, the refusal of an object without
  `EXECUTE`.
- **F1**: what the execute bit of a file means, and that `ramfsd` checks it for `GetSnapshot`.
  **F2**: a snapshot is the asker's memory, not the owner's quarter.
- **P4**: the new calls and the mode rule. **P9, P11**: a C program's executable pages come
  from the image or from a snapshot; one object per descriptor.
- **A8**: unchanged in what it locks; its "what it does not cover" now says the gap is
  reachable (section 8).
- **New T8**: TCC is pinned to one commit, built without its own build system, and every
  change is in `SUMI.md`; no `-run`.
- **Trust assumptions**: `ramfsd` is trusted with the code authority.
- **Open gaps**: "P11, R1 for whole programs" is removed (Task 4) or reworded (5.5); the A8
  entry is rewritten; new entries for what section 8 lists as unshown.

## 8. Security

- **What stays true.** No page is writable and executable, ever, in any process. Code is
  frozen before it runs and nothing un-freezes. A program cannot make code of its own memory:
  it needs a file, the file's execute bit, and a server that holds the code authority. One
  configuration line turns user code off.
- **What is new.** For the first time, instructions the system's authors did not write run on
  Sumi. Every system call can now be made with any arguments by a hostile program. The kernel
  was built for that (handles, quotas, checked copies) and its tests attack it from ring 3,
  but until now every real caller was Sumi's own code.
- **The execute bit is a guard, not a wall.** Anyone who can write a file and set its mode can
  run it, as on Linux. The bit stops accidents and gives policy a place to stand.
- **The `sudo` gap is reachable from this phase on.** [decided: accepted until 7.6] A program
  started through `sudo` still fetches the programs *it* starts through the asker's view
  (A8, 7.7's ruling R4). A user can now write a program that serves a fake view, call
  `/svc/privilege` with it, and after one approved password box choose the code that runs as
  root one step down. The owner: "It's fine, it's acceptable. No one uses the system anyway so
  we can accept the risk and continue as we were." 7.8 does not fix it and does not fence
  `/svc/privilege` off. 7.6 closes it, first on its list. Task 4 does not close it either: the
  fake view can hand over a real snapshot of the user's own program.
- **What `privd` still refuses.** `sudo /tmp/x` is refused as before: `privd` runs as root
  only programs below `/bin`, `/sys` and `/boot`.
- **`ramfsd` holds the code authority.** A bug there could freeze the wrong bytes for whoever
  asks. It cannot change code that exists: frozen objects and the image refuse every write.
- **Static TCC programs have a fixed code address** (4.3), **and the `.data.rel.ro` of the
  libraries inside them is not protected** (5.8, 78-B4): tables of pointers that are
  read-only after start in a program clang links static stay writable in one TCC links
  static. The RELRO run TCC does make (the address table, the start and end arrays) is
  protected. Dynamic programs are not affected: `libc.so` is linked by `rust-lld`.
- **TCC reads hostile input** with its user's rights and no more.
- **Memory.** A compile and each start are charged to the session's job; the session's cap
  bounds them. A snapshot request makes `ramfsd` copy up to one file (at most a user's
  quarter) while other requests wait.

## 9. Done when

1. `cargo xtask test` passes three times in a row with the four new boots, none over 80 s.
2. On `cargo xtask run`, a person logs in, writes a C file with a redirect, compiles it with
   `tcc` (or `cc`), runs it; builds and loads a shared library; builds a static program.
3. The image and the ramdisk are each held once, and the numbers are in the follow-ups file.
4. `docs/invariants.md` holds section 7's changes with their tests; the follow-ups file lists
   what stayed open and says, at the top of 7.6's list, that the `sudo` gap is now reachable.
5. `third_party/tcc/SUMI.md` lists every patch and licence.

## 10. Tasks

Kernel tasks first; they go to the strongest model. Each task is one reviewable change with
its own test.

1. **Kernel: the modules in place.** Deliverable: 5.1, with the internal frozen state. Test:
   its ktests; the login boot's room recorded before and after; the full suite.
2. **Kernel: the two tests 7.7 left.** Deliverable: 5.9's ktests, and a fix for whatever they
   find; the stat pair across a restart of `sysfsd` written down as documented behaviour
   (78-B5). Test: themselves, each broken once by hand.
3. **Kernel: `vmo_freeze` and the code authority.** Deliverable: 5.2; the call in `sumi-abi`,
   `sumi-sys`, `sumi-rt`; `init` passes the grant; `sumi-config` knows it; `SYS_VM_PROTECT`'s
   doc reworded (78-B10). Test: 5.2's ktests; `sumi-config` host tests.
4. **Kernel and `init`: `spawn` asks `EXECUTE`** (can be cut). Deliverable: 5.5. Test: ktests
   for the refusal on both objects; every boot still starts its services; the reserves
   unchanged.
5. **Snapshots: `GetSnapshot`, `ramfsd`, `Command`, `chmod`.** Deliverable: 5.3 and
   `Command`'s part of 5.4; the tool; the test program `cwait` (78-B9). Test: host tests
   (`sumi-proto`, `sumi-ramfs`); the boot `fude-code` with its Rust-side steps (the copied
   `chello`, the bit, the overwrite); `stdfs`' renamed case.
6. **`sumi-posix`: code from snapshots, modes, three calls.** Deliverable: the rest of 5.4.
   Test: its host tests; `fude-code`'s library steps (`LD_LIBRARY_PATH`, `dlopen`, the bit).
7. **TCC's source in the repository.** Deliverable: `third_party/tcc/` unpatched, `SUMI.md`,
   the licence notes, the overall design's amended line, invariant T8. Test: the tree equals
   upstream's commit less the three folders (a recorded command).
8. **The layout rules in `sumi-elf`; `elfcheck`.** Deliverable: 5.9's move, the fixed-address
   kind, the test program. Test: the moved host tests pass unchanged; new ones for the new
   kind; every image check prints what it printed.
9. **xtask builds TCC, twice; patches 1 to 3.** Deliverable: `tcc` for Sumi, the Mac build,
   `libtcc1.a`, `config.h`. Test: 5.6's host tests.
10. **TCC in the image; the boots `fude-tcc` and `fude-tcc-libs`.** Deliverable: 5.7 without
    `libc.a`, `crt1-static.o` and the empty archives (78-B1): headers on, `tcc`, `cc`,
    `libtcc1.a`, TCC's headers, the test sources, `elfcheck`; the two boots (78-B7) in the
    boots' table (78-B8); `ROOT_FRAMES` and the floor lowered together here only if this
    task takes the login root under the floor. Test: the two boots; `stdfs` `sys_tree`; the
    image host tests.
11. **Static output.** First, on the Mac build alone (78-B2): risk 8 seen on the unpatched
    `-static` output, then patches 4 to 6, the start file with the snags of 5.8 (78-B6), a
    static hello linked and checked. Then: `libc.a`, `crt1-static.o` and the empty archives
    in the image; `ROOT_FRAMES` and the floor measured again and lowered together (78-B1);
    the boot `fude-tcc-static`, its store step worded as read-only data (78-B4). Test: its
    host tests; the boot.
12. **Close.** Deliverable: invariants, follow-ups (the `.data.rel.ro` gap and the stat pair
    among them), measurements (section 6, the final `ROOT_FRAMES`), the rulings file. Test:
    three full runs.

## 11. Risks

1. **musl's headers under TCC.** Not tried. A header TCC cannot parse fails the forty-header
   step; the fix is a define in `config.h`, or the header is named in the follow-ups.
2. **TCC's linker against clang's and rustc's objects** (static). It has never read these
   files: relocation kinds, section counts, speed. The Mac build shows it in **Task 11's
   first step** (78-B2: not in Task 9, since the start file and patches 4 to 6 do not exist
   before Task 11), before any boot depends on it. The snags known in advance are in 5.8
   (78-B6). Fall-back: static slips to a follow-up phase; dynamic does not depend on it, and
   Task 11 is the last feature task.
3. **Time under QEMU.** A compile reads dozens of files through messages; a static link reads
   a 2.4 MiB archive and writes a large file. If one step takes many seconds the boots are
   split again.
4. **Task 4 is wide** in tests. It is the last of the kernel tasks, nothing later needs it,
   and it can go.
5. **The module's frames.** The design assumes page-aligned modules whose pages hold nothing
   else, which Limine gives. Another loader, or the Pi, may not; the kernel asserts it at
   boot. Fall-back: approach b of 4.2 on that machine.
6. **`libtcc1.a` built by clang** is upstream's less-used road. Fall-back: build it with the
   Mac build of TCC, as upstream does.
7. **TCC's allocations.** Each `mmap` in `sumi-posix` is a memory object; a large compile may
   meet the session's kernel-byte cap or the 4096 handles. Measured in Task 10.
8. **Patch 4 rests on reading**, not on a run: that `-static` with PIE writes a file that
   cannot start. Task 11's first step is to see it, on the Mac build (78-B2).
9. **A snapshot per start.** A large program in `/tmp` costs its size in `ramfsd` and again
   for each run. Fine for what TCC writes; a cache is the follow-up if it hurts.
10. **`mob` moves.** The commit is pinned; six patches are re-applied by hand on an update.
11. **The first hostile ring-3 code** (section 8) may find kernel bugs no test did.

## 12. Left to the builder

- The system call's number, its argument order, the right bit's value, the request's ordinal.
- Whether `vmo_freeze` on an object already frozen is an error.
- The exact form of the frozen flag, and how the borrowed frames are told from owned ones.
- How `sumi-posix` creates-then-sets a mode, and whether `access(X_OK)` reads the bits.
- Whether `/boot`'s frozen copies are shared or copied by the loader (5.5).
- How the static start file is linked (which roots, whether unused sections can be dropped in
  a relocatable link), and its name.
- The clang flags for `tcc.c` and for `libtcc1`'s files. (How xtask writes archives is
  answered in 5.6: `llvm-ar --format=gnu rcs`, as for `libc.a`.)
- The forty headers; the test sources; which of the two compiler boots carries which step
  (78-B7); whether the new boots extend `FUDE_BOOTS` or get a table (78-B8).
- Whether the stat pair across a restart of `sysfsd` gets a `stdfs` step or only its line in
  the follow-ups (78-B5).
- Where `elfcheck` lives (its own program or a subcommand of an existing test program).
- The wording of every refusal a person can see.

## 13. Decisions

**The owner's** (2026-12-10 unless said), in their words:

- Version: TCC `mob` at 79ba990. "Yes mob". Source in the repository: "Commit it to the repo".
- `lib/atomic.S` and its licence stay in `libtcc1`: "Sure keep it".
- No `tcc -run` (2026-12-09).
- The execute bit is required to start or load a file of `/tmp` or a home: "Yes ofc".
- Static output must work: "I would love for static to work with to tbh. Growing the image is
  totally fine".
- C programs are dynamic by default, static allowed (2026-12-09, phase 7.7).
- User code runs through frozen snapshots, programs and libraries alike, and 7.7's R1 is
  revisited that way: "Yes that sounds perfect".
- The `sudo` gap is accepted until 7.6, and the order stays 7.8 then 7.6: "It's fine, it's
  acceptable. No one uses the system anyway so we can accept the risk and continue as we
  were."
- The go: "spec plan and build without requiring my input".

**The controller's rulings, adopted** (cost if wrong):

- 78-C1. Room first, from the modules, never from `-m`. *Cost:* if a machine's loader does not
  give usable module frames, that machine keeps the copy (risk 5).
- 78-C2. A kernel task at the head for 7.7's two missing tests. *Cost:* a task before any
  feature; a defect they find is fixed first and delays the rest.
- 78-C3. Three TCC patches (`-run` off, RELRO's end, `PT_GNU_STACK`). *Cost:* three places to
  re-apply at every update of TCC.
- 78-C4. The search paths of 5.7. *Cost:* they are compiled in; a change is a rebuild; `-B`,
  `-I`, `-L` override them meanwhile.
- 78-C5. Left out: bounds checking, backtraces, the semaphore lock, `-m32`/`-m64`. *Cost:*
  `-b` and `-bt` give an error until signals exist (phase 13) and someone turns them on.
- 78-C6. TCC built by xtask with clang as one unit and a hand-written `config.h`. *Cost:* a
  configuration macro upstream adds later is missed until someone reads its `configure`.
- 78-C7. The proofs are boots that compile and run on Sumi, none over about 80 s. *Cost:*
  four more boots in every full run (78-B7; about a minute and a half of wall time with
  three jobs).
- 78-C8. 7.7's plan risk 6 is handled or ruled: ruled out, 5.9 (78-D12).

**My rulings** (cost if wrong):

- 78-D1. The modules back their objects in place (4.2 a), frozen from birth. *Cost:* one more
  way an object's frames are owned; if it proves fragile, approach b gives the same room.
- 78-D2. Frozen is a state; one call `vmo_freeze`; the right `CODE` on a new `code_authority`;
  only `ramfsd` is granted it. *Cost:* a second service that needs to make code (Kura, a
  package installer) needs the grant too; a wrong choice here is an ABI change.
- 78-D3. A new request `GetSnapshot`; one snapshot per ask, paid by the asker, no cache;
  `ramfsd`'s `GetVmo` and `GetSlice` stay `UNSUPPORTED`. *Cost:* every start of a user
  program costs its file's size again in memory.
- 78-D4. `ramfsd` checks the execute bit, by F1's rule, with no root exception, for programs
  and libraries; image and ramdisk files are not asked. *Cost:* a library copied to `/tmp`
  without the bit fails to load where Linux would load it.
- 78-D5. `spawn` asks `EXECUTE` (Task 4, can be cut). *Cost:* test churn; if cut, whole-program
  R1 stays a convention.
- 78-D6. Static output is a fixed-address file with `sumi-posix`'s start as one prelinked
  object; no `libsumi_posix.a` in the image. *Cost:* no random code address for static TCC
  programs; large static files; if TCC cannot link the object, static slips (risk 2).
- 78-D7. Three more TCC patches (4 to 6). *Cost:* six to carry, not three.
- 78-D8. TCC reads its predefined macros from `tccdefs.h` at each run. *Cost:* one more small
  file per compile; `tcc` fails without `/sys/lib/tcc/include` (it would anyway).
- 78-D9. `-g` stays as upstream, untested; `tcc -ar` is kept and tested. *Cost:* `-g` may
  write sections something later trips on; one more boot step for `-ar`.
- 78-D10. A second build of TCC runs on the Mac, for xtask's tests only. *Cost:* TCC's code
  runs on the build machine during tests (as brush's does); if unwanted, the same checks run
  only in boots and layout faults are found a minute later.
- 78-D11. `cc` is a second name of `tcc`; musl's empty `libm.a` and its kin are in the image
  (from Task 11 on, 78-B1). *Cost:* nine tiny entries.
- 78-D12. Risk 6 of 7.7 is ruled out by configuration and pinned by a host test, not built.
  *Cost:* if a later compiler makes `ET_EXEC` dynamic files or copy relocations, the tests are
  owed then.
- 78-D13. `third_party/tcc` leaves out `tests/`, `win32/`, `examples/`. *Cost:* upstream's own
  test suite is not at hand; it is fetched again if wanted.
- 78-D14. `sumi-posix`: `open` honours the mode with a `umask` of 022, by create-then-set;
  `chmod`, `umask`, `readlink` are answered, `fchmod` is not. *Cost* (restated by the final
  review, 2026-12-11): confidentiality. A file created `0600` (`mkstemp` in `/tmp`) is `0644`
  between the exclusive create and the `SetMode`, and `ramfsd` checks read at `open`, so
  another user who opens it in that moment keeps read access after the mode narrows (still
  narrower than 7.7, where every new file stayed 0644). A create that carries its mode would
  close it (a follow-up). And a program that needs `fchmod` gets `ENOSYS`.
- 78-D15. The layout rules move into `sumi-elf` and run on Sumi through `elfcheck`. *Cost:* a
  refactor of tested code with no change in behaviour.
- 78-D16. TCC, the headers and the static set are in the shipped image, not only the test one.
  *Cost:* about 5 MiB of image on every real boot.
- 78-D17. `mmap` in `sumi-posix` keeps one object per descriptor and asks for a snapshot at
  the first read-only or executable mapping. *Cost:* a read-only mapping of a file that has
  the bit costs a whole-file snapshot where a partial copy did.
- 78-D18. Four new boots: `fude-code`, `fude-tcc`, `fude-tcc-libs`, `fude-tcc-static` (three
  before the builder check; 78-B7). *Cost:* as 78-C7.

**The builder check's rulings** (2026-12-10; proposed by the checker, all ten accepted by the
controller; cost if wrong):

- 78-B1. Task 10 adds 5.7's files without `libc.a`, `crt1-static.o` and the eight empty
  archives; those come with Task 11. `ROOT_FRAMES` and `ROOT_FRAMES_FLOOR` are lowered
  together in whichever task takes the login root under the floor, Task 11 at the latest;
  the close records the final number. *Cost:* between the two tasks `-lm` finds no `libm.a`;
  the two constants may move twice; if the estimate is off and Task 10 already goes under
  the floor, Task 10 lowers them and Task 11 does it again.
- 78-B2. Task 11 starts with a static link on the Mac build alone, which also checks risk 8;
  risk 2 is first seen there, not in Task 9. *Cost:* the answer to "can TCC link these
  objects" comes at the last feature task; if it is no, static slips with ten tasks already
  done (nothing of them is undone).
- 78-B3. Patch 2 pads after the last RELRO section, so the RELRO `PT_LOAD` itself reaches
  the page's end and the `PT_GNU_RELRO` header with it. *Cost:* up to a page of padding in
  every file TCC writes; the patch sits in the layout loop, a busier place to re-apply at an
  update than one header.
- 78-B4. The static store step stays and is worded as read-only data; the unprotected
  `.data.rel.ro` of the libraries inside a static TCC program is recorded in section 8 and
  the follow-ups. *Cost:* no boot step shows a static TCC program's RELRO run protected (the
  layout check and the start's own tests stand for it); a wild write in such a program can
  change a pointer table that a clang-linked static program would fault on.
- 78-B5. The stat pair across a restart of `sysfsd` is documented behaviour in the
  follow-ups (or a `stdfs` step if cheap), not a kernel test. *Cost:* if it stays a line of
  text, nothing fails when the behaviour changes; a program that keeps a pair across a
  restart takes one library for two.
- 78-B6. The static-link snags (duplicate definitions, `.init_array.*`, section symbols
  under a strip, a section per function) are part of Task 11's first step. *Cost:* Task 11
  grows by what they need; one that cannot be solved in the prelink is a seventh patch in
  `SUMI.md`, or static slips (risk 2).
- 78-B7. The compiler's steps are two boots from the start, `fude-tcc` and `fude-tcc-libs`;
  four new boots in all. *Cost:* one more login and logout in every full run (about 50 s of
  boot time, a third of that in wall time with three jobs).
- 78-B8. The new boots extend `FUDE_BOOTS`, with the tests that pin its length updated, or
  get a table of their own; the plan chooses. *Cost:* a boot outside every table would miss
  the common host checks of the fude boots; the pinned length changes in two tests.
- 78-B9. `fude-code`'s print-wait-print program is a small C test program of the login
  image, `cwait`; its copy is overwritten with `chello`. *Cost:* one more test program in the
  login image (a page or two).
- 78-B10. Task 3 rewords `SYS_VM_PROTECT`'s doc in `sumi-abi` with the new call. *Cost:* none
  in code; left undone, the ABI's own text would state a rule that is false.
