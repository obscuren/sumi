# smoltcp in Sumi

This is a vendored copy of smoltcp 0.14.0, the TCP/IP stack that `netd` runs (phase 11,
milestone 2: `user-std/netd`). Sumi's own network code lives in `user-std/netd` and
`crates/sumi-net`, not here. Licence: 0BSD, see `LICENSE-0BSD.txt` (kept as upstream).

- Upstream: https://github.com/smoltcp-rs/smoltcp
- Release: 0.14.0, upstream commit `cbfe05f835cfc75bf781addc1c0eb2e1a0df1ea3`
  (`.cargo_vcs_info.json`).
- Vendored: 2026-12-20, from the crate as published on crates.io (sha256
  `b6f8b28ad56c6e35524a37dd492af5d1a47e31e1a4d175cd12f89c075f01980f`, the index's checksum;
  the pin is recorded on the build machine in `.superpowers/fetched/PINS.md`), every file,
  **byte for byte**, in a commit of its own. The folder in it is git's tree
  `211b540317f270c0641b6de15536a148c4573d2b`: made of the content, so a rebase keeps it. The
  crate's own `.gitignore` hides its `Cargo.lock`,
  which was added anyway; it is upstream's and unused (`user-std/Cargo.lock` decides). No file
  ends its lines with CR LF; `.gitattributes` marks the tree `-text` all the same, so git
  keeps every byte whatever `core.autocrlf` says.

## The check (invariant T10)

    git diff 211b540317f270c0641b6de15536a148c4573d2b HEAD:third_party/smoltcp

shows every change Sumi made to upstream's release, and nothing else: today only this file.
Each change is listed below; a change that is not listed here is a mistake.

## How Sumi builds it

`netd` takes it as a path dependency, `no_std` with `alloc`:

    smoltcp = { path = "../../third_party/smoltcp", default-features = false, features = [
        "alloc", "medium-ethernet", "proto-ipv4", "proto-dhcpv4",
        "socket-tcp", "socket-udp", "socket-icmp", "socket-dhcpv4",
        "auto-icmp-echo-reply",
    ] }

`auto-icmp-echo-reply` (milestone 4, ruling R3) makes smoltcp answer echo requests. It is a
compile-time feature with no runtime switch, so `netd` drops the requests it must not answer
before smoltcp sees them; nothing in this directory changes.

IPv4 only (spec §5.1): no `proto-ipv6`, no `medium-ip`, no `socket-raw`, no `socket-dns`
(names are `dnsd`'s, milestone 3), no logging features.

Its build script (`build.rs`) reads `SMOLTCP_*` environment variables to size a few fixed
tables (`gen_config.py` made the list); `netd` sets none, so upstream's defaults apply.

Its registry dependencies come through Cargo, as `user-std`'s other crates.io dependencies
do: `managed 0.8.0`, `heapless 0.9.4` (and through it `hash32 0.3.1` and
`stable_deref_trait 1.2.1`), `bitflags 1`, `byteorder 1`, `cfg-if 1`. `user-std/Cargo.lock`
pins them since `netd` depends on smoltcp (milestone 2 Task 6).

Cargo locks optional dependencies too, so the lockfile also pins smoltcp's optional `defmt
1.2.0` and what it would pull in: `defmt-macros 1.2.0`, `defmt-parser 1.1.0`, `thiserror` and
`thiserror-impl 2.0.21` (`syn`, `quote` and `proc-macro2` were pinned already for
`serde_derive`). No build compiles them: `netd` enables no feature that needs `defmt`.

## Sumi's changes

None.

## Updating

Copy the new release over this tree in one commit (byte for byte, as above), then apply the
changes above again in a second one. Put the id of the new release's tree in this file and in
invariant T10 (`docs/invariants.md`): `git rev-parse COMMIT:third_party/smoltcp`, where COMMIT is
the first of the two.
