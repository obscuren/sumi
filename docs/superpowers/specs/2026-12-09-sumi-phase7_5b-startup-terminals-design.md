# Phase 7.5b: start-up memory and terminals (design)

Decided with the owner on 2026-12-09, in four talks held after phase 7.5 closed: the stack, the
dynamic loader, terminal handles, and what goes into 7.6. This document records all four; the work
it describes is phase **7.5b**, which comes before 7.6. Each decision is marked [decided] (the
owner's) or [builder] (left to the plan or the implementer).

## 1. Why

- **The stack.** The owner has not hit a limit yet, but wants the question settled before a ported
  program does: "it's also sensible to do". Today a Rust program's main stack is a fixed 64 KiB
  (`USER_STACK_SIZE`, `kernel/src/user/loader.rs`), threads default to 64 KiB, Fude runs its
  interpreter on 1 MiB threads (so recursion stops near 30 calls and `$( )` at 12 levels), and C
  programs map their own 1 MiB stack (ruling 75-L15). The kernel allocates and charges every page
  when an object is made, and a touch of an unmapped page kills the program, so a larger stack costs
  every program its full size in real memory.
- **Position-independent programs.** Every program is built static at a fixed address
  (`relocation-model=static`; C with `-static --no-pie`), and the kernel's ELF reader accepts only
  `ET_EXEC`. The owner: this is non-standard, "creates weird executables", and behaves unlike what
  most people expect. It also means no address randomisation.
- **Terminal handles.** Programs cannot tell that a stream is the console, so musl's `isatty` is
  false, termios and the window size fail, Rust's `is_terminal()` is false, a script's `read -s`
  is refused and `read -n` waits for a line, tools never colour, a Fude started from Fude has no
  terminal, and **Fude's own editor (reedline: suggestions as you type, colouring, peek, menus)
  runs only on the Mac**: on Sumi Fude falls back to brush's plain editor and looks like stock
  bash. The console side already exists: each program of a console job holds its own job
  connection (`GetSize`, `Resized`, `GetModes`/`SetModes`, `OpenInput`, `Borrow`; spec 7c,
  `crates/sumi-proto/src/term.rs`). What is missing is the plumbing that ties a stream to it.

## 2. Goals, non-goals, anti-goals

Goals:
- Every program gets an 8 MiB main stack that costs only the pages it touches.
- Every program Sumi builds is position-independent and placed at a random address.
- A program knows which of its standard streams is the console and can use the console's modes,
  size and resize events through standard interfaces (termios, `isatty`, `is_terminal`).
- Fude's own editor runs on Sumi.

Non-goals (each has its own place):
- Shared libraries and a run-time linker: **phase 7.7**, alone (§7).
- POSIX signals: phase 13, with threads and `fork` (§5.4).
- Swap or memory compression.

Anti-goals:
- A stack size or memory promise that silently shrinks or lies: a program that asks for more than
  the cap does not start; a touch past the job's budget kills only that program, with a message.
- Giving a program the console's power just because it has a terminal: a redirected stream is not
  the console, and only the program in front can change the console's modes (as today).

## 3. Memory that fills in on touch, and the stack [decided]

### Approaches considered

- **A. Memory objects that fill on first touch** (Zircon's and Mach's way). **Picked by the owner.**
  One mechanism for stacks now and for growing heaps, sparse buffers and Kura's mapped files later.
- B. Only stacks grow, a page at a time below a guard (Linux's old `VM_GROWSDOWN`). Needs the same
  fault machinery as A, serves only stacks. Dropped.
- C. A, but the whole size charged to the job at the start (Windows' commit charge). A fault can
  never fail, but every program is billed its full stack: the reservation the owner does not want.
  Dropped.
- Compiler-made split stacks. Only code built for it benefits; musl and ported C would not. Dropped.

The owner asked how A differs from macOS: the mechanism is the same (Mach's); the difference is what
happens when memory is short. macOS never refuses at the touch (it compresses, then swaps, then kills
by priority); Sumi has neither swap nor compression and every job has a hard budget, so the touch
fails for that job alone and the rest of the system keeps its memory and its speed.

### The design

1. **A fill-on-touch memory object** has a size but no pages when made. When a program touches a
   page of it that is not there, the kernel charges the job for one page (invariant J1 still holds:
   charged before it is taken), allocates a zeroed page and maps it, and the program resumes.
   Every mapping of the object sees the page. Pages stay until the object dies or the
   program hands them back (item 8); the kernel never takes them back on its own. [decided]
2. **A touch over the job's budget kills that program** with a log line that says so (for a stack:
   e.g. `name: killed: stack page at 0x… over the job's memory budget`), like a stack overflow does
   today. [decided] The exact wording is [builder].
3. **Every stack is such an object with an unmapped guard page below it** (as today). Rust already
   probes every page of a large stack frame; C is compiled with `-fstack-clash-protection` so a
   large frame cannot jump the guard. [decided]
4. **Sizes** [decided]:
   - the main stack is **8 MiB** for every program, Rust and C;
   - a program may ask for its own main-stack size **in its file** (the ELF `PT_GNU_STACK`
     program header's size, which musl already reads for its threads' default);
   - threads keep their runtime's default (Rust `std`'s, musl's 128 KiB), all fill-on-touch, each
     raisable per thread as today (`thread::Builder::stack_size`, `pthread_attr_setstacksize`);
   - any stack must be **at least 64 KiB and at most 256 MiB**; a file asking for more than
     256 MiB **does not start**, with a clear message (e.g. `ls: asks for a 1 GiB stack; the most
     is 256 MiB`). Not clamped. A request below 64 KiB is raised to 64 KiB [builder may refuse
     instead; say which].
5. **What goes**: the C start file's own 1 MiB stack (ruling 75-L15). Fude's recursion and `$( )`
   caps (which exist to keep committed thread stacks small) can rise; their new values are
   [builder], measured against the session's budget.

6. **Who pays** (the coordinator's call after the builder check, for the owner to check): in 7.5b a
   fill-on-touch object serves only its own process's memory (stacks, and whatever else the builder
   moves to it). It is charged to the job that made it, and it cannot be handed to another process
   (no transfer, no mapping elsewhere) or be the target of `vmo_write` from another process. Who pays
   when such an object is shared waits for the first need (Kura's mapped files, phase 10).
7. **A system call that writes into a not-yet-touched page** (e.g. `read` into a buffer on the
   stack) fills it in before the call's commit point; if the job is over its budget **the call fails
   with `NoMemory` and has no effect**: it does not kill the program. Only the program's own touch
   kills (item 2). (Coordinator's call.)

8. **Handing pages back** [decided: the owner, 2026-12-09, "7.5b yes hand back please", after the
   reviews showed about 12 MiB staying charged to a session after one deep recursion]. A program
   may give touched pages of a fill-on-touch object back to the system: a new call,
   `vm_give_back(addr, len)`, on a page-aligned range of the caller's own address space that lies
   wholly inside one mapping of a fill-on-touch object (anything else is refused with no effect).
   Every page present in the range leaves every mapping of the object, is freed, and the job's
   charge drops by it; the object, its size and its mappings stay, and the next touch gives a zeroed
   page, charged again (like Linux's `MADV_DONTNEED` on anonymous memory, and macOS's
   `MADV_FREE`-style stack trimming, but exact and immediate). No other thread or core may keep a
   stale translation once the call returns. Page tables stay (M11). A program that races its own
   give-back against its own touch or system call gets one outcome or the other (old data, zeros,
   or the call's error), never a kernel fault and never a wrong charge. (The details below are the
   coordinator's calls, for the owner to check.)
   - **Who uses it in 7.5b:** Fude. Its interpreter thread and its `fude-jobs` thread give back
     their stack below the stack pointer (less a small margin) once a command that went deep has
     ended, so a session's charge after a deep recursion returns to about what it was before. A
     small `sumi-rt` function does the arithmetic (the current thread's stack range and pointer) so
     other programs can use it later.
   - **Not in 7.5b:** the kernel shrinking anything by itself, heaps, C programs and musl, a
     general "trim every thread" service.

Left to the builder: how the fault path finds the object and charges it (locking against unmap and
against other cores touching the same page at once); whether fill-on-touch is a flag on
`vmo_create` or a new call; the `std` default thread stack size on Sumi (Rust's usual is 2 MiB);
which existing users switch to it in 7.5b beyond stacks (heaps may stay as they are).

## 4. Position-independent programs at random addresses [decided]

The owner asked for both position-independent programs and shared libraries, and agreed with
splitting them: position independence comes now, with the stack (both change how a program's memory
is laid out at start); shared libraries are **phase 7.7**, alone, after a short talk on where system
files live (§7).

1. **Every program Sumi builds is position-independent**: one self-contained file (static-pie,
   `ET_DYN` with no interpreter), Rust and C, services and tools alike.
2. **The kernel places each program at a random page-aligned address** using its ChaCha20
   generator (about 28 bits of randomness, as Linux has). The program's own start code applies its
   relocations (only relative ones: a self-contained file has nothing else). Rust's start code and
   musl's `rcrt1` already do this; Sumi's start paths (`sumi-rt`, `std`'s Sumi start, `sumi-posix`'s
   `_start`) gain it where they lack it.
3. **The stack and the regions programs map memory into are randomised too**: today the stack top,
   the `sumi-rt` heap (`HEAP_BASE`), `std`'s thread area (`0x6800_0000_0000…`) and the C mapping
   area are fixed. How the random bases reach user space (the start-up message, the auxiliary
   vector, or the program asking the kernel's random source) is [builder].
4. **Fixed-address (`ET_EXEC`) files are still accepted**, as on Linux, so an odd ported tool runs.
   Everything Sumi builds itself is position-independent.
5. **A file that needs an interpreter (`PT_INTERP`) is refused** with a clear message
   (`needs shared libraries (phase 7.7)`) until 7.7.
6. **RELRO is not enforced yet** (coordinator's call): after the start code relocates, the GOT and
   `.data.rel.ro` stay writable, as every page of a program's data is today. Write-protecting them
   needs a "change protection" call, which 7.7 brings anyway (musl's run-time linker uses
   `mprotect`); recorded as an open hardening item for 7.7.
7. **The 7.5 stopgaps go**: fixed-address C linking (75-L1) and the C linker script that maps the
   program headers for `AT_PHDR` (75-L2); `AT_PHDR` and the rest of the auxiliary vector are right
   for a position-independent file by construction.

The kernel's ELF reader (`crates/sumi-elf`) gains `ET_DYN`, still validating every header as today.

## 5. Terminal handles, all the way to Fude's editor [decided]

The owner picked the larger option: not only the handles, but Fude's own editor on Sumi in the same
phase, because the editor is the handles' real user.

### 5.1 Which streams are the console

When Fude (the launcher) starts a program it already knows which of `fd:0`–`fd:2` are the console's
streams and which are redirected (`ls > file`: only `fd:1` is not). It tells the program, and hands
it its job connection (it already gets one as its `tty`). A program's stream "is a terminal" exactly
when it was told so and the program holds the connection. How the start-up message says it is
[builder].

**The terminal passes down to grandchildren** [decided: owner picked (a)]. A program whose console
stream its child inherits (`env ls`, `time kibi`, `xargs …`, `sudo …`, any Rust or C program that
starts another) hands the child a terminal too, as on Unix: the job connection gains a request for
another connection to the same job (today only the session holder can `ConnectJob`, and a channel
end cannot be duplicated), and `std`'s `Command` and `sumi-posix` pass it, with the per-stream
"is the console" marks, to a child whose stream is inherited. A redirected stream is not marked.
The per-job connection limit (`CONNS_PER_JOB`, 16) stays the bound.

### 5.2 What programs see

- **musl** (through `sumi-posix`): `isatty`, `tcgetattr`/`tcsetattr` mapped onto the console's
  `Modes` (canonical, echo, keys-as-events, newline mapping; termios bits with no counterpart are
  kept and reported back but have no effect: [builder] lists them), `TIOCGWINSZ` from `GetSize`.
  `ioctl` stays `ENOTTY` for any other descriptor.
- **Rust `std`**: `is_terminal()` true for a console stream, plus a small Sumi-specific way
  (in `std::os::sumi`) to read the size, set the mode and receive resize and Ctrl+C events.
- **A resize** is a `Resized` event on the connection; there is no `SIGWINCH`.
- **brush**: a script's `read -s` and `read -n` work through the same handle (brush patch 11 today
  covers only the interactive line).

### 5.3 Fude's editor on Sumi

crossterm (reedline's terminal layer) gets a Sumi backend over 5.2: raw mode, size, resize events,
reading keys with a timeout, writing escape sequences. Then Fude's `editor` module (today
`#[cfg(not(target_os = "sumi"))]` in `fude/src/lib.rs`) is turned on for Sumi: suggestions as you
type, colouring as you write, peek (Alt+Enter), menus and history search. brush's `vt` editor stays
as the fallback when no terminal is present. Whether crossterm is patched in place (as brush is, in
`third_party/`) or given a Sumi backend crate is [builder].

### 5.4 Signals: not moved forward

The owner asked whether signals (phase 13) should move here, since 7.5b and earlier phases seem to
work around them. Decided: no. Sumi delivers each signal's job as a message to whoever holds the
right handle (Ctrl+C/Z/\ as console events Fude acts on, with the kernel's job kill and suspend;
`kill` through the job handle; a child's end through the process handle; resizes as events; a write
to a closed pipe as an error). This is Sumi's design (Fuchsia has no signals either), not a
workaround; the owner: "I like our design better anyway". POSIX signals stay in phase 13 as an
emulation in `sumi-posix` for C ports, with threads and `fork`, built on these events.

Catching Ctrl+C already exists: a program can tell Fude it handles interrupts (`HandlesInterrupts`
and `Interrupt` on `ctl`, invariant P3; `env` and `sudo` use it). 7.5b **exposes that same mechanism**
in Rust's `std` (`std::os::sumi`) and in `sumi-posix` (so a C program's `signal(SIGINT, …)` can at
least be told it will get Ctrl+C as an event it reads, not as an asynchronous signal: exactly how is
[builder]), rather than adding a new path through the console. The escape hatch stays: a second
Ctrl+C and Ctrl+\ still kill the job; Ctrl+Z stays a plain suspend. (Coordinator's call after the
builder check.) Raw-mode programs already get these keys as bytes, as on Linux. And **the console
restores its modes when the program that changed them ends** (today modes are kept per console job,
so a program killed with echo off leaves echo off for the next program of its line: follow-up from
7e final review item 7).

### 5.5 Fude inside Fude: the editor and job control [decided: owner picked (b)]

An interactive Fude started from Fude (the common real case: `sudo fude` for a root shell) gets a
terminal (5.1) and its full editor, **and its own job control**: its pipelines are jobs of its own,
Ctrl+C and Ctrl+Z reach the inner shell's front pipeline (not the outer line's whole console job,
which would kill the inner shell), and `fg`, `bg`, `jobs` and `kill %N` work inside it. When it
exits, the outer Fude's line goes on as before. The mechanism is [builder]; the two known shapes are
a sub-session that `consoled` gives the inner shell (the coordinator's lean: it keeps invariants D9
and D10 per session) or the outer launcher's console job lent to the inner shell. `sudo <shell>`
today gives the root child no `job` handle (7d follow-up): 7.5b closes that for a shell under
`sudo`.

## 6. Done when

- A Rust and a C program each recurse deep enough to use several MiB of stack, and a program that
  touches only a little stack is charged only for that (checked in a boot); a stack touch past the
  job's budget kills that program with the message; a file asking for 300 MiB does not start.
  After a deep recursion in Fude ends, the session's charge is back near what it was (checked in a
  boot).
- Every program in the images is `ET_DYN`, loads at a different address on two boots (checked), and
  an `ET_EXEC` test program still runs; a `PT_INTERP` file is refused with the message.
- `isatty`, `tcgetattr`/`tcsetattr`, `TIOCGWINSZ` and `is_terminal()` answer correctly for the
  console and for a redirect; a script's `read -s` and `read -n 1` work; `bootlog` colours on the
  console; `env ls` and `time kibi`-style wrappers pass the terminal on; Fude inside Fude (and
  `sudo fude`) has a terminal, its editor and its own job control (Ctrl+C ends the inner front
  pipeline, not the inner shell; `fg`/`bg` work).
- Fude on Sumi shows its own editor: a suggestion from history appears while typing, an unknown
  command is red, peek shows a pipeline's first screen.
- A program that asked for Ctrl+C as an event gets it and is not killed; a program killed with echo
  off leaves the console echoing.

## 7. The phases around 7.5b (decided in the same talks)

- **7.5b**: this document.
- **7.6: fixes and kibi.** The open items a person meets, from the follow-ups:
  - Fude: Ctrl+D ends the whole line's input; type-ahead lost when a command line ends; `&` lists
    other than plain pipelines get no pids; fds 3 and up not passed to programs; more than 15
    programs on one console job; `wait PID` gives the job's status; every Fude start waits up to
    10 s for its uid; a refused `always` rule's message.
  - Tools: `head -5`/`tail -8`; `rm -r` stops at its first failure; `touch` cannot set an existing
    file's time; `grep` is ASCII-only; `ls -l` in UTC; `ps` missing.
  - System: "unknown protocol status" for a start refused for memory; adding users and setting
    groups through `privd`, and homes for accounts added later; an idle timeout at `password:`;
    password copies outside `accountd`; a session job's process cap; servers that ignore
    `WRITE|CREATE|TRUNCATE`.
  - Tests: the login boot as the suite's critical path.
  - **kibi** as the default editor (editor spec 2026-12-08), the first outside program on the new
    terminal handles.
  - Not in 7.6 (they have their own phases or can wait): the mouse in consoles, the history store,
    large-file splits, the 8-bit screen path, the threading items (phase 13), cosmetic log items.
- **A short talk on the system layout** (where libraries, headers and programs live: a tiny
  `/boot`, a read-only `/sys`, `/apps`), then **7.7: shared libraries, alone**: musl's `libc.so`
  (which is also its run-time linker), `mmap` of files (private copies of writable data first,
  copy-on-touch later on §3's mechanism), `sumi-posix` inside `libc.so`, starting a program with an
  interpreter, `dlopen`, and the rules for `LD_LIBRARY_PATH`/`LD_PRELOAD` in programs given more
  authority. Rust programs stay one file each.
- **TCC after 7.7**: a compiler on Sumi wants headers and libraries in standard places, which the
  layout talk and 7.7 settle.
