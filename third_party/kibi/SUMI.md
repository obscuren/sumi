# kibi in Sumi

This is a vendored copy of kibi, the small text editor (about 1,000 lines of Rust, after
antirez's kilo) that Sumi ships as its default editor: `/sys/bin/kibi`, with its syntax files in
`/sys/share/kibi/syntax.d` (spec `docs/superpowers/specs/2026-12-08-sumi-editor-design.md`,
plan `docs/superpowers/plans/2026-12-10-sumi-phase7_6-kibi.md`). Licence: MIT OR Apache-2.0,
see `LICENSE-MIT`, `LICENSE-APACHE` and `COPYRIGHT` (kept as upstream).

- Upstream: https://github.com/ilai-deutel/kibi
- Commit: `d42f6e34c7d0ea717aacc64cb2f2da4171f7b2b4` (2026-10-27, "Add Ctrl-O to open a file",
  version 0.3.3), newer than the last release tag.
- Vendored: 2026-12-10, every tracked file of that commit (`git archive`), **byte for byte**:
  commit `026da6d`. Fetched into `.superpowers/fetched/kibi` with the owner's go
  (`.superpowers/fetched/PINS.md`).
- Built by `cargo xtask` with its own manifest (`--manifest-path third_party/kibi/Cargo.toml`),
  with the pinned nightly of `third_party/rust-std-sumi/NIGHTLY` for `x86_64-unknown-sumi`. kibi
  asks for Rust 1.99; that nightly is 1.102, and the Mac build below checks on 1.98.

## The check

    git diff 026da6d -- third_party/kibi

shows every change Sumi made to upstream's commit, and nothing else. Each is listed below; a
change that is not listed here is a mistake.

## Sumi's changes

All but the manifest's are behind `target_os = "sumi"`: the Mac builds what upstream built.

1. **`Cargo.toml`: no `[dev-dependencies]`** (`rstest`, `tempfile`). `rstest` is not in
   Cargo's cache and nothing may be fetched; Cargo resolves a path crate's dev-dependencies
   even for a plain build. So kibi's own tests cannot be built here; the `kibi` boot is what
   checks this tree. **`Cargo.lock`** lost their entries with them (cargo's own rewrite).
2. **`Cargo.toml`: `[lints.rust]`** gains `unexpected_cfgs` with `target_os = "sumi"` known.
3. **`Cargo.toml`: an empty `[workspace]`**, so cargo never takes kibi for a member of the
   repository's workspace (it would refuse to build it), wherever the checkout is.
4. **`src/lib.rs`**: `feature(sumi_ext)` on Sumi (`std::os::sumi` is unstable); `sumi.rs` is
   the `sys` module on Sumi, beside upstream's three; the `xdg` module is built for Sumi too,
   with `dead_code` allowed there (Sumi uses its `xdg_dirs` only, with its own folders).
5. **`src/sumi.rs`** (new): the platform file, over the program's console job
   (`std::os::sumi::terminal::current()`). The same items as `unix.rs`:
   - `TermMode` is the job's `Modes`; `enable_raw_mode` saves `modes()` and sets
     `Modes::RAW` (Ctrl+C is the byte 0x03, kibi's copy); `set_term_mode` sets them back. The
     console also puts them back when the program ends, a crash included.
   - `get_window_size` is the console's size (`size()`); a size of 0 is an error.
   - **The key reader** (`stdin()`): each read waits at most 100 ms (`wait`). Nothing by then
     is an empty read, as Unix's `VMIN 0`, `VTIME 1`: kibi tells a lone Esc from an escape
     sequence, and looks at the window size, when a read comes back empty. A `Resized` event
     sets the size-changed flag and is an empty read too (Sumi has no `SIGWINCH`;
     `register_winsize_change_signal_handler` does nothing). The key input's end (a hang-up)
     is an `UnexpectedEof` error, never an empty read, or kibi would wait for ever. The
     reader's buffer is one byte: kibi may make more than one reader, and bytes read ahead into
     one would be lost to the next; the console's key stream keeps the rest.
   - A standard input that is not the console terminal (`kibi f < x`, `ls | kibi`) is
     `NotConnected` from `stdin()`, before kibi sets any mode: kibi exits with the error.
   - Folders: config `$XDG_CONFIG_HOME/kibi` or `$HOME/.config/kibi`, then `/sys/etc/kibi`;
     data (syntax files) `$XDG_DATA_HOME/kibi` or `$HOME/.local/share/kibi`, then
     `/sys/share/kibi`.

## What does not work on Sumi

- kibi's own tests and its fuzz targets (change 1).

## Updating

Copy the new commit's tracked files over this tree in one commit (byte for byte, as above),
then apply the changes above again in a second one, and put the new vendor commit's hash in
this file and in kibi's invariant (`docs/invariants.md`).

The Mac build, which must stay warning-free:

    cargo +1.98 build --offline --ignore-rust-version \
      --manifest-path third_party/kibi/Cargo.toml --target-dir target/kibi-host
