---
title: Check storage before retrying a save
description: Use the public status commands and handle failed writes without discarding the earlier file.
audience: developers
subsystem: kurafs
topic: space-and-alerts
status: current
order: 60
verified_at: "2931d9e5ed6551861f9cd5bfe26cc6ff510f508b"
sources:
  - user-std/tools/src/bin/kura.rs
  - user-std/tools/src/bin/kura/online.rs
  - user-std/tools/src/bin/kura/maintenance.rs
  - user-std/tools/src/bin/kura/maintenance/end_tests.rs
  - user-std/tools/src/bin/kura/integrity.rs
  - crates/sumi-kurafs-serve/src/tests/policy.rs
  - crates/sumi-kurafs/src/data.rs
  - crates/sumi-proto/src/kura/alert.rs
---

# Check storage before retrying a save

A failed save can leave part of a larger operation on disk. Keep the
original file and the unsaved data until you can verify the result.
For a first check in Fude on a running Sumi Stage 7G installation,
use the shipped `kura` command from an ordinary login.

```sh
kura status
kura usage
```

On the [test guest](../../users/kurafs/space-and-alerts.md) the first
command printed `Pool healthy. No known problems.` The second reported
the caller's home and pool usage in bytes. Neither reserves space.
A successful status request can report a problem. Treat the displayed
text as an explanation for a person. See the [command scope and
limits](../../reference/kurafs/space-and-alerts.md).

## Report a failure without guessing

1. Preserve the write or sync error and the identity of the affected
   save. Account for short writes. Check the result of the final sync.
2. On a space refusal, offer another location or a later retry after
   checking the current file. Free bytes alone cannot identify the
   limiting resource. Avoid a tight retry loop or automatic removal
   of snapshots.
3. For an existing file the caller owns, `kura status PATH` reports
   recorded evidence. Respect access denials. Passing an administrator
   check elsewhere confers no right to see another user's file report.
4. An approved read may return `BUSY` after a foreground write changes
   the pool. Let the caller ask again against the new state. Discard
   the previous approval.

The extended retention explanation belongs to host image sync.
Normal guest writes still report their existing errors. The service's
`ALERT` and `NOTICE` messages are internal session protocols. An
application should handle the outcome of its own save independently
of desktop or console warning delivery.

[All KuraFS topics](../../subsystems/kurafs/README.md)
