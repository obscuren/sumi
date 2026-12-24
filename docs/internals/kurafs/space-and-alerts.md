---
title: How KuraFS explains a refusal and schedules alerts
description: Trace one reservation and one approval through the allocator and the storage service.
audience: internals
subsystem: kurafs
topic: space-and-alerts
status: current
order: 60
verified_at: "acc89746137f848171070e0df2305a2895864cd7"
sources:
  - docs/invariants.md
  - crates/sumi-kurafs/src/alloc.rs
  - crates/sumi-kurafs/src/data.rs
  - crates/sumi-kurafs/src/pool.rs
  - xtask/src/kura.rs
  - user-std/kurafsd/src/main.rs
  - user-std/kurafsd/src/cadence.rs
  - user-std/kurafsd/src/conn.rs
  - user-std/kurafsd/src/maintenance/dispatch.rs
  - user-std/kurafsd/src/maintenance/waiting.rs
  - user-std/kurafsd/src/alert.rs
  - user-std/kurafsd/src/serve.rs
  - crates/sumi-kurafs-serve/src/health/notice.rs
---

# How KuraFS explains a refusal and schedules alerts

A system refresh can fail for space after you delete a file. While you
inspect the pool, another console can report a damaged file. Why can
both of these happen while the maintenance worker is idle?

Start with [the two roots of a saved file](file-recovery.md). Here you
will trace a refused reservation, calculate the time left on a hold and
decide which information can reach each session without touching disk.

## Which bytes can be reused?

A copy-on-write tree moves its root on publication. Reusing an old
block while a previous root still points to it would change what a
reader saw after a rewind. Even after the last live name disappears,
the allocator must wait for the last protected reference to go.
A named snapshot retains a view of one volume independently of the
pool's recent commits.

K4 normally keeps the latest 64 commits and up to ten timed roots
spaced by at least 30 seconds for the 300-second window. Under
pressure, the ordinary same-kind and last-resort rules can shorten
history to four roots. Only a Kura export destination also opts in
to early release under pressure across block kinds (K-E4). A hole
in a data chunk need not accommodate a metadata block.

Suppose the pool still has roots 1 through 70 and root 67 is the
fourth newest. A block released at commit 65 may still be needed by
64. One released at 69 must stay even with the shortest keep.

```mermaid
flowchart LR
    O[1 oldest] --> R[64 last use of A]
    R --> A[65 release A]
    A --> N[66]
    subgraph Protected
        F[67 floor] --> M[68] --> B[69 release B] --> E[70 newest]
    end
    N --> F
```

*Figure 1. Only A is a candidate. The interval for releases is
open at 1 and closed at 67. No root moves in the live pool.*

On the last permitted host sync attempt, `xtask` opts into
`Pool::write_with_rewind_check`. Only a `NoSpace` refusal from the
actual volume reservation starts this analysis.

1. `Pool::rewind_blocks_write` needs a known floor, settled state and
   no active scrub pin. `Alloc::rewind_blocks` filters the interval,
   excluding held, unusable and wipe-dependent blocks.
2. On a private copy, reject a result that could depend on an already
   returnable empty chunk. Release the eligible extents, return newly
   empty chunks and charge the bitmap pages. Counting bytes alone
   could credit both an old hole and the whole chunk containing it.
3. Try the same reservation with the same profile, margins, releases
   and volume guarantees. Only success supports the extra explanation.
   Drop the copy. The caller still receives `NoSpace`.

This costs a copy of pool state on that error path. Ordinary callers
skip it. Uncertainty leaves the generic error. The experiment changes
no slot and adds no commit. Earlier files published during a build
sync can survive even if the last file failed. An interactive refresh
has only one final commit. A refused write leaves the previous
committed system in place.

## Why an approval pauses some work

A decision about one revision could authorize the wrong operation on
the next. K-I2 binds even an approved read to its prepared commit.
While the caller considers the request, pausing background publication
reduces stale decisions. Pausing all writes would block other users.
A foreground save can advance the commit and the old decision then
fails with `BUSY`. Nothing applies under that decision.

The handler and scheduler run on one serving thread. Each has a
`Waiting` handle to the same `Rc<Cell<Budget>>`. The hold covers the
union of pending lifetimes, capped by the remaining allowance. A
request can defer a notice **inside** the batch the loop is draining.
Waiting until the batch ends to account for that time would grant an
extra 30 seconds in the following example.

| Monotonic seconds | Event | Effect |
| --- | --- | --- |
| 0 | A prepares a read | Hold starts with 120 seconds available. |
| 30 | B prepares while A waits | 90 seconds remain. B can live until 150. |
| 120 | Budget runs out | Maintenance can run despite B. |
| 150 | B expires unused | The free interval already began at 120. |
| 240 | Another request arrives | Refill is possible if maintenance took a turn during the free interval. |

Creating, consuming or dropping a permit updates the shared interval.
`Waiting::notice_hold` accounts for a refill immediately too. Charging
at most 120 seconds before requiring 120 continuous seconds free and
a maintenance turn bounds every rolling 240-second interval (K-M1).
The budget limits deferral. It gives no deadline for disk completion.

## What the other console learns

At the top of the serving loop, `alert::dispatch` observes known
health before sleep. Separate feeds prevent administrator-only Damage
from creating a gap visible to an ordinary user. A public state change
can reach both feeds. An owner bump wakes that owner's wait to fetch
`NOTICE`. No file name or file count travels in an alert. Public
state alerts can count suppressed transitions. Damage cannot (K-I4).

An acknowledgement during a hold can wait in memory. It does not force
unrelated edits to disk. A restart can therefore bring a warning back.
An explicit client sync, a due foreground commit and a login request
that needs quota discovery have their own rules. The scheduler gates
the scrub and durable health work separately (K-I3).

So the refresh can report the older roots blocking its reservation,
while a second console sees a known warning before the operator
answers. Neither observation releases space or starts a scan.
Follow the [measured cases](../../engineering/kurafs/space-and-alerts.md)
and [storage invariants](../../invariants.md#16-kura-phase-10).

[All KuraFS topics](../../subsystems/kurafs/README.md)
