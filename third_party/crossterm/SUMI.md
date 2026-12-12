# crossterm in Sumi

This is a vendored copy of crossterm 0.29.0, the terminal library under reedline, Fude's line
editor (`fude/src/editor`). Sumi's own code lives in `fude/`, not here; what is here is
crossterm's Sumi backend. Licence: MIT, see `LICENSE` (kept as upstream).

- Upstream: https://github.com/crossterm-rs/crossterm
- Release: 0.29.0, upstream commit `36d95b26a26e64b0f8c12edfe11f410a6d56a812`
  (`.cargo_vcs_info.json`).
- Vendored: 2026-12-10, from Cargo's cache on the build machine
  (`~/.cargo/registry/src/index.crates.io-*/crossterm-0.29.0`), every file but Cargo's own
  `.cargo-ok` marker, **byte for byte**: commit `eabf7b1`. Upstream's files end their lines
  with CR LF; the repository's `.gitattributes` marks this tree `-text` so git keeps them
  whatever `core.autocrlf` says. `Cargo.lock` is upstream's and unused (Fude's lock decides).
- Fude uses it through `[patch.crates-io]` in `fude/Cargo.toml`, on the Mac and on Sumi.

## The check (invariant T7)

    git diff eabf7b1 -- third_party/crossterm

shows every change Sumi made to upstream's release, and nothing else. Each is listed below;
a change that is not listed here is a mistake.

## Sumi's changes

All but the manifest's are behind `target_os = "sumi"` (or widen a `cfg(unix)` to
`cfg(any(unix, target_os = "sumi"))`): the Mac builds what upstream built.

1. **`Cargo.toml`: no `[dev-dependencies]`.** They are not in Cargo's cache and nothing may be
   fetched; Cargo resolves a path crate's dev-dependencies even when only its library is
   built. So crossterm's own tests and examples cannot be built here (the examples' files
   stay, as upstream's). Fude's tests and the `fude-editor` boot are what checks this tree.
2. **`Cargo.toml`: `[lints.rust]`.** `unexpected_cfgs` knows `target_os = "sumi"`;
   `unused_parens` is allowed, for upstream's own warning in `src/terminal/sys/unix.rs`, which
   Cargo hides for a registry crate and shows for a path one.
3. **`src/lib.rs`**: `feature(sumi_ext)` on Sumi (`std::os::sumi` is unstable), and a
   `compile_error!` if the `event-stream` feature is asked for on Sumi (it needs mio).
4. **The terminal: `src/terminal/sys/sumi.rs`** (new), used by `src/terminal/sys.rs` and
   `src/terminal.rs`. The terminal is the program's console job,
   `std::os::sumi::terminal::current()`:
   - `enable_raw_mode` saves the job's modes (`GET_MODES`) and sets `Modes::RAW` (every key a
     byte, nothing echoed, Ctrl+C the byte 0x03, no CR LF mapping, as crossterm's callers
     expect of a raw terminal); `disable_raw_mode` sets the saved ones again;
     `is_raw_mode_enabled` is whether modes are saved. The console keeps modes per connection
     and restores them when the connection closes, so a program killed in raw mode leaves
     the terminal as it found it.
   - `size` is `GET_SIZE`'s columns and rows; `window_size` adds the pixels.
   - `supports_keyboard_enhancement` is `Ok(false)`: the console has no kitty protocol.
   - Without a terminal every call is an error (`NotConnected`).
5. **Events: `src/event/source/sumi.rs`** (new), declared in `src/event/source.rs` (the
   module, beside upstream's `unix` and `windows`) and used by `src/event/read.rs` (the
   reader's source on Sumi). It waits on the
   terminal (`Terminal::wait`: key input, an event, or the timeout), reads the job's key input
   (`read_input`) and parses it with upstream's own Unix parser
   (`src/event/sys/unix/parse.rs`, built for Sumi too: `src/event/sys.rs`); a `Resized` event
   of the console becomes `Event::Resize`. The key input's end (the console closed it: a
   hang-up) is an `UnexpectedEof` error, which Fude reads as the end of the input. There is no
   waker (`src/event/sys/unix.rs` keeps it for `cfg(unix)` with `event-stream`).
6. **`src/event.rs`, `src/event/filter.rs`, `src/cursor/sys.rs`**: what was `cfg(unix)` and is
   the parser's or the cursor query's is built for Sumi too (`InternalEvent`'s
   `CursorPosition`, `KeyboardEnhancementFlags` and `PrimaryDeviceAttributes`, their arms, the
   `CursorPositionFilter`; `cursor::position`, which writes `ESC [ 6 n` and reads the
   console's answer from the job's key input). The keyboard-enhancement and device-attribute
   filters stay Unix's: nothing asks for them on Sumi.
7. **`src/tty.rs`**: `IsTty` on Sumi is `std::io::IsTerminal`.
8. **`src/cursor/sys/unix.rs`, `read_position_raw`**: on Sumi an error of the poll is
   returned (all but `Interrupted`). Upstream drops every error there and polls again, which
   on Unix ends at the 2 s timeout; on Sumi the key input's end is an error that comes again
   at once (change 5), so the loop never ended: reedline asks for the cursor's position at
   the start of every read, and a shell whose key input had ended (Ctrl+D at its job's empty
   cooked line, before the editor set its modes) spun there for ever instead of ending
   (phase 7.5b Task 7 review I-2). With the error returned, reedline goes on without a
   position, its event loop gets the same error from its first poll and returns it, and Fude
   ends as on Ctrl+D. Checked by the `fude-nested` boot (`sessiontest eof-fude`; the `fude-editor` boot's until Sumi phase 7.6 Task 8).

   What is typed before that Ctrl+D is dropped, not run (phase 7.5b Task 7 re-review n-2;
   the task's report said the opposite). The cursor query's poll takes the keys typed ahead
   and sets them aside (`skipped_events`: they are not the cursor's answer), then meets the
   input's end, and `src/event/read.rs` puts the set-aside events back only when a poll
   returns without an error. So the shell ends with those lines unread. This can happen only
   before the editor's first prompt: the keys must be typed, and the Ctrl+D with them, while
   the job's line is still cooked. Once the editor has set its modes a Ctrl+D is a key it
   reads in order, after what was typed before it. Left as upstream's (the final review of
   phase 7.5b: no code for a case that narrow); brush's own editor ran such lines.

`parking_lot` (crossterm's locks) has no parker for Sumi and falls back to its spinning one:
only Fude's editor thread takes crossterm's locks, so nothing ever spins on a held lock.

## What does not work on Sumi

- `event-stream` (async events), mouse capture, focus events, the kitty keyboard protocol:
  not built or not answered by the console.
- `/dev/tty`: there is none; the terminal is the program's console job only.

## Updating

Copy the new release from Cargo's cache over this tree in one commit (byte for byte, as
above), then apply the changes above again in a second one, and put the new vendor commit's
hash in this file and in invariant T7 (`docs/invariants.md`).
