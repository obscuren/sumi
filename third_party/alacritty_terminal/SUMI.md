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
| With patch 12 (3 new tests), default features | 80 | 0 | 1 | 81 |
| With patch 12, `--features serde` | 81 | not rerun | 1 | 82 |
| With patch 14 (2 new tests), default features | 82 | 0 | 1 | 83 |
| With patch 14, `--features serde` | 83 | not rerun | 1 | 84 |
| With patch 15 (2 new tests), default features | 84 | 0 | 1 | 85 |
| With patch 15, `--features serde` | 85 | not rerun | 1 | 86 |

The 45 reference tests were run on the trimmed crate before `tests/` was dropped from the
commit. The tree as vendored ran 78 tests by default (77 unit + 1 doc) and 79 with
`--features serde` (one more unit test needs it); with patch 12, 81 and 82;
with patch 14, 83 and 84; with patch 15, 85 and 86.

### Upstream's reference tests

To rerun them: copy `alacritty_terminal/tests/` from upstream at
`94e7c8874e526b1e67b349d9ba30ddf81669119e` into this directory, run

    cargo +1.98 test --offline --features serde --target-dir ../../target/alacritty_terminal

(expect 124 passed), then delete `tests/` again. Do this after every update from upstream.

Source size, `du -sk src`: 428 KiB before, 260 KiB after (39% less; the spec expected about
40%). Rust lines under `src/`: 11 739 before, 7 464 after.

