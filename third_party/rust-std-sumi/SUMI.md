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
   `crates/sumi-abi` and `crates/sumi-proto`, and uses
   `target/sumi/toolchain/<nightly>-<hash>/`. A folder with its `.done` stamp is used as it
   is; other `<nightly>-*` folders are removed first.
3. It copies the nightly's whole sysroot there with `cp -cR` (an APFS clone: about 514 MB,
   0.4 s; plain `cp -R` with a message where cloning is refused). A copied `rustc` finds its
   sysroot next to itself, so `-Zbuild-std` builds the copy's `library/`.
4. It copies the three Sumi crates `std` uses to `lib/rustlib/src/rust/sumi/` in the
   repository's layout (`crates/sumi-abi`, `crates/sumi-proto`, `user/sumi-sys`) and writes a
   `Cargo.toml` there: a workspace of the three with the repository's `[workspace.package]`
   table, which their `version.workspace = true` lines inherit from (ruling G3). Their
   relative paths to each other hold as in the repository.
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
`"relocation-model": "static"`, no PIE (static or not); `"code-model": "small"`;
`"has-thread-local": true` (static TLS through `fs`); `"executables": true`; the metadata
(`std: true`, tier 3). Kept: `panic-strategy: abort`, no red zone, inline stack probes,
`rust-lld` with the `gnu-lld` flavour, full RELRO.

`user-std.ld` is `user/sumi-rt/user.ld` (base `0x400000`) plus a `PT_TLS` header and the
symbols `std`'s TLS code reads: `__tdata_start`, `__tdata_end`, `__tbss_end`, `__tls_align`.

## Files laid over `library/`

- `std/src/os/sumi/{mod.rs,ffi.rs}`: `std::os::sumi` (unstable `sumi_ext`), for now only
  `OsStrExt`/`OsStringExt`, mounted from `os/unix/ffi/os_str.rs` (byte strings, as Unix).
- `std/src/sys/pal/sumi/`: the platform layer. Upstream keeps each feature's code in
  `sys/<feature>/<os>.rs` and only shared items in the PAL (ruling G2); Sumi keeps all its
  files in this one folder and each feature's dispatch arm mounts its file with `#[path]`, so
  the file is that feature's module (it sees the feature's `super`, as upstream's files do).
  - `mod.rs`: `init`/`cleanup` (nothing), `abort_internal`, `unsupported`, the error
    conversion, the exit codes below; declares the shared modules `futex`, `handle`,
    `start`, `startup`, `tls`.
  - `start.rs`: the naked `_start` (clear `rbp`, align the stack, call `start`); `start`
    sets up the main thread's TLS block, reads the start-up message, calls the `main` rustc
    generates, runs the thread-local destructors and `rt::thread_cleanup` (as hermit), flushes
    the log lines and exits with `main`'s result.
  - `startup.rs`: reads the bootstrap message (`Handle(1)`) as `sumi-rt`'s `bootstrap` does:
    into a `SPAWN_NAMES_MAX` buffer, else into one of its size on the heap; keeps the handles
    by name; decodes the start-up message (`sumi_proto::startup`), an undecodable one being
    no arguments, no environment, `/`, with one `LOG_WARN` line on `debug_log`.
  - `tls.rs`: static TLS, x86_64 variant II: the block (`.tdata` then zeroed `.tbss`) ends
    at the thread pointer, which `fs` holds and whose first word is its own address. Maps
    the main thread's area, and a new thread's stack with its area above it
    (`ThreadArea`), from `std`'s region (below).
  - `alloc.rs`, `args.rs`, `env.rs`, `error.rs`, `futex.rs`, `handle.rs`, `paths.rs`,
    `random.rs`, `stdio.rs`, `thread.rs`, `time.rs`: below.
  - `fs.rs`, `pipe.rs`, `process.rs`: `include!` upstream's `unsupported.rs` of that feature
    (Tasks 6–7 replace them). `include!` rather than a nested module: upstream's
    `unsupported.rs` reaches `super::…` and has `pub(super)` fields its feature's `mod.rs`
    uses, which a module one level deeper breaks.

## Patches

### `0001-sumi-target.patch`

Every edit to an upstream file, each for the reason given:

- `Cargo.lock`: `std` depends on `sumi-abi`, `sumi-proto`, `sumi-sys`; the three path
  packages (0.1.0, with their `rustc-std-workspace-*` dependencies), so the locked build
  accepts them.
- `std/Cargo.toml`: `target_os = "sumi"` joins the `dlmalloc` dependency's `cfg` (the heap,
  below); a `cfg(target_os = "sumi")` section names the three Sumi crates at
  `../../sumi/…` with `features = ['rustc-dep-of-std']`.
