# Rust `std` for Sumi

Sumi's `std` is the pinned nightly's own library (`library/` of its `rust-src` component)
with Sumi's overlay laid over it. Nothing of the library is vendored here: only the overlay,
the target and the linker script. Programs on `std` live in `user-std/` (their own
workspace) and are built by `cargo xtask build`/`test` like every other program
(`xtask/src/user.rs`, `Toolchain::Std`). Invariant T2 (`docs/invariants.md`).

- Nightly: `nightly-2026-12-01` (`NIGHTLY`; `rustc 1.102.0-nightly (75a3786af)`), installed
  with `rustup toolchain install nightly-2026-12-01 --profile minimal --component rust-src`.
- Target: `x86_64-unknown-sumi.json`. Linker script: `user-std.ld`.
- Overlay: `files/` (new files only, laid over `library/`) and `patches/*.patch` (unified
  diffs against `library/`, applied in name order with `git apply` inside it).

## How xtask builds it

`xtask/src/std_toolchain.rs`:

1. `ensure` reads `NIGHTLY`, checks `rustup run <nightly> rustc --version` (failing with the
   install command above) and that `rust-src` is there.
2. It hashes (FNV-1a, over every file's path and bytes) this folder, `user/sumi-sys`,
   `crates/sumi-abi`, `crates/sumi-proto`, `crates/sumi-elf` and `crates/sumi-net`, and the
   text of the crates manifest it will generate (made from the root manifest's
   `[workspace.package]`, so an edition bump is a new copy too), and uses
   `target/sumi/toolchain/<nightly>-<hash>/`. A folder with its `.done` stamp is used as it
   is; other `<nightly>-*` folders are removed first.
3. It copies the nightly's whole sysroot there with `cp -cR` (an APFS clone: about 514 MB,
   0.4 s; plain `cp -R` with a message where cloning is refused). A copied `rustc` finds its
   sysroot next to itself, so `-Zbuild-std` builds the copy's `library/`.
4. It copies the five Sumi crates `std` uses to `lib/rustlib/src/rust/sumi/` in the
   repository's layout (`crates/sumi-abi`, `crates/sumi-proto`, `user/sumi-sys`,
   `crates/sumi-elf`, `crates/sumi-net`: `sumi-elf` since phase 7.5b Task 3, for the start's
   relocation and the header check of `Command::spawn`; `sumi-net`, the client of `netd` and
   `dnsd`, since phase 11 milestone 5, for `std::net`) and writes a `Cargo.toml` there: a
   workspace of the five with the repository's `[workspace.package]` table, which their
   `version.workspace = true` lines inherit from (ruling G3). Their relative paths to each
   other hold as in the repository.
5. It lays `files/` over `library/` (refusing to replace a file that exists: an upstream file
   is changed only by a patch), applies `patches/` (with `GIT_CEILING_DIRECTORIES`, so `git`
   never finds the repository around `target/`) and writes `.done`.

`build` then runs, for the `std` programs:

    rustup run <nightly> cargo build -Zjson-target-spec -Zbuild-std=std,panic_abort \
        -Zbuild-std-features=compiler-builtins-mem --release \
        --target third_party/rust-std-sumi/x86_64-unknown-sumi.json \
        --manifest-path user-std/Cargo.toml --target-dir target/user-std -p … --bin …

with `RUSTC` the copy's `rustc`, `RUSTFLAGS=-C link-arg=-T<abs>/user-std.ld` (a target JSON
cannot name an absolute path) and no debuginfo. This cargo refuses a `.json` target without
`-Zjson-target-spec`; with it no `-Zunstable-options` is needed (ruling G1). `std`'s own
crates.io dependencies (`dlmalloc`, `hashbrown`, `getopts`, `rustc-literal-escaper`, …) come
from the library's own `Cargo.lock`; the first build fetched `dlmalloc 0.2.14`,
`getopts 0.2.24` and `rustc-literal-escaper 0.0.8`, the rest were cached.

A changed overlay or Sumi crate is a new hash, so a new copy: build-std crates are not
rebuilt on a changed file's time, only on a changed path.

`user-std/` has no `default-members`: every member is a Sumi program and has no host build.
`cargo xtask test` runs `cargo test --manifest-path user-std/Cargo.toml` once a host-testable
member is listed there; until then it prints `xtask: user-std has no host tests yet`
(ruling G4).

## Bumping the nightly

1. Install the new nightly with `rust-src` (the command above) and write it in `NIGHTLY`.
2. Re-make each patch: apply it in a scratch `git` copy of the new `library/`, fix its
   conflicts (upstream moves the `cfg_select!` dispatch often), and write the new `git diff`
   back to `patches/`.
3. Check that no file in `files/` now exists upstream (`ensure` refuses it), and that the
   APIs the PAL implements still match (`sys/sync/futex`, `sys/thread`, `sys/stdio`, …).
4. Update the target JSON from the new nightly's `x86_64-unknown-none` spec
   (`rustc +<nightly> -Z unstable-options --print target-spec-json --target
   x86_64-unknown-none`) with the changes listed below.
5. Run `cargo test`, `cargo xtask test` (every boot) and update this file.

## The target

`x86_64-unknown-sumi.json` is the nightly's `x86_64-unknown-none` spec with: `"os": "sumi"`;
`"features": "+sse,+sse2"` and no `rustc-abi` (hard-float SSE, spec §15.1);
`"relocation-model": "pie"` with `"position-independent-executables"` and
`"static-position-independent-executables"` (phase 7.5b Task 3: every program is a
self-contained position-independent file the kernel places at a random base, invariant M9);
`"code-model": "small"`; `"has-thread-local": true` (static TLS through `fs`) with
`"tls-model": "local-exec"` (the program is its only module, so the linker fixes every
thread-local's offset; without it `pie` compiles the library general-dynamic and leans on the
linker relaxing every access, pre-flight A13); `"executables": true`; the metadata
(`std: true`, tier 3). Kept: `panic-strategy: abort`, no red zone, inline stack probes,
`rust-lld` with the `gnu-lld` flavour, full RELRO.

