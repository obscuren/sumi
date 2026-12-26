---
title: Space diagnostics and alert timing
description: Look up command scope, disclosure rules and limits for Stage 7G.
audience: reference
subsystem: kurafs
topic: space-and-alerts
status: current
order: 60
verified_at: "c084fa9c7c523c14e3a254bb4678c888f98e35ef"
sources:
  - docs/invariants.md
  - xtask/src/kura.rs
  - crates/sumi-kurafs/src/alloc.rs
  - crates/sumi-kurafs/src/data.rs
  - crates/sumi-kurafs/src/pool.rs
  - crates/sumi-kurafs-serve/src/management.rs
  - crates/sumi-kurafs-serve/src/health/ack.rs
  - crates/sumi-kurafs-serve/src/health/alert.rs
  - crates/sumi-kurafs-serve/src/health/notice.rs
  - crates/sumi-proto/src/kura/alert.rs
  - user-std/kurafsd/src/alert.rs
  - user-std/kurafsd/src/maintenance/waiting.rs
  - user-std/kurafsd/src/admins.rs
  - user-std/tools/src/bin/kura/maintenance.rs
  - user-std/tools/src/bin/kura/online.rs
---

# Space diagnostics and alert timing

Stage 7G, KuraFS revision 6. These commands apply to a normal running
system. For the independent console use the
[recovery reference](independent-recovery.md).

| Command | Authority and result |
| --- | --- |
| `kura usage` | Caller’s visible usage in bytes. No space is reserved by the report. |
| `kura usage home/NAME` | Home usage subject to the caller’s rights and approval for protected information. |
| `kura status` | Public state and explanation. No disk scan. |
| `kura status PATH` | Recorded file integrity for the owner. Administrative status alone gives no access. |
| `kura status --details` | Administrator approval for a revision-bound pool report. A stale decision returns `BUSY`. |

## Space refusals

The guest service retains `NO_SPACE`. A quota, a placement constraint,
a reservation or unavailable blocks can produce this result. A failed
host system-file sync can give the following path-specific diagnostic.

```text
share/big1: NoSpace. Retained pool rewind points hold space this write needs. Named snapshots are separate.
```

The path varies. This requires a final refused write reservation that
would fit after releasing eligible older blocks in a private projection.
The check preserves the newest four roots and excludes uncertain
releases. It changes no retention settings, makes no durable change
itself and predicts no future success. Other causes retain the generic
failure. The build path (`sync_sys`) can commit between attempts and
retries a step up to eight times. The interactive launcher (`refresh_sys`)
uses a single commit. A space refusal before that commit leaves the old
system intact. The launcher can start the guest with that system.

K4 normally keeps 64 recent roots and up to ten timed roots covering
the time window. The ordinary pressure and last-resort rules may
shorten the keep to four. Extra pressure across block kinds is opt-in
on Kura export destinations. A named snapshot has its own lifetime.

## Approval limits

An approval binds one prepared request, sender, mounted instance,
pool and committed revision. It lasts at most 120 seconds. All
revision-bound approvals, including reads, share at most 120 seconds
of paused background work in any 240 seconds of monotonic time.
Consumption, expiry or closure releases that approval's hold.
Refill requires at least 120 seconds unheld and a maintenance turn
during the free interval. A grant can remain valid without a hold.
A changed revision invalidates it. Foreground commits remain possible.

## Alert and notice scope

These are internal service rules under K-I2 through K-I4 in the
[storage invariants](../../invariants.md#16-kura-phase-10). Wire formats
are unchanged in 7G.

| Signal | Recipients | Limits and effects |
| --- | --- | --- |
| Degraded, ReadOnly, Stopped | Both public and administrator feeds | No path, owner or file count. Can carry a count of suppressed state transitions. |
| Damage | Administrator feed only, according to the maintenance policy | No suppression count. No sequence gap in the public feed. |
| File notice | File owner through `NOTICE` | May identify a reachable file. A held acknowledgement can be owed until publication resumes. |

The service checks known alerts at the next loop turn, including
during a hold. Client display can be later. Each feed keeps 16
alerts. Replaying a wait changes no rate limit. At most one new
alert per class per pool in 3,600 monotonic seconds in this run,
apart from the final Stopped notification on failure if one does
not already stand. Overwritten entries can produce a loss indication
for that audience alone. The wait limit is one per connection and
eight per UID.

A held alert dispatch does no discovery or disk I/O. A separate
foreground request for login notices can discover a quota warning.
A pending dismissal can be lost on restart. See the
[worked example](../../internals/kurafs/space-and-alerts.md).

[All KuraFS topics](../../subsystems/kurafs/README.md)
