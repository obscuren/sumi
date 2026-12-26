---
title: Decide whether a home can support recovery
description: Check authority, retention, free space and the limits of undo before restoring a path.
audience: administration
subsystem: kurafs
topic: file-recovery
status: current
order: 40
verified_at: "72c06d98600b8e70e88f9f47e1fe89d4dc8943d1"
sources:
  - crates/sumi-proto/src/kura/recovery.rs
  - user-std/kurafsd/src/conn/recover.rs
  - docs/invariants.md
  - docs/kura.md
  - user-std/tools/src/bin/kura.rs
  - user-std/tools/src/bin/kura/restore.rs
  - user-std/tools/src/bin/kura/client.rs
  - crates/sumi-kurafs/src/pool/rewind.rs
  - crates/sumi-kurafs/src/pool/rewind/tests.rs
  - crates/sumi-kurafs-serve/src/tree/history/recovery/
  - crates/sumi-kurafs-serve/src/tests/history.rs
  - crates/sumi-kurafs/src/recovery.rs
  - crates/sumi-kurafs/src/quota.rs
---

# Decide whether a home can support recovery

A user needs an earlier `note` and still wants today's edits. Begin in the
owner's normal session on a writable Kura pool. Ask the owner to save
pending application edits and pause competing writers. Keep private content
in that session. An administrator can help assess capacity without reading
the document.

## Inspect without changing the home

```sh
kura usage
kura snap --list
kura restore note --list
```

1. Check what the caller can see of live usage, retained history, quota and
   available storage. Use the [space guide](../../kura.md#see-what-uses-space)
   to interpret the accounting. A file's length alone cannot predict cost.
2. Check retained points and the versions visible at this path. After a
   rename, try the old path. An empty history does not prove that no
   snapshots exist. Saved permissions apply at their recorded time.
3. Have the owner preview the selected version. Stop if the target or
   listing changes, any required entry is unreadable, or the costs cannot
   be approved. A directory listing can omit hidden children. Recursive
   comparison and publication need access throughout the selected tree.

## Decide what may change

Prefer [a separate copy](../../users/kurafs/file-recovery.md) in an
accessible, writable directory. It needs space for new data and metadata.
New files use mode `0600` and directories `0700` under the caller's identity.
Review sharing and executable requirements separately.

A review also checks that the pool has room, and writes nothing when it
refuses. One large file needs little more than its own size and the reserve
that the pool always keeps free. A merge that adds files to hundreds
of large folders can be refused with much space left, because its cost is only
estimated when the pool cannot set aside the worst case. Recover it in smaller
parts. A copy of a few megabytes into a volume with guaranteed space
(`kura volume reserve`) can also be refused while the last few megabytes would
just do, because the review does not count that guarantee as room. Free some
space. The refusal is `insufficient_space_or_undo` in all these cases.

**Warning.** Exact folder replacement removes every live-only entry below
the destination. Use it only after checking those losses with the owner.
Default merge keeps conflicting files and live-only entries while adding
missing saved entries.

A replacement that removes live entries and **any merge that changes the
tree** require a durable manual snapshot of the entire destination home.
This includes accepted writes elsewhere in that home. Unsaved application
buffers remain outside it. The caller needs ordinary home snapshot authority
and the ability to preserve and recreate the displaced entries. A file
handle alone is insufficient. Foreign ownership, a different group or
special mode bits can block removal. Administrator status gives no override.
See K6 in the [invariants](../../invariants.md).

Budget 2,048 bytes of manual catalogue charge per point plus storage
retained as the home diverges. Later edits to unrelated files can increase
that cost. Include peak demand for replacement data, metadata and receipts.
A quota limit, full catalogue or insufficient usable pool space can prevent
undo even for a small file. Stop on refusal. Reassess a smaller selection
or an independent copy. Never discard the only known good version to make
room.

For example, on a disposable ARM64 guest at `3dbc3d68`, a test home
charged 47,104 bytes had a 1,024-byte limit. A new manual save failed.
A request to replace `note` returned `insufficient_space_or_undo` (exit 5)
with no operation ID. The live file still contained `changed`. This was
a refusal before submission. A lost reply after submission needs a
different check.

## Verify and retain a way back

Check the actual names and contents, then repeat the usage and snapshot
checks. Retain the operation ID and any undo GUID privately. A
`saved_only` result records an undo point without publication. Resolve an
uncertain result using [receipt lookup](../../reference/kurafs/file-recovery.md)
before any further write.

Find the matching `before-restore-…` point in the current listing and
confirm it is accessible at the original path. Recover a copy first when
possible. Replacing from that point requires fresh review and can itself
need a new undo point. This restores the chosen path within the home.

**Protect every user's work.** Before a
[whole-pool rewind](independent-recovery.md#decide-whether-to-change-the-source),
have each owner verify an external copy of their files. Rewinding to a
commit before the undo point was created can discard that point along
with later edits across the pool.

Manual points survive reboot and automatic cleanup. Explicit removal or
an approved purge can destroy the retained data. A receipt can outlive
its undo point, and receipt eviction can leave the point intact. Keep the
point until the owner verifies the result and approves its retirement.
Space, access and readable storage are still required when undo is attempted.