`user-std.ld` is `user/sumi-rt/user.ld`: the same sections in the same order (pre-flight A5),
addresses from 0, the headers in the first segment, no `PHDRS`; the `.tdata` and `.tbss`
sections head the RELRO run, and the linker makes their `PT_TLS` header, which `std`'s TLS
code reads from the program's own headers in memory. xtask links with
`-zpack-relative-relocs` (the relative relocations as `DT_RELR`) and checks every `std`
program and Fude as it checks `sumi-rt`'s (`xtask/src/pie.rs`).

## Files laid over `library/`

- `std/src/os/sumi/`: `std::os::sumi` (unstable `sumi_ext`):
  - `ffi.rs`: `OsStrExt`/`OsStringExt`, mounted from `os/unix/ffi/os_str.rs` (byte strings,
    as Unix).
  - `handle.rs`: `OwnedHandle` (closes on drop), `RawHandle = u64`, `AsRawHandle`,
    `FromRawHandle`, `IntoRawHandle`.
  - `startup.rs`: `take(name)` and `names()`, the handles the process was started with. The
    names `std` keeps (`fd:0`–`fd:2` or their `:file` forms, `debug_log`, `job`, and since
    phase 7.6 `session`) give a
    duplicate each time and `ns` a fresh root connection, so `std` goes on using its own;
    the job connection `std` keeps (`tty:job`, else `tty`; phase 7.5b) gives another
    connection to its job (`ConnectAgain`); any other is taken once. `terminal_marks()`: the
    start-up message's marks, 0 without a kept job connection.
  - `terminal.rs` (phase 7.5b Task 6, spec §5.1, §5.5): `Terminal` (`size`, `modes`,
    `set_modes`, `read_input`, `wait`, `next_event`, `connect_again`, `open_subsession`,
    `from_handles`), `Modes`, `Size`, `Event::Resized`, `Ready`, `current()` and
    `set_current()`. The module docs say what is a terminal, the restore on close, one reader
    per connection, and Ctrl+C (`interrupt::on_interrupt`; no signals).
  - `ns.rs`: `open(path, flags)` through `std`'s client (resolved against the working
    directory), `fresh_root()`.
  - `net.rs` (phase 11 milestone 5): `TcpListenerExt` and `UdpSocketExt`, whose
    `bind_with_grant` binds with a listen grant the program holds itself and gives it back
    (**Networking** below).
  - `log.rs`: `write(level, text)` through `debug_log` (`NotFound` without one).
  - `interrupt.rs`: `on_interrupt(f)` takes `ctl`, sends `HandlesInterrupts` on it and starts
    a thread calling `f` for each `Interrupt` until the starter closes it (spec §12.4).
  - `process.rs`: `CommandExt::{handle, job}` (extra named handles, another job),
    `CommandExt::identity` (plan 7d ruling K17: start the child as another user through the
    identity authority, a borrowed handle with `SPAWN_AS`), `ChildExt::ctl` (the starter's
    end of the child's `ctl`, borrowed; ruling G14), `ChildExt::process` (the child's
    process handle, borrowed, to wait for `SIG_EXITED` on a port; plan 7d Task 4) and
    `ChildExt::into_handles` (both, owned, to hand on: a channel end cannot be duplicated;
    plan 7d Task 5, `privd`'s `RUN_AS_ROOT`), `CommandExt::terminal` (phase 7.5b: the
    child's terminal marks, instead of those of the streams it inherits) and
    `CommandExt::secure` (phase 7.7 Task 8: marks the child's start, `FLAG_SECURE` in its
    start-up message; for a broker, `privd`, invariant A8) and `CommandExt::session` (phase
    7.6 Task 4b: the child's `session`, `Some` that handle or `None` none, instead of a
    `SESSION_RIGHTS` duplicate of this process's own; invariant P2).
  - `thread.rs` (phase 7.5b Task 9): `stack_bounds()`, the calling thread's stack (its
    lowest address and its top) for the main thread and every `std::thread`; what
    `sumi_rt::stack::give_back_below` needs to hand a stack's pages back (`vm_give_back`).
  - `fs.rs` (plan 7d Task 3): `PermissionsExt::{mode, set_mode, from_mode}`,
    `MetadataExt::{uid, gid, mode, mtime_ns}` and `DirBuilderExt::mode`; `FileExt::
    set_modified_now` (phase 7.6 Task 4b: `SetTimes` with `SET_TIMES_NOW`, Linux's
    `UTIME_NOW`). Modes are Unix's
    `rwx` bits and the sticky bit (`0o7777`, `sumi_proto::MODE_BITS`); there are no file-type
    bits in them.
- `std/src/sys/io/is_terminal/sumi.rs` (phase 7.5b Task 6, pre-flight A18):
  `IsTerminal` for `Stdin`, `Stdout`, `Stderr` and their locks is `startup::is_terminal` of
  their stream (marked, with the job connection kept, not a file connection, and a stream
  the process was in fact given: a mark on a stream it has no handle for, `Stdio::null()`
  say, is no terminal; phase 7.5b final fix wave, review of Task 6 m-9); a `File`
  is never a terminal. Mounted by patch 0001's `sys/io/mod.rs` hunk.
- `std/src/sys/pal/sumi/`: the platform layer. Upstream keeps each feature's code in
  `sys/<feature>/<os>.rs` and only shared items in the PAL (ruling G2); Sumi keeps all its
  files in this one folder and each feature's dispatch arm mounts its file with `#[path]`, so
  the file is that feature's module (it sees the feature's `super`, as upstream's files do).
  - `mod.rs`: `init`/`cleanup` (nothing), `abort_internal`, `unsupported`, the error
    conversion, the exit codes below; declares the shared modules `futex`, `handle`, `ns`,
    `start`, `startup`, `stream`, `terminal`, `tls`.
  - `start.rs`: the naked `_start` (clear `rbp`, keep the stack pointer it was entered with
    for `start`, which notes the main stack from it: `tls::main_stack`, its size from the
    program's own headers through `sumi_elf::own_main_stack_size`; align the stack, relocate the program
    with `sumi_elf::reloc::relocate` through the C-ABI `relocate_or_exit`, exit 103 if it
    cannot, then call `start`: as `sumi-rt`'s); `start` first takes write away from the
    program's RELRO run (`protect_relro_or_exit`: `sumi_elf::reloc::relro_pages` of the file's
    own headers at `__ehdr_start`, then `vm_protect`; exit 104, `sumi_elf::reloc::EXIT_RELRO`,
    if the kernel refuses; phase 7.7 Task 2, invariant M6: the thread-local template, the
    relocated constants, the dynamic section and the table of addresses are read-only before
    `main`, and `user-std.ld` pads the run to whole pages), then sets up the main thread's TLS block, reads the start-up message, calls the `main` rustc
    generates, runs the thread-local destructors and `rt::thread_cleanup` (as hermit), flushes
    the log lines and exits with `main`'s result.
  - `startup.rs`: reads the bootstrap message (`Handle(1)`) as `sumi-rt`'s `bootstrap` does:
    into a `SPAWN_NAMES_MAX` buffer, else into one of its size on the heap; keeps the handles
    by name (`fd:0`–`fd:2`, `debug_log`, `ns`, `job` and, since phase 7.6 Task 4b, `session`
    kept for `std`'s own use); decodes the start-up message (`sumi_proto::startup`), an
    undecodable one being no arguments, no environment, `/`, with one `LOG_WARN` line on
    `debug_log`. Keeps the
    job connection (`tty:job`, else `tty`) out of the table, and the terminal marks with it
    (phase 7.5b: `is_terminal(which)` is a mark with a kept connection and the stream's own
    handle, invariant P7). `with_listen_grants` lends `std::net`'s `bind` the listen grants
    among the handles (phase 11 milestone 5, below).
  - `terminal.rs` (phase 7.5b Task 6): the terminal engine behind `std::os::sumi::terminal`:
    requests sent and replies read under one lock, matched by `txid`, a `Resized` met
    meanwhile kept (the latest); a request the console has not answered within 10 s
    (`ANSWER_NS`) ends with `TimedOut`, and its reply, should it still come, is let go by a
    later request as another's (phase 7.5b final fix wave, final review M-3: a console with
    no kernel memory for a reply drops it, and the asker waited for ever); `wait` watches the key input and the connection on a port of
    its own each call (an observation is one-shot; the port's end frees the rest). `kept()` is
    the terminal over the kept connection (with a duplicate of `fd:0` as its input when that
    is marked), made at first use; `current()`/`set_current()`, a set one leaked (a
    `&'static` may hold it).
  - `tls.rs`: static TLS, x86_64 variant II: the block (`.tdata` then zeroed `.tbss`) ends
    at the thread pointer, which `fs` holds and whose first word is its own address. The
    template is the `PT_TLS` program header, found through `__ehdr_start` (as musl's static
    start does) and moved by the load bias. Maps the main thread's area, and a new thread's
    stack with its area above it (`ThreadArea`, fill-on-touch), from `std`'s zone (below).
    Keeps each thread's stack range in a thread-local of its own (`set_stack`, `stack`;
    phase 7.5b Task 9), set by the thread as it starts: `std::os::sumi::thread::stack_bounds`.
    `random_u64` (a zone's random start, the heap's too) aborts the program if `random_get`
    fails (`rtabort!`, which does not allocate), where it used to go on with 0, a zone at its
    base in every such process (phase 7.5b final fix wave, review of Task 2 m2).
  - `ns.rs`: `std`'s namespace and file protocol client (below), shared by `fs`, `paths`,
    `process`, `stdio` and `std::os::sumi::ns`.
  - `stream.rs`: reading and writing a stream end, for `stdio` and `pipe`.
  - `alloc.rs`, `args.rs`, `env.rs`, `error.rs`, `fs.rs`, `futex.rs`, `handle.rs`,
    `net.rs`, `paths.rs`, `pipe.rs`, `process.rs`, `random.rs`, `stdio.rs`, `thread.rs`,
    `time.rs`: below.

## Patches

### `0001-sumi-target.patch`

Every edit to an upstream file, each for the reason given:

- `Cargo.lock`: `std` depends on `sumi-abi`, `sumi-elf`, `sumi-net`, `sumi-proto`, `sumi-sys`;
  the five path packages (0.1.0, with their `rustc-std-workspace-*` dependencies), so the
  locked build accepts them.
- `std/Cargo.toml`: `target_os = "sumi"` joins the `dlmalloc` dependency's `cfg` (the heap,
  below); a `cfg(target_os = "sumi")` section names the five Sumi crates at
  `../../sumi/…` with `features = ['rustc-dep-of-std']`.
