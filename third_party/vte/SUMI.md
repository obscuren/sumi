# vte in Sumi

This is a vendored copy of vte 0.15.0, the parser of terminal output (UTF-8 and escape
sequences) under `alacritty_terminal`, and so under every console and Suzuri. It is here for one
patch, which upstream has made but not released. Sumi's own code lives in `user-std/sumi-term/`,
not here. Licence: Apache-2.0 or MIT, see `LICENSE-APACHE` and `LICENSE-MIT` (kept as upstream).

- Upstream: https://github.com/alacritty/vte
- Release: 0.15.0, upstream commit `3b3da71c34cc1256c7e20981cf03f8eb95e08ffc`
  (`.cargo_vcs_info.json`). It is the newest release (looked up on 2026-12-25).
- Vendored: 2026-12-25, from the crate as published on crates.io (sha256
  `a5924018406ce0063cd67f8e008104968b74b563ee1b85dde3ed1f7cb87d3dbd`, the index's checksum),
  every file (17), **byte for byte**, in a commit of its own. The folder in it is git's tree
  `a39a0581fb1e4f52ba8b926ffe17de382fc05db6`: made of the content, so a rebase keeps it. The
  crate's own `.gitignore` hides its `Cargo.lock`, which was added anyway; it is upstream's and
  unused. `.gitattributes` marks the tree `-text`, so git keeps every byte whatever
  `core.autocrlf` says.

## The check (invariant T12)

    git diff a39a0581fb1e4f52ba8b926ffe17de382fc05db6 HEAD:third_party/vte

shows every change Sumi made to upstream's release, and nothing else: today the patch below and
this file. A change that is not listed here is a mistake.

## Sumi patches

1. `src/lib.rs`, `advance_partial_utf8`: upstream's own fix, commit
   `80d98771184e0c159f47cd899e4ba15896d3bbd0` ("Fix partial utf8 parsing", 2026-11-28), with its
   three tests (`partial_utf8_split`, `partial_utf8_c1_split`, `partial_utf8_c1_sandwich`). Only
   its line in `CHANGELOG.md` is left out. Two faults, both only where output is cut inside a
   letter:
   - **A character was lost.** The parser keeps the bytes of the cut letter and adds the next ones
     until it has four. It prints the first letter in them and says how many of the new bytes are
     done. If the four ended inside another letter, it counted all whole characters before that
     one, not only the first. So after a letter of two bytes, cut in the middle, one ASCII
     character was lost if a letter that is not ASCII followed: `é|aé` gave `éé`. A line feed or an
     ESC in that place was lost too. `consoled` cuts output every 4096 bytes (`FEED_CHUNK`), so
     long texts in French, Greek or Russian met it.
   - **A control character was printed.** U+0080 to U+009F went to `print`, not to `execute` as in
     output that is not cut. Neither shows anything in Sumi, but a repeat (`CSI b`) right after a
     printed one repeated nothing.

## How Sumi builds it

`alacritty_terminal` takes it as a path dependency (its patch 16), without `std` (its patch 11):

    vte = { path = "../vte", version = "0.15.0", default-features = false, features = ["ansi"] }

so `user-std` and that crate's own workspace both get it, and neither can take the registry's.
Its dependencies come through Cargo and are pinned by the lock files of those two: `arrayvec`,
`bitflags`, `cursor-icon`, `log`, `memchr`.

Fude has another vte, 0.14.1 from the registry, through reedline's `strip-ansi-escapes`. It has
the first fault too, but does not meet it: each text is given to a new parser in one piece.

## Testing

    cargo +1.98 test --offline --locked --manifest-path third_party/alacritty_terminal/Cargo.toml \
        --target-dir target/alacritty_terminal -p vte

59 unit tests and 1 doc test (56 and 1 without the patch). `user-std/sumi-term/tests/split.rs`
cuts short rows of letters, control sequences and invalid bytes at every place;
`user-std/consoled/tests/split.rs` prints long texts through `consoled`'s own cuts.

## Updating

**The next release makes this copy unnecessary**, if it has the commit above. Then delete this
folder, take vte from the registry again in `third_party/alacritty_terminal/Cargo.toml`, and
remove invariant T12 and the line in `.gitattributes`. The two tests in `user-std` stay. Read
upstream's `CHANGELOG.md` first: a release brings its other changes too.

If a copy is still needed, copy the new release over this tree in one commit (byte for byte, as
above), then apply the patch again in a second one. Put the id of the new release's tree in this
file and in invariant T12 (`docs/invariants.md`): `git rev-parse COMMIT:third_party/vte`, where
COMMIT is the first of the two.
