# brush in Sumi

This is a vendored copy of brush, the Rust shell Fude (Sumi's shell) is built on.
Sumi's own code lives in `fude/`, not here. Licence: MIT, see `LICENSE` (kept as upstream).

- Upstream: https://github.com/reubeno/brush
- Pinned commit: `cb5e642d007c4a05faeb7e3b7c64ce9ec39e0ade` (2026-12-04, "fix(read): preserve control bytes from redirected input (#1793)"; workspace release 0.5.0, brush-core 0.6.0)
- Vendored: 2026-12-07, the whole upstream tree except `.git` (about 7 MB).

## Building and testing

brush is its own Cargo workspace, separate from the kernel workspace. Upstream's
`rust-toolchain.toml` pins Rust 1.100.1; Sumi builds it with the repository's
toolchain (1.98) instead, so pass it explicitly:

    cd third_party/brush
    cargo +1.98 test --workspace

The upstream file is kept unchanged so updates stay clean; a plain `cargo` here
would make rustup fetch 1.100.1.

## Updating from upstream

    git clone https://github.com/reubeno/brush /tmp/brush-up
    git -C /tmp/brush-up checkout <new-commit>
    rsync -a --delete --exclude .git --exclude SUMI.md /tmp/brush-up/ third_party/brush/

Then re-apply the patches below (check each still applies), update the pinned
commit above, run brush's tests and `cargo test` in `fude/`, and commit the update
on its own, separate from Sumi patches.

## Sumi patches

Every change to files here is listed, newest last, with the commit that made it.

- `d2ff784` brush-interactive `highlighting.rs`: after a separator (`|`, `&&`, `;`, …) or a keyword that starts a command list (`then`, `do`, …), the next word is classified as a command again. Upstream classified only the first command word of the whole line, so in `a | nosuchcmd` the second command wasn't checked (Fude colours unknown commands red). Adds a test. Candidate for upstreaming.
