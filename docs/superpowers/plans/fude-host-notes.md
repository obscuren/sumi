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
    - Compat suite (`brush-compat-tests`) compares brush with a real bash as oracle, so it needs bash 5: macOS's `/bin/bash` is 3.2.57, and against it 726 cases fail. Against Homebrew's bash (owner's OK, 2026-12-07):

          BASH_PATH=/opt/homebrew/bin/bash cargo +1.98 test -p brush-shell --test brush-compat-tests

      With GNU bash 5.3.20(1)-release: 3614 cases, 2757 passed, **1 failed**, 856 known to fail, 54 skipped. The one failure is an *unexpected success*: "empty PATH entry is passed to the command as the working directory" (`brush-shell/tests/cases/compat/path_search.yaml`) is marked as a known failure, but on macOS it passes by accident. It copies `/usr/bin/env` and runs the copy, and macOS kills a copied system binary (SIGKILL, status 137), so both shells exit 1 with no output and match. It's a quirk of the macOS host, not a brush problem, and not patched.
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

## Fude features on the host

Spec: Fude spec §1–4. Choices the spec doesn't settle are marked [proposal].

### 1. Prompt and config
- Default prompt `user@host path $`: user and host in the theme's blue (`sumi_style::ANSI[4]`), the path dimmed (`ANSI[8]`), `~` for home. 24-bit ANSI escapes (`fude/src/style.rs`).
- A `prompt` function in init replaces it; its output is the prompt. [proposal] It runs on a copy of the shell with stdin from the null device and a 2 s limit, so it can read `$?` and variables but can't change them.
- Options, off by default. [proposal] They are variables: `FUDE_PROMPT_GIT=1` adds the branch, read from `.git/HEAD`, so no `git` program is needed. `FUDE_PROMPT_STATUS=1` adds a non-zero exit code in red.
- Config: `~/.config/fude/init` (or `$XDG_CONFIG_HOME/fude/init`), run as a Fude script; bash's profile and rc files are never read. [proposal] `FUDE_INIT=path` overrides the location. Init runs only for interactive shells, not for `fude -c` or scripts, as with bash's rc.
- brush's own editor (the fallback) gets the same default through `PS1`.

### 2. The editor
- Fude's own reedline backend (`fude/src/editor/`), behind the same prompt wrapper. brush's `vt` editor stays as the fallback: `FUDE_EDITOR=brush`, a non-terminal stdin, or when reedline can't start.
- Suggestions: history first, then the first completion that extends the word at the end. Shown dimmed; → or End accepts the whole suggestion, Ctrl+→ one word.
- History: Fude keeps its own, with the folder each command ran in, so suggestions prefer this folder. [proposal] It lives in `~/.local/share/fude/history` (`$XDG_DATA_HOME`), one `folder<TAB>command` per line, with escapes. brush's `HISTFILE` is pointed next to it (`brush_history`) so nothing is written to `~/.brush_history` or bash's history.
- Colours: brush's highlighter mapped to Sumi colours: commands blue, keywords magenta, strings green, unknown commands red. Unlike brush, Fude checks the word still being typed, so it is red until it names a command, as in fish. Each command in a pipeline or list is checked, through a Sumi patch to brush's highlighter (SUMI.md).
- Enter on incomplete input (open quote, `do` without `done`, trailing `|`) continues on a new line.

### 3. Peek
- Alt+Enter runs the line as typed and prints its first screenful under it, between a dim `── peek ──` header and a footer: "more output not shown", "still running after 3 s; stopped", or a red exit code. No other key or event runs it, and nothing is added to either history.
- [proposal] The run uses a copy of the shell, so `cd` and assignments in the line don't stick. stdin is the null device, stderr is shown with the output, and the limit is 3 s.
- [proposal] reedline can't draw below a line it keeps editing, so the line being edited is drawn again under the output, cursor where it was.
- A peek that is cut short (time out or screen full) stops the programs it started. Fude's launcher sees each launch carry a marker variable (`__FUDE_PEEK`, stripped before launch), records those pids and kills them. brush's `kill_external_commands_on_drop` doesn't reach them, because brush waits for externals in detached tasks. On Sumi the same tracking maps to the process handles the launcher holds.
- The launcher is now `FudeLauncher` (log, peek tracking; the narrowing policy comes next).
