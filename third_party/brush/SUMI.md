# brush in Sumi

This is a vendored copy of brush, the Rust shell Fude (Sumi's shell) is built on.
Sumi's own code lives in `fude/`, not here. Licence: MIT, see `LICENSE` (kept as upstream).

- Upstream: https://github.com/reubeno/brush
- Pinned commit: `cb5e642d007c4a05faeb7e3b7c64ce9ec39e0ade` (2026-12-04, "fix(read): preserve control bytes from redirected input (#1793)"; workspace release 0.5.0, brush-core 0.6.0)
- Vendored: 2026-12-07, the whole upstream tree except `.git` (about 7 MB).

## Building and testing

brush is its own Cargo workspace, separate from the kernel workspace. Upstream's
`rust-toolchain.toml` pins Rust 1.100.1; Sumi builds it with the repository's
toolchain (1.98) instead, so pass it explicitly:

    cd third_party/brush
    cargo +1.98 test --workspace

The upstream file is kept unchanged so updates stay clean; a plain `cargo` here
would make rustup fetch 1.100.1.

## Updating from upstream

    git clone https://github.com/reubeno/brush /tmp/brush-up
    git -C /tmp/brush-up checkout <new-commit>
    rsync -a --delete --exclude .git --exclude SUMI.md /tmp/brush-up/ third_party/brush/

Then re-apply the patches below (check each still applies), update the pinned
commit above, run brush's tests and `cargo test` in `fude/`, and commit the update
on its own, separate from Sumi patches.

## Sumi patches

Every change to files here is listed, newest last, with the commit that made it.

- `d2ff784` brush-interactive `highlighting.rs`: after a separator (`|`, `&&`, `;`, …) or a keyword that starts a command list (`then`, `do`, …), the next word is classified as a command again. Upstream classified only the first command word of the whole line, so in `a | nosuchcmd` the second command wasn't checked (Fude colours unknown commands red). Adds a test. Candidate for upstreaming.
- `938d416` (patch 2) the `sumi` platform branch. `brush-core/src/sys.rs` picks `sys/sumi.rs` for `target_os = "sumi"` (modelled on `wasm`; `stubs` fill the rest, as Sumi is `not(unix)`), and `os_pipes` and `tokio_tasks` are built for it too: Sumi's `std` has pipes and threads. `sys/sumi/`: `env`, `fd` (0–2 are the std streams), `fs` (`std::fs`; permissions are the file servers' to check, so a path that exists counts as readable, writable and runnable, as on WASI; setuid/setgid/sticky from `std::os::sumi::fs::MetadataExt`'s mode; `/dev/null` is an in-memory null stream; programs in `/boot/bin` when `PATH` is unset), `process` (no spawning: processes start only through the embedder's `ProcessLauncher`), `signal` and `terminal` (through the job-control hook below), `network` (the host name from `/boot/etc/console.conf`'s first `hostname = …`, 1–32 of `[A-Za-z0-9-]`, else `sumi`), `users` (the shell's own user from `USER`, `HOME`, `SHELL`, `UID`, `EUID`; other accounts and groups from `/boot/etc/passwd` and `/boot/etc/group`, so accounts made while the system runs are not seen until the next build; `is_root` is always false: no uid is compared with 0), `etc` (those files' parsers, also tested on the host). New `brush-core/src/jobcontrol.rs`: a `JobControl` trait the embedder installs once with `set_job_control` (stop and interrupt notices, continue, check, kill, terminal foreground), with the stubs' behaviour when none is installed. `lib.rs` turns on `feature(sumi_ext)` for Sumi only. Cargo: brush-core and brush-builtins get `tokio` for `target_os = "sumi"` with wasm's features; brush-builtins gets `uucore` (`format`) there and `printf` is built for Sumi (`lib.rs`, `factory.rs`); the workspace's `[workspace.lints.rust]` gains `unexpected_cfgs` with `check-cfg` for `target_os = "sumi"` (priority 1, above the groups, as clippy's `lint_groups_priority` asks). `cargo xtask fude-check` checks brush-core and brush-builtins for Sumi. Sumi-only; not for upstream as is.
- `938d416` (patch 3) job IDs for children an embedder's launcher starts. `ProcessChild::with_id(pid, pgid)` (`processes.rs`) marks a child as launched; its `wait` then also ends when the job-control hook reports it stopped (`take_stop`). In `brush-core/src/jobs.rs`, a job with a launched child goes through the hook to continue, check, kill and take the terminal (on every platform, so the IDs, which are the launcher's and not the OS's, never reach OS signals), and `Job::to_long_string` gives `jobs -l`'s line; brush-builtins' `jobs -l` (upstream `unimp`) prints it. Tests: `brush-core/src/jobcontrol.rs`'s, and `brush-builtins/tests/job_id_tests.rs` (a launcher that hands out IDs: `jobs -l` and `$!` show them, later pipeline stages join the first's group, `fg`, `bg` and `wait %1` reach the hook). Candidate for upstreaming.
- `e81e674` (patch 4) Sumi's signal names. `brush-core/src/sys/sumi/signal_names.rs`: a `Signal` enum with bash's (Linux's) names and numbers, `SIGHUP` 1 to `SIGSYS` 31, with the stubs' API (`iterator`, `as_str`, `from_str`, `TryFrom<i32>`), in place of the stubs' empty one. So `trap '...' INT` (and every other name or number) is accepted and listed by `trap -l`, and never fires: Sumi delivers no signals to the shell. Tested on the host as `sys::sumi_signal_names`. The `kill` builtin is still `unix`-only (`brush-builtins/src/lib.rs`, `factory.rs`): wiring it to the job-control hook on Sumi (building `kill.rs` there with a default signal of its own, or a Fude builtin calling `Job::kill`) is plan 7e Task 3's. Sumi-only.
- `e81e674` (patch 5) the job-control hook's contract on stops (`brush-core/src/jobcontrol.rs`, docs only): when a group is suspended every process of it is reported stopped, and a continue or a kill drops every pending stop of the processes it reaches (as `SIGCONT` discards a pending stop report); otherwise `fg` on a stopped pipeline stops again at once, since the shell takes only some of its stops at Ctrl+Z. `brush-builtins/tests/job_id_tests.rs`' hook keeps that contract and gains two tests: `./stops | ./stops; fg %1` runs to its end (status 7), and `kill %1` reaches the hook (kill, then continue); brush-builtins gets tokio's `time` as a dev-dependency for the first's time limit. With patch 3, a candidate for upstreaming.
- `fa92693` (patch 6) the pipe reader of a command substitution through the shell's task spawner. `brush-core/src/sys/stubs/async_pipe.rs` (Windows' and Sumi's) read on `tokio::task::spawn_blocking`, which panics when a thread cannot start and the pool has none: on Sumi, where a thread's stack is memory taken at its start, a session out of memory lost its shell. `AsyncPipeReader::read_to_string` now takes the spawner (`shell.task_spawner()`, `commands.rs`) and reads on its `spawn_blocking`, so an embedder's spawner that cannot start a thread fails the substitution with its error; it returns brush's `error::Error`. The Unix and WASM readers take the spawner too and leave it unused (`sys/unix/async_pipe.rs`, `sys/wasm/async_pipe.rs`). Fude's spawner (`fude/src/tasks.rs`, plan 7e Task 2 fix round 1, ruling T2-I1) is tested on the host (`fude/tests/tasks.rs`); the stub itself only on Sumi, in the fude boot. Candidate for upstreaming.
- `46893f9` (patch 7) a stream an embedder gives the shell can be known again. `brush-core/src/openfiles.rs`: `Stream::as_any`, default `None`. Fude's launcher on Sumi (plan 7e Task 3) gives an interactive shell's stdin a stream of its own (the command line's console job's input) and finds it among a launch request's open files, clones included, to give the program the console job's stdin instead. Tested by `openfiles::tests::an_embedders_stream_is_known_again`. Candidate for upstreaming.
- `46893f9` (patch 8) `jobs`' plain line pads the job's mark to two columns, as bash does (`[1]+  Stopped`, `[2]   Running`): `JobAnnotation`'s `Display` (`brush-core/src/jobs.rs`) honours the formatter's width (`f.pad`), which `Job`'s line asks for; upstream wrote the mark unpadded (`[1]+ Stopped`). Tested by `plain_jobs_line_pads_the_annotation` (`brush-builtins/tests/job_id_tests.rs`). Candidate for upstreaming.
- `46893f9` (patch 9) the `kill` builtin on Sumi. `brush-builtins/src/lib.rs` and `factory.rs` build and register `kill.rs` for `any(unix, target_os = "sumi")`; its default signal is `TrapSignal::try_from("SIGTERM")` (by name, which Sumi's signals of patch 4 have) in place of `nix`'s `SIGTERM`. On Sumi a job's signal goes through the job-control hook (patch 3), so `kill %1` reaches Fude's launcher: `kill -STOP` suspends the pipeline, `kill -CONT` resumes it, any other signal kills its job (status 128 + the signal's number). The host's behaviour is unchanged (brush's own tests). Sumi-only.
