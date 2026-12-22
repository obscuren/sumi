---
title: Rehearse KuraFS qualification
description: Run a short case on disposable media and interpret the evidence.
audience: engineering
subsystem: kurafs
topic: qualification
status: current
order: 70
verified_at: "dcb303850e0ceb26527cdc66b9166746eb3bd8b7"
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

# Rehearse KuraFS qualification

Use this procedure to verify one component of the
[Stage 7 evidence map](../../superpowers/plans/2026-12-21-sumi-kura-stage7-evidence.md).
A passing script establishes only its own observations. Even a successful
rehearsal leaves the full [S10 requirements](../../superpowers/plans/2026-12-21-sumi-kura-stage7-qualification.md#s10--execution-and-sign-off)
open.

**Keep full suites, long benchmarks, extended faults and endurance on
hold.** Use a trusted development checkout, synthetic accounts and
disposable images. Never pass a personal disk, account file or output
path. Keep the checkout, build configuration and toolchains stable
while the runner is active.

## Prepare a focused batch

Start at the worktree root on the development Mac. Record the commit,
tree, build profile and any environment overrides. For a development
rehearsal only, a wholly staged tree with no other changes is accepted.
A separate campaign would require a clean commit. Keep the defaults for
a comparable run. Have the offline Cargo dependencies, pinned nightly
and rust-src, LLVM tools, Clang, Limine boot files, QEMU with its firmware
and `/usr/bin/shasum` installed for the target.

The preflight allowance is 2 GiB for a focused host selection or 8 GiB
for a guest or held selection, plus 2 GiB per guest case. Allow extra
room for cold builds and retained retries. Resume budgets only unfinished
cases. Preflight checks the guest firmware and display, LLVM tools,
committed account fixture and SHA-256 reader. It resolves Kibi and
the other guest workspaces offline, including the patched standard
library and Edit for graphical installation. It checks both ARM target
libraries. A cold probe builds a temporary copy of the toolchain for
dependency resolution and leaves the shared cache alone. A change to
the effective host time zone invalidates a batch using the shipped
console configuration. Redirected caches and linked files in the checked
guest output trees cause refusal. Use a clean build directory if needed.
Never change or delete the target of an unexpected link.

```sh
cargo xtask kura-qualify list
cargo xtask kura-qualify preflight host/repair host/smoke
cargo xtask kura-qualify run lab7h host/repair host/smoke
cargo xtask kura-qualify report lab7h
```

Choose a fresh label on each new run. Expect one exact successful repair
test, then a simulator trace with seed 7007, four damaged images, four
crash sequences and two activity cycles. The loss control presents a
clean but older image after an acknowledged write. The independently
remembered client bytes must disagree. Look for
`lost_acknowledged_change=detected`. A zero-test result, interrupted
trace or undetected loss fails the rehearsal.

## Check interruption and isolation

Run each guest separately. For the first command, press Control-C after
the new fixture name appears. After any interruption or abort, verify
the process and any QEMU child have exited before continuing. Keep the incomplete directory.

```sh
cargo xtask kura-qualify run cut7h x86_64/normal-nopool
cargo xtask kura-qualify report cut7h
cargo xtask kura-qualify resume cut7h x86_64/normal-nopool
cargo xtask kura-qualify run arm7h aarch64/normal-nopool
```

Expect a missing receipt on attempt 1 and a pass in a different
directory on attempt 2. If the check had already finished, resume
must leave the attempt count unchanged. A renamed case, reordered
selection, altered log or changed input must prevent reuse. Use a new
label after any build or source change. No time from an interrupted
endurance run counts toward its replacement.

Open `target/kura-qualification/LABEL/attempt-N/trace.log`. Match
the recorded `fixture` to the private directory under
`target/sumi/boots/` for x86_64 or `target/arm-boots/` for AArch64.
Check the CPU and accelerator on every `launch` line. If automatic
selection falls back from HVF to TCG after preflight, the runner refuses
to start that guest. Choose a stable profile and start a fresh batch.
The no-pool script starts with a zeroed disk. Confirm identical
before and stopped hashes for the protected disk, kernel and module.
For a valid pool repeat with `console-recovery`. Expect an unchanged
source and a clean stopped Kura check. For `rescue-export-pool`, verify
that the `export.img` hashes also match. Only `rescue-export` changes
the target size to test a medium change. Hash equality cannot show a
refused write or verify allocation ownership. Preserve the console
assertions and arrange independent checks for the relevant matrix row.

## Read the results

The [command reference](../../reference/kurafs/qualification.md) defines
the records. Archive the private batch directory, detached fixtures,
tool versions and independent observations together. Keep the original
records for every failure and retry. Never publish raw monitor input,
guest transcripts or account data. Check archived digests against
the source before retiring a local copy. Confirm no open descriptors
remain on that specific fixture with `lsof` and verify QEMU has exited.
Remove only that disposable copy after review. Verify the original
batch is still readable and the next run allocates a different directory.

A missing result remains pending. Record each skipped lane and reason,
issue link and disposition under [Q33](../../superpowers/plans/2026-12-17-sumi-kura-stage6-qualification.md#evidence-and-disposition-q33).
Block on unexplained corruption, reuse, disclosure or high severity
durability and recovery failures. A later pass alone cannot explain
an intermittent failure.

## Analyze saved measurement pairs

Use the [paired record format](../../reference/kurafs/qualification.md#qualification_pairs).
Verify both builds and fixture definitions against the original traces.
Keep profile, emulator, CPU count, memory, occupancy, cache state and
workload identical. Each foreground observation measures one request.
Process one metric and target per invocation.

```sh
cargo run --locked --offline -p sumi-kurafs --example qualification_pairs < "${pairs:?}"
```

For a synthetic check, use 1,000 payload bytes. Pair 1,000 and 2,000 ns
on Stage 5 with 2,000 and 4,000 ns on the candidate. A read report must
show 50% median throughput loss. A changed profile on one line must
reject the entire report.

Report duplicate writes separately. Provisional limits are 5% sequential
read loss, 10% sequential write loss, 10% metadata or mount latency growth
and 20% foreground p95 growth during scrub. Fix the budgets after taking
baselines and before judging results. Retain queue depth, maintenance
progress and sustained traffic for K-M1. The host workload serializes
writer turns and reports simulated capacity. Concurrent guest traffic,
process memory growth and independent inspections still need evidence.

[All KuraFS topics](../../subsystems/kurafs/README.md)
