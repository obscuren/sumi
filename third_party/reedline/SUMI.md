# reedline in Sumi

This is a vendored copy of reedline 0.53.0, the line editor Fude (Sumi's shell) edits with
(`fude/src/editor`). Sumi's own code lives in `fude/`, not here. Licence: MIT, see `LICENSE`
(kept as upstream).

- Upstream: https://github.com/nushell/reedline
- Release: 0.53.0, upstream commit `14be1e0f597b359426b5a5b5ee0b148c701fb38a`
  (`.cargo_vcs_info.json`).
- Vendored: 2026-12-10, from Cargo's cache on the build machine
  (`~/.cargo/registry/src/index.crates.io-*/reedline-0.53.0`), every file but Cargo's own
  `.cargo-ok` marker, **byte for byte**: commit `d994acf`. The repository's `.gitattributes`
  marks this tree `-text`, so git keeps upstream's line endings whatever `core.autocrlf`
  says. `Cargo.lock` is upstream's and unused (Fude's lock decides).
- Fude uses it through `[patch.crates-io]` in `fude/Cargo.toml`, on the Mac and on Sumi. Its
  terminal layer is crossterm, vendored beside it with a Sumi backend
  (`third_party/crossterm/SUMI.md`).

## The check (invariant T7)

    git diff d994acf -- third_party/reedline

shows every change Sumi made to upstream's release, and nothing else. Each is listed below;
a change that is not listed here is a mistake.

## Sumi's changes

1. **`Cargo.toml`: no `[dev-dependencies]`.** They are not in Cargo's cache and nothing may be
   fetched; Cargo resolves a path crate's dev-dependencies even when only its library is
   built. So reedline's own tests and examples cannot be built here (their files stay, as
   upstream's). Fude's tests and the `fude-editor` boot are what checks this tree.
2. **`Cargo.toml`: `[lints.rust]`**: `unexpected_cfgs` knows `target_os = "sumi"`.
3. **`src/lib.rs`**: `feature(sumi_ext)` on Sumi (`std::os::sumi` is unstable).
4. **`src/terminal_extensions/tty_mode.rs`**: a `TtyModeGuard` for Sumi. Upstream has one for
   Unix (termios) and one for Windows, and none for anything else, so the crate would not
   build. Sumi's saves the console job's modes (`std::os::sumi::terminal::current()`,
   `GET_MODES`) and sets them again when dropped; `None` without a terminal. reedline holds it
   around the external buffer editor only.

Nothing else: reedline's reads, painting and key handling are upstream's, over crossterm.

## Updating

Copy the new release from Cargo's cache over this tree in one commit (byte for byte, as
above), then apply the changes above again in a second one, and put the new vendor commit's
hash in this file and in invariant T7 (`docs/invariants.md`).