`cargo +1.98 tree --offline` shows `base64`, `bitflags`, `log`, `parking_lot`, `unicode-width`
and `vte` (`third_party/vte`, patch 16; it brings `arrayvec`, `cursor-icon`, `memchr`), and for
tests `serde_json`.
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
vendor alacritty_terminal 0.26.0 at the pin"; patches 3 to 10 are commit "feat: vendor
alacritty_terminal, trimmed" (patch 9 says what was never vendored); patch 11 is a later
commit of 7c's Task 3; patches 12 and 13 are 7c's final fix wave; patches 14 to 16 are of
December 2026, for the selection in Suzuri, for the view of older lines and for letters that were
lost.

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
   `--features serde` once `tests/` is copied back. A comment above `default = []` says so.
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
   the `OnResize` trait (both for the removed event loop and pty), and their imports (and,
   in the final fix wave, the blank line `ChildExit` left at the end of `enum Event`).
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
12. What a program's output can make the terminal hold, bounded (7c's final fix wave; the
    final review's Important 1: a cell's extra storage escaped `consoled`'s history budget,
    and printing a mark, an underline colour or a hyperlink on every cell aborted a
    console). `consoled` also holds its heap to the budget by measurement
    (`user-std/consoled/src/history.rs`); these make that bound reachable and the costs small:
    - `src/term/cell.rs`: `MAX_ZEROWIDTH` = 2; `push_zerowidth` drops a cell's marks past it
      (as many terminals do). Before, one cell kept every mark printed on it.
    - `src/term/mod.rs`: `set_hyperlink` stores nothing (OSC 8 is parsed and ignored), and
      `Attr::UnderlineColor` stores nothing (SGR 58 likewise). Sumi's renderer draws neither
      (`sumi-term` reads a cell's character, colours and flags only), and each cost a heap
      allocation per cell. **Revisit when the renderer draws hyperlinks or underline colours.**
    - `src/term/mod.rs`: `TITLE_STACK_MAX_DEPTH` is 8, not 4096 (Sumi draws no title; each
      entry may hold a 1024-byte title). `KEYBOARD_MODE_STACK_MAX_DEPTH` keeps upstream's 4096
      as a value of its own (it was defined as the title stack's), and `push_keyboard_mode`
      removes its oldest entry from the keyboard mode stack: upstream removed it from the title
      stack, which would panic on an empty title stack. Dormant: Sumi leaves the kitty keyboard
      protocol off (`Config::kitty_keyboard`).
    - `src/grid/mod.rs` `update_history`: a smaller history frees the lines it drops at once
      (`Storage::truncate`); upstream kept up to 1 000 of them as spare rows, with their cells'
      extra storage, so giving up history freed nothing.
    - `src/grid/storage.rs`: `MAX_CACHE_SIZE`, the rows the grid adds at once as history
      grows, is 64, not 1 000: at 1 000 a console's heap jumped by about 6 MiB in one step at
      1920 pixels wide, past its budget before it could give up history.
    - Tests: `window_title` checks the new depth through the constant; new
      `sumi_zerowidth_capped`, `sumi_no_hyperlink_or_underline_colour` and
      `sumi_title_stack_shallow` (each failed before the patch). The grid changes are checked
      by `consoled`'s `tests/floods.rs`: without the truncate the history falls to none and the
      heap still passes its limit.
    - Upstream's reference tests (not vendored) were not rerun for this patch: no clone of
      upstream was on the host. Those whose recorded grids hold underline colours or
      hyperlinks are expected to differ now; check them at the next update.
13. `Cargo.toml`: `readme = "../README.md"` removed. It named upstream's repository README,
    which is not vendored, so it pointed at nothing.
14. The selection stays with its text (Suzuri: output must not throw away what a person has
    selected). `sumi-term` uses `Term::selection` only as a place that moves with its lines, and
    Suzuri compares the text there with the text that was selected (D7s in `docs/invariants.md`).
    **Nothing here ends a selection for every change of a selected cell**, and upstream did not do
    that either: it does nothing when a character is written over one.
    - `src/term/mod.rs` `clear_line`, and `clear_screen` for `Above` and `Below`: they no longer end
      a selection. Upstream ended it for any part of the same line, also beside what is erased.
    - `src/term/mod.rs` `scroll_down_relative`: a selection that has no line in the region is not
      moved. `Selection::rotate` takes the history for a part of a region that begins at the
      top. That is right for a scroll up, but the history does not move down.
    - `src/term/mod.rs` `clear_screen` for `All`: a selection that is only in the history moves up
      with the lines that go there. Upstream ended every selection. `Grid::clear_viewport`
      (`src/grid/mod.rs`) gives the number of these lines for it.
    - Tests: `sumi_selection_in_history_keeps_its_text` and
      `sumi_selection_stays_beside_what_is_cleared`. Upstream's reference tests were not
      rerun for this patch.
15. The view of older lines never leaves the history. Upstream moved the view (`display_offset`)
    up with every scroll up, but the history grows only if the region that scrolls begins at the
    first row. A program that scrolled lower rows while somebody looked at older lines moved the view
    beyond the oldest line. The rows it then showed were wrong, and soon the read of a visible row
    was out of bounds: any program could end Suzuri or a console in that way.
    - `src/grid/mod.rs` `scroll_up`: the view moves only if `region.start == 0`. All else that
      changes the history or the view keeps the one within the other.
    - Tests: `sumi_view_stays_in_the_history` (it panicked before the patch) and
      `sumi_view_follows_its_lines`. `consoled`'s `tests/scrolled.rs` and `suzuri`'s
      `src/tests/scrolled.rs` read the view after any output. Upstream's reference tests were
      not rerun for this patch; none of them can depend on a view that has left the history.
16. `Cargo.toml`: `vte` is the copy in `third_party/vte`, not the registry's, for one fix of upstream's
    that is not released: vte 0.15.0 lost a character near a letter that was cut between two pieces of
    output (`third_party/vte/SUMI.md`). Go back to the registry with the first release that has the
    fix. Tests: `user-std/sumi-term/tests/split.rs` and `user-std/consoled/tests/split.rs`.

## What stays

Terminal state and every escape sequence (`vte::ansi`), the grid with scrollback and reflow,
selection, synchronised output (DEC 2026, in `vte`), bracketed paste, the alternate screen,
mouse modes, the kitty keyboard protocol's state, damage tracking. Hyperlinks and underline
colours are parsed but not stored (patch 12).

## What Sumi must not use

Faults of upstream that no patch here changes, as Sumi's code does not reach them. Look at them
again before a program uses this crate without `sumi-term`, and after an update.

- **Fewer than 2 columns.** A resize to one column goes on for ever and takes memory without bound
  if there is a wide character: `shrink_columns` (`src/grid/resize.rs`) moves it to the next row
  again and again. In a terminal made with one column, printing a wide character panics.
  `sumi-term` makes every terminal at least `MIN_COLS` = 2 wide, new or resized (tests
  `a_new_screen_has_room_for_a_wide_character`, `resize_keeps_the_text_and_clamps`).
- **`Term::renderable_content`.** With the cursor in column 0 on the second half of a wide
  character (the first half can be deleted) `RenderableCursor::new` subtracts 1 from column 0: a panic
  with overflow checks, else a column far outside the row. `sumi-term` reads the grid itself, and its
  `cursor` looks at the column first. Only the test of patch 15 uses `renderable_content`.
- **`Term::selection_to_string`.** `line_to_string` subtracts 1 from column 0 in the same way if the
  selection begins on such a half. If the selection ends on the free last column before a wide character
  that is in the next row, it reads the row above instead of the one below: a wrong letter, and in
  the oldest line a row outside the history, which panics with debug assertions. `sumi-term` has
  `Terminal::selected_text` instead. Only the crate's own tests use `selection_to_string`.
