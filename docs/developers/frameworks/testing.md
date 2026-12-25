---
title: Plan framework tests with Asobi
description: Inspect current workspace membership and design host, consumer and guest checks for the proposed pilot.
audience: developers
subsystem: frameworks
topic: testing
status: current
order: 50
sources:
  - frameworks/Cargo.toml
  - frameworks/ai/Cargo.toml
  - docs/superpowers/specs/2026-12-20-sumi-frameworks-design.md
  - docs/invariants.md
  - user-std/Cargo.toml
  - user-std/sumi-gfx/Cargo.toml
  - user-std/sumi-window/Cargo.toml
  - user-std/sumi-ui/Cargo.toml
  - user-std/sumi/Cargo.toml
  - user-std/sumi/src/lib.rs
verified_at: "b5f11071fffbee8df3134e4118677a569ee3cae5"
---

# Plan framework tests with Asobi

How would you catch an optional UI dependency leaking into a standalone
game? Check the resolved dependencies of a real consumer, then run that
consumer in a Sumi guest. The [Asobi pilot](asobi.md) has no crate yet.
The inventory below and the tests of the first framework, `sumi-ai`, are runnable today.

## Inspect available providers

From the repository root, use the checkout's Cargo toolchain (checked with
Cargo 1.98.1) and Python 3. This reads local metadata offline and needs no
Sumi capabilities.

```sh
cargo metadata --manifest-path user-std/Cargo.toml --offline --locked --format-version 1 --no-deps |
  python3 -c 'import json,sys
names = {"sumi", "sumi-asobi", "sumi-gfx", "sumi-window", "sumi-ui"}
print(sorted(p["name"] for p in json.load(sys.stdin)["packages"] if p["name"] in names))'
```

Expect `['sumi', 'sumi-gfx', 'sumi-ui', 'sumi-window']`. The current
`sumi` is the [internal system client](../../../user-std/sumi/src/lib.rs).
The command lists selected members of `user-std` only. The framework workspace has
a lockfile of its own and needs its own query. Its only member is `sumi-ai`:

```sh
cargo metadata --manifest-path frameworks/Cargo.toml --offline --locked --format-version 1 --no-deps |
  python3 -c 'import json,sys
print([p["name"] for p in json.load(sys.stdin)["packages"]])'
cargo test --locked --offline --manifest-path frameworks/Cargo.toml -p sumi-ai
```

Expect `['sumi-ai']` and passing tests. `sumi-ai` shows one way to test without the system: a
[stand-in](../assistant/using-sumi-ai.md#test-your-program) that programs use in their own tests.

If Cargo fails, inspect its diagnostic and check the toolchain and manifest
path before interpreting any Python error.

## Pending validation when the crate lands

Follow the [framework handoff](../../superpowers/specs/2026-12-20-sumi-frameworks-design.md).
The proposed focused host command is
`cargo test --manifest-path frameworks/Cargo.toml -p sumi-asobi`.
It cannot run here yet. Add automated cases at every maturity level.

1. **Host.** Create two independent scenes sharing one application asset.
   Advance an animated entity in the first scene by one fixed tick. Check
   the changed frame in memory and unchanged pixels in the second scene.
   Destroy the first scene and draw the second again. Check that the asset
   remains usable. Keep the entity storage library private.
2. **Consumer.** Resolve the framework workspace independently and build
   a consuming `user-std` application. Inspect both locks and resolved
   graphs for drift, duplicate shared types and accidental root workspace
   membership. Compile the public examples and rustdoc examples. Build
   standalone in isolation and check that its active dependency graph
   excludes `sumi-ui`. A lockfile alone can include optional packages.
   Separately enable embedding and build the proposed `AsobiView` example.
3. **Target.** Check new dependencies and both configurations on each
   affected Sumi architecture using the pinned toolchain, standard library
   overlay and runner. A host test cannot validate OS integration.

## Pending guest checks

Use disposable guests and isolated test accounts. Supply only the application's
documented window and input authority for standalone play. Send one movement
event and verify the corresponding sprite moves in the presented frame.
Repeat inside the embedded view and check that drawing stays inside its
bounds.

Withhold optional user storage access. Request a test asset from that
storage and expect a typed recoverable error. Continue playing with bundled
assets. A panic, silent access or stopped game fails the case. Compare
with a run explicitly authorized for the test asset. See
[handle rights H1 and H2](../../invariants.md#1-handles-and-rights).

Record revision, commands, target, toolchain, configurations, grants,
observations, skips and risks. Link the actual crate guides, examples,
rustdoc and test sources here once available. Keep SDK packaging and
completion of the flagship game independent of these checks.
