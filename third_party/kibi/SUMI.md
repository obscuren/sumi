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

## What does not work on Sumi

- kibi's own tests and its fuzz targets (change 1).

## Updating

Copy the new commit's tracked files over this tree in one commit (byte for byte, as above),
then apply the changes above again in a second one, and put the new vendor commit's hash in
this file and in kibi's invariant (`docs/invariants.md`).

The Mac build, which must stay warning-free:

    cargo +1.98 build --offline --ignore-rust-version \
      --manifest-path third_party/kibi/Cargo.toml --target-dir target/kibi-host
