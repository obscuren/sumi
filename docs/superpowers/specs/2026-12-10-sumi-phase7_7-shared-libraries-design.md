# Phase 7.7: shared libraries and the system image (design)

Written 2026-12-10; the owner gave the go to build on the same day (see section 9). It builds on the owner's answers of 2026-12-09
(the loader talk, and the layout answers given during phase 7.5b) and on how the system works
after 7.5b (main 478a5e4). Each decision is marked [decided] (the owner's), [proposed] (mine,
open until the owner approves this document) or [builder] (left to the plan or the implementer).
A fresh reader checked the draft against the code as someone who has to plan from it; what that
changed is marked "(builder check)". Section 9 lists the four questions only the owner can
answer, and section 10 the calls I made.

## 1. Why

- **Shared libraries.** The owner wants them ("nice to have", loader talk 2026-12-09), and the
  compiler of phase 7.8 (TCC) needs a C library and headers in standard places. Today every C
  program is one static file with its own copy of musl, and a file that asks for a run-time
  linker is refused (`needs shared libraries (phase 7.7)`).
- **A system image.** The owner: standard programs should not live in `/boot` ("fude should go
  in /bin/fude"). `/boot` is the ramdisk; it should hold what starts the system and nothing
  else. Libraries, headers, the shell and the tools belong in a read-only system image, `/sys`.
- **Memory.** Nothing is shared between processes today: `init` hands out a fresh copy of every
  file, and the kernel copies every page of a program into new frames. Two Fudes cost twice
  3.7 MiB of code. A shared C library that every process copies whole would cost more than
  static linking does now, so sharing has to be real for "dynamic by default" to be a gain.

## 2. Goals, non-goals, anti-goals

**Goals**

1. A C program linked against `libc.so` starts, runs and exits on Sumi; so does one with a
   library of its own, and one that calls `dlopen`.
2. C programs are dynamic by default; a static link stays possible and supported. [decided]
3. A read-only `/sys` image holds `/sys/bin`, `/sys/lib` and `/sys/include`; `/bin` is a view of
   `/sys/bin`. [decided: the paths, and that the image comes now]
4. Code pages of files in the image are shared between every process that runs them.
5. `LD_LIBRARY_PATH` and `LD_PRELOAD` work, and are ignored for a program started with more
   authority than its starter. [decided]
6. A program's relocated read-only data (RELRO) is write-protected, for every program, static
   ones included (the gap invariant M6 records today).

**Non-goals**

- Rust programs stay one static file each. [decided] (They gain goals 4 and 6.)
- No C threads, `fork` or `exec` (phase 13). `dlopen` is single-threaded like everything in C.
- No lazy binding, no `prelink`, no library cache file.
- No copy-on-write memory. Writable data of a library is copied for each process, as a
  program's is today; copy-on-touch can come later on 7.5b's fill-on-touch mechanism.
- No A/B slots, no updates of the image on a running system, no Kura volume (phase 10 and later).
- No `/apps` yet.
- Starting a program a user has just written (`/tmp`, `/home`) is phase 7.8's first item.

**Anti-goals** (the design fails if any of these becomes true)

- Memory that is, or ever was, writable becomes executable.
- The kernel resolves a path, or parses anything beyond ELF and the ramdisk's tar (B1).
- A program run with more authority loads code its requester chose.
- musl's own sources are edited outside `third_party/musl/sumi/` and `syscall_arch.h` (T5).

## 3. Approaches

### 3.1 Who loads a dynamic program

- **A. The starter hands in two objects; the kernel maps both. [proposed]** The starter (Rust
  `std`'s `Command`) reads the program's `PT_INTERP`, fetches the run-time linker as a second
  memory object and gives both to `spawn`. The kernel maps the program and the linker, each at
  its own random address, and enters the linker. This is how Linux does it, so musl's
  `dynlink.c` runs unchanged. The kernel still resolves no path. The bytes that run are the
  bytes the starter chose (as today).
- **B. Start the linker as the program**, with the real program's path as its first argument.
  No change to `spawn`. But the program is then opened by path in the *child's* view, not
  chosen by the starter; every starter must rewrite the arguments; and the process is named
  after the linker. Rejected.
- **C. Write Sumi's own linker in Rust** instead of using musl's. Full control, but `dlopen`,
  thread-local storage and symbol lookup would be written again, and musl's `libc.so` expects
  its own linker inside it. Rejected: the owner chose musl's (loader talk).

### 3.2 How code is shared

- **1. Copy everything**, as today. Simplest, but each C process then pays for all of
  `libc.so` (about 1 MiB) where a static program pays only for the functions it uses.
- **2. Share the read-only pages of image files. [proposed]** The system image is one
  immutable memory object. A file in it is handed out as a *slice* of that object, not a copy.
  Text and read-only data are mapped straight from the slice, by the run-time linker for
  libraries and by the kernel's loader for programs. Writable data is copied per process.
- **3. Copy-on-write objects.** Shares writable data too until it is written. More kernel
  work, little gain now (a library's writable data is small). Later.

### 3.3 Where executable memory may come from

Today no handle anywhere carries the `EXECUTE` right: only the kernel's loader makes
executable pages, from an object the starter handed to `spawn`. A run-time linker in user
space has to map library code executable itself, so the right must come from somewhere.

- **a. Only from the system image. [proposed]** The kernel gives the `EXECUTE` right once, at
  boot, on the image object, which no handle can write. Slices inherit it. A process can make
  executable memory only from a slice, so only from bytes that were in the image at boot.
- **b. Also from files a user can write** (`ramfsd`: `/tmp`, `/home`), as a sealed snapshot of
  the file. Needed for a library in a home folder, and for whatever 7.8 does with a program
  that was just compiled. It needs a new, narrow permission to mark a snapshot executable.
- I propose **a** for 7.7 and to decide **b** with 7.8, which has to settle "start a program
  that was just written" anyway. See question 1.

## 4. The design

### 4.1 The system image and `/bin`

- **The image** is built on the Mac by `cargo xtask` next to the ramdisk and loaded by the
  boot loader as a second module. Its format is Sumi's own and simple: a table of entries
  (path, kind, offset, length) and the files' bytes, each file starting on a page boundary and
  padded with zeros to the next. Only user space reads the format. [proposed]
- **The kernel** copies the module into one memory object, as it does for the ramdisk, and
  gives `init` a handle with `READ`, `MAP`, `EXECUTE`, `DUPLICATE` and `TRANSFER`, never
  `WRITE`. No handle to it with `WRITE` ever exists, so its bytes never change. [proposed]
- **A new service** serves the image as a read-only file tree. Working name **`sysfsd`**
  (a descriptive name, by the naming rule; my call). It is a `no_std` program in `/boot`, gets
  the image object from `init` through a grant in `services.conf`, and publishes two nodes:
  `/sys` (the whole tree) and `/bin` (the tree's `bin` folder). So `/bin` needs no new kind
  of binding in the name service. When `/apps` arrives, `/bin` may have to become a union;
  the owner said the paths may change later.
- **What a client gets.** A file service request for "the object behind this file" is
  answered with a slice of the image: `READ`, `MAP`, `EXECUTE`, `DUPLICATE`, `TRANSFER`. No
  quota is needed, because nothing is copied.
- **What lives where** [proposed, question 2]:
  - `/boot`: the kernel's first program and the services (`init`, the supervisors, `nsd`,
    `devd`, drivers, `dispd`, `consoled`, `accountd`, `logind`, `privd`, `ramfsd`, `sysfsd`),
    their configuration, and the accounts files. Services stay static Rust programs there.
  - `/sys/bin`: Fude, the tools, `chello`, Doom when configured, and the test programs a
    session runs. `/sys/lib`: `libc.so` under the name `ld-musl-x86_64.so.1` and `libc.so`,
    and musl's start files for a dynamic program (`crt1.o`, `crti.o`, `crtn.o`, built from
    musl's unchanged `crt/`). `/sys/include`: musl's headers and `sumi-posix`'s. `/sys/share`:
    Fude's completions, Doom's WAD.
  - Not in the image: what a *static* link needs (`libc.a`, `libsumi_posix.a` and its own
    start code). Static programs are linked on the Mac by `cargo xtask`, as today. Whether the
    compiler on Sumi can link static is 7.8's question. (builder check)
  - `PATH` becomes `/bin`. The login shell in the accounts file becomes `/bin/fude`. `privd`
    runs as root only programs below `/bin`, `/sys` or `/boot` (all read-only), and its list
    of shells becomes `/bin/fude`.
- **Views.** A session's view keeps `/sys` and `/bin` beside `/boot`. Fude's `only` always
  keeps `/sys` and `/bin`, so a narrowed program can still find its libraries.

### 4.2 The kernel

Four additions. Their exact calls are for the plan; the rules are fixed here. [proposed]

1. **Slices.** A call makes a new memory object that is a page range of another. It shares
   the parent's frames, keeps the parent alive, has no more rights than the handle it was
   made from, and can never be written. A slice of a slice is a slice.
2. **Mappings by page range.** Today a mapping is a whole object and can only be removed
   whole. A program can now map a page range of an object at an address it chooses, and unmap
   or replace a page range of what it has mapped. The run-time linker needs this (it reserves
   a library's whole span, then places each part), and it also fixes the open item that a
   partial `munmap` frees nothing.
3. **Lowering protection.** A call makes a range of a program's own writable memory
   read-only. It can only take rights away: never add write, never add execute. Each runtime
   (`sumi-rt`, `std`, `sumi-posix`) calls it on its RELRO range after relocating itself; musl's
   linker reaches it through `mprotect`.
4. **Loading.**
   - `spawn` takes an optional second object, the run-time linker. A file with `PT_INTERP`
     and no second object is refused with a clear log line. The kernel does not read the path
     in `PT_INTERP`. Both files pass the same checks as today (no writable and executable
     segment, and so on) and get separate random bases.
   - The first thread enters the linker. Two registers tell it where the program is; nothing
     else is added (no auxiliary vector from the kernel).
   - When an object handed to `spawn` carries `EXECUTE` (so it is a slice of the image), the
     loader maps its read-only and executable segments straight from it and copies only the
     writable ones. Any other object is copied whole, as today. Shared pages are charged to
     nobody but the image's owner.

Rules that hold after it (new or amended invariants M5, M6, M9, J13, B1, B2):

- `EXECUTE` exists only on the image object and its slices. An object with `EXECUTE` has no
  `WRITE` handle and never had one.
- A mapping is writable or executable, never both, and a page that was writable is never
  made executable. Protection only goes down.
- The kernel parses ELF and the ramdisk's tar, and resolves no path.

### 4.3 musl's `libc.so` and `sumi-posix`

- `cargo xtask musl` also builds `libc.so`: musl's sources with `-fPIC`, its `ldso/` directory,
  and `sumi-posix` linked inside. It is its own run-time linker. No musl source changes.
  [decided: musl's linker; the rest builder]
- **The no-raw-system-calls check (T5)** is restated: no object compiled from musl's tree,
  for `libc.a` or `libc.so`, contains a `syscall` instruction. `sumi-posix` inside `libc.so`
  does (it is how every Sumi program calls the kernel), so the check runs on musl's objects
  before the link. (builder check)
- **Start-up.** `libc.so`'s entry is Sumi's, in `sumi-posix`: it relocates itself, reads the
  start-up message from the bootstrap channel as today, builds the argument vector, and hands
  over to musl's linker, which loads the needed libraries and jumps to the program. Notes for
  the builder:
  - the vector must now lie on the main stack, because the program's own start code takes it
    as its stack pointer (ruling 75b-T4-m1 allowed the heap for static programs only);
  - musl's first linker stage must not relocate `libc.so` a second time (packed relative
    relocations are not safe to apply twice);
  - the vector gains `AT_BASE`, `AT_ENTRY`, `AT_UID`, `AT_EUID`, `AT_GID`, `AT_EGID` and
    `AT_SECURE`. Without the four identity entries musl treats every start as untrusted and
    ignores `LD_LIBRARY_PATH`;
  - `AT_PHDR` and its two companions must describe the *program*, not `libc.so` (today they
    come from the start code's own headers), or musl believes it was run as a command.
    (builder check)
- **Telling files apart.** musl knows a library is already loaded by the device and file
  numbers `fstat` gives. `sumi-posix` gives 0 for both today, so a second library would be
  taken for the first. The file protocol's stat reply gains a file id and a service id; two
  opens give the same pair exactly when they reach the same file (`/bin/x` and `/sys/bin/x`
  are one file). [proposed; how, builder] (builder check)
- **An untrusted start** (4.5) makes musl check descriptors 0 to 2 with `poll` and open
  `/dev/null` for a closed one; it stops the program if that fails. `sumi-posix` gains a
  small `poll` and answers `/dev/null` itself, as Fude does. A real `/dev/null` in the system
  is not part of this phase. [proposed] (builder check)
- **The library path.** musl reads its default search path from a file beside itself; the
  image carries `/sys/etc/ld-musl-x86_64.path` with the one line `/sys/lib`.
- **`mmap` in `sumi-posix`** grows what the linker uses:
  - a file mapped read-only or executable: a page range of the file's object (shared if the
    file is in the image; a private copy otherwise, and then never executable);
  - a file mapped writable and private: fresh memory with the file's bytes copied in;
  - a fixed address inside a range the program reserved before;
  - `pread`;
  - `mprotect` (builder check): making private writable memory read-only is real and cannot
    be undone (the linker does it for RELRO). `PROT_NONE` and back to read-write on anonymous
    memory stays what it is today, accepted and not enforced, because musl's allocator does
    it. Adding execute, or write to a file's shared pages, is refused.
  - Still refused: shared writable file mappings, and write plus execute.
- **Static programs** keep today's start (`sumi-posix`'s `_start` in the program itself).
- **Linking.** A C program's build is dynamic unless it says static: the standard start
  files, `libc.so`, interpreter path `/sys/lib/ld-musl-x86_64.so.1`. Text relocations are
  refused at build time and by the linker at run time.

### 4.4 Who starts a dynamic program

- Rust `std`'s `Command` (so Fude, `privd`, `logind`): when the program's headers name an
  interpreter, it fetches that file through its own view and passes it to `spawn`. Only
  `/sys/lib/ld-musl-x86_64.so.1` is accepted; any other name is an error that says so.
  [proposed]
- Supervisors and `init` do not: a service with an interpreter is refused. [proposed]
- A program fetched from the image is handed to `spawn` as its slice, so its code is shared
  (Rust programs too). A program from `/boot` is copied as today.

### 4.5 `LD_LIBRARY_PATH` and `LD_PRELOAD`

The owner's rule: ignored for a program started with more authority than its starter.
On Sumi authority is handles and identity, and a starter always holds what it gives; the one
case where a program ends up with more than the *person asking* is a broker: `privd`, which
`sudo` asks to run something as root, with the asker's environment. So: [proposed]

- **The broker cleans.** `privd` removes every `LD_*` variable from the environment it was
  sent before it starts the program. (Today it passes the asker's whole environment on.)
- **The broker marks the start.** The start-up message gains a mark "the environment comes
  from someone with less authority". `sumi-posix` turns it into `AT_SECURE`, and musl then
  ignores the two variables by itself. This is the second lock, for a variable that slips in.
- **The broker supplies the view the libraries come from.** (builder check) `privd` starts
  the root program with the *asker's* file view (as phase 7d built it), and does not check
  it: an asker can hand in a view served by a program of their own. The linker would then
  read its path file and every library but `libc.so` through that view. The asker could not
  make new code executable (3.3), but could put one image file in another's place. So: with
  the mark set, `privd` also gives the program a connection to `/sys` from `privd`'s own
  view, and `sumi-posix` opens every path below `/sys` and `/bin` through it. Everything
  else still goes through the asker's view, as today (question 4).
- The mark is the starter's to set. That is sound here: a starter can always do worse to
  its child than leave the mark out. Whoever writes the next broker must do all three
  things; an invariant says so.
- For everything else the variables work as on Linux. With approach **a** of 3.3 the folders
  they name must lie in the image to hold loadable code (question 1).

## 5. What the tests show

- Boots (in the fude boots or a new one, the builder's choice, keeping each under 100 s):
  - dynamic `chello` runs from `/bin`; a static build of it runs too;
  - a program with its own library; a program that loads one with `dlopen` and calls it;
  - `LD_LIBRARY_PATH` picks a second copy of that library from another image folder;
    `LD_PRELOAD` replaces a function; under `sudo` neither has any effect;
  - a dynamic program runs inside `only` with a narrowed view;
  - a write to RELRO kills a C program and a Rust program with a page fault;
  - a file that names another interpreter is refused with its message;
  - Doom still runs, linked static (when configured). It is the phase's proof that a large
    static program keeps working. Doom's Sumi glue is a Rust library that holds its own copy
    of `sumi-posix`; a dynamic Doom would need `libc.so` to offer that glue a C interface,
    which is not in this phase. [proposed] (builder check)
- Kernel tests: slices (rights, lifetime, no write), range mapping and replacing, protection
  only down, a shared page is never writable, two bases differ, a missing linker object.
- Measured and written down: the memory two copies of Fude take against one, and a dynamic
  `chello` against a static one.
- Host tests for the image format (round trip, and refusal of every malformed table).
- `cargo xtask` checks: every file in `/sys/bin` is position-independent; a file with an
  interpreter names exactly the one path; `libc.so` has no raw system call.

## 6. Done when

1. `cargo xtask test` passes three times in a row, with the boots of section 5.
2. `cargo xtask run` gives a login whose shell is `/bin/fude`, and `chello` there is dynamic.
3. No program in the images lives in `/boot` except the services and their helpers.
4. The invariants document states the rules of 4.2 and 4.5 with their tests, and M6's RELRO
   gap is closed.
5. The follow-ups file lists what stayed open.

## 7. Size and order

About ten tasks. The kernel ones are the hard part and would go to the strongest model.

1. Kernel: slices, and the image module with `EXECUTE`.
2. Kernel: mappings by page range, lowering protection; RELRO in the three runtimes.
3. The image format, `xtask` building it, `sysfsd`, `/sys` and `/bin` in the views.
4. Moving Fude, the tools and the session test programs to `/sys/bin` (a wide, mechanical
   rename: about 375 mentions of `/boot/bin`).
5. Kernel: sharing in the loader, and the linker object in `spawn`.
6. `libc.so` with `sumi-posix` inside, its start-up, the start files.
7. File `mmap`, `mprotect` and `pread` in `sumi-posix`; `std` fetches the interpreter.
8. The `LD_*` rules in `privd`, the start-up mark, the trusted `/sys` connection.
9. C programs dynamic by default; the test programs and boots; Doom stays static.
10. Close: documents, measurements.

## 8. Left to the builder

- The image format's details, the new calls' numbers and arguments, the two registers.
- Whether `sysfsd` reuses `sumi-bootfs`'s serving code.
- How `libc.so` is linked so that it needs only relative relocations before musl's second
  stage runs.
- Where the address ranges for libraries lie among the existing zones, and their randomness.
- Which boot carries which test, and whether a sixth Fude boot is needed.

## 9. Questions for the owner

**Status, 2026-12-10: answered.** The build started on my proposals (the owner had given the
go to build 7.7 and 7.8 without waiting). The owner then answered all four, and each answer
matches what the build stands on:

- R1 [decided]: code is loaded only from the read-only image in 7.7, **and the question is
  asked again in 7.8's design** (how a file a user wrote may become executable).
- R2 [decided]: Fude and the tools move to `/sys/bin` now.
- R3 [decided]: real sharing of code pages is in scope.
- R4 [decided]: a root program's other files still come through the asker's view in 7.7;
  **7.6 closes it** (libraries are closed now). It goes at the top of 7.6's list: an asker can
  hand `privd` a view of their own making, and what a root program starts reads through it.

Every other [proposed] mark in this document stands as a ruling of mine, logged with its cost
if wrong; the owner can overrule any of them.

The questions as asked:

1. **May code be loaded only from the read-only image for now?** (3.3) I propose yes for 7.7.
   The cost: a library in `/home` or `/tmp` cannot be loaded until 7.8 decides how files a
   user wrote may become executable. `LD_LIBRARY_PATH` then only matters for folders inside
   `/sys`.
2. **Do Fude and the tools move to `/sys/bin` now?** (4.1) I propose yes: it is what the
   image is for, and doing it later means a second wide rename. The cost: one task of
   mechanical churn in configs, tests and documents.
3. **Is real sharing of code pages in scope?** (3.2) I propose yes. Without it the phase is
   about two tasks smaller, but every C process copies all of `libc.so`, and dynamic programs
   use more memory than static ones do today.
4. **A program run as root reads its files through the asker's view** (4.5). For libraries
   this phase closes it. For everything else it stays as phase 7d built it: `sudo cat x`
   reads `x` as the asker's view shows it, and an asker can hand `privd` a view of their own
   making. I propose to leave that for 7.6, which works on `privd` anyway, and to decide
   there whether `privd` should check or build the view. Or should 7.7 take it on?

## 10. Calls I made (yours to overrule)

- The image service's name, `sysfsd`.
- `/bin` as a second node `sysfsd` publishes, not a new kind of binding.
- Only one interpreter path is accepted; services cannot be dynamic.
- Slices as their own kernel object, so that a handle names one file and not the whole image.
- RELRO protection for Rust programs too, in this phase.
- `privd` removes every `LD_*` variable, not only the two named.
- Doom stays static.
- `poll` and `/dev/null` inside `sumi-posix`, not as system services.
- The static link set stays on the Mac.
