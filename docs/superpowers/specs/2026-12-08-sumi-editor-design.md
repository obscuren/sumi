# Sumi's default text editor: kibi

Status: short design, for owner approval. Talk held 2026-12-08.

## Intent [decided]
Sumi ships a default text editor in every image. It is simple and easy to use, like nano, and well short of Vim, but it has syntax highlighting. It matters most once TCC is Sumi's default C compiler (after phase 7.5): writing and compiling C inside Sumi needs an editor at the console.

- Goals: ships in the default image; nano-level simplicity; syntax highlighting for at least C, Rust, shell, Markdown and config files.
- Non-goals: a Vim/Emacs-class editor; modes, plugins, split windows.
- Anti-goal: a fork we must carry ourselves. The editor should stay close enough to upstream that their fixes keep flowing in.

## Approaches
| | Approach | Trade-off |
|---|---|---|
| A | Write our own Rust editor, nano-style, with small per-language highlight tables | Fully ours and in Sumi's style; we write undo, UTF-8, search and large-file handling ourselves (a few thousand lines). Designer's first pick. |
| **B** | **Port kibi** (Rust, MIT OR Apache-2.0, about 1,000 lines, https://github.com/ilai-deutel/kibi) **as-is, with a light touch** | Working editor almost at once; highlighting already there. Its keys are kilo's, not nano's, and it has no help bar and (as far as we know) no undo. **Chosen by the owner.** |
| C | Port nano (C, on musl) | Exactly nano, highlighting via nanorc. GPLv3, so it could only be built separately like Doom; needs ncurses and much of the phase 13 POSIX layer. |

Why B: the owner found kibi "perfect really", and chose kibi's own keys over reworking it to feel like nano. Keeping it close to upstream is the point.

## What kibi is (as checked 2026-12-08)
- Licence MIT OR Apache-2.0; Rust edition 2024, minimum Rust 1.99. One dependency besides the platform crates: `unicode-width`.
- Features: UTF-8, incremental search, go to line, line numbers, status bar, an INI config file, comment toggle, run a command and paste its output.
- Keys: Ctrl+S save, Ctrl+Q quit, Ctrl+F find, Ctrl+G go to line, Ctrl+O open, Ctrl+X/C/V cut, copy, paste a line, Ctrl+R delete a line, Ctrl+D duplicate a line, Ctrl+E run a command, Ctrl+/ comment.
- Highlighting: one INI file per language (`syntax.d/<lang>.ini`: extensions, keywords, comment and string delimiters, numbers); 38 languages upstream.
- Platform layer: one small file per OS (`unix.rs`, `windows.rs`, `wasi.rs`), chosen by `cfg`. Each provides: enter/leave raw mode, window size, "window was resized", config and data folders.

## Design [decided: B, light touch; details proposal]
1. **Vendored** as `third_party/kibi`, the whole upstream tree at a pinned commit, with a `SUMI.md` like brush's (upstream, commit, how to update, the list of Sumi patches). Upstream files stay unchanged where possible. [proposal]
2. **One new platform file, `sumi.rs`**, selected by `target_os = "sumi"`, built on the console's job connection (consoles spec §12): raw mode on and off, window size, and the size-change event in place of SIGWINCH. No `libc`, no POSIX layer, no musl. [proposal]
3. **Built as an ordinary `std` program** with the pinned nightly and the `x86_64-unknown-sumi` target, like the other phase 7 tools. Ctrl+E (run a command) uses `std::process::Command`, which Sumi's `std` already has. [proposal]
4. **Syntax files in the image**: upstream's `syntax.d/` goes into the ramdisk at a system data folder that `sumi.rs` reports (for example `/share/kibi/syntax.d`); the system config folder likewise. [builder: exact paths, matching wherever Sumi puts shared data]
5. **The light touch**, nothing else: the `sumi.rs` file, its one-line `cfg` hook, and possibly a one-line key reminder in the status bar on start (`^S save  ^Q quit  ^F find`). No key changes, no help bar, no undo added by Sumi. [proposal]
6. **Name**: the command stays `kibi` (ported programs keep their names, like `git`); a menu or listing calls it "Text editor". `EDITOR` defaults to `kibi` in new sessions. [proposal]
7. **Upstreaming**: offer `sumi.rs` to kibi upstream once Sumi's target is public; until then it is a Sumi patch listed in `SUMI.md`. [proposal]

## When [decided]
Phase 7.6, together with TCC (os-design §7, item 7.6). kibi itself needs only phase 7 (consoles, `std`, spawn), not musl or TCC. Done for 7.6 when a C file can be written in kibi, compiled with TCC and run, all on Sumi.

**Done 2026-12-11:** the fude-kibi boot's last step writes a C file in kibi, compiles it with `tcc` and runs it (`hi.out: written in kibi`).

## Left to the builder
- The exact upstream commit to pin (latest master was "Add Ctrl-O to open a file", 2026-10-27, newer than release v0.3.3).
- Whether the platform file can stay within kibi's 1024-line budget (only matters if we upstream it).
- Which syntax files ship: all of upstream's, or a chosen set.
- Tests: kibi's own tests on the host; on Sumi, a boot check that `kibi` opens, edits and saves a file in `/tmp`.

## Update 2026-12-10 (owner talk; checks before the plan)
- **Syntax files [decided]:** all 52 of upstream's, in the system image at `/sys/share/kibi/syntax.d`, beside Fude's completions in `/sys/share` (phase 7.7's layout; there is no `/share`). `sumi.rs` gives `/sys/share` as kibi's system data folder and `/sys/etc` as its system config folder.
- **When [decided 2026-12-09]:** build order 7.7 → 7.8 (TCC) → 7.6, so 7.6 checks kibi against the TCC that 7.8 brought. Plan: `docs/superpowers/plans/2026-12-10-sumi-phase7_6-kibi.md` (kibi only; 7.6's fix wave is its own plan).
- **Pinned commit:** `d42f6e3` (2026-10-27).
- **Rust version:** kibi asks for 1.99; Sumi's `std` programs build with `nightly-2026-12-01` (rustc 1.102). kibi's 1.99 bump changed no code, and it also checks on 1.98.
- **The platform file needs nothing new from Sumi.** kibi reads keys with a 0.1 s read timeout (`VMIN 0`, `VTIME 1`): a lone Esc and a pending resize are both seen only when a read comes back empty. `std::os::sumi::terminal` already has what that needs (`wait` with a timeout, `Resized` events, `read_input`, raw mode, size), as crossterm's Sumi backend uses in 7.5b. One trap: the key input's end must become an error, or kibi spins.
- **Item 5 dropped:** kibi already shows its key help on start, so Sumi adds no reminder line.
- **kibi's own tests do not run here:** its `rstest` dev-dependency is not in Cargo's cache and nothing is fetched at build time, so the manifest drops `[dev-dependencies]` (as crossterm's did); boots check the port.
