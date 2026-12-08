# alacritty_terminal in Sumi

This is a vendored, trimmed copy of `alacritty_terminal`, the terminal emulator library of
the Alacritty terminal, which `sumi-term` (Sumi's console terminal) is built on. Sumi's own
code lives in `user-std/sumi-term/`, not here. Licence: Apache-2.0, `LICENSE-APACHE` is kept
as upstream (the repository's `LICENSE-APACHE` is the same file; the crate's manifest says
`Apache-2.0` only, so the repository's `LICENSE-MIT` is not part of this crate and not
copied). Upstream has no NOTICE file. Invariant T4 (`docs/invariants.md`).

- Upstream: https://github.com/alacritty/alacritty (the crate is `alacritty_terminal/` in it)
- Pinned commit: `94e7c8874e526b1e67b349d9ba30ddf81669119e`, tag `alacritty_terminal_v0.26.0`
  (tagged 2026-04-06), crate version 0.26.0.
- Vendored: 2026-12-08, the crate's directory (`src/`, `Cargo.toml`, `CHANGELOG.md`, `LICENSE-APACHE`) and
  nothing else of the repository. `tests/` is not vendored: it is 46 MB (the recorded
  sessions' `grid.json` files; two of them are 18.8 MB and 9.5 MB), too much to keep in git
  history for tests that only check our trim. See "Upstream's reference tests".
- The pin is the newest real release tag. A stray tag `alacritty_terminal_v9.4.5` sits on a
  2020 commit and sorts highest by version; it is not a release and is not used.

## Building and testing

The crate is its own Cargo workspace (patch 1), separate from the kernel workspace, and is
built with the repository's toolchain (1.98). Cargo's target directory goes to the
repository's ignored `target/`, so no `target/` appears in the tree:

    cd third_party/alacritty_terminal
    cargo +1.98 test --offline --target-dir ../../target/alacritty_terminal
    cargo +1.98 test --offline --features serde --target-dir ../../target/alacritty_terminal

With the vendored tree alone the second command adds one unit test; it matters only with upstream's `tests/` copied back (see below).
`Cargo.lock` is committed so both resolve offline from the local cache, the same every time.
`cargo +1.98 clippy --offline --all-targets --features serde …` is clean.

Results:

| | unit | `tests/ref.rs` (not vendored) | doc | total |
|---|---|---|---|---|
| Baseline, untrimmed at the pin (`serde` was a default feature) | 132 | 45 | 1 | 178 |
| Trimmed, `--features serde` | 78 | 45 | 1 | 124 |
| Trimmed, default features | 77 | 0 (needs `serde`) | 1 | 78 |

The 45 reference tests were run on the trimmed crate before `tests/` was dropped from the
commit. The tree as vendored runs 78 tests by default (77 unit + 1 doc) and 79 with
`--features serde` (one more unit test needs it).

### Upstream's reference tests

To rerun them: copy `alacritty_terminal/tests/` from upstream at
`94e7c8874e526b1e67b349d9ba30ddf81669119e` into this directory, run

    cargo +1.98 test --offline --features serde --target-dir ../../target/alacritty_terminal

(expect 124 passed), then delete `tests/` again. Do this after every update from upstream.

Source size, `du -sk src`: 428 KiB before, 260 KiB after (39% less; the spec expected about
40%). Rust lines under `src/`: 11 739 before, 7 464 after.

`cargo +1.98 tree --offline` shows `base64`, `bitflags`, `log`, `parking_lot`, `unicode-width`
and `vte` (which brings `arrayvec`, `cursor-icon`, `memchr`), and for tests `serde_json`.
None of `regex-automata`, `polling`, `rustix`, `rustix-openpty`, `signal-hook`, `home`,
`windows-sys`, `miow`, `piper` is there. `libc` and `smallvec` remain only as `parking_lot_core`'s
own dependencies (this crate no longer names them). `serde` appears only with `--features serde`.

## Updating from upstream

    git clone https://github.com/alacritty/alacritty /tmp/alacritty-up
    git -C /tmp/alacritty-up checkout <new-release-commit>

Copy that clone's `alacritty_terminal/` over this directory (keep `SUMI.md`), then re-apply
the patches below (check each still applies and each removed file is still unused), update
the pinned commit above, and run both test commands. Do it as its own commit. Pin the commit
of the newest `alacritty_terminal_v*` release tag, checking it is a real release and not a
stray tag.

## Sumi patches

Every change to files here is listed with its reason. Patches 1 and 2 are commit "chore:
vendor alacritty_terminal 0.26.0 at the pin"; patches 3 to 9 are commit "feat: vendor
alacritty_terminal, trimmed".

1. `Cargo.toml`: an empty `[workspace]` table at the end. Without it cargo refuses to build a
   package under the root workspace that is not a member. Also adds `Cargo.lock`.
2. `Cargo.toml`: `edition.workspace = true` and `rust-version.workspace = true` become
   `edition = "2024"` and `rust-version = "1.85.0"`, the values of upstream's root manifest
   (the root is not vendored).
3. Removed files (spec §10.2: Sumi has no pty and no vi mode, and does its own I/O):
   `src/tty/` (the unix and windows ptys), `src/event_loop.rs` (the pty read/write thread),
   `src/vi_mode.rs` (vi cursor motions), `src/thread.rs` (`spawn_named`, used only by those
   two). The matching `pub mod` lines in `src/lib.rs` go too. `src/sync.rs` (`FairMutex`) is
   kept: nothing in Sumi needs it, but it is the crate's only user of `parking_lot` and costs
   nothing, and the spec keeps `parking_lot`.
4. `Cargo.toml` dependencies: removed `regex-automata`, `polling`, `rustix`, `rustix-openpty`,
   `signal-hook`, `libc`, `home`, and the windows-only `windows-sys`, `miow`, `piper`.
   `serde` stays an optional feature but is no longer in `default` (ruling H14): no Sumi
   build turns it on; it exists so upstream's reference tests keep running with
   `--features serde` once `tests/` is copied back.
5. `src/term/search.rs`: upstream's file is the regex search over the grid (`RegexSearch`,
   `search_next`, `regex_search_*`, `RegexIter`, and their tests). All of that is removed. Kept:
   `bracket_search`, `semantic_search_left/right`, `inline_search_left/right`,
   `line_search_left/right` and the tests `newline_breaking_semantic` and
   `fullwidth_semantic`, because `selection.rs` (double-click, triple-click and bracket
   selection) calls them. The file's top and imports are rewritten; the bodies are verbatim.
6. `src/term/mod.rs`, vi mode removed: `use crate::vi_mode`, `Term::vi_mode_cursor`,
   `Config::vi_mode_cursor_style`, `TermMode::VI`, `Term::toggle_vi_mode`, `vi_motion`,
   `vi_goto_point`, `vi_mode_recompute_selection`, and every place that moved or clamped the
   vi cursor (`scroll_display`, `resize`, `scroll_down_relative`, `scroll_up_relative`,
   `clear_screen`, `reset_state`). `cursor_style()` and `RenderableCursor::new` no longer
   look at vi mode; `reset_state` sets the mode to its default (it kept only `VI` before).
   The test-only helper `set_semantic_escape_chars`, used only by `vi_mode`'s tests, is
   removed. `resize`'s `delta` stays (it rotates the selection).
7. `src/event.rs`: removed `Event::ChildExit` (the pty child's exit), the `Notify` trait and
   the `OnResize` trait (both for the removed event loop and pty), and their imports.
   Kept: `Event::Exit`, `Event::PtyWrite`, `ColorRequest`, `TextAreaSizeRequest`,
   `ClipboardLoad`/`Store`, `Title`, `Bell`, … (the terminal's replies come through them).
8. `src/term/mod.rs` `RenderableCursor::new`: the cursor-shape `if !cond { Hidden } else {…}`
   becomes `if cond { … } else { Hidden }`, because with the vi test gone the crate's own
   `#![deny(clippy::if_not_else)]` fails the build.
9. `tests/` is not vendored (size, above); upstream's `tests/ref.rs` and its 45 recorded sessions
   are not in the tree.
10. Tests removed with the code they test: all of `vi_mode.rs`'s, all of the regex ones in
   `search.rs` (54 unit tests in all), `term::test::clearing_viewport_with_vi_mode_keeps_
   history_position`, `clearing_scrollback_sets_vi_cursor_into_viewport`,
   `vi_cursor_keep_pos_on_scrollback_buffer`; the `vi_mode_cursor` assertions in
   `scroll_display_page_up` and `scroll_display_page_down` are dropped, their
   `display_offset` assertions kept.
11. `Cargo.toml`: `vte`'s `std` feature removed (features `["ansi"]` only). With `std`, vte keeps an
    OSC string in a `Vec` without limit, and alacritty copies it into window titles, the title
    stack and OSC 8 hyperlinks: a program printing `ESC ] 0 ;` and endless bytes grew the
    console's heap without bound (7c Task 3 review). Without it the OSC buffer is a fixed
    1024 bytes (the rest of a long string is dropped, the sequence still ends normally); DCS,
    APC, SOS and PM keep nothing. Nothing in the crate named `StdSyncHandler`; `sumi-term`
    supplies the synchronised-update timer (`Processor<SyncTimer>`). Both test commands pass
    unchanged. A later commit than patches 1 to 10.

## What stays

Terminal state and every escape sequence (`vte::ansi`), the grid with scrollback and reflow,
selection, synchronised output (DEC 2026, in `vte`), bracketed paste, the alternate screen,
mouse modes, the kitty keyboard protocol's state, damage tracking, hyperlinks.
