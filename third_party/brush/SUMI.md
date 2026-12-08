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
- `<this commit>` (patch 2) the `sumi` platform branch. `brush-core/src/sys.rs` picks `sys/sumi.rs` for `target_os = "sumi"` (modelled on `wasm`; `stubs` fill the rest, as Sumi is `not(unix)`), and `os_pipes` and `tokio_tasks` are built for it too: Sumi's `std` has pipes and threads. `sys/sumi/`: `env`, `fd` (0–2 are the std streams), `fs` (`std::fs`; permissions are the file servers' to check, so a path that exists counts as readable, writable and runnable, as on WASI; setuid/setgid/sticky from `std::os::sumi::fs::MetadataExt`'s mode; `/dev/null` is an in-memory null stream; programs in `/boot/bin` when `PATH` is unset), `process` (no spawning: processes start only through the embedder's `ProcessLauncher`), `signal` and `terminal` (through the job-control hook below), `network` (the host name from `/boot/etc/console.conf`'s first `hostname = …`, 1–32 of `[A-Za-z0-9-]`, else `sumi`), `users` (the shell's own user from `USER`, `HOME`, `SHELL`, `UID`, `EUID`; other accounts and groups from `/boot/etc/passwd` and `/boot/etc/group`, so accounts made while the system runs are not seen until the next build; `is_root` is always false: no uid is compared with 0), `etc` (those files' parsers, also tested on the host). New `brush-core/src/jobcontrol.rs`: a `JobControl` trait the embedder installs once with `set_job_control` (stop and interrupt notices, continue, check, kill, terminal foreground), with the stubs' behaviour when none is installed. `lib.rs` turns on `feature(sumi_ext)` for Sumi only. Cargo: brush-core and brush-builtins get `tokio` for `target_os = "sumi"` with wasm's features; brush-builtins gets `uucore` (`format`) there and `printf` is built for Sumi (`lib.rs`, `factory.rs`); the workspace's `[workspace.lints.rust]` gains `unexpected_cfgs` with `check-cfg` for `target_os = "sumi"` (priority 1, above the groups, as clippy's `lint_groups_priority` asks). `cargo xtask fude-check` checks brush-core and brush-builtins for Sumi. Sumi-only; not for upstream as is.
- `<this commit>` (patch 3) job IDs for children an embedder's launcher starts. `ProcessChild::with_id(pid, pgid)` (`processes.rs`) marks a child as launched; its `wait` then also ends when the job-control hook reports it stopped (`take_stop`). In `brush-core/src/jobs.rs`, a job with a launched child goes through the hook to continue, check, kill and take the terminal (on every platform, so the IDs, which are the launcher's and not the OS's, never reach OS signals), and `Job::to_long_string` gives `jobs -l`'s line; brush-builtins' `jobs -l` (upstream `unimp`) prints it. Tests: `brush-core/src/jobcontrol.rs`'s, and `brush-builtins/tests/job_id_tests.rs` (a launcher that hands out IDs: `jobs -l` and `$!` show them, later pipeline stages join the first's group, `fg`, `bg` and `wait %1` reach the hook). Candidate for upstreaming.
