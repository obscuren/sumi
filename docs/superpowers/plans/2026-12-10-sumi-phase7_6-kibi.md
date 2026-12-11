# Sumi Phase 7.6 (kibi, the default text editor) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Every image ships kibi as `/sys/bin/kibi` with its syntax files in `/sys/share/kibi/syntax.d`, `EDITOR` is `kibi` in a new session, and a C file can be written in kibi, compiled with TCC and run, all on Sumi.

**Architecture:** kibi is vendored byte for byte under `third_party/kibi` (pinned upstream commit), with one new platform file `src/sumi.rs` chosen by `target_os = "sumi"`, as crossterm got in 7.5b. `sumi.rs` sits on `std::os::sumi::terminal` (raw mode, size, `wait` with a timeout, `Resized` events, `read_input`); no libc, no POSIX layer, no musl. xtask builds it like Fude, with the pinned nightly, and puts it and its syntax files in the system image.

**Tech Stack:** Rust (`std` toolchain of plan 7b at `nightly-2026-12-01`, rustc 1.102), kibi 0.3.3 (MIT OR Apache-2.0; only dependency `unicode-width` 0.2.2, in Cargo's cache), `rust-lld` (PIE, `-z pack-relative-relocs`), QEMU boot scripts in `xtask`.

**Spec:** `docs/superpowers/specs/2026-12-08-sumi-editor-design.md` (approach B, "Design" items 1–7, "When", and its update of 2026-12-10). This plan is **kibi only**: phase 7.6's fix wave (the sudo view hole first, then Fude, the tools and the system items listed in roadmap 7.6) gets its own plan.

**Before Task 1:** phase 7.7 is merged into main (Tasks 1–3 need the `/sys` image, `/sys/bin` and `made_sys_files`). Task 4 also needs phase 7.8 (TCC) merged. The owner's go to fetch kibi's source (`git clone https://github.com/ilai-deutel/kibi` into `.superpowers/fetched/kibi`, as TCC was fetched) is asked before Task 1 starts. Read `docs/superpowers/plans/2026-12-06-sumi-foundations-followups.md`, sections 7.7 and 7.8, for anything they left to 7.6 that touches kibi.

## Global Constraints

- kibi's pinned upstream commit: `d42f6e34c7d0ea717aacc64cb2f2da4171f7b2b4` (2026-10-27, "Add Ctrl-O to open a file", version 0.3.3). A later commit only with a line in `SUMI.md` saying why.
- Upstream files stay byte for byte except the changes `SUMI.md` lists; every Sumi change but the manifest's is behind `target_os = "sumi"`, so the Mac builds what upstream builds. `git diff <vendor commit> -- third_party/kibi` shows exactly those changes (as invariant T7 does for crossterm).
- No new dependency, no network at build time: every cargo command is `--offline`.
- Paths: the program is `/sys/bin/kibi` (image path `bin/kibi`); syntax files are `/sys/share/kibi/syntax.d/<lang>.ini` (image path `share/kibi/syntax.d/`, all 52 of upstream's files). kibi's system config folder on Sumi is `/sys/etc/kibi` (none shipped); the user's are `$XDG_CONFIG_HOME/kibi` or `$HOME/.config/kibi`, and `$XDG_DATA_HOME/kibi` or `$HOME/.local/share/kibi` before `/sys/share/kibi`.
- The command is `kibi`. No key, help bar, undo or other behaviour change: kibi already shows its key help (`HELP_MESSAGE`) on start, so spec item 5's reminder line is not added.
- `EDITOR=kibi` in the environment `logind` gives a new session.
- Build pace (owner, 2026-12-08): only Critical and Important review findings block a task; minors wait for the closing fix wave. One `caffeinate -i cargo xtask test` per change; three only at the close. Never two `cargo xtask` runs at once on this machine.

## Review Focus

1. **A lone Esc** (closing a Ctrl+F search) acts at once, not when the next key comes. kibi tells Esc from an arrow key's `ESC [ A` only by a read that comes back empty after about 0.1 s. Task 3: boot step `esc`.
2. **The key input ends while kibi runs** (its shell killed, the session ended). kibi must exit, not spin: a read that returns 0 bytes is taken by kibi as "no key yet", so `sumi.rs` must turn the input's end into an error. Task 3: boot step `hangup`.
3. **stdin not the terminal** (`kibi f < /tmp/x`, `ls | kibi`). kibi says so and exits non-zero at once; the console's modes are as before. Task 3: boot step `notty`.
4. **Ctrl+E with a program that does not exist** shows kibi's error in the status bar and editing goes on. Task 3: boot step `cmd`.
5. **Saving where writing is refused** (`/sys/...`): kibi reports it, keeps the text, quits after its quit count, and the shell goes on; `/sys` is unchanged. Task 3: boot step `readonly`.

---

### Task 1: Vendor kibi

**Files:**
- Create: `third_party/kibi/**` (upstream's whole tree at the pinned commit, without `.git`), `third_party/kibi/SUMI.md`
- Modify: `third_party/kibi/Cargo.toml` (second commit only), `.gitattributes` if upstream has CR LF files (check; crossterm's needed `-text`)

**Interfaces:**
- Produces: `third_party/kibi/Cargo.toml` that builds offline on the Mac and for Sumi; the vendor commit hash, written in `SUMI.md`.

- [ ] **Step 1: Copy** upstream's tree at the pinned commit from `.superpowers/fetched/kibi` into `third_party/kibi`, byte for byte. Commit alone: `chore(kibi): vendor kibi d42f6e3 byte for byte`.
- [ ] **Step 2: Manifest changes**, second commit, each listed in `SUMI.md`:
  1. No `[dev-dependencies]` (`rstest` 0.27 is not in Cargo's cache and nothing may be fetched; Cargo resolves a path crate's dev-dependencies even for a plain build). kibi's own tests therefore do not run here; the boots of Task 3 check this tree, as for crossterm.
  2. `[lints.rust]` gains `unexpected_cfgs = { level = "deny", check-cfg = ['cfg(target_os, values("sumi"))'] }`.
- [ ] **Step 3: Write `SUMI.md`** in crossterm's form (`third_party/crossterm/SUMI.md`): upstream URL, commit, date, the vendor commit, "The check" (`git diff <vendor commit> -- third_party/kibi`), "Sumi's changes" (numbered; Task 2 adds its own), "What does not work on Sumi", "Updating".
- [ ] **Step 4: Check the Mac build.** Run: `cargo +1.98 build --offline --ignore-rust-version --manifest-path third_party/kibi/Cargo.toml --target-dir target/kibi-host`. Expected: builds with no warning.
- [ ] **Step 5: Commit.** `chore(kibi): Sumi's manifest changes and SUMI.md`

### Task 2: `sumi.rs` and the Sumi build

**Files:**
- Create: `third_party/kibi/src/sumi.rs`
- Modify: `third_party/kibi/src/lib.rs` (three lines), `third_party/kibi/SUMI.md`, `xtask/src/std_toolchain.rs`, `xtask/src/main.rs` (a `kibi-check` command beside `fude-check`)

**Interfaces:**
- Consumes: `std::os::sumi::terminal::{current, Terminal, Modes, Size, Ready, Event}`: `Terminal::{size, modes, set_modes, wait(Option<Duration>) -> io::Result<Ready>, next_event() -> Option<Event>, read_input(&mut [u8]) -> io::Result<usize>}`.
- Produces:
  - `sumi.rs` provides every item `unix.rs` provides, with the same names and types that kibi calls: `TermMode` (= `std::os::sumi::terminal::Modes`), `get_window_size() -> Result<(usize, usize), Error>` (rows, cols from `size()`), `register_winsize_change_signal_handler() -> io::Result<()>` (`Ok(())`, nothing to register), `has_window_size_changed() -> bool`, `set_term_mode(&TermMode) -> io::Result<()>`, `enable_raw_mode() -> io::Result<TermMode>` (saves `modes()`, sets `Modes::RAW`, returns the saved), `stdin() -> io::Result<impl BufRead>`, `path(&str) -> PathBuf`, `conf_dirs() -> Vec<String>` (`xdg_dirs("CONFIG", "/.config", "/sys/etc")`), `data_dirs() -> Vec<String>` (`xdg_dirs("DATA", "/.local/share", "/sys/share")`).
  - `std_toolchain::{KIBI_MANIFEST = "third_party/kibi/Cargo.toml", KIBI_TARGET_DIR = "target/kibi", cargo_build_kibi(root, toolchain) -> Command, build_kibi(root, toolchain) -> Result<PathBuf, String>}`; `cargo xtask kibi-check`.

- [ ] **Step 1: Write the failing test.** xtask host test `kibi_is_built_like_fude`, beside the existing test of `cargo_build_fude` (`std_toolchain.rs`, near line 753): the command is `--offline`, has `-Zbuild-std=std,panic_abort`, the Sumi target JSON, `--manifest-path …/third_party/kibi/Cargo.toml`, `--target-dir …/target/kibi`, `RUSTFLAGS` with `-T…user-std.ld` and `-zpack-relative-relocs`, and Fude's release profile settings (`OPT_LEVEL z`, `LTO fat`, `CODEGEN_UNITS 1`, `STRIP symbols`, `DEBUG false`).
- [ ] **Step 2: Run it to see it fail.** `cargo test -p xtask kibi_is_built_like_fude`. Expected: FAIL, `cargo_build_kibi` not found.
- [ ] **Step 3: `lib.rs`.** `#![cfg_attr(target_os = "sumi", feature(sumi_ext))]`; `#[cfg_attr(target_os = "sumi", path = "sumi.rs")]` beside the other three; the `xdg` module's `cfg` widened to `any(unix, target_os = "wasi", target_os = "sumi")`.
- [ ] **Step 4: `sumi.rs`.** The items above. `unsafe` is not needed (kibi denies it outside platform files). The key reader is the one part with a design in it:
  - One reader for the whole process, kept in a `static` (kibi calls `sys::stdin()` more than once; a fresh buffer each call would drop keys already read). `stdin()` returns a handle to it.
  - Its `read`: `wait(Some(100 ms))`. `TimedOut` → `Ok(0)` (kibi's `VTIME` of one tenth: lone Esc, and the moment kibi looks at the size flag). `Event` → if `next_event()` is `Resized`, set the size-changed flag; `Ok(0)`. `Input` → `read_input`; 0 bytes there is the input's end and is returned as `Err(UnexpectedEof)`, never `Ok(0)` (Review Focus 2).
  - No terminal (`current()` is `None`) or no key input (`NotConnected`): `stdin()` and `enable_raw_mode()` return the error and kibi exits with it (Review Focus 3).
- [ ] **Step 5: `cargo_build_kibi`, `build_kibi`** as Fude's two functions, with kibi's manifest and target folder and the same flags and profile; `kibi-check` runs `cargo check` the same way.
- [ ] **Step 6: Run.** `cargo test -p xtask kibi_is_built_like_fude` passes; `cargo xtask kibi-check` builds with no warning; the Mac build of Task 1 Step 4 still builds (nothing on the Mac changed). Add `SUMI.md` change 3 (`lib.rs`) and 4 (`sumi.rs`, with the reader's rules above).
- [ ] **Step 7: Commit.** `feat(kibi): a Sumi platform file over the console terminal; xtask builds it`

### Task 3: kibi in every image, `EDITOR`, and its boots

**Files:**
- Create: `xtask/src/kibi.rs` (the syntax files for the image)
- Modify: `xtask/src/{user.rs,image.rs,main.rs}`, `user-std/logind/src/{dialogue.rs,session.rs}`, `docs/invariants.md`, `docs/names.md` (kibi as a ported program that keeps its name)

**Interfaces:**
- Consumes: Task 2's `build_kibi`; 7.7's `Program.place: Option<(Where, &str, In)>` with `Where::Sys`, `made_sys_files()`.
- Produces: `xtask::kibi::{SYNTAX_FOLDER = "share/kibi/syntax.d", syntax_files(root: &Path) -> Result<Vec<(String, Vec<u8>)>, String>}` (every `third_party/kibi/syntax.d/*.ini`, by name, bytes unchanged); `bin/kibi` placed `Sys` in every image people log in to; `shell_environment` gains `("EDITOR", "kibi".into())`.

- [ ] **Step 1: Write the failing tests.**
  - Host, xtask: `kibi_in_every_image` (`bin/kibi` in the image of every image that holds `bin/fude`, in no ramdisk); `kibi_syntax_files_in_the_image` (52 files under `share/kibi/syntax.d/`, `c.ini`, `rust.ini`, `bash.ini`, `markdown.ini`, `toml.ini` among them, each byte-equal to its `third_party` file). `pie::every_sys_bin_file_is_pie` already covers `bin/kibi`.
  - Host, logind: `session_environment_names_the_editor` (`EDITOR` is `kibi`).
  - Boot, a new `kibi` boot (or steps at the end of the `fude` boot, if that stays under its time line; builder's choice, said in the report). Ctrl keys go as `Monitor("sendkey ctrl-s")` and the like, text as `Type`; each file kibi wrote is copied with `cat <file> > /tmp/<name>.out` and read back by `checker` as the `fude` boots do (`Expect(checker, "<name>.out: …")`):
    - `edit`: `kibi /tmp/k.txt`, type `hello kibi`, Ctrl+S, Ctrl+Q; `cat /tmp/k.txt > /tmp/k.out` → `k.out: hello kibi`. Then `echo $EDITOR > /tmp/ed.out` → `ed.out: kibi`.
    - `esc` (Review Focus 1): `kibi /tmp/e.txt`, type `ab`, Ctrl+F, type `zz`, `sendkey esc`, type `C`, Ctrl+S, Ctrl+Q → `e.out: abC` (Esc gave the cursor back at once; had the read blocked, `ESC C` would have been read as one sequence and no `C` written).
    - `cmd` (Review Focus 4): `kibi /tmp/c.txt`, Ctrl+E, type `nosuchprog`, Return, type `x`, Ctrl+E, type `cat /tmp/k.txt`, Return, Ctrl+S, Ctrl+Q → `c.out: xhello kibi` (the failed command left kibi editing; the second pasted `cat`'s output).
    - `readonly` (Review Focus 5): `kibi /sys/k.txt`, type `y`, Ctrl+S, Ctrl+Q as often as kibi's `quit_times` (2) asks, then `echo $? > /tmp/ro.out` → `ro.out: 0`; `ls /sys/k.txt; echo $? > /tmp/ro2.out` → non-zero.
    - `notty` (Review Focus 3): `kibi /tmp/n.txt < /tmp/k.txt; echo $? > /tmp/nt.out` → non-zero, within 5 s (`Within(5)`); the next typed line still runs (the console's modes are back).
    - `hangup` (Review Focus 2): kibi under an inner `fude`, that shell killed as `ttytest kill-fude` does in the `fude-editor` boot; the outer line goes on, and kibi is gone, not spinning (builder: show it by the means `fude-editor` uses to see a killed program stand still, and say which in the report).
- [ ] **Step 2: Run them to see them fail.** `cargo test -p xtask`; the `logind` host tests; `cargo xtask test --boots kibi` (or the boot that holds the steps). Expected: the host tests fail on the missing files and variable; the boot fails at `edit` (`kibi` not found).
- [ ] **Step 3: Implement.** `kibi.rs`; `made_sys_files` adds `kibi::syntax_files`; `kibi` in `user.rs`'s program table as `Sys`, built by `build_kibi` (as Fude is); `EDITOR` in `shell_environment` and the list in `session.rs`'s module doc.
- [ ] **Step 4: Run to see them pass.** `cargo test -p xtask`; the `logind` host tests; then `caffeinate -i cargo xtask test`.
- [ ] **Step 5: Invariants.** A new T entry for kibi as T7 is for crossterm (the diff check, what is Sumi's); the entry for a session's environment gains `EDITOR`; the image's contents entry (from 7.7) names `/sys/bin/kibi` and `/sys/share/kibi/`.
- [ ] **Step 6: Commit.** `feat: kibi in every image as /sys/bin/kibi with its syntax files; EDITOR=kibi`

### Task 4: Write, compile and run C on Sumi (needs 7.8), and close

**Files:**
- Modify: `xtask/src/main.rs` (the boot of Task 3), `docs/invariants.md`, `docs/superpowers/plans/2026-12-06-sumi-foundations-followups.md` (a 7.6-kibi section: what was left)

**Interfaces:**
- Consumes: 7.8's TCC in the image, invoked the way 7.8's own boot compiles a file (command name, flags and output folder from that boot, not guessed here).

- [ ] **Step 1: Write the failing step** `tcc` at the end of Task 3's boot: `kibi /tmp/hi.c`, type `#include <stdio.h>\nint main(void) { puts("written in kibi"); return 0; }\n`, Ctrl+S, Ctrl+Q; compile `/tmp/hi.c` to `/tmp/hi` as 7.8's boot does; `/tmp/hi > /tmp/hi.out` → `hi.out: written in kibi`.
- [ ] **Step 2: Run it.** Before 7.8 is merged it fails at the compile; with 7.8 it must pass. `cargo xtask test --boots <boot>`.
- [ ] **Step 3: Close the stage.** The closing fix wave for the minors of Tasks 1–4; `caffeinate -i cargo xtask test` three times, all exit 0; the follow-ups section written; the spec's "When" marked done.
- [ ] **Step 4: Commit.** `test: write C in kibi, compile it with TCC and run it, on Sumi`