- `std/build.rs`: `sumi` is a target with a `std` (else `restricted-std` is forced).
- `std/src/os/mod.rs`: `pub mod sumi`.
- `std/src/sys/pal/mod.rs`: the `sumi` PAL.
- `std/src/sys/io/mod.rs` (phase 7.5b Task 6, pre-flight A18): a `sumi` arm in the
  `is_terminal` module's `cfg_select!`, mounting `sys/io/is_terminal/sumi.rs` (the fallback
  says no stream is ever a terminal).
- `std/src/sys/{alloc,args,env,fs,paths,pipe,process,random,stdio,thread,time}/mod.rs` and
  `std/src/sys/io/error/mod.rs`: a `sumi` arm mounting `pal/sumi/<feature>.rs` (`args` and
  `env` also join the list that builds their `common` module). `paths` is where this nightly
  dispatches `getcwd`, `chdir`, `split_paths`, `join_paths`, `temp_dir`, `home_dir` and
  `current_exe` (the plan's `os.rs`); `io/error` has no fallback. `thread` takes Sumi's
  `Thread`, `sleep`, `yield_now`, `available_parallelism` and the stack size, and
  upstream's unsupported `current_os_id` and `set_name`.
- `std/src/sys/net/connection/mod.rs` (phase 11 milestone 5): a `sumi` arm mounting
  `pal/sumi/net.rs` (the fallback answers `Unsupported` to everything).
- `std/src/sys/exit.rs`: `exit` is `pal::exit`: it flushes the log's pending line, then
  `sumi_sys::exit` (the fallback would abort).
- `std/src/sys/env_consts.rs`: `std::env::consts::OS` is `"sumi"` (the fallback leaves it
  empty), no family, no library or executable suffixes.
- `std/src/sys/sync/futex/mod.rs`: the futex API is `pal::sumi::futex`; `target_os =
  "sumi"` joins the futex lists of `sync/{mutex,condvar,rwlock,once,thread_parking}`, so
  `std`'s locks are its futex locks (ruling G10: Task 4 already needs a lock for the heap).
- `std/src/sys/thread_local/mod.rs`: the `guard` joins the hermit/xous arm (`enable` does
  nothing): `start` and each thread run the destructors themselves (ruling G11). The
  fallback is `key::enable`, and `key` is empty for an unknown OS.

Not patched, because the fallback is already Sumi's: `os_str` (bytes), `path` (Unix-like,
`/`), `fd` (none), `net`'s `hostname` (unsupported: Sumi has no name for the machine that a
program could ask for).