- `std/build.rs`: `sumi` is a target with a `std` (else `restricted-std` is forced).
- `std/src/os/mod.rs`: `pub mod sumi`.
- `std/src/sys/pal/mod.rs`: the `sumi` PAL.
- `std/src/sys/{alloc,args,env,fs,paths,pipe,process,random,stdio,thread,time}/mod.rs` and
  `std/src/sys/io/error/mod.rs`: a `sumi` arm mounting `pal/sumi/<feature>.rs` (`args` and
  `env` also join the list that builds their `common` module). `paths` is where this nightly
  dispatches `getcwd`, `chdir`, `split_paths`, `join_paths`, `temp_dir`, `home_dir` and
  `current_exe` (the plan's `os.rs`); `io/error` has no fallback. `thread` takes Sumi's
  `Thread`, `sleep`, `yield_now`, `available_parallelism` and the stack size, and
  upstream's unsupported `current_os_id` and `set_name`.
- `std/src/sys/exit.rs`: `exit` is `sumi_sys::exit` (the fallback would abort).
- `std/src/sys/env_consts.rs`: `std::env::consts::OS` is `"sumi"` (the fallback leaves it
  empty), no family, no library or executable suffixes.
- `std/src/sys/sync/futex/mod.rs`: the futex API is `pal::sumi::futex`; `target_os =
  "sumi"` joins the futex lists of `sync/{mutex,condvar,rwlock,once,thread_parking}`, so
  `std`'s locks are its futex locks (ruling G10: Task 4 already needs a lock for the heap).
- `std/src/sys/thread_local/mod.rs`: the `guard` joins the hermit/xous arm (`enable` does
  nothing): `start` and each thread run the destructors themselves (ruling G11). The
  fallback is `key::enable`, and `key` is empty for an unknown OS.

Not patched, because the fallback is already Sumi's: `os_str` (bytes), `path` (Unix-like,
`/`), `net` (unsupported), `fd` (none).

## Sumi's choices

- **The heap (departure from spec §15.3).** The spec's table gives `std` `sumi-rt`'s heap.
  `std` cannot depend on `sumi-rt` (it brings `_start`, a panic handler and
  `linked_list_allocator`, which is not in the library's lock), so `std` uses its own locked
  `dlmalloc 0.2.14` with a Sumi `dlmalloc::Allocator`: 64 KiB-multiple memory objects mapped
  from `HEAP_BASE` (`0x1000_0000_0000`, the same base as `sumi-rt`) upward to `0x2000_0000_0000`,
  never returned, behind a futex lock. A process has one heap, so the spec's intent holds
  (ruling G16; Task 7 records it in the follow-ups).
- **Thread-local blocks and thread stacks** come from `std`'s own region,
  `0x6800_0000_0000` up to `0x8000_0000_0000`, bump-allocated with a guard page after each
  area and never reused in plan 7b, joined or not (ruling G11; `sumi-rt`'s `vm` docs say so
  too): clear of `sumi-rt`'s heap, `vm` region and `spawn_thread` stacks
  (`0x6000_0000_0000`).
- **Exit codes.** 101: an abort (a panic, or an allocation `std` cannot satisfy), as a
  `no_std` program's panic. 102 (`EXIT_NO_MEMORY_AT_START`): `std`'s start had no memory for
  the main thread's TLS block, or the bootstrap message is larger than the inline buffer and
  the heap cannot hold it. The process exits rather than run without its handles, which are
  still in the unread message; it cannot log why, since `debug_log` is one of them: its
  supervisor's line (`… crashed (exited with 102)`) is the logged line. `selftest`'s
  `std_start_out_of_memory` checks it. 141 is Task 6's (a write to a closed stream).
- **stdio.** `fd:0`, `fd:1`, `fd:2` when the process has them (streams: `stream_write`,
  waiting on `SIG_WRITABLE`; a read of a closed stream is the end). Without `fd:1` or
  `fd:2`, whole lines (at most 440 bytes, the log's line length) go to `debug_log` at
  `LOG_INFO` (stderr too), else nowhere; they are flushed at exit and on abort.
- **Errors.** A raw OS error is the kernel's negative error code; `ErrorKind`s map from it
  (`error.rs`). `errno` is always 0 (no `errno` on Sumi).
- **Working directory.** From the start-up message (`/` if none). `chdir` stores an
  absolute path for now; a relative one is `Unsupported` until Task 6 adds the check that it
  names a directory.
- **Time.** `Instant` and `SystemTime` are `clock_get`'s monotonic time since boot;
  `SystemTime` is `UNIX_EPOCH` plus it until plan 7c's real-time clock.
- **Threads** (`thread.rs`). `Thread::new` maps one memory object in `std`'s region: the
  stack (the asked size in whole pages, at least 16 KiB; `std`'s default is 64 KiB, the
  main thread's size), then the thread-local area (`.tdata` copied, `.tbss` zeroed, the
  self-pointer). The page below the stack is never mapped, so an overflow faults. It starts
  the thread with `thread_create` at an entry that sets `fs` to the thread pointer before
  anything can touch a thread-local, runs `std`'s start of the thread and the closure, then
  `thread_local::destructors::run()` and `rt::thread_cleanup()` (as hermit; ruling G11) and
  `thread_exit(0)`. `start` does the same for the main thread after `main` returns. `join`
  waits for `SIG_EXITED` on the thread's handle (the thread has ended: nothing runs on the
  stack) and unmaps the object; a thread whose `JoinHandle` is dropped runs on, detached,
  and its object stays mapped (follow-ups). `sleep` waits on a private futex word until its
  deadline; `yield_now` is `yield`; `available_parallelism` is `Unsupported` (the kernel
  does not say how many cores run user threads), so `std` uses 1. Thread names are kept
  by `std` only (`set_name` is upstream's no-op).
- **Locks.** `futex.rs` gives `futex_wait` (`TimedOut` is false), `futex_wake` and
  `futex_wake_all` over the kernel's futexes, a 32-bit word in the process's memory; `std`'s
  futex `Mutex`, `Condvar`, `RwLock`, `Once` and thread parking run on them unchanged
  (patch 0001's `sync` arms). `user-std/std-rules`, run by the services boot as
  `stdrules`, checks threads, thread-locals (their destructors included), locks, `sleep`
  and `Instant` across cores.
