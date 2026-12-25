---
title: Add a KuraFS qualification case
description: Extend the case inventory and test completion, isolation and restart.
audience: contributing
subsystem: kurafs
topic: qualification
status: current
order: 70
verified_at: "176f97e5d36fa6fa13f7e9de0549053630f63bf9"
sources:
  - Cargo.lock
  - xtask/Cargo.toml
  - xtask/src/kura_boot.rs
  - xtask/src/main.rs
  - xtask/src/qemu.rs
  - xtask/src/runner.rs
  - crates/sumi-kurafs/examples/qualification.rs
  - crates/sumi-kurafs/examples/qualification/endurance.rs
  - crates/sumi-kurafs/examples/qualification/faults.rs
  - crates/sumi-kurafs/examples/qualification_pairs.rs
  - xtask/src/runner/qualification.rs
  - xtask/src/runner/qualification/boot.rs
  - xtask/src/runner/qualification/cases.rs
  - xtask/src/runner/qualification/journal.rs
  - xtask/src/runner/qualification/preflight.rs
  - xtask/src/runner/qualification/outputs.rs
  - xtask/src/arm_boot.rs
  - xtask/src/gpu.rs
  - xtask/src/std_toolchain.rs
  - xtask/src/timezone.rs
  - xtask/src/runner/qualification/tests.rs
  - docs/superpowers/plans/2026-12-17-sumi-kura-stage6-qualification.md
  - docs/superpowers/plans/2026-12-21-sumi-kura-stage7-qualification.md
  - docs/superpowers/plans/2026-12-21-sumi-kura-stage7-evidence.md
  - docs/superpowers/specs/2026-12-21-sumi-kura-stage7-design.md
---

# Add a KuraFS qualification case

A qualification case records one observation. The [evidence map](../../superpowers/plans/2026-12-21-sumi-kura-stage7-evidence.md)
identifies the other observations needed before a row can close. Find
the ID there and read its original acceptance criteria before adding
a filter.

## Add a focused check

1. Reproduce the failure on a synthetic fixture. Keep an independent
   record of what the client saw before an interruption. Reading the
   expected bytes back from the same disk can hide a lost commit.
2. Follow [command dispatch](../../../xtask/src/main.rs) through the
   [sequential runner](../../../xtask/src/runner/qualification.rs).
   For a host library test, copy its exact name from Cargo discovery into
   [the registry](../../../xtask/src/runner/qualification/cases.rs).
   Use a stable case name and only the IDs it exercises. An exact filter
   that no longer exists must fail even when Cargo exits successfully.
3. For a guest script, add the selector to
   [kura_boot](../../../xtask/src/kura_boot.rs). Check its ramdisk,
   synthetic account source and refusal paths on both targets. Both
   entries appear in the runner automatically. Assign their IDs and
   decide which images must be unchanged or pass the stopped pool
   check in [BootTrace](../../../xtask/src/runner/qualification/boot.rs).
   Preserve K-R3, K-R6 and K-R7 in the
   [storage invariants](../../invariants.md#16-kura-phase-10).
4. Register every new input with
   [preflight](../../../xtask/src/runner/qualification/preflight.rs).
   Reject personal paths and directory aliases before creating output.
   If a command can use a new tool, pin its identity on resume. Use an
   explicit scope for expensive work. Keep all campaigns held.
5. Update [the command reference](../../reference/kurafs/qualification.md),
   [the rehearsal](../../engineering/kurafs/qualification.md), their
   source lists and the evidence map. Changes affecting boot, protected
   data or credentials require Full review.

## Exercise both outcomes

From the repository root with the offline dependencies installed, run
the focused host checks. The monitor test needs local Unix sockets.

```sh
cargo test --locked --offline -p xtask --lib -- runner:: kura_boot:: qemu::
cargo test --locked --offline -p sumi-kurafs --example qualification
cargo test --locked --offline -p sumi-kurafs --example qualification_pairs
cargo xtask kura-qualify list
```

Use [the history tests](../../../xtask/src/runner/qualification/tests.rs)
to inject missing receipts, changed inputs and a result copied from a
different label. Require the previous pass to survive interruption.
Require refusal on mixed evidence even after every case has passed.
Never use a real account or persist an error that quotes guest output.

For a new guest path, repeat the short rehearsal on each architecture.
Check the script's intended outcome and inspect the detached media.
A transcript containing typed input, a missing launch observation or
an unexplained source change is a regression. Keep the failed attempt
and stop for investigation.

[All KuraFS topics](../../subsystems/kurafs/README.md)
