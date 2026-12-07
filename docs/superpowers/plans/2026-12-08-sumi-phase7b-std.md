# Sumi Phase 7b (a partial Rust `std` for Sumi) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Ordinary Rust programs (`fn main`, `println!`, threads, `Mutex`, `std::fs`, `std::env`, `std::process`) build for Sumi with a pinned nightly and run from the ramdisk, started with arguments, environment and a working directory.

**Architecture:**
- **Task 1** finishes spec §19 item 6: the start-up message. `spawn` carries start-up bytes after the handle names; `sumi-proto::startup` encodes arguments, environment and the working directory; `sumi-rt` and the supervisors pass and read them; service configs gain `args`.
- **Task 2** adds a kernel random source (`std`'s `HashMap` keys, and later Argon2 salts), which the spec does not list but `std` needs.
- **Task 3** moves `sumi-rt`'s system call wrappers into a new crate `sumi-sys`, which both `sumi-rt` and `std` use, so there is one copy.
- **Tasks 4–6** build the port: the `x86_64-unknown-sumi` target, the overlay of Sumi's files on the pinned nightly's library sources (`third_party/rust-std-sumi/`), xtask's second toolchain and a second workspace for `std` programs (`user-std/`); then threads and synchronisation; then files, processes and `std::os::sumi`.
- **Task 7** closes the stage.

**Tech Stack:** Rust 1.98 stable for everything that exists; a pinned nightly with `rust-src` for `std` programs only (`-Zbuild-std=std,panic_abort`). `dlmalloc` (already a dependency of `std` in the nightly's `library/Cargo.lock`) as `std`'s allocator. No other new crates.

**Spec:** `docs/superpowers/specs/2026-12-07-sumi-consoles-design.md` §11.2, §15, §19 item 6, §20 item 4. Plan 7a (`2026-12-08-sumi-phase7a-kernel.md`) must be done.

## Global Constraints

All Global Constraints of plan 7a apply. In addition:

- **Toolchain** (spec §15.2, decided): the kernel, `sumi-rt`, `sumi-sys` and the existing `no_std` services stay on 1.98 stable and `x86_64-unknown-none`. `std` programs build only with the pinned nightly, for `x86_64-unknown-sumi`, with `-Zbuild-std=std,panic_abort`. Panics abort; no unwinding. Rust itself is not rebuilt.
- **Pinned nightly** (decided, spec §23): `nightly-2026-12-01`, written once in `third_party/rust-std-sumi/NIGHTLY` and read by xtask from there. If that date does not install, the executor takes the latest earlier date that does (`rustup toolchain install nightly-<date> --profile minimal --component rust-src`), writes it in `NIGHTLY` and says so in the commit. Bumping it later is a deliberate commit that re-runs every test.
- **Host prerequisites** (an executor tells an environment blocker from a code failure by these): (1) the nightly above installed with `rust-src` (`rustup toolchain install $(cat third_party/rust-std-sumi/NIGHTLY) --profile minimal --component rust-src`; needs network once; xtask never runs `rustup` itself and fails with that command in its message if the toolchain is missing); (2) network on the first `std` build, when cargo fetches `std`'s own crates.io dependencies into `~/.cargo/registry` (later builds run offline); (3) an APFS volume for `target/` (xtask clones the toolchain with `cp -c`; on another file system it falls back to a plain copy, about 1 GB, and says so); (4) `git` (to apply the overlay's patches with `git apply`, which works outside a repository). Nothing else: `rust-lld` ships with the toolchain.
- **Second workspace:** `std` programs and the crates only they use live in `user-std/` (its own `Cargo.toml`, `Cargo.lock` and target dir `target/user-std`), so their dependency trees never enter the kernel workspace's lock, as `fude/` does. Its host-testable crates are its `default-members`; `cargo test --manifest-path user-std/Cargo.toml` runs them with 1.98 stable on the Mac, and `cargo xtask test` runs that too.
- **Start-up message** (spec §11.2, decided): the bootstrap message carries the handle names (as today), then the start-up bytes: arguments (the program's own name first), environment, working directory; all within one message's 64 KiB (`MSG_MAX_BYTES`). Standard handle names: `fd:0`, `fd:1`, `fd:2`, any `fd:N`; `tty`; `ctl`; `job`; `ns`; `debug_log` only for system services. The working directory is a path string in the process's own namespace.
- **New ABI:**

| Item | Value |
|---|---|
| `SpawnArgs` | gains `startup: *const u8` @80, `startup_len: u32` @88; 96 bytes in all |
| `SYS_RANDOM_GET` | 70: `random_get(buf, len) → len`, `len ≤ RANDOM_GET_MAX` |
| `RANDOM_GET_MAX` | 256 |

- **Protocols** (`sumi-proto`): `startup` (Task 1, below); `ctl` (Task 6): `HANDLES_INTERRUPTS: u32 = 0xA00` (process → starter, once, a bare header), `INTERRUPT: u32 = 0xA01` (starter → process, an event, `txid` 0).

## Review Focus

1. **A program started with no start-up bytes** (by `init`, a `no_std` supervisor path, or a test spawner) must run with arguments `[]`, an empty environment and working directory `/`, never panic in `std`'s start. Tests: host `startup_absent_is_empty`; boot check that `hellostd` started by a supervisor with no `args` still logs its line (Task 4).
2. **Malformed start-up bytes from a hostile spawner** must give the program empty arguments and one logged warning, never a panic or an out-of-bounds read. Test: `startup_random_bytes_never_panic` (Task 1).
3. **A pipeline whose reader ended first** (`yes | head -1`): a `std` program writing to an `fd:1` stream whose reader is gone ends at once and quietly with exit code 141, as a Unix program does on SIGPIPE, rather than panicking with "failed printing to stdout". Test: `std_rules` case `stdout_reader_gone` (Task 6).
4. **A relative path with `..` past the root** (`cat ../../../x` from `/home/jeff`) must resolve lexically against the working directory and never put `..` on the wire (`nsd` answers `BAD_PATH` to it). Test: host `join_normalises_against_cwd` (Task 6).
5. **Two threads opening files at the same time through `std::fs`** must each get their own reply: the namespace client in `std` is one, behind a lock, and replies are matched by transaction id. Test: `std_rules` case `parallel_opens` (Task 6).

---

### Task 1: The start-up message

**Files:**
- Create: `crates/sumi-proto/src/startup.rs`.
- Modify: `crates/sumi-abi/src/lib.rs` (`SpawnArgs`, `SYS_SPAWN` doc, layout test), `kernel/src/user/syscalls/process.rs` (`spawn`: read and append the start-up bytes), `kernel/src/user/process.rs` (`prepare` takes the start-up bytes; `Bootstrap::new` writes names then them), `kernel/src/main.rs` and `kernel/src/user/mod.rs` (callers pass `&[]`), `crates/sumi-proto/src/{lib.rs,tests.rs}`, `user/sumi-rt/src/lib.rs` (`spawn` gains `startup: &[u8]`; `Bootstrap::startup()`), `user/sumi-rt/src/supervise.rs` (argv for every child), `crates/sumi-config/src/{lib.rs,tests.rs}` (`args`), every caller of `sumi_rt::spawn` (`grep -rn "spawn(" user`), `user/testprogs/src/bin/{selftest.rs,startup_child.rs}`, `docs/invariants.md`.

**Interfaces:**
- **Decision (spec §19 item 6 [builder]): the kernel changes a little.** `spawn` already writes the names as the bootstrap's bytes, but it checks them against the handles and caps them at 2112 bytes, so the start-up bytes get their own field: the kernel appends them after the names, unread, and only checks `names_len + startup_len ≤ MSG_MAX_BYTES` (`Invalid`, in the existing name-check position). A reader splits the bytes after the `nhandles`-th NUL.
- Produces (`sumi-proto::startup`; host-tested, `no_std` + `alloc`):
  - `pub struct Startup<'a> { pub args: Vec<&'a [u8]>, pub env: Vec<(&'a [u8], &'a [u8])>, pub cwd: &'a [u8] }`.
  - Encoding (decided): `b"SU"`, version `u8 = 1`, `argc: u16`, `envc: u16`, then each argument `u16 len` + bytes, each variable `u16 key_len` + key + `u16 value_len` + value, then `u16 cwd_len` + cwd; little-endian, nothing after it. Limits: argc ≤ 4096, envc ≤ 4096; a key is non-empty and holds no `=` or NUL; the cwd is absolute and passes `path::check` after its leading `/`.
  - `Startup::encode(&self, out: &mut [u8]) -> Result<usize, Status>`, `Startup::decode(bytes: &'a [u8]) -> Result<Startup<'a>, Status>` (empty bytes decode to no arguments, no environment, cwd `/`), `pub fn split_bootstrap(bytes: &[u8], nhandles: usize) -> (&[u8], &[u8])` (names, start-up bytes).
- Produces (`sumi-rt`): `spawn(job, elf, handles, names, name, identity, startup: &[u8])`; `Bootstrap::startup(&self) -> Startup<'_>` (a decode error logs `startup message refused: <status>` once on `debug_log` if present, and yields the empty start-up).
- Produces (`sumi-config`): key `args = word word …` on a service (whitespace-separated, no quoting; at most 32 words of at most 255 bytes); `supervise::start_steps` passes `args = [basename of program] + node.args`, env empty, cwd `/`.

- [ ] **Step 1: Write the failing tests.**
  - Host (`sumi-abi`): `spawn_args_layout_is_stable` gains `startup` @80, `startup_len` @88, size 96.
  - Host (`sumi-proto`): `startup_round_trips` (`["ls", "-l", "/tmp"]`, `PATH=/boot/bin`, `HOME=/home/jeff`, cwd `/home/jeff`); Review Focus 1 `startup_absent_is_empty`; `startup_refuses_bad_keys` (`""`, `A=B` as a key, a NUL); `startup_refuses_relative_cwd`; `split_bootstrap_finds_the_start` (names `b"a\0bc\0"` with 2 handles); Review Focus 2 `startup_random_bytes_never_panic` (10 000 seeded inputs, and every truncation of a valid encoding is `BAD_MESSAGE`).
  - Host (`sumi-config`): `args_parse` (`args = 3 --log`), `args_limits_refused` (33 words).
  - `selftest` check `startup_message`: spawns `startup_child` with start-up bytes `["startup_child", "one", "two"]`, `X=1`, cwd `/boot`, and a `report` channel; the child writes back what `Bootstrap::startup()` decoded; it matches. A spawn whose names and start-up bytes together pass 64 KiB is `Invalid` and the handles stay with `selftest`. Logs `selftest  startup_message passed`.
- [ ] **Step 2:** Run `cargo test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo test`, then `cargo xtask test`. Expected: PASS, with `selftest  startup_message passed`.
- [ ] **Step 5: Invariants.** J6 adds: the start-up bytes are the spawner's, carried unread, and count within the bootstrap's 64 KiB. P1 adds `Startup::decode` to the decoders.
- [ ] **Step 6:** Commit (`feat: the start-up message: arguments, environment, working directory`).

### Task 2: A kernel random source

**Files:**
- Create: `crates/sumi-chacha/{Cargo.toml,src/lib.rs}` (`no_std`, ChaCha20 block function, RFC 8439), `kernel/src/random.rs`.
- Modify: `Cargo.toml`, `kernel/Cargo.toml`, `kernel/src/main.rs` (seed after `time`), `kernel/src/arch/x86_64/cpu.rs` (`rdseed64`, `rdrand64` with CPUID checks), `kernel/src/user/syscalls/mod.rs`, `crates/sumi-abi/src/lib.rs`, `user/sumi-rt/src/lib.rs`, `user/testprogs/src/bin/selftest.rs`, `docs/invariants.md`.

**Interfaces:**
- **Decision:** one kernel generator (ChaCha20 with a 256-bit key, a 64-bit block counter), seeded at boot from 4 × `RDSEED` (else `RDRAND`, each retried up to 10 times) mixed with the TSC; it rekeys from its own output after every request (fast key erasure) and mixes in a fresh `RDRAND` value every 1 MiB. Without either instruction it is seeded from the TSC alone and logs `random  no RDSEED or RDRAND; seeded from the clock only  warn`; QEMU's `-cpu max` has both. Under one `IrqSpinLock` (a leaf); a request of at most 256 bytes is a constant number of blocks.
- Produces (`sumi-chacha`): `pub fn block(key: &[u32; 8], counter: u32, nonce: &[u32; 3], out: &mut [u8; 64])`.
- Produces (kernel): `random::fill(buf: &mut [u8])` (`buf.len() ≤ RANDOM_GET_MAX`); syscall `random_get(buf, len)`: no handle (like `clock_get`: randomness grants nothing); `Invalid` past 256; `Fault` for a bad buffer.
- Produces (`sumi-rt`): `random_get(buf: &mut [u8]) -> Result<(), Error>` (loops in 256-byte pieces).

- [ ] **Step 1: Write the failing tests.** Host (`sumi-chacha`): RFC 8439 §2.3.2's block test vector. ktest `random_differs_and_fills`: two 256-byte requests differ; 1000 requests leave no byte value unseen. `selftest` check `random`: `random_get` of 300 bytes in one call is `Invalid`; of 256 succeeds. Logs `selftest  random passed`.
- [ ] **Step 2:** Run `cargo test -p sumi-chacha` and `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces. Boot line: `random  seeded from RDSEED  ok` (or `RDRAND`).
- [ ] **Step 4:** Run both. Expected: PASS.
- [ ] **Step 5: Invariants.** New **X10. Random bytes come from one ChaCha20 generator seeded from the CPU's random instructions; a request is bounded** (`random::fill`; `random_differs_and_fills`, the RFC vector) **tested**; trust assumptions add: the CPU's RDSEED/RDRAND are believed.
- [ ] **Step 6:** Commit (`feat: kernel random source`).

### Task 3: `sumi-sys`: one copy of the system call wrappers

**Files:**
- Create: `user/sumi-sys/{Cargo.toml,src/lib.rs}`.
- Modify: `user/sumi-rt/src/lib.rs` (the wrappers move out; `pub use sumi_sys::*;` keeps every name), `user/sumi-rt/Cargo.toml`, `Cargo.toml` (member, not a default member), `crates/sumi-abi/Cargo.toml` and `crates/sumi-proto/Cargo.toml` (feature `rustc-dep-of-std`).

**Interfaces:**
- Produces (`sumi-sys`, `no_std`, no allocation, no global state, target-only like `sumi-rt`): every wrapper now in `sumi-rt/src/lib.rs` from `check` through `yield_now` (raw and typed: `debug_write`… `job_suspend`, `stream_*`, `log_*`, `framebuffer_claim`, `random_get`), the `syscall3`/`syscall6` asm and `exit`. Not moved (they hold state or allocate): `_start`, the panic handler, `PANIC_LOG`, `bootstrap`/`Bootstrap`, `heap`, `vm`, `call`, `ns`, `file`, `serve`, `supervise`, `driver`.
- Produces (features, decided after the pinned nightly's own `std` dependencies, e.g. `hermit-abi`'s manifest as locked there): `sumi-abi` and `sumi-sys` get `rustc-dep-of-std = ["core"]` with `core = { version = "1.0.0", optional = true, package = "rustc-std-workspace-core" }`; `sumi-proto` also `alloc = { version = "1.0.0", optional = true, package = "rustc-std-workspace-alloc" }` in its feature. With the feature off (every build in this workspace) nothing changes.

- [ ] **Step 1:** Run `cargo xtask test`. Expected: PASS (the baseline; this task adds no behaviour).
- [ ] **Step 2: Implement** the move. `sumi-rt`'s module docs name `sumi-sys` as the home of the wrappers.
- [ ] **Step 3:** Run `cargo test` and `cargo xtask test`. Expected: PASS, unchanged.
- [ ] **Step 4:** Commit (`refactor: sumi-sys holds the system call wrappers`).

### Task 4: The target, the overlay, the second toolchain, and `hello` on `std`

**Files:**
- Create: `third_party/rust-std-sumi/{NIGHTLY,SUMI.md,x86_64-unknown-sumi.json,user-std.ld}`, `third_party/rust-std-sumi/files/std/src/sys/pal/sumi/{mod.rs,start.rs,alloc.rs,args.rs,env.rs,os.rs,stdio.rs,time.rs,startup.rs,handle.rs}`, `third_party/rust-std-sumi/patches/0001-sumi-target.patch` (edits to existing library files), `xtask/src/std_toolchain.rs`, `user-std/{Cargo.toml,hello-std/Cargo.toml,hello-std/src/main.rs}`.
- Modify: `xtask/src/{main.rs,image.rs,user.rs}` (build `std` programs into the ramdisk), `xtask/Cargo.toml` if needed, `user/testconf/services.conf` (`hellostd`, twice), `.gitignore` (nothing new: `target/` is ignored), `docs/invariants.md` (T-section).

**Interfaces:**
- **Target JSON (decided, spec §23):** start from the pinned nightly's own `x86_64-unknown-none` spec (`rustc +<nightly> -Z unstable-options --print target-spec-json --target x86_64-unknown-none`) and change: `"os": "sumi"`; `"features": "+sse,+sse2"` with `"rustc-abi"`/soft-float entries removed (hard-float SSE, spec §15.1); `"panic-strategy": "abort"`; `"relocation-model": "static"`, `"position-independent-executables": false`, `"static-position-independent-executables": false`; `"code-model": "small"`; `"has-thread-local": true` (static TLS through `fs`); `"linker": "rust-lld"`, `"linker-flavor": "gnu-lld"`, `"pre-link-args"` with `-T` and the absolute path is not allowed in JSON, so xtask passes `-C link-arg=-T<path>/user-std.ld` in `RUSTFLAGS`; `"executables": true`. If the nightly's cargo wants `-Zjson-target-spec` for a `.json` target, xtask passes it.
- **`user-std.ld`:** as `user/sumi-rt/user.ld` (base `0x400000`) plus `PT_TLS` and the symbols `__tdata_start`, `__tdata_end`, `__tbss_end` and the TLS alignment, which the PAL reads to lay out each thread's static TLS block (x86_64 variant II: `fs` points at the thread control block just past the block, holding its own address).
- **The overlay (decided, spec §15.2):** `files/` is laid over the copy's `library/` (new files only); `patches/*.patch` are unified diffs against the pinned nightly's `library/`, applied in name order with `git apply` run inside the copy's `library/`. The first patch: `std/Cargo.toml` gains `[target.'cfg(target_os = "sumi")'.dependencies]` `sumi-sys`, `sumi-abi`, `sumi-proto` (paths `../sumi-sys`, …, with `features = ["rustc-dep-of-std"]`) and adds `target_os = "sumi"` to the `dlmalloc` dependency's `cfg`; `library/Cargo.lock` gains the three path packages; `std/src/sys/pal/mod.rs` and each `sys/*/mod.rs` dispatch (`alloc`, `args`, `env`, `exit_guard`, `fs`, `io`, `os_str` (bytes), `path` (unix-like, `/`), `pipe`, `process`, `random`, `stdio`, `sync` (futex), `thread`, `thread_local` (native, static), `time`, `net` (unsupported)) gains a `target_os = "sumi"` arm; `std/src/os/mod.rs` gains `pub mod sumi`; `std/build.rs` lists `sumi` among the targets with a `std` (so `restricted-std` is not forced). `SUMI.md` records the nightly, how to bump it (re-apply the patches, fix conflicts, re-run every test), and each patch with its reason.
- **xtask (`std_toolchain`):**
  - `pub fn ensure(root: &Path) -> Result<Toolchain, String>`: reads `NIGHTLY`; fails with the install command if `rustup run <nightly> rustc --version` fails; makes `target/sumi/toolchain/<nightly>-<hash>/` (the hash over `third_party/rust-std-sumi/`, `user/sumi-sys`, `crates/sumi-abi`, `crates/sumi-proto`) by cloning `$(rustup run <nightly> rustc --print sysroot)` with `cp -cR` (plain `cp -R` if cloning is refused), replacing `lib/rustlib/src/rust/library` with a real copy, copying the three crates into it, laying `files/` and applying `patches/`; skips all of it when that folder exists with its `.done` stamp. A copied `rustc` finds its sysroot next to itself, so `--print sysroot` and `-Zbuild-std` see the overlaid sources.
  - `pub fn build(root, toolchain, packages: &[(&str, &str)]) -> Result<PathBuf, String>`: runs `rustup run <nightly> cargo build -Zbuild-std=std,panic_abort -Zbuild-std-features=compiler-builtins-mem --release --target third_party/rust-std-sumi/x86_64-unknown-sumi.json --manifest-path user-std/Cargo.toml --target-dir target/user-std -p … --bin …` with `RUSTC=<copy>/bin/rustc` and `RUSTFLAGS=-C link-arg=-T<abs>/third_party/rust-std-sumi/user-std.ld`, without debuginfo; returns the output folder.
  - `user::PROGRAMS` gains a `toolchain: Toolchain::{Stable, Std}` field; `std` programs go to the ramdisk like the others.
- **The PAL, this task's part:** `_start` (naked: clear `rbp`, align, call `start`); `start` reads the bootstrap (`Handle(1)`), keeps the handles by name in a table (`startup.rs`), decodes the start-up message, sets up the main thread's TLS block (static, from the linker symbols; `set_fs_base`), calls the C `main(0, null)` rustc generates, and exits with its result. `alloc`: `dlmalloc` with a Sumi `dlmalloc::Allocator` that grows by mapping fresh 64 KiB-multiple memory objects at addresses from `HEAP_BASE` upward (the same base `sumi-rt` uses; one heap per process). `args`/`env`: from the start-up message (`env::set_var` edits a process-local copy). `os::getcwd` from it; `chdir` checks the path names a directory (Task 6 adds the check; here it just stores). `stdio`: `fd:0`/`fd:1`/`fd:2` if present (Task 6 adds streams and files; here: writes to a stream handle with `stream_write`, waiting on `SIG_WRITABLE`); without `fd:1`/`fd:2`, whole lines go to `debug_log` at `LOG_INFO` when present, else nowhere. `exit` is `sumi_sys::exit`; `abort_internal` is exit 101 (the code a `no_std` program's panic gives). `time::Instant` from `clock_get`; `SystemTime` is `UNIX_EPOCH` plus the monotonic clock until plan 7c's `/dev/rtc0` (then Task 6's hook). `random`: `random_get`.
- `hello-std`: prints `hello from std: args {:?}, cwd {}` (arguments as UTF-8 lossily) with `println!`, then a `HashMap` of 3 entries' length, then exits 0.
- Test config: `[service hellostd] parent = tests, program = /boot/bin/hello-std, restart = never, args = one two` and `[service hellostd2]` with no `args`.

- [ ] **Step 1: Write the failing boot check.** Services boot gains `Seen { tag: "hellostd", text: r#"hello from std: args ["hello-std", "one", "two"], cwd /"# }` and `Seen { tag: "hellostd2", text: r#"hello from std: args ["hello-std"], cwd /"# }` (Review Focus 1: a supervisor always passes the program name).
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL (no toolchain or no program). If it fails because the nightly is missing, the message names the install command: that is the environment, not the code.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo test`, `cargo test --manifest-path user-std/Cargo.toml` and `cargo xtask test`. Expected: PASS with both `hellostd` lines.
- [ ] **Step 5: Invariants.** New **T2. `std` for Sumi is the pinned nightly's library with Sumi's overlay, and every patch is written down** (`third_party/rust-std-sumi/NIGHTLY`, `SUMI.md`, `std_toolchain::ensure`; checked by nothing automatic; **convention**).
- [ ] **Step 6:** Commit (`feat: x86_64-unknown-sumi, the std overlay and its toolchain; hello on std`).

### Task 5: Threads, thread-locals, locks and time

**Files:**
- Create: `third_party/rust-std-sumi/files/std/src/sys/pal/sumi/{thread.rs,futex.rs,tls.rs}`, `user-std/std-rules/{Cargo.toml,src/main.rs}`.
- Modify: `third_party/rust-std-sumi/patches/` (a second patch only if a dispatch arm was missed), `third_party/rust-std-sumi/SUMI.md`, `xtask/src/user.rs`, `user/testconf/services.conf` (`stdrules`), `xtask/src/main.rs`.

**Interfaces:**
- PAL: `Thread::new(stack, name, p)`: maps a stack object (guard page below, unmapped), makes the thread's TLS block (copy `.tdata`, zero `.tbss`, the self-pointer), `thread_create` with an entry that sets `fs` and runs the closure, then `thread_exit`; `join` waits `SIG_EXITED` on the thread handle and unmaps its stack and TLS. `thread::sleep(d)` waits on a private futex word with the deadline. `available_parallelism` returns `Unsupported` (std then uses 1). `futex.rs`: `futex_wait(&AtomicU32, u32, Option<Duration>) -> bool` (`TimedOut` → false) and `futex_wake`/`futex_wake_all` over `sumi_sys::futex_*`; std's futex-based `Mutex`, `Condvar`, `RwLock`, `Once` and `thread::park` then work unchanged.
- `std-rules` (a test program run by the services boot; each case logs `stdrules  <case> passed` or exits 1 with the case's name): `threads_count` (4 threads × 10 000 increments of a `Mutex<u64>` = 40 000); `condvar_ping_pong` (1000 round trips); `thread_local_distinct` (a `thread_local!` counter: each of 4 threads sees only its own); `sleep_at_least` (`sleep(50 ms)` takes ≥ 50 ms by `Instant`); `once_runs_once` (8 threads racing a `OnceLock`); `instant_monotonic` (10 000 readings never go back, across threads on different cores).

- [ ] **Step 1: Write the failing check:** the services boot expects `Seen { tag: "stdrules", text: "all passed" }` (the program's last line after its cases).
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: std threads, thread-locals, locks and sleep on Sumi`).

### Task 6: Files, processes, stdio streams and `std::os::sumi`

**Files:**
- Create: `third_party/rust-std-sumi/files/std/src/sys/pal/sumi/{fs.rs,process.rs,pipe.rs,ns.rs}`, `third_party/rust-std-sumi/files/std/src/os/sumi/{mod.rs,handle.rs,startup.rs,ns.rs,log.rs,interrupt.rs}`, `crates/sumi-proto/src/ctl.rs`, `user-std/std-child/{Cargo.toml,src/main.rs}`.
- Modify: `crates/sumi-proto/src/{lib.rs,path.rs,tests.rs}` (`join_normalised`), `user/sumi-rt/{Cargo.toml,src/lib.rs,src/ns.rs,src/heap.rs}` (feature `std`), `user-std/std-rules/src/main.rs`, `user/testconf/services.conf`, `third_party/rust-std-sumi/SUMI.md`.

**Interfaces:**
- Produces (`sumi-proto`): `path::join_normalised(cwd: &str, path: &str) -> Result<String, Status>` (absolute paths as given, relative ones against `cwd`; `.` dropped, `..` removes a component and stops at the root; the result passes `path::check`); `ctl::{HANDLES_INTERRUPTS, INTERRUPT}` as bare-header messages with encode/decode.
- PAL `fs` (read side; plan 7d adds writing with `ramfsd`): one namespace client over the start-up `ns` handle, behind a `Mutex`, replies matched by `txid` (Review Focus 5); `File::open` (read only; any write option is `Unsupported` until 7d), `read`, `read_at` (`Read` ≤ 32 KiB per request), `seek`, `metadata`/`stat` (`Stat`: kind, size), `read_dir` (`ReadDir` pages), `canonicalize` (= `join_normalised`), `set_current_dir` (checks the target is a `DIR`). Statuses map to `io::ErrorKind`: `NOT_FOUND` → `NotFound`, `NOT_DIR` → `NotADirectory`, `BAD_PATH` → `InvalidInput`, `ACCESS_DENIED` → `PermissionDenied`, `UNSUPPORTED` → `Unsupported`, `BUSY` → `ResourceBusy`, others `Other`.
- PAL `stdio`/`pipe`: an `fd:N` is a stream (read/write as in Task 4, waiting on the signal on `ShouldWait`) or a file connection (`Read` at a kept offset). Decided (spec §11.4 [builder]): the spawner says which in the name, `fd:N` for a stream and `fd:N:file` for a file connection, since the handle alone does not tell a program which protocol it speaks; plan 7e's launcher and `std::process` follow it, and both are one descriptor type in `std`. Review Focus 3: a write to `fd:1` that gets `PeerClosed` ends the process with exit code 141 and logs nothing.
- PAL `process` (`std::process::Command`): resolves the program (a path with `/` through `join_normalised`; else each `PATH` entry in order), fetches the ELF with `GetVmo`, spawns into the start-up `job` handle (`Unsupported` if the program has none), passes a **fresh** `ns` connection (`Open("", 0)` on its own root, never a duplicate of its own), `fd:0`–`fd:2` per `Stdio` (inherit: duplicates of its own; null: none; piped: a new stream, its end kept), `ctl` (a new channel, kept by the `Child`), and the start-up message (arguments, `Command`'s environment over its own, its cwd). `Child::wait` waits `SIG_EXITED` and reads `process_status`; `kill` is `process_kill`. Exit status: `ExitStatus::code()` is the exit code, `None` for a killed process.
- `std::os::sumi` (unstable feature `sumi_ext`): `handle::{OwnedHandle (closes on drop), RawHandle = u64, AsRawHandle, FromRawHandle, IntoRawHandle}`; `startup::take(name: &str) -> Option<OwnedHandle>`, `startup::names() -> Vec<String>`; `ns::open(path: &str, flags: u32) -> io::Result<OwnedHandle>` (std's own client; relative to the cwd), `ns::fresh_root() -> io::Result<OwnedHandle>`; `log::write(level: u8, text: &str) -> io::Result<()>` (through `debug_log`; `NotFound` without one); `interrupt::on_interrupt(f: impl Fn() + Send + 'static) -> io::Result<()>` (sends `HANDLES_INTERRUPTS` on `ctl`, then a thread that waits on `ctl` and calls `f` for each `INTERRUPT`; spec §12.4: without it a program is simply killed); `process::CommandExt::{handle(name, OwnedHandle), job(OwnedHandle)}` to pass extra named handles.
- Produces (`sumi-rt`, feature `std`, only for programs built with the `std` toolchain): leaves out `_start`, the panic handler, `#[global_allocator]` and `heap`; `bootstrap()` builds its `Bootstrap` from `std::os::sumi::startup`; `ns::open` goes through `std::os::sumi::ns::open` (one client per process). So `std` services keep using `serve`, `call`, `file`, `supervise` and `driver`.
- `std-child`: echoes its arguments and environment to `fd:1`, reads `fd:0` to the end and writes its byte count, exits with the code in its first argument.

- [ ] **Step 1: Write the failing tests.**
  - Host (`sumi-proto`): Review Focus 4 `join_normalises_against_cwd` (`("/home/jeff", "../../../x") → "/x"`, `("/a", "./b/../c") → "/a/c"`, `("/a", "/b") → "/b"`, a component over `NAME_MAX` → `BAD_PATH`); `ctl_round_trips`.
  - `std-rules` gains: `fs_reads_boot` (`std::fs::read("/boot/etc/services.conf")` equals the bytes `sumi_rt::file` reads; `read_dir("/boot")` holds `bin` and `etc`; `metadata` of `/boot/bin` is a directory); `fs_errors` (`File::open("/boot/nope")` is `NotFound`; `File::create("/boot/x")` is `Unsupported`); `cwd_relative` (`set_current_dir("/boot/etc")`, then `read("services.conf")` works and `current_dir()` is `/boot/etc`; `set_current_dir("/boot/etc/services.conf")` is `NotADirectory`); `command_runs_child` (`Command::new("std-child").arg("7").env("Y", "2").stdin(piped).stdout(piped)` with `PATH=/boot/bin`: writes 1000 bytes and closes stdin; output holds `["std-child", "7"]`, `Y=2` and `1000`; status code 7); `command_kill` (a child that sleeps, killed: `code() == None`); Review Focus 5 `parallel_opens` (8 threads × 50 `metadata` calls on distinct `/boot/bin/*` paths all succeed with their own sizes); Review Focus 3 `stdout_reader_gone` (spawns `std-child` with stdout piped, drops the read end, gives it 100 KB of stdin to echo: its status is code 141, and no `std-child` log line appears); `interrupt_opt_in` (spawns a child that calls `on_interrupt`, waits for its `HANDLES_INTERRUPTS` on `ctl`, sends `INTERRUPT`; the child logs and exits 0).
- [ ] **Step 2:** Run `cargo test -p sumi-proto` and `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo test`, `cargo test --manifest-path user-std/Cargo.toml`, `cargo xtask test`. Expected: PASS.
- [ ] **Step 5: Invariants.** N1 adds `join_normalised`: `std` never sends `..`. New **P2. A process's handles reach `std` by name from its start-up message, and a child gets its own namespace connection, never a shared one** (`startup.rs`, `process.rs` in the overlay; `command_runs_child`, `parallel_opens`) **tested**.
- [ ] **Step 6:** Commit (`feat: std files, processes, stdio streams and std::os::sumi`).

### Task 7: Close the stage

- [ ] **Step 1:** Follow-ups: what 7b built (commits); the nightly date; what `std` leaves unsupported (`net`, writing files until 7d, `available_parallelism`); invariants "As of" line.
- [ ] **Step 2:** Run `cargo test`, `cargo test --manifest-path user-std/Cargo.toml` and `cargo xtask test` three times. Expected: 3/3 PASS.
- [ ] **Step 3:** Commit (`docs: phase 7b as built`).
