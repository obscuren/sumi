---
title: Diagnose space pressure and storage warnings
description: Separate retained blocks from snapshot charges and repeat a stale approval safely.
audience: administration
subsystem: kurafs
topic: space-and-alerts
status: current
order: 60
verified_at: "1155e2e629d3a85751d919477a2797e676c55926"
sources:
  - docs/invariants.md
  - docs/kura.md
  - xtask/src/kura.rs
  - crates/sumi-kurafs/src/data.rs
  - crates/sumi-kurafs/src/pool.rs
  - crates/sumi-kurafs/src/tests/space.rs
  - crates/sumi-kurafs-serve/src/management.rs
  - crates/sumi-kurafs-serve/src/health/notice.rs
  - user-std/tools/src/bin/kura/maintenance.rs
  - user-std/kurafsd/src/admins.rs
  - user-std/kurafsd/src/maintenance/waiting.rs
---

# Diagnose space pressure and storage warnings

A failure to save can affect one home, a system refresh or the
entire pool. Preserve unsaved work first. For a live machine, start
with `kura status` and `kura usage` as the affected user. Record the
operation that failed. Avoid copying other users' file notices into
shared logs.

## Decide whether it is safe to retry

1. **Check the pool state.** On a degraded pool, save readable data
   externally before attempting maintenance. On a read-only or stopped
   pool, stop writing and follow the [recovery guide](independent-recovery.md).
2. **Check the home.** Compare charged bytes with any configured limit.
   For a different account use `kura usage home/NAME` with the required
   approval. A volume can run out of allowance while the pool has
   unused blocks.
3. **Check the pool.** Pending releases and the system reserve restrict
   reuse. Data and metadata need different kinds of space. A free-byte
   total cannot guarantee the next allocation. Review
   [retention and restore space](file-recovery.md) before considering
   any cleanup.
4. **For a failed host sync**, record the exact error. A build can
   publish earlier files. On a space refusal during interactive refresh
   the launcher can still boot the old system. Shut down the guest
   before inspecting or copying the image. Preserve the original.
   The extra message about retained pool rewind points means
   the final write reservation fit in a simulation after releasing
   eligible blocks. It gives no release date. Other failures retain
   their ordinary error. Review the [scope of the diagnostic](../../reference/kurafs/space-and-alerts.md#space-refusals).
5. After resolving the cause, verify the current contents and retry
   the intended operation. Check the result and read the saved file
   back. If the cause is uncertain, preserve the disk and escalate.

Never force commits, purge a home, remove a named snapshot or rewind
the entire pool simply to clear this message. Such actions can discard
other users' recovery options. Extra early release across block kinds
is reserved for a dedicated Kura export destination.

## While an approval is open

For the administrative report run `kura status --details`. Review the
operation and revision before supplying your password. Cancel if the
request is unexpected. A foreground write can invalidate even this
read. On `BUSY`, check the current state before starting a new request.
A second prompt requires a fresh decision.

A general warning can arrive during the prompt. Damage alerts are
restricted to administrator sessions. A notice identifying a file
is for its owner. Neither dismissing a notice nor cancelling a prompt
repairs the pool. A dismissal waiting to be saved can reappear after
a restart. See [pool health and maintenance](../../kura.md#pool-health-and-maintenance).

[All KuraFS topics](../../subsystems/kurafs/README.md)
