# Sumi Phase 7e (Fude on Sumi and the day-one tools) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Log in and get Fude: pipelines of real programs joined by streams, each pipeline its own capped job, Ctrl+C, Ctrl+Z, `fg`, `bg` and `jobs`, `only` narrowing enforced by `nsd`, and a small set of tools (`ls`, `cat`, `grep` …, `bootlog`) whose argument parsers write Fude's completion files.

**Architecture:**
- **Task 1:** brush's `sumi` platform branch and job IDs for launcher children (two patches in `third_party/brush/SUMI.md`).
- **Task 2:** Fude builds for `x86_64-unknown-sumi` with brush's `vt` editor on a Sumi `Terminal` over the session connection; the test user's shell becomes Fude.
- **Task 3:** the Sumi launcher: a job per pipeline, stream pipes, redirections, Ctrl+C through the shell, Ctrl+Z with suspend tokens, hang-up.
- **Task 4:** narrowing: `nsd` learns to keep a path inside a mount, and `only` becomes a narrower view.
- **Tasks 5–6:** `sumi-args` and the tools, with completion files generated at build time.
- **Task 7** closes the stage and phase 7.

**Tech Stack:** the `std` toolchain of plan 7b; brush (`third_party/brush`, pinned `cb5e642`); tokio with `rt`, `sync`, `macros`, `io-util` only on Sumi; the `regex` crate for `grep` (spec §14.1 names it).

**Spec:** `docs/superpowers/specs/2026-12-07-sumi-consoles-design.md` §12.4–12.7, §13, §14.1, §17, §21; `docs/superpowers/specs/2026-12-06-fude-shell-design.md`; `docs/superpowers/plans/fude-host-notes.md`. Plans 7a–7d must be done.

## Global Constraints

All Global Constraints of plans 7a–7d apply. In addition:

