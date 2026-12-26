---
title: Interrupt a file replacement at every recorded disk step
description: Reopen simulated disks and compare live bytes, undo data and recovery receipts.
audience: engineering
subsystem: kurafs
topic: file-recovery
status: current
order: 40
verified_at: "6fc21a742d6df36d3d0381f8d182580a4ba54564"
sources:
  - crates/sumi-kurafs/src/lib.rs
  - crates/sumi-kurafs/src/sim.rs
  - crates/sumi-kurafs/src/recovery.rs
  - crates/sumi-kurafs/src/tests/check.rs
  - crates/sumi-kurafs/src/tests/space.rs
  - crates/sumi-kurafs/src/tests/snapshot/quota.rs
  - crates/sumi-kurafs/src/tests/snapshot.rs
  - crates/sumi-kurafs/src/tests/snapshot/recovery.rs
  - crates/sumi-kurafs/src/tests/snapshot/recovery/room.rs
  - crates/sumi-kurafs-serve/src/tests/history.rs
  - user-std/tools/src/bin/kura/restore.rs
  - docs/invariants.md
---

# Interrupt a file replacement at every recorded disk step

Can a restored file become visible without a readable copy of the bytes
it displaced? Use the host test `crash_at_each_file_publication_step` to
compare three independent observations after reopening each simulated disk.
A clean filesystem by itself would miss a valid tree containing the wrong file.

## Controls and fault model

Use the repository toolchain with the locked dependencies cached. No guest,
account or disk image is needed. The [fixture](../../../crates/sumi-kurafs/src/tests/snapshot.rs)
formats a fresh 32 MiB in-memory pool and creates file `a` in volume `v1`.
It saves the five bytes `saved` in a manual snapshot, writes the six bytes
`before` at offset zero and commits. Neither string has a trailing newline.

The [replacement test](../../../crates/sumi-kurafs/src/tests/snapshot/recovery.rs)
keeps the initial image, traces one successful restore and uses its result
as the control. It replays the trace in order. **After each step** it takes
a power-cut image, opens that image read-write and looks up `a` by name.
The original replay continues to the next step independently of the cut.

[SimDisk](../../../crates/sumi-kurafs/src/sim.rs) retains flushed bytes.
Pending writes may be lost, reordered or torn at 512-byte sector boundaries.
One generator seeded with `0x54a9` advances across all cuts. This samples one
crash outcome per prefix. It cannot exhaust every cache ordering or establish
a probability of failure on hardware.

## Decide the verdict before running

Count reopened images in the following order. A prepared receipt records a
durable preservation step before the replacement becomes visible.

| Receipt for the operation, user and scope | Live bytes | Additional check |
| --- | --- | --- |
| Absent | `before` | No receipt-based inference about an undo point |
| `PREPARED` | `before` | Open the expected undo GUID and read `before` |
| Completed | `saved` | Match the control receipt and read `before` from its undo point |

Fail if any reopen, lookup, byte comparison or receipt assertion fails,
if [the structural check](../../../crates/sumi-kurafs/src/tests/check.rs)
reports damage, or if any category is absent. This probes preservation
and publication ordering under [K1 and K3](../../invariants.md#16-kura-phase-10).
A change in counts warrants comparing the trace and seed before interpreting it.

## Run and record

From the repository root run these commands in a shell that supports
`pipefail`. Keep the transcript locally with the revision and tool versions.

```sh
set -o pipefail
mkdir -p target
log=$(mktemp target/recovery-cuts.XXXXXX)
printf '%s\n' "$log"
{
    git rev-parse HEAD
    rustc -Vv
    cargo -V
    cargo test --locked --offline -p sumi-kurafs --lib \
        tests::snapshot::recovery::crash_at_each_file_publication_step \
        -- --exact --nocapture
} 2>&1 | tee "$log"
```

**Observation.** At the source revision in the header on
`aarch64-apple-darwin` with rustc and Cargo 1.98.1, the debug host run
reported `file publication states [7, 15, 2]`. All 24 cuts passed.
Confirm exactly one test ran. A successful command with zero matching
tests supplies no evidence.

The process releases the simulated disks on success or failure. Rerun
from a fresh process and compare the state line. Retain the logs for
review, redact local paths before sharing and discard only those logs
afterwards. No pool reset is required.

## What the cuts leave untested

The cut test starts with enough free space. It cannot establish that a
nearly full pool will admit a restore. The
[room tests](../../../crates/sumi-kurafs/src/tests/snapshot/recovery/room.rs)
fill a pool in steps of 1 MiB and review the same job at each step. They
restore in the least room that is accepted, compare the blocks drawn with the
blocks reserved, and check that a refused job left the disk, the last commit
and the reservation as they were. They do not cut the power.

```sh
cargo test --locked --offline -p sumi-kurafs --lib recovery::room -- --nocapture
```

The ignored test `a_ceiling_holds_all_that_any_shape_uses` tries every
combination of its file sizes, holes, deep trees and scattered free space.
Run it in release mode after a change to what a commit writes.

**Earlier observation at `3dbc3d68`.** In the separate, opt-in
[full-pool test](../../../crates/sumi-kurafs/src/tests/snapshot/quota.rs),
the 128 MiB run completed. The 256 MiB run failed because it reached the
[fixture limit](../../../crates/sumi-kurafs/src/tests/space.rs) of 5,000
files before reaching the intended full condition. The 24 cuts above do
not repeat that test. Do not infer a storage limit or a recovery guarantee
from the earlier result.

## Adjacent failure cases

Run the [contributor checks](../../contributing/kurafs/file-recovery.md)
to distinguish failures above the disk layer.

| Disturbance | Regression test | Expected observation |
| --- | --- | --- |
| Write again after review | `replacing_a_file_requires_home_authority_and_a_fresh_plan` | Refuse stale approval and keep the latest edit until fresh review |
| Replace dirty data, reopen and undo | `dirty_preimage_survives_reopen_replay_and_second_restore` | Retain the accepted edit and scope the receipt to its caller |
| Refuse admission | `quota_refusal_preserves_the_dirty_generation` | Keep dirty data intact |
| Truncate machine output | `truncated_stream_is_not_a_success` | Do not accept a partial response as success |

For an uncertain submission retain the original operation ID and source
path. Use [result lookup](../../kura.md#scripts-and-uncertain-outcomes)
before deciding whether another action is safe. An absent receipt in a
running service can also mean eviction. The controlled experiment starts
with a fresh pool and a single restore.
