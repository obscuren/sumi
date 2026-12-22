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
  - Fude: `cd fude && cargo test`: 42 tests in 7 files (launcher, prompt, editor, peek, narrow, search, stages), all pass; `cargo clippy --all-targets` clean.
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

- Typed-ahead input sent before the editor starts is dropped (raw-mode switch); normal typing is fine.

## Deferred to phase 7

- The partial Rust `std` port for Sumi (brush and tokio need it; brush's non-unix path needs only tokio `rt` + `sync` + `macros` + `io-util`, no mio).
- The Sumi launcher: a `ProcessLauncher` that spawns through Sumi's spawn call and returns `ChildProcess::from_future` over a future that completes on `wait_async` EXITED.
- A `target_os = "sumi"` branch in brush's platform layer (`brush-core/src/sys.rs`) and its cfgs (a Sumi patch).
- Pipes between pipeline stages, and the terminal protocol for the line editor.
- Job control: children from `from_future` have no pid, so `$!`, `jobs -p`, `kill` and Ctrl-Z don't reach them; needs a small brush patch to give such children an ID.
- reedline on Sumi: it needs the terminal protocol above (the host features below are built and tested on macOS).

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
- Alt+Enter closes an open completion menu first, and peek clears everything below the line before printing: reedline hands over without erasing the menu it drew, so output used to land on top of it.
- [proposal] reedline can't draw below a line it keeps editing, so the line being edited is drawn again under the output, cursor where it was.
- A peek that is cut short (time out or screen full) stops the programs it started. Fude's launcher sees each launch carry a marker variable (`__FUDE_PEEK`, stripped before launch), records those pids and kills them. brush's `kill_external_commands_on_drop` doesn't reach them, because brush waits for externals in detached tasks. On Sumi the same tracking maps to the process handles the launcher holds.
- The launcher is now `FudeLauncher` (log, peek tracking; the narrowing policy comes next).

### 4. Narrowing: `only`, `reach`, `profile`, `always`
- Builtins in `fude/src/builtins.rs`, model in `fude/src/narrow.rs`. Profiles and rules are a policy shared by the builtins, Fude's launcher and the editor (`HasPolicy` on the launcher, reached through `shell.process_launcher()`). They are set in init like any command.
- `only <folder|net|@profile>... -- <command>`: folders are resolved against the working directory and must exist, `net` is the network, and the terminal is always given. `only` re-runs the command with a marker variable, `__FUDE_ONLY`, which the launcher strips and turns into the launch's narrowing. Programs started inside functions get it too.
- `always CMD... = ITEMS...` narrows every launch whose command name matches. [proposal] An explicit `only` beats a rule, a later rule for a command replaces the earlier one, `always` alone lists the rules and `always -r CMD` removes one. Items in a rule (`.`) resolve against the directory the command runs in. No rules ship by default.
- `profile NAME = ITEMS...` defines a profile, `profile NAME` shows one and `profile` lists them. Profiles may use other profiles (`@web`); a profile that refers to itself is an error.
- `reach <command...>` (or `reach only ... -- cmd`) prints what the command would get and why (which `only` or rule), or "everything your account can reach (no rule)". It launches nothing.
- The `◇` marker: each narrowed stage shows `◇` and its items as written (`◇ .`, `◇ ~/p net`) in teal after the line, next to any suggestion. [proposal] It is drawn in the suggestion area, so it shows while the cursor is at the end of the line. → never inserts it.
- Never pretending: macOS can't enforce any of this. `only` says "narrowing not enforced on this host" each time it runs, and so does `reach`. A rule says it on the command's own stderr at each launch. Peeks stay quiet. Each launch record carries the narrowing it would have had (`LaunchRecord::narrowing`, `by_rule`), which is what the tests check through a fake launcher.
- On Sumi (phase 7 and later): the launcher turns the narrowing into a namespace of its own for the program (invariant N2). `net` works since phase 11 milestone 4 (22 December 2026): it adds `/svc/net` and `/svc/dns` where the shell has them, and never `/svc/privilege`, so a program under `only net` cannot listen outside loopback or change a network setting. Every `only` keeps `/boot`, `/sys`, `/bin` and `/svc/accounts`, each if the shell has it, so it works in desktop terminals too. For people: [Use the network](../../users/networking/network-tools.md#give-one-command-the-network-or-keep-it-away).

### 5. Ctrl+R history search
- Ctrl+R opens a list over Fude's history, searched with the whole line as the query. Typing narrows it, ↑/↓ or Ctrl+R move, and Enter puts the command in the line without running it.
- Matching is fuzzy: query characters in order, case ignored. [proposal] Scoring: runs of matching characters, word starts and a whole-substring match score higher, and gaps cost a little. A command run in this folder gets +100 and recency up to +30. Duplicates collapse to their best entry. Each row says where the command ran ("here", or the folder).

### 6. Completions with descriptions; moving by stage
- Tab completions carry a short description, shown dimmed; with descriptions reedline's menu becomes one column. For a command name: a builtin's own short description (brush's help text), `function`, `alias for …`, `keyword`, or `in <folder>` for a program on `PATH`. For a flag (a word starting with `-`): the command's completion file.
- [proposal] Completion files: `~/.config/fude/completions/<command>` (`$XDG_CONFIG_HOME`; `$FUDE_COMPLETIONS` overrides the folder). One line per flag: its names, then two or more spaces or a tab, then the description; `#` starts a comment. Flags in the file that brush didn't offer are added. Fude's own builtins describe theirs (`always -r`). On Sumi, tools would generate these from their argument parsers.
- brush offers no command names for the first word after `|`, `;` or `&&`; Fude completes that word as if its stage were the whole line and moves the result back into place (Fude-side, no brush patch).
- Moving by stage: [proposal] Alt+→ goes to the start of the next stage (or the end of the line), Alt+← to the start of this stage, or of the one before when already there. Stages are the simple commands between `|`, `|&`, `||`, `&&`, `;`, `&` and parentheses, from brush's tokenizer.
- [proposal] The stage highlight is an underline over the stage under the cursor, only when the line has more than one stage; colours stay as in §2.
- Tests: `fude/tests/stages.rs` (splitting, jumps, underline, command and flag descriptions, file parsing).