## Sumi's choices

- **The heap (departure from spec §15.3).** The spec's table gives `std` `sumi-rt`'s heap.
  `std` cannot depend on `sumi-rt` (it brings `_start`, a panic handler and
  `linked_list_allocator`, which is not in the library's lock), so `std` uses its own locked
  `dlmalloc 0.2.14` with a Sumi `dlmalloc::Allocator`: 64 KiB-multiple memory objects mapped
  upward from a random page in the heap's zone (`sumi_abi::layout::random_start(HEAP_BASE, r)`,
  picked at the first allocation, as `sumi-rt`'s heap does; phase 7.5b Task 3) to `HEAP_END`,
  never returned, behind a futex lock. A process has one heap, so the spec's intent holds
  (ruling G16; Task 7 records it in the follow-ups).
- **Thread-local blocks and thread stacks** come from `std`'s own zone,
  `sumi_abi::layout::STD_THREADS` (`0x6800_0000_0000`) up to `STD_THREADS_END`
  (`0x7F00_0000_0000`, below the main stack's zone), from a random page in its first 1 TiB
  (`random_start`, picked at the first mapping; phase 7.5b Task 3, invariant M9), clear of
  `sumi-rt`'s heap, `vm` zone and `spawn_thread` stacks: ranges with a guard page after each. A range whose object is
  unmapped (its thread joined or reaped) goes on a free list and is mapped again by the next
  request of its size before the region grows past its last range (Task 5 fix round, I2).
  The kernel keeps page tables after an unmap, so this matters: without reuse every thread
  started and joined cost about 146 bytes of page-table frames for good. With it, the
  region, and its page tables, hold only the ranges of the most areas alive at once.
- **Exit codes.** 101: an abort (a panic, or an allocation `std` cannot satisfy), as a
  `no_std` program's panic. 103 (`sumi_elf::reloc::EXIT_BAD_RELOCATION`): the start could not
  apply the program's relocations. 104 (`sumi_elf::reloc::EXIT_RELRO`, phase 7.7 Task 2): the
  start could not make the program's RELRO run read-only (`vm_protect` refused: the file's
  `PT_GNU_RELRO` header names pages the program does not have; no file xtask builds does,
  `check_layout` sees to it). 102 (`EXIT_NO_MEMORY_AT_START`): `std`'s start had no memory for
  the main thread's TLS block, or the bootstrap message is larger than the inline buffer and
  the heap cannot hold it. The process exits rather than run without its handles, which are
  still in the unread message; it cannot log why, since `debug_log` is one of them: its
  supervisor's line (`… crashed (exited with 102)`) is the logged line. `selftest`'s
  `std_start_out_of_memory` checks it. Only those two allocations give 102: after the read,
  `startup::init` builds the handle table and copies the arguments and environment with
  allocations that cannot fail, so a job that is nearly full there aborts with 101. (A job
  that cannot hold its own arguments cannot run.) A `no_std` `sumi-rt` program whose heap
  cannot hold an oversize bootstrap message exits 102 too. 141 (`EXIT_PIPE_CLOSED`, Unix's
  128 + `SIGPIPE`): a write to `fd:1` whose reader is gone ends the process at once and
  quietly (Review Focus 3), so `yes | head -1` ends as on Unix instead of panicking with
  "failed printing to stdout"; on `fd:2` or a pipe it is `BrokenPipe`. `std-rules`'
  `stdout_reader_gone` checks it.
- **Paths from the environment.** `std::env::temp_dir()` is `$TMPDIR`, else `/tmp` (which
  need not exist: no file system makes it before plan 7d); `std::env::home_dir()` is `$HOME`,
  else `None` (no account database is read, so a program started without `HOME` has
  no home). `current_exe` is `Unsupported`.
- **Limits.** The main thread runs on the kernel's main stack: 8 MiB unless the file asks
  otherwise (`-z stack-size`), fill-on-touch, at most 256 MiB (invariant M10); a deep
  recursion faults at the guard page and the process is killed. A file asking for more does
  not start: the kernel refuses it and logs why, and `Command::spawn` reads the file's headers
  first (`sumi_elf::parse_headers`) so its error says the same
  (`bigstack: asks for a 300 MiB stack; the most is 256 MiB`). `thread::Builder::stack_size`
  is honoured (rounded up to whole pages, raised to 64 KiB, `InvalidInput` over 256 MiB:
  "a thread's stack may be at most 256 MiB"); a thread whose start (its thread-local area)
  the job cannot hold is `OutOfMemory` and takes no addresses from the zone (the object is
  made first); a stack page the job has no room for, touched later, kills the program.
- **stdio.** `fd:0`, `fd:1`, `fd:2` when the process has them. The name says what the handle
  speaks (spec §11.4, decided by the builder): `fd:N` is a stream (`stream_read` and
  `stream_write`, waiting on the signal on `ShouldWait`; a read of a closed stream is the
  end), `fd:N:file` a file connection (`Read` at an offset `std` keeps; writing to
  one is still `Unsupported`: plan 7d Task 3 gave `std::fs` its writes, not stdio; phase 7.6
  Task 4b put that in `stdio.rs`' own docs too, which still said "until plan 7d"). Without
  `fd:1` or `fd:2`, whole lines (at most 440 bytes,
  the log's line length) go to `debug_log` at `LOG_INFO` (stderr too), else nowhere; they
  are flushed at exit and on abort.
- **The namespace client** (`ns.rs`). A path is resolved first, lexically, against the
  working directory (`sumi_proto::path::join_normalised`): what goes on the wire is
  absolute and never holds `.` or `..` (Review Focus 4, invariant N1). It is opened from the
  root of the process's view, the start-up `ns` connection, which `std` keeps. Each `Open`
  carries the server end of a fresh channel and is written without a lock (one
  `channel_write` is atomic, and `Open` has no reply on the connection it was written to);
  its `OnOpen` comes on the new channel, which only the opener holds (ruling G13). So
  threads opening at once each get their own answer: `std-rules`' `parallel_opens`
  (Review Focus 5). The connection's queue holds 64 messages: an `Open` that finds it full
  waits for `SIG_WRITABLE` and is written again, never failing with `WouldBlock`
  (`opens_outrun_the_queue`: 80 opens at once). Requests on an opened connection (`Stat`,
  `Read`, `ReadDir`, `GetVmo`, `GetSlice`, and the writes below) carry a fresh `txid`, and a reply with another one is dropped.
  Waits have no deadline, as a read on Unix; a server that is gone ends them (the one
  exception is the open of `/svc/net` by `TcpStream::connect_timeout`). Statuses map to
  `ErrorKind`s:
  `NOT_FOUND` `NotFound`, `NOT_DIR` `NotADirectory`, `BAD_PATH` `InvalidInput`,
  `ACCESS_DENIED` `PermissionDenied`, `UNSUPPORTED` `Unsupported`, `BUSY` `ResourceBusy`,
  `NO_SPACE` `StorageFull`, `EXISTS` `AlreadyExists`, `NOT_EMPTY` `DirectoryNotEmpty`,
  `Invalid`'s code `InvalidInput` (plan 7d Task 3, ruling K5), `TimedOut`'s and
  `PeerClosed`'s codes `TimedOut` and `BrokenPipe`, `NoMemory`'s code (`NO_MEMORY`) `OutOfMemory`
  with `not enough memory` (phase 7.6 Task 4b), others `Other` (ruling G12). Opens carry
  `OpenOptions`' flags (`WRITE`, `CREATE`, `EXCLUSIVE`, `TRUNCATE`; never `NODE`, which the
  namespace refuses on a mount), forwarded unchanged to the server.
- **Files** (`fs.rs`; the write side plan 7d Task 3, for `ramfsd`'s `/tmp` and `/home`).
  `OpenOptions` become the `Open` flags, after Unix's checks (no access mode, create or
  truncate without write, append with truncate: `InvalidInput`); the server decides who may
  (`/boot` refuses any write flag with `ACCESS_DENIED`). `read` and `write` go at the file's
  offset (`Read`, `Write`: at most 32 KiB a request; a write is whole or refused), `seek`
  moves it, a directory reads as `IsADirectory`; a write to a file not opened for writing is
  `PermissionDenied`. **Append is emulated**: each write asks the size (`Stat`) and writes
  there, so two appenders may overwrite each other. `set_len` is `SetSize`, `sync_all` and
  `sync_data` are `Sync` (nothing to flush in RAM). `metadata` is `Stat`: size, owner,
  group, mode and time of the last change (zeros from a server that keeps none, as `/boot`;
  zeros too for a directory whose server does not answer `Stat`). `create_dir`,
  `remove_file`, `remove_dir` and `set_permissions` open the parent directory and send
  `Mkdir`, `Unlink` or `SetMode` with the last component (`remove_file` of a directory is
  `IsADirectory`, `remove_dir` of a file `NotADirectory`); new directories are `0o755` unless
  `DirBuilderExt::mode` says otherwise, new files `0o644` (the server's), no umask. `rename`
  opens the deepest directory holding both paths and sends `Rename`: across servers it is
  `CrossesDevices`. `remove_dir_all` is upstream's common one; `copy` is upstream's but skips
  the mode when the source has none (`/boot`). `read_dir` reads every `ReadDir` page at
  once; `canonicalize` is the resolved path; `symlink_metadata` is `metadata` (no links);
  links, `rename` without replacing, and the path forms of `set_times` are `Unsupported`.
  **Times** (phase 7.6 Task 4b): `File::set_times` sends `SetTimes` with the modification
  time it is given, in nanoseconds since 1970 (access times are not kept and are dropped;
  `FileTimes` without a modification time sends nothing; a time past `u64::MAX - 1` ns,
  in 2554, is `InvalidInput`, since `u64::MAX` is `SET_TIMES_NOW`), and
  `std::os::sumi::fs::FileExt::set_modified_now` sends `SET_TIMES_NOW`, the server's time
  now. Neither is refused here on a connection opened without `WRITE`: the server decides
  (the owner sets any time, a writer who is not the owner only "now"); a server that keeps
  no times answers `UNSUPPORTED` (`ramfsd` until phase 7.6 Task 6). `stdfs`'
  `set_times_reaches_the_server` checks that the request reaches `ramfsd`.
- **Pipes** (`pipe.rs`): the two ends of a kernel stream (`stream_create`), each narrowed at
  once to its own direction (spec §11.3): the read end keeps `READ | WAIT | DUPLICATE |
  TRANSFER`, the write end `WRITE | WAIT | DUPLICATE | TRANSFER`, so neither, nor a child's
  duplicate, can go the other way (`std-rules`' `pipe_directions`). `AsRawHandle` gives a
  pipe end's or a `ChildStd*`'s handle.
- **Networking** (`net.rs`, `os/sumi/net.rs`; phase 11 milestone 5, spec §5.7). `TcpStream`,
  `TcpListener`, `UdpSocket` and `lookup_host` over `sumi-net`. A socket and what `std` keeps
  beside it (the timeouts, the non-blocking flag, `nodelay`, `keepalive`, `ttl`, a UDP
  socket's peer) are behind one `Arc`, so `try_clone` is another name for the same socket.
  - *Opening.* Each new socket opens `/svc/net` from the process's view with `std`'s own
    namespace client, which waits while the start-up connection's queue is full. It is
    `NetworkDown` with one text if the process has no `ns` or its view no `/svc/net`, and with
    another if `netd` does not answer there: not running, still starting, or no room in its
    queue.
  - *Waiting.* `read`, `peek` and `recv` wait until the read timeout (`TimedOut`) or not at
    all (`WouldBlock`), as the flag and the timeout stand when the call starts; a TCP `write`
    likewise with the write timeout, and `accept` with the flag alone. A zero timeout is
    `InvalidInput`. What `netd` answers at once (an address, an option, `bind`, `shutdown`, a
    datagram to send) is waited for without a deadline, so a datagram that was sent is never
    reported as failed. `connect` ends when `netd` gives the handshake up; `connect_timeout`
    bounds it from here. While `netd` has no room for a datagram, `send_to` tries again after
    1, 2, 4, 8, then every 16 ms, until the write timeout; without blocking it is
    `WouldBlock`.
  - *Accepted connections* start blocking, whatever the listener's flag, and with the
    listener's `ttl`: `netd` gives a connection its listener's options as it takes it for an
    `Accept`. An `accept` that did not wait may leave its request there, so a connection
    `netd` took for it before a `set_ttl` has the older value, though its `ttl()` says the
    new one (`netd` has no request that asks for an option).
  - *Listen grants* (invariant NET4). `bind` asks without a grant. Refused, it shows `netd`
    the handles named `net_listen` and `net_listen:<number>` that the process was started
    with and has not taken, one after another, until the answer is not `ACCESS_DENIED`.
    `netd` hands each back in its reply and it is put back under its name. One is lost only
    if `netd` ended before it answered, or if the program had no room for the answer (its
    job's memory or its handle table full) in the 10 s that `sumi-net` tries to read it. A
    `bind` that lost a grant tries no further address, and its error is the one that lost it.
    One lock is held over the whole search, so another thread's `bind`, or its
    `take` of a listen grant, waits rather than miss the one on loan; the handle table itself
    is not locked meanwhile, so `take` of another name does not wait.
    `bind_with_grant` shows the caller's grant and none of these.
  - *Errors.* `sumi_net::NetError::kind` gives the kind (host-tested there), `net.rs` the
    words. `netd` gone is `ConnectionReset` for a connection, and `NetworkDown`, for good, for
    a listener and a UDP socket. `BUSY` from `bind` is `AddrInUse`, though it can also mean
    that `netd` has no room for another socket: the words name both. From the `listen` that
    follows it in `TcpListener::bind` it is `ResourceBusy`: the port is bound by then.
  - *Vectored calls.* `TcpStream::write_vectored` sends the buffers in order until one goes out
    short, with one timeout for the call (phase 12): `rustls` hands over an alert behind another
    piece in one last call. An error after some bytes is left for the next write.
    `read_vectored` fills only the first buffer that is not empty.
  - *Not there.* IPv6, `Unsupported` without asking `netd` (so a list of addresses goes on to
    its next one); multicast, `set_broadcast(true)` and `set_linger(Some(_))`,
    `Unsupported` too. Connecting to 0.0.0.0 is `InvalidInput` (Unix takes it as this
    machine), so a program reaches its own listener on 0.0.0.0 at 127.0.0.1, not at the
    listener's `local_addr()`. `set_keepalive(true)` asks for a probe every 7200 s.
    `UdpSocket::recv` and `peek` on a socket that is not connected are `NotConnected`, as
    `std` documents (Unix takes any sender's). `lookup_host` waits up to 12 s, `dnsd`'s
    default.
- **Processes** (`process.rs`). `Command::spawn` resolves the program (a name with `/` as a
  path, else each `PATH` entry of the child's environment in order; since phase 7.8 Task 5 a
  relative one, name or entry, from the child's working directory when `current_dir` sets
  one, as on Unix, where the lookup comes after the child's `chdir`: Fude's `cd /tmp; ./c`
  keeps `/tmp` on the command only; before, it was looked up from this process's own
  directory), fetches its file, and
  spawns it into `CommandExt::job`'s job or the process's own `job`
  (`Unsupported` without one). **The file** (phase 7.7 Task 5; `ns::get_slice`): it is asked
  for as it is with `GetSlice`, which a server that shares its files answers (`sysfsd`: a
  slice of the system image, with `EXECUTE` and `MAP`, so the kernel maps the program's
  code and read-only data into the child in place, shared with every other program started
  from that file, invariant M6); any other server answers `UNSUPPORTED`, and then (phase
  7.8 Task 5, `ns::get_snapshot`) a **snapshot** is asked for with `GetSnapshot`, paid for
  from a quota of the file's size in pages made from this process's own job: `ramfsd`
  answers it for a file of `/tmp` or a home whose execute bit this process has, with a
  frozen copy of the file (`EXECUTE` and `MAP`, never `WRITE`) that the kernel shares into
  the child as it shares the image's pages, so the snapshot stays charged to this process's
  job while the child runs; this process closes its handle once the child is started.
  `ACCESS_DENIED` there (no execute bit) ends the start with `PermissionDenied`,
  `<program>: permission denied`, and nothing else is tried. A server that makes no
  snapshots answers `UNSUPPORTED` again, and the file is fetched as a copy with `GetVmo` as
  before, paid for from a quota (`/boot`; `ramfsd` refuses `GetVmo`). Since phase 7.8
  Task 4 `spawn` runs only code (a handle with `EXECUTE`), and `/boot`'s copies are frozen,
  so they carry it; the copy goes to `spawn` as a duplicate without `MAP` (`run_copied`),
  so the kernel copies the program into the child's job as before rather than share the
  copy's pages, which stay charged to this process's quota (a copy without those rights,
  one never frozen, goes as it is, and the kernel refuses it: `PermissionDenied`; since
  Task 5 any other failure to narrow it, a full handle table, is an error, never the copy
  with `MAP`). An empty file, which has no object, is refused as the kernel refuses a file
  without a header (`<program>: is too short to be a program`). **Its run-time linker** (invariant
  B15): a file with a `PT_INTERP` header (`sumi_elf::interp_range`) is started with
  `sumi_abi::INTERP_PATH`, `/sys/lib/ld-musl-x86_64.so.1`, the one linker Sumi has, opened
  through this process's own view and asked for with `GetSlice` alone (no copy: it must be
  shared), which goes to `spawn` as its second object; a file that names any other path
  fails with `InvalidInput` and `<program>: its run-time linker is <path>; Sumi has only
  /sys/lib/ld-musl-x86_64.so.1` (the path's bytes escaped), and one whose linker cannot be
  opened with `<program>: its run-time linker /sys/lib/ld-musl-x86_64.so.1 cannot be used:
  <why>`. The kernel reads no path: this check is the only one. When the kernel refuses the
  spawn (`Invalid`), the error says why as the kernel's log does (`<program>: <reason>`,
  `sumi_elf::ElfError`'s text): the headers' own refusal, `its headers are not in a loaded
  segment; a run-time linker could not read them`, or `its run-time linker is not a
  position-independent file without a linker of its own`. The child gets a **fresh** `ns` (`Open("", 0)` on this
  process's root, never a duplicate: invariant P2), `fd:0`–`fd:2` as its `Stdio` say
  (inherit: a duplicate of this process's own stream, none if it has none or has a file
  there, since two holders of one file connection would read each other's replies; null:
  none; piped: a new stream, one end kept; a `File`: its connection as `fd:N:file`, given
  away at the first spawn), `ctl` (a new channel, the `Child` keeps the other end), the
  `CommandExt::handle` handles (an `ns` among them replaces the fresh root), **`session`**
  (phase 7.6 Task 4b, invariant P2: the one `CommandExt::session` chose, or none for
  `session(None)`; else, unless a `session` came through `CommandExt::handle`, a duplicate of
  this process's own `session` with exactly `SESSION_RIGHTS`, none if it has none or has one
  that cannot be duplicated with those rights; any other failure to duplicate fails the
  start), and the start-up message (arguments with the program as given first, the environment, the working
  directory, and the terminal marks: phase 7.5b, invariant P7, the child's `fd:i` marked when
  it is one of this process's own streams that is a terminal here, `child_terminal`, unless
  `CommandExt::terminal` says otherwise). **The command line** (phase 7.6 Task 4b,
  invariant J14): every start goes through `spawn_with_cmdline` with
  `sumi_abi::cmdline_of` of the arguments, the program as given first (as the child sees
  them; bytes that are not UTF-8 as U+FFFD), which the kernel keeps for `process_info`
  (`ps`); `cmdline_of` cuts it to 256 bytes on a character boundary and turns what the
  kernel refuses into `?`, so no start fails for its arguments (`std-rules`'
  `std_passes_the_cmdline`). A child with a mark and no `tty`/`tty:job` given
  gets `tty`, another connection to the job of `terminal::current()` (`ConnectAgain`); if
  the console refuses one (`BUSY`), the child starts with no `tty` and no marks. **The mark**
  (phase 7.7 Task 8, invariant A8): the start-up message is version 3 and ends in one byte
  of flags, 0 unless `CommandExt::secure` was called on the command, then `FLAG_SECURE`: the
  child's environment, directory and view come from someone with less authority than the
  child. `std` keeps no flags of its own start (`startup.rs` reads the arguments, the
  environment, the directory and the terminal marks and nothing else), so the mark is never
  inherited: a marked program's children start unmarked unless it calls `secure` itself, and
  their files are fetched through the marked program's own view, which under `sudo` is the
  asker's (what that leaves open: invariant A8, "What it does not cover"). A
  `std` program does nothing on the mark (it loads no code at run time), and a handle it
  was given under a name it does not use (`sys`, from `privd`) stays in its table until it
  ends. With `CommandExt::identity` the spawn carries a
  `SpawnIdentity` with the given user, primary group and groups (more than 16 groups fail with
  `InvalidInput` before the spawn); else the child runs as this process does. Its process
  name, and so its log tag, is the program's file name. `wait` waits for `SIG_EXITED` and
  reads `process_status`; `try_wait` polls; `kill` is `process_kill`. `ExitStatus::code()` is
  the exit code, `None` for a killed process. `output` reads stdout and stderr together
  (stderr on a second thread).
- **Errors.** A raw OS error is the kernel's negative error code; `ErrorKind`s map from it
  (`error.rs`). `errno` is always 0 (no `errno` on Sumi). Its text is the error's name
  (`AccessDenied (os error -5)`), but `NoMemory` reads `not enough memory (os error -6)`
  (phase 7.6 Task 4b, pre-flight A14): a start refused by a job's cap (`Job::charge` in the
  kernel) says what a person can act on, as a server's `NO_MEMORY` answer does
  (`std-rules`' `cap_refusal_reads_not_enough_memory` and
  `no_memory_reads_not_enough_memory`).
- **Working directory.** From the start-up message (`/` if none). `chdir` resolves its path
  (relative ones too) against it, opens it, and stores it only if it is a directory
  (`NotADirectory` otherwise).
- **`sumi-rt` in a `std` program.** A `std` program may link `sumi-rt` with its feature
  `std` (`std` services keep using `serve`, `call`, `file`, `supervise`, `driver`). That
  leaves out `sumi-rt`'s `_start`, panic handler and heap: a process has one heap, and two
  growing from `HEAP_BASE` clash at once (with `sumi-rt`'s heap left in, `std-rules` ends
  with "memory allocation of 64 bytes failed" before its first case). `sumi_rt::bootstrap()`
  then reads nothing and asks `std::os::sumi::startup` for handles; `sumi_rt::ns::root()` is
  a fresh root connection each call. `std-rules` links it, and its `one_heap` checks that a
  block straight from `std`'s heap is still given apart from the global allocations and
  `sumi-rt`'s.
- **Time.** `Instant` is `clock_get`'s monotonic time since boot. `SystemTime::now()` is the
  kernel's wall clock (`wall_clock_get`; phase 12 part A), asked at each call and kept nowhere
  in the process. It needs no handle and no `ns`, so it works in a program with an empty view,
  and it never waits. A program that runs for long follows a clock that is set or changed
  meanwhile, so two readings may go either way: measure with `Instant`. While nobody has set
  the clock yet (`ShouldWait`: early in the start of the system), or when the system has no
  date, it gives `UNIX_EPOCH` plus the monotonic clock, quietly, because it cannot fail; the
  next call asks again. A program that starts that early and needs the date waits for it with
  `sumi_rt::wall_clock_wait`.
- **Threads** (`thread.rs`). `Thread::new` maps one fill-on-touch memory object in `std`'s
  zone: the stack (the asked size in whole pages, 64 KiB to 256 MiB; `std`'s default is
  2 MiB, as on Linux), then the thread-local area (`.tdata` copied, `.tbss` zeroed, the
  self-pointer), written through the object (`vmo_write`) before it is mapped, so a job
  without room for it gets `OutOfMemory` rather than a kill. Each stack page is taken when the
  thread first touches it. The page below the stack is never mapped, so an overflow faults. It starts
  the thread with `thread_create` at an entry that sets `fs` to the thread pointer before
  anything can touch a thread-local, runs `std`'s start of the thread and the closure, then
  `thread_local::destructors::run()` and `rt::thread_cleanup()` (as hermit; ruling G11) and
  `thread_exit(0)`; what it was given is freed in a block that ends before then, since a
  local still alive at `thread_exit` (which does not return) is never dropped (the first
  version leaked 32 bytes of heap per thread so). `start` does the same for the main thread
  after `main` returns. `join`
  waits for `SIG_EXITED` on the thread's handle (the thread has ended: nothing runs on the
  stack) and unmaps the object. A thread dropped unjoined (a dropped `JoinHandle`, and every
  scoped thread: `thread::scope` waits for its threads' results and never joins them
  natively) is detached: its handle and object go on a locked list, and each `Thread::new`
  and each `join` first reaps the listed threads that have ended (`wait_one` with deadline
  0, then unmap and close; their thread-local destructors ran on the thread itself) (Task 5
  fix round, I1). So a program's thread memory is bounded by its peak number of live
  threads plus those that ended since its last `Thread::new` or `join`: each costs what its
  object holds (the pages of stack it touched and a page or more of thread-local area) and its
  kernel thread object; what is listed at exit goes with the process. Each
  reap waits once per listed thread. Lock order: the detached list, then the region's free
  list, then the heap. `sleep` waits on a private futex word until its
  deadline; `yield_now` is `yield`; `available_parallelism` is `Unsupported` (the kernel
  does not say how many cores run user threads), so `std` uses 1. Thread names are kept
  by `std` only (`set_name` is upstream's no-op).
- **Locks.** `futex.rs` gives `futex_wait` (`TimedOut` is false), `futex_wake` and
  `futex_wake_all` over the kernel's futexes, a 32-bit word in the process's memory; `std`'s
  futex `Mutex`, `Condvar`, `RwLock`, `Once` and thread parking run on them unchanged
  (patch 0001's `sync` arms). `user-std/std-rules`, run by the services boot as
  `stdrules`, checks threads, thread-locals (their destructors included), locks, `sleep`
  and `Instant` across cores.
