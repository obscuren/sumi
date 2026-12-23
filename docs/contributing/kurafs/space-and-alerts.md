---
title: Test space attribution and alert delivery
description: Follow a refused write and a waiting approval to their regression tests.
audience: contributing
subsystem: kurafs
topic: space-and-alerts
status: current
order: 60
verified_at: "461c0b692a72fb7d5ca3bdb659723908851fe00f"
sources:
  - docs/invariants.md
  - xtask/src/kura.rs
  - crates/sumi-kurafs/src/data.rs
  - crates/sumi-kurafs/src/tests/alloc.rs
  - crates/sumi-kurafs/src/tests/snapshot.rs
  - crates/sumi-kurafs/src/tests/space.rs
  - crates/sumi-kurafs-serve/src/tests/policy.rs
  - crates/sumi-kurafs-serve/src/tests/management.rs
  - crates/sumi-kurafs-serve/tests/export/kura.rs
  - crates/sumi-kurafs-serve/src/health/tests/loss.rs
  - user-std/kurafsd/src/alert/tests.rs
  - user-std/kurafsd/src/alert/tests/hold.rs
  - user-std/kurafsd/src/maintenance/dispatch/tests/hold.rs
  - user-std/kurafsd/src/maintenance/waiting.rs
  - user-std/kurafsd/src/conn.rs
  - user-std/kurafsd/src/serve.rs
---

# Test space attribution and alert delivery

If a change gives a better explanation for a failed save or makes a
warning arrive sooner, prove what stayed untouched. Start with the
[host commands and guest controls](../../engineering/kurafs/space-and-alerts.md).
Use a disposable checkout of the parent to record behavior. Add the
failing assertion before changing the implementation.

## Diagnose the refused operation

Start at the sync write in [xtask](../../../xtask/src/kura.rs).
On the six-file fixture with one tenth of the usable bytes per file,
the original first refusal was `share/big1: NoSpace`. In
`sync_retries_when_full_preserves_history_under_cross_kind_pressure`
check the refused path and the explanation on **each** pass. Repeat
with an oversized write on the same roots.
A suffix on that error would be a false attribution.

Follow `Pool::write_with_rewind_check` from
[data.rs](../../../crates/sumi-kurafs/src/data.rs) to
`Pool::rewind_blocks_write` and `Alloc::rewind_blocks`. Preserve
K4, K7 and K-E4 in the [invariants](../../invariants.md#16-kura-phase-10).

- Keep the ordinary `Pool::write` and service result stable. Assert
  unchanged live roots, usage and disk writes. Reuse an output flag
  across calls to catch stale results.
- Pair a passing projection with a protected floor, dirty state,
  scrub pin and named snapshot. Refuse uncertain evidence.
- Test the actual Kura destination against the same starting bytes
  opened normally. A successful ordinary retry through the extra
  cross-kind policy is a regression.

## Charge at the point of deferral

The [connection handler](../../../user-std/kurafsd/src/conn.rs) can
prepare or consume a permit, or close the connection, during one
drain. Track the earliest deferred work and the next loop boundary.
Use a monotonic test clock. In the original regression, preparing
again 30 seconds into a hold extended it to 150 seconds. Exercise the
same overlap at refill after a full free interval.

- In `maintenance/dispatch/tests/hold.rs` check K-I2 with a read and
  a change. Save from another client, consume the stale approval and
  expect `BUSY`. Require actual scrub progress after release (K-M1).
- In `health/tests/loss.rs` leave an edit dirty. A held acknowledgement
  must leave its revision unchanged. Check a client sync separately
  and let durable notice work resume (K-I3).
- In `alert/tests/hold.rs` park ordinary, owner and administrator
  waits. Drive the same `alert::dispatch` that runs before sleep in
  [serve.rs](../../../user-std/kurafsd/src/serve.rs). Count reads,
  writes and flushes on every disk clone. Reject a leaked name,
  hidden sequence gap, early repeat or delayed known warning (K-I4).

Run the two-console checks on both architectures. Host clocks cover
boundary arithmetic. Guests cover actual wakeups, command output and
prompt ordering. Changes here require Full review for storage and
privacy. Include the failing observation, exact tree, fixture origins
and both documentation checks in the review record.

[All KuraFS topics](../../subsystems/kurafs/README.md)
