---
title: When storage is full or needs repair
description: Read the warning, protect your work and check the pool from a console.
audience: users
subsystem: kurafs
topic: space-and-alerts
status: current
order: 60
verified_at: "176f97e5d36fa6fa13f7e9de0549053630f63bf9"
sources:
  - docs/invariants.md
  - docs/kura.md
  - user-std/tools/src/bin/kura.rs
  - user-std/tools/src/bin/kura/maintenance.rs
  - fude/src/alerts.rs
  - fude/src/alerts/tests.rs
  - user-std/kurafsd/src/alert.rs
  - crates/sumi-kurafs-serve/src/health/notice.rs
  - docs/users/kurafs/assets/storage-status.png
  - docs/users/kurafs/assets/storage-warning.png
---

# When storage is full or needs repair

**Keep your document open if a save fails.** Try saving a copy on
another healthy volume you can write to. Check that you can open the
copy before closing the original. If the file contains personal data,
choose a private location.

## Check the message

Open a terminal or use a text console and run these two commands.

```sh
kura status
kura usage
```

![A console reports a healthy pool and lists home usage, free bytes, pending bytes and the system reserve.](assets/storage-status.png)

**Figure 1. Check health and space separately.** This x86_64 Stage 7G
test guest has no known problem. A healthy pool can still lack room
for your save. Your numbers will differ.

- **No space.** Check your home limit and the pool's free space. Some
  space is reserved. Recently deleted files can still occupy blocks
  while Sumi keeps earlier states of the whole disk for recovery.
  Your named snapshots are separate. Ask the administrator to check
  before removing any saved version.
- **Read-only.** Leave the disk as it is. Copy what you can read to
  another disk and get help.
- **Degraded or stopped.** Save readable work elsewhere. Tell the
  administrator which message appeared and when. If Sumi cannot
  start, see [Check a disk when Sumi won’t start](independent-recovery.md).

## When a warning appears

A storage warning can appear in the desktop panel or before your
next console prompt. It can arrive while somebody else is deciding
whether to approve maintenance.

![After a read reports a device error, the console shows Kura: Storage degraded.](assets/storage-warning.png)

**Figure 2. A read uncovers a problem.** In this x86_64 Stage 7G
test, the command above the warning names a test file. The storage
warning itself says only that the pool is degraded.

A separate notice can tell you which of your files was damaged or
repaired. Check a file you own with `kura status PATH`, replacing
`PATH` with its name. If it is damaged, keep the current file while
you [recover a separate copy](file-recovery.md). A warning can stay
quiet after its first appearance even while the problem continues.

[All KuraFS topics](../../subsystems/kurafs/README.md)