- **Fude stays one source tree for the Mac and Sumi.** Every Sumi part is behind `#[cfg(target_os = "sumi")]`; the host build and its tests are unchanged: `cd fude && cargo +1.98 test` passes before and after every task. brush likewise: `cd third_party/brush && cargo +1.98 test --workspace` (the pty tests with `-- --test-threads=1`, as in the host notes).
- **Building Fude for Sumi:** xtask runs the `std` toolchain of plan 7b on `fude/Cargo.toml` with `--target x86_64-unknown-sumi`, target folder `target/fude-sumi/`, and puts the binary at `/boot/bin/fude`. Fude's Sumi-only dependencies (`sumi-rt` with its `std` feature, `sumi-proto`) are path dependencies under `[target.'cfg(target_os = "sumi")'.dependencies]`; `reedline`, `crossterm`, `libc` and `hostname` move under `[target.'cfg(not(target_os = "sumi"))'.dependencies]`; tokio's features on Sumi are `rt`, `sync`, `macros`, `io-util` (`rt-multi-thread` and `time` stay host-only). **Host prerequisite:** network on the first build for crates not yet in Cargo's cache (`cargo fetch --manifest-path fude/Cargo.toml` beforehand to work offline).
- **brush patches** are listed in `third_party/brush/SUMI.md` with their commit, as the existing one is.
- **Each pipeline is its own job in the session job** (spec §17): `JOB_RIGHTS` (no `APP`), a cap of half the session's frames and kernel bytes (decided), no reserve. The shell sits in its leaf job (plan 7d).
- **Named handles a launched program gets** (plan 7b's convention): `fd:0`–`fd:2` (streams) or `fd:N:file` (file connections), `tty` (its job connection), `ctl` (the shell's end of a new channel), `job` (its pipeline's job, `JOB_RIGHTS`), `ns`.
- **Tools** are `std` programs in `user-std/tools/` (one package, one binary per tool), each with `--help` from `sumi-args`, exit 0 on success, 1 on a failure it reports, 2 on a usage error; errors as `<tool>: <path>: <reason>` on stderr.

## Review Focus

1. **A pipeline whose first stage ends early** (`cat big | head -1`): `head` exits, `cat`'s next write gets `PeerClosed` and must end quietly (exit 141, plan 7b), not hang the pipeline or print an error. Test: login boot `early_reader_exit` (Task 3).
2. **Ctrl+C while a pipeline is half-started** (the launcher has spawned stage 1 of 3) must reach every stage started so far and kill the rest's job: the launcher creates the job first and kills the job, not each process. Test: host `interrupt_during_spawn_kills_job` (Task 3).
3. **Ctrl+Z on a pipeline with a program in raw mode** (an editor) must give the terminal back to the shell in canonical mode, and `fg` must give the program its modes back: the launcher saves the job's modes from `GET_MODES` before `SET_FOREGROUND` to the shell, and sets them again on `fg`. Test: host `suspend_saves_and_restores_modes` (Task 3).
4. **`only` with a path that names a file, or a path inside another `only`'s path**, must give exactly that path and nothing beside it, and must fail closed (`NotFound`) for anything else, including `..` out of it. Test: host `keep_inside_mount_no_escape` (Task 4).
5. **A completion file generated from a tool's parser that disagrees with what the tool accepts** would mislead the user: both come from one `sumi_args::Spec`. Test: host `completion_matches_parser` for every tool (Task 5).

---

### Task 1: brush on Sumi: the platform branch and job IDs

**Files:**
- Create: `third_party/brush/brush-core/src/sys/sumi.rs` (and `sys/sumi/` modules as brush's `wasm/` has).
- Modify: `third_party/brush/brush-core/src/sys.rs`, `third_party/brush/brush-core/Cargo.toml` (target-specific dependencies), `third_party/brush/brush-builtins/Cargo.toml` (`uucore` with `format` only on Sumi, for `printf`), `third_party/brush/brush-core/src/processes.rs` (job IDs), `third_party/brush/brush-core/src/jobs.rs`, `third_party/brush/SUMI.md`.

**Interfaces:**
- **Patch 2 (the `sumi` branch, spec §13):** `#[cfg(target_os = "sumi")] mod sumi; use sumi as platform;` modelled on the `wasm` branch: `async_pipe` (a stream pair through `std::os::sumi`), `env`, `fd` (stdin/out/err only), `input`, `network` (no host name lookup; `hostname` from `/boot/etc/console.conf`), `fs` (`std::fs`), `signal` (none: `trap` of signals is accepted and never fires; Ctrl+C reaches the shell as a session event, Task 3), `terminal` (no process groups: the launcher does it), `users` (`ME`/`LOOKUP_UID` through `/svc/accounts`, falling back to `$USER`). The `sumi` branch is also `not(unix)` so `stubs` is compiled, as for wasm.
- **Patch 3 (job IDs, spec §13):** `ChildProcess::from_future` gains `with_id(self, pid: u32) -> Self`, and `jobs.rs` uses that ID for `$!`, `jobs -l` and `wait %n`; a child without one behaves as today. Candidate for upstreaming, said so in `SUMI.md`.
- `cfg(target_os = "sumi")` is new to brush's crates; Rust warns on unknown `target_os` values only if `check-cfg` lists them: add `sumi` to each crate's `[lints.rust] unexpected_cfgs` allow-list.

- [ ] **Step 1: Write the failing tests.** brush host test `child_with_id_reported_in_jobs` (a `from_future` child `.with_id(4242)` shows `4242` in `jobs -l` and `$!`). A build check: `cargo xtask fude-check` (new, Task 2 builds on it) runs the `std` toolchain's `cargo check -p brush-core -p brush-builtins --target x86_64-unknown-sumi` in `third_party/brush`.
- [ ] **Step 2:** Run `cd third_party/brush && cargo +1.98 test -p brush-core` and the check. Expected: FAIL (no `with_id`; no `sumi` platform).
- [ ] **Step 3: Implement** as in Interfaces; append both patches to `SUMI.md`.
- [ ] **Step 4:** Run brush's host tests (whole workspace, as in Global Constraints) and the check. Expected: PASS, host results as recorded in the host notes.
- [ ] **Step 5:** Commit (`feat: brush: a sumi platform branch and job IDs for launcher children`).

### Task 2: Fude builds for Sumi and runs as the login shell

**Files:**
- Create: `fude/src/sumi/{mod.rs,terminal.rs,reactor.rs}`.
- Modify: `fude/Cargo.toml`, `fude/src/{main.rs,lib.rs,backend.rs,config.rs}` (cfg the reedline editor off on Sumi), `xtask/src/{std_toolchain.rs,user.rs,main.rs}`, `user/testconf/accounts` (`test`'s shell `/boot/bin/fude`), `user/conf/services.conf` (nothing: the shell comes from passwd), `docs/invariants.md`.

**Interfaces:**
- `fude::sumi::terminal::SessionTerminal` implements brush-interactive's `vt::Terminal` (`enable_raw_mode`, `disable_raw_mode`, `columns`, `is_terminal`, `read`, `wait_for_input`) over the `tty:job` job connection (`SET_MODES` raw / the saved cooked modes, `GET_SIZE`, `RESIZED` events) and `fd:0`.
- `fude::sumi::reactor`: one thread waits on one port for every handle the shell watches (streams, the session connection's events, process handles of children, `ctl` channels) and wakes tokio tasks through `tokio::sync` channels; decided since tokio's own I/O driver is Unix/Windows only.
- On Sumi `main` builds the brush shell with `FudeBackend` over brush's `vt` backend (spec §13: brush's own editor first; reedline later), reads `~/.config/fude/init`, and runs. History file `~/.local/share/fude/history` in `ramfsd` (lost at shutdown).
- xtask: `user.rs` gains a `fude` step (the std toolchain on `fude/Cargo.toml`); `cargo xtask fude-check` from Task 1 checks Fude too.
- Login boot: `test`'s shell is now `/boot/bin/fude`; `sessiontest` stays for its cases, run from Fude (`/boot/bin/sessiontest` with a case argument).

- [ ] **Step 1: Write the failing tests.**
  - Host (`fude`): the existing suite unchanged (`cd fude && cargo +1.98 test`).
  - Login boot (keys sent as `sendkey`s, results through `checker` as in plan 7d): after login, `echo hello-from-fude > /tmp/fude.out` + ret, `Expect(checker, "fude.out: hello-from-fude")` (`checker` watches `/tmp/*.out` files now); `cd /tmp; pwd > /tmp/pwd.out`: `Expect(checker, "pwd.out: /tmp")`; `exit`: `Expect(logind, "session 1 ended")`.
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL (no Fude on Sumi).
- [ ] **Step 3: Implement** as in Interfaces. The launcher for now is a minimal one (one program, its output on `fd:1`, waited for) so `echo` builtins and redirections to files work; Task 3 replaces it.
- [ ] **Step 4:** Run the host suites (Fude, brush) and `cargo xtask test`. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: Fude on Sumi as the login shell`).

### Task 3: The Sumi launcher: pipelines, Ctrl+C, Ctrl+Z, `fg`, `bg`, `jobs`

**Files:**
- Create: `fude/src/sumi/launcher.rs`, `fude/src/sumi/control.rs`, `fude/tests/sumi_launcher.rs` (host, with a fake spawner).
- Modify: `fude/src/launcher.rs` (the Sumi launcher under `FudeLauncher`), `fude/src/sumi/mod.rs`, `user-std/sessiontest/src/main.rs` (cases `interruptible`, `spinner`, `rawmode`), `docs/invariants.md`.

**Interfaces:**
- `fude::sumi::launcher::Spawner` trait (the seam the host tests fake): `create_job(&self, parent: &Job, limits) -> Job`, `open_job(&self) -> JobStreams { stdin, stdout, stderr, tty }` (`OPEN_JOB` on the session connection), `stream_pair(&self) -> (Writer, Reader)`, `spawn(&self, job: &Job, path, args, env, cwd, handles) -> Child`, `kill_job(&self, job)`, `suspend(&self, job) -> SuspendToken`, `set_foreground(&self, job_id)`, `get_modes/set_modes(&self, tty, Modes)`. The real one is `std::os::sumi` and `sumi-proto::term`.
- A pipeline (spec §13): `create_job` first; `open_job` for the terminal streams; stages joined by `stream_pair`s (stage i's `fd:1` writer, stage i+1's `fd:0` reader); redirections `>`, `>>`, `<`, `2>&1` pass file connections as `fd:N:file` (`Open` with `WRITE|CREATE|TRUNCATE` or append); each stage gets `tty` (the pipeline's job connection), `ctl` (a new channel; the launcher keeps its end), `job`, `ns` (the shell's, or Task 4's narrowed view). A foreground pipeline is `SET_FOREGROUND`; `&` leaves it in the background.
- **`<` and `{ a; b; } < file` need the children to share one file offset, as Unix's open-file description does** (plan 7b follow-ups, "must be solved before 7e's shell redirects": an inherited `fd:N:file` reaches no child in 7b). A fresh `Open` of the same path per child gives each its own offset and does not meet this. Decide this task's design before the redirects: either a server-side offset shared by every holder of one open file (a `Clone` request in the file protocol that shares the position; needs `ramfsd` or the bootfs server to keep it), or a stream-backed file pump (the launcher reads the file and writes it to a stream that the stages share as `fd:0`, as for a pipe). `fude script.sh < input` is the case that fails without it.
- Ctrl+C (spec §12.4): the session's `EVENT interrupt` reaches the shell; for the foreground pipeline the launcher sends `INTERRUPT` on the `ctl` of every stage that sent `HANDLES_INTERRUPTS`, and kills the job if none did; a second Ctrl+C within the same foreground run kills the job. Ctrl+\\ kills at once. Killing is `kill_job` (Review Focus 2: the job, not each process). A job killed this way reports `$? = 130`.
- Ctrl+Z (spec §12.7): `EVENT suspend` → the launcher saves the job's modes (`GET_MODES`), takes a suspend token, `SET_FOREGROUND` to the shell's job, restores cooked modes, prints `[1]+  Stopped  <cmd>`; `fg %n` sets the saved modes, makes it the foreground and closes the token; `bg %n` closes the token and leaves it in the background; `jobs` lists with Sumi pids (Task 1's IDs) and `Running`/`Stopped`/`Done`. Review Focus 3.
- Hang-up (spec §12.6): when the session connection closes, Fude kills every pipeline job it holds and exits.

- [ ] **Step 1: Write the failing tests.**
  - Host (`fude/tests/sumi_launcher.rs`, fake spawner recording calls): `pipeline_three_stages_two_streams`, `redirect_out_passes_file_named_fd1_file`, `background_not_foreground`, `interrupt_goes_to_opted_in_only`, `interrupt_kills_when_none_opted_in`, `second_interrupt_kills`, Review Focus 2 `interrupt_during_spawn_kills_job`, Review Focus 3 `suspend_saves_and_restores_modes`, `bg_closes_token`, `hangup_kills_all_jobs`, `status_130_after_kill`.
  - Login boot, spec §21 "Ctrl+C reaches an opted-in program and kills one that did not": `sessiontest interruptible` (calls `interrupt::on_interrupt`, prints `waiting`, on interrupt writes `interrupted` to `/tmp/int.out` and exits 0) + `sendkey ctrl-c`: `Expect(checker, "int.out: interrupted")`; `sessiontest spinner; echo $? > /tmp/spin.out` + `sendkey ctrl-c`: `Expect(checker, "spin.out: 130")`; Ctrl+Z: `sessiontest spinner` + `sendkey ctrl-z`, `jobs > /tmp/jobs.out`: `Expect(checker, "jobs.out: [1]+  Stopped")`, `fg` + `sendkey ctrl-c`. Review Focus 1 `early_reader_exit`: `cat /boot/bin/fude | head -c 10 > /tmp/head.out; echo $? > /tmp/st.out`: `Expect(checker, "st.out: 0")` within 10 s (the pipeline's status is the last stage's).
- [ ] **Step 2:** Run `cd fude && cargo +1.98 test` and `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run both and brush's host tests. Expected: PASS.
- [ ] **Step 5: Invariants.** J12 (plan 7a) adds the launcher as the holder of suspend tokens; D9 adds: the launcher makes only the foreground pipeline the terminal's foreground job. New **P3. Every pipeline is its own job without `APP`, so Ctrl+C and caps apply to the pipeline as a whole** (`fude::sumi::launcher`; `pipeline_three_stages_two_streams`, `interrupt_during_spawn_kills_job`) **tested**.
- [ ] **Step 6:** Commit (`feat: Fude's Sumi launcher: pipelines, Ctrl+C, Ctrl+Z, fg, bg, jobs`).

### Task 4: Narrowing: `only` as a narrower view

**Files:**
- Modify: `crates/sumi-ns/src/lib.rs` (`derive` keeps a path inside a mount), `crates/sumi-ns/src/tests.rs`, `user/nsd/src/main.rs` (forwarding with a prefix), `fude/src/sumi/launcher.rs`, `fude/src/narrow.rs` (on Sumi: enforced, no "not enforced" note), `docs/invariants.md`.

**Interfaces:**
- **Spec problem and decision.** Spec §13 makes `only <folders>` a narrower view from `nsd`, but `Namespace::derive` refuses a keep path inside a mount (`NotFound`, `crates/sumi-ns/src/lib.rs:887`), and every folder a user names (`/home/test/src`, `/tmp/x`) is inside `ramfsd`'s mount. Decided: `derive` accepts a keep path inside a mount and makes it a **sub-mount**: a new mount in the new view that forwards each open to the enclosing mount's server with the kept path joined in front (`src` + `/a/b` → `home/test/src/a/b` on `/home`'s connection), with the same `on_behalf_of`. Paths are normalised before joining and a path that leaves the kept prefix after `..` is `BAD_PATH` (Review Focus 4). A kept file inside a mount is a sub-mount whose only openable path is `""`. Nothing else in `nsd` changes; plain keeps behave as before.
- `only` on Sumi: the launcher derives a view with keep = the named folders plus what a program always gets (`/boot`, `/svc/accounts`; decided: programs, the account query and its terminal handle), passes it as `ns` and runs the command; `net` prints `only: net waits for networking (phase 11)` and runs without it. `reach` describes the same set. `always` rules apply on Sumi as they are written on the host.

- [ ] **Step 1: Write the failing tests.**
  - Host (`sumi-ns`): `keep_inside_mount_forwards_prefixed`, Review Focus 4 `keep_inside_mount_no_escape` (`..` out of the prefix is `BAD_PATH`; a sibling of the kept path is `NOT_FOUND`), `keep_file_inside_mount`, `keep_inside_dead_mount_is_dead`, and the existing `derive` tests unchanged except the one asserting `NotFound` for a keep inside a mount (now asserting the sub-mount).
  - Login boot: `mkdir -p /tmp/a /tmp/b; echo x > /tmp/b/x; only /tmp/a -- cat /tmp/b/x 2> /tmp/only.out`: `Expect(checker, "only.out: cat: /tmp/b/x: not found")`; `only /tmp/b -- cat /tmp/b/x > /tmp/only2.out`: `Expect(checker, "only2.out: x")`.
- [ ] **Step 2:** Run `cargo test` and `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run both and `cd fude && cargo +1.98 test`. Expected: PASS.
- [ ] **Step 5: Invariants.** N8 (views) adds: a keep inside a mount is a sub-mount that forwards only below its prefix (`keep_inside_mount_no_escape`) **tested**.
- [ ] **Step 6:** Commit (`feat: only narrows for real: keep paths inside a mount`).

### Task 5: `sumi-args` and the file and text tools

**Files:**
- Create: `user-std/sumi-args/{Cargo.toml,src/lib.rs,tests/args.rs}`, `user-std/tools/{Cargo.toml,src/bin/{ls,cat,head,tail,wc,grep,sort,uniq,cut,tr,tee,mkdir,rm,cp,mv,touch}.rs,tests/*.rs}`, `xtask/src/completions.rs`.
- Modify: `user-std/Cargo.toml`, `xtask/src/{user.rs,image.rs}`, `fude/src/config.rs` (the system completions folder).

**Interfaces:**
- **Decision (spec §23, the parser crate): our own `sumi-args`, about 400 lines**, rather than `clap`: no new crate beyond what the spec names, a small binary for each of twenty tools, and the one thing we need that `clap` would make us bolt on is Fude's completion format with descriptions. `sumi_args::Spec { name, about, flags: &[Flag { short: Option<char>, long: &str, value: Option<&str>, about: &str }], operands: &str }`; `Spec::parse(&self, args: impl Iterator<Item = String>) -> Result<Parsed, Usage>` (`-abc` bundles, `--long=value`, `--` ends flags, `-` is an operand); `Spec::help(&self) -> String`; `Spec::completion(&self) -> String` (the host notes' §6 format: names, two spaces, description per line).
- Decided: the `Spec`s are `const` in `user-std/tools/src/specs.rs`, and `xtask/src/completions.rs` includes that file (a path `include!`) to write `share/fude/completions/<tool>` into the ramdisk, so no tool runs at build time.
- Fude reads completion files from `$FUDE_COMPLETIONS`, else `~/.config/fude/completions/`, then `/boot/share/fude/completions/` (the user's file wins for a command present in both).
- The tools (spec §14.1, their usual meanings, the common flags only): `ls [-a -l -1 -d]`, `cat`, `head [-n -c]`, `tail [-n -c]` (no `-f`), `wc [-l -w -c]`, `grep [-i -v -n -c -E -F -r -q]` on `regex`, `sort [-r -n -u -k]`, `uniq [-c -d]`, `cut [-d -f -c]`, `tr [-d -s]`, `tee [-a]`, `mkdir [-p -m]`, `rm [-r -f]`, `cp [-r]`, `mv`, `touch`. `ls -l` shows mode, owner (name via `/svc/accounts`), size and modified time.

- [ ] **Step 1: Write the failing tests.**
  - Host (`sumi-args`): `bundled_shorts`, `long_with_equals`, `double_dash_ends_flags`, `missing_value_is_usage`, `help_lists_flags`, Review Focus 5 `completion_matches_parser` (for every `Spec` in `specs.rs`: every line of `completion()` names a flag `parse` accepts, and every flag appears).
  - Host (`tools`, run as host binaries against temp folders: the tools use only `std`, so they build for the Mac too): one test file per tool with its flags (for example `grep_dash_v_count`, `sort_numeric_reverse`, `cut_fields`, `ls_dash_a_shows_dotfiles`).
  - Login boot: spec §21's full pipeline, adjusted to where programs live (plan 7d: `/boot/bin`): `ls /boot/bin | grep d | wc -l > /tmp/count.out`; `checker` compares with the number of programs whose names contain `d` in the image (xtask writes that number into the test config as `checker`'s argument) and logs `checker  pipeline count ok`.
- [ ] **Step 2:** Run the tests. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo test`, the `user-std` tests, `cd fude && cargo +1.98 test` and `cargo xtask test`. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: sumi-args and the file and text tools, with Fude completions`).

### Task 6: System tools and `bootlog`

**Files:**
- Create: `user-std/tools/src/bin/{env,sleep,id,whoami,uptime,clear,reset,bootlog}.rs`.
- Modify: `user-std/tools/src/specs.rs`, `user-std/{devctl,passwd,sudo}/src/main.rs` (onto `sumi-args`; moved into `user-std/tools/`).

**Interfaces:**
- `env [NAME=value…] [cmd …]`, `sleep N[s|m|h]`, `id` (`uid=1000(test) gid=1000(test) groups=…` via `ME`, `GROUPS_OF`, `GROUP`), `whoami`, `uptime` (since boot from `clock_get`; and the wall time from `/dev/rtc0`), `clear` (`ESC [ H ESC [ 2 J ESC [ 3 J`), `reset` (`ESC c`, and the job connection's modes to cooked).
- `bootlog [--level warn|error] [--since SEQ] [--panic]`: reads `/svc/log` (plan 7c's decision) in the boot log's table form; `--panic` prints the kept panic report or `no panic report`.
- **`ps` is left out (spec §14.1 lets the builder trim):** there is no way to list processes yet (the kernel has `job_info` and `job_usage`, which count, but nothing names a job's processes); `jobs` covers a session's own pipelines. Recorded in the follow-ups for phase 8's process list.

- [ ] **Step 1: Write the failing tests.** Host: `sleep_parses_units`, `id_format`, `bootlog_filters_level` (on a fake record list). Login boot: `bootlog --level warn | grep -c 'login incorrect' > /tmp/bl.out`: `Expect(checker, "bl.out: 1")` (the wrong-password case of plan 7d); `bootlog --level warn | grep -c ' ok$' > /tmp/bl2.out`: `Expect(checker, "bl2.out: 0")`; `id > /tmp/id.out`: `Expect(checker, "id.out: uid=1000(test) gid=1000(test)")`; normal boot, `devctl` from Fude: the plan 7d restart case runs again as `devctl restart kbd0` typed in Fude.
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo test`, the `user-std` tests and `cargo xtask test`. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: system tools and bootlog`).

### Task 7: Close the stage and phase 7

- [ ] **Step 1:** Follow-ups: what 7e built (commits); the tool list as cut (`ps` left out and why); brush patches 2–3; what Fude on Sumi lacks (reedline, the host channel); the phase 7 summary, and phase 7.5 next. `docs/names.md`: any new names. Invariants "As of" line.
- [ ] **Step 2:** By eye with `conf/accounts.local`: log in, run a pipeline, Ctrl+Z and `fg`, `bootlog`, `sudo devctl list`; record a screenshot path in the commit message.
- [ ] **Step 3:** Run `cargo test`, the `user-std` tests, `cd fude && cargo +1.98 test`, brush's host tests and `cargo xtask test` three times. Expected: 3/3 PASS.
- [ ] **Step 4:** Commit (`docs: phase 7 as built`).
