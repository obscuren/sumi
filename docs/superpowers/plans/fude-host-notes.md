# Fude on brush: host notes

Status: 2026-12-07. Fude is built on brush (decision: Fude spec `2026-12-06-fude-shell-design.md` §6, option B). This is the host-only start; everything Sumi-side is phase 7.

## What was set up

- `third_party/brush/`: brush vendored whole at upstream commit `cb5e642` (provenance, update steps and the Sumi patch list in `third_party/brush/SUMI.md`; no patches yet). Its own Cargo workspace.
- `fude/`: the Fude crate, a Cargo workspace of its own (library + `fude` binary). It depends on `brush-core`, `brush-builtins` and `brush-interactive` (`vt` editor only) by path.
- Neither is a member of the kernel workspace; `cargo` at the repository root is unaffected.
- Tests (macOS, Rust 1.98):
  - brush: `cd third_party/brush && cargo +1.98 test --workspace --no-fail-fast`. Result on 2026-12-07:
    - All libtest targets pass (829 tests) except the pty-driven `brush-interactive-tests`. Those pass 17/17 with `-- --test-threads=1` and flake under parallel load.
    - Integration suite: 203 passed, 0 failed (2 known to fail, 2 skipped).
    - Compat suite (`brush-compat-tests`): 2029 passed, **726 failed** (817 known to fail, 96 skipped). It compares brush with the host's `bash` as an oracle, and macOS's `/bin/bash` is 3.2.57; brush targets bash 5.x. Not yet re-run against a bash 5 (`BASH_PATH=/path/to/bash5`); that needs the owner's OK to install one.
  - Fude: `cd fude && cargo test` (2 tests: the launcher seam, both pass).
- Running it: `cd fude && cargo run` gives an interactive shell with brush's own line editor; `cargo run -- -c 'CMDS'` runs commands. `FUDE_LOG_LAUNCHES=1` prints every program the launcher starts.

## Where code goes

- Fude's code (prompt, peek, `only`, the Sumi launcher, Fude builtins): `fude/`.
- brush: `third_party/brush/`, changed only where a seam is missing or Sumi needs a platform branch. Each change is listed in `SUMI.md` and kept small so upstream updates stay easy.
- Prefer a seam over a patch: if brush can be configured or extended from outside, do it from `fude/`.

## brush seams Fude uses

- `ShellExtensions` (`brush-core/src/extensions.rs`): Fude's type is `fude::FudeExtensions` = brush's default error formatter and task spawner, plus Fude's launcher.
- `ProcessLauncher`: `fude::launcher::LoggingLauncher<L>` wraps another launcher (brush's `DefaultProcessLauncher` on the host), records each `LaunchRequest` (spawn or exec, program, argv0, args, working directory) and hands it on. Tested with a fake inner launcher built on `ChildProcess::from_future`. This is where the Sumi launcher will plug in.
- `Shell::builder_with_extensions` + `.process_launcher(..)`: Fude builds the shell itself rather than going through `brush-shell`'s entry point, which is hard-wired to brush's own extensions. Fude's `main` is a small copy of the parts of brush-shell's entry it needs (no config file, no brush CLI flags yet).
- `brush-interactive`: `InteractiveShell` + `VtInputBackend` (falls back to plain line reading when stdin isn't a terminal).

## Known on the host

- The default prompt shows `fude-0.6$`: `\v` is hard-wired to brush-core's version. Fude's own prompt replaces it later.
- Typed-ahead input sent before the editor starts is dropped (raw-mode switch); normal typing is fine.

## Deferred to phase 7

- The partial Rust `std` port for Sumi (brush and tokio need it; brush's non-unix path needs only tokio `rt` + `sync` + `macros` + `io-util`, no mio).
- The Sumi launcher: a `ProcessLauncher` that spawns through Sumi's spawn call and returns `ChildProcess::from_future` over a future that completes on `wait_async` EXITED.
- A `target_os = "sumi"` branch in brush's platform layer (`brush-core/src/sys.rs`) and its cfgs (a Sumi patch).
- Pipes between pipeline stages, and the terminal protocol for the line editor.
- Job control: children from `from_future` have no pid, so `$!`, `jobs -p`, `kill` and Ctrl-Z don't reach them; needs a small brush patch to give such children an ID.
- reedline as the editor (fish-style hints, menus), after brush's own `vt` editor.
- Fude's features: peek, the prompt, `only` (narrowing).
