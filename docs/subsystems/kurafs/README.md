# KuraFS

If you lost a paragraph in `note`, keep today's file and recover a separate
copy. Start with the [step-by-step guide](../../users/kurafs/file-recovery.md).
If you want to understand why the earlier bytes survived the edit, follow
the two roots in Sumi Internals below.

KuraFS stores files in volumes. A snapshot retains an earlier view of a
volume. Item recovery reads that view and writes into the live filesystem.
It leaves unrelated paths in place. Rewinding an entire pool has a much
wider effect and is outside this guide.

If the installed system cannot start, use the [independent recovery
console](../../users/kurafs/independent-recovery.md). It can check the
pool without changing it. Use the menu to save public files or your own
documents to a second disk. Private copies require your current password.
Administrators can [reinstall Sumi and keep existing data](../../administration/kurafs/independent-recovery.md#reinstall-from-the-running-build)
or [review a trial or rewind](../../administration/kurafs/independent-recovery.md#decide-whether-to-change-the-source).
A rewind can discard later work across every account.

On a running system, [check a storage warning](../../users/kurafs/space-and-alerts.md)
or [diagnose a space refusal](../../administration/kurafs/space-and-alerts.md).

## Recovery guides by audience

<!-- sumi:topics:start -->

- users · [Get an earlier copy of a file](../../users/kurafs/file-recovery.md) (current)
- users · [Check a disk when Sumi won’t start](../../users/kurafs/independent-recovery.md) (current)
- users · [When storage is full or needs repair](../../users/kurafs/space-and-alerts.md) (current)
- developers · [Recover a saved file from a script](../../developers/kurafs/file-recovery.md) (current)
- developers · [Check a pool from the recovery shell](../../developers/kurafs/independent-recovery.md) (current)
- developers · [Check storage before retrying a save](../../developers/kurafs/space-and-alerts.md) (current)
- administration · [Decide whether a home can support recovery](../../administration/kurafs/file-recovery.md) (current)
- administration · [Inspect a KuraFS pool from recovery](../../administration/kurafs/independent-recovery.md) (current)
- administration · [Diagnose space pressure and storage warnings](../../administration/kurafs/space-and-alerts.md) (current)
- internals · [How a saved file survives an edit](../../internals/kurafs/file-recovery.md) (current)
- internals · [How recovery authorizes one read](../../internals/kurafs/independent-recovery.md) (current)
- internals · [How KuraFS explains a refusal and schedules alerts](../../internals/kurafs/space-and-alerts.md) (current)
- contributing · [Change file recovery without losing a concurrent edit](../../contributing/kurafs/file-recovery.md) (current)
- contributing · [Test the recovery permission boundary](../../contributing/kurafs/independent-recovery.md) (current)
- contributing · [Test space attribution and alert delivery](../../contributing/kurafs/space-and-alerts.md) (current)
- contributing · [Add a KuraFS qualification case](../../contributing/kurafs/qualification.md) (current)
- engineering · [Interrupt a file replacement at every recorded disk step](../../engineering/kurafs/file-recovery.md) (current)
- engineering · [Verify the independent recovery console](../../engineering/kurafs/independent-recovery.md) (current)
- engineering · [Measure retention and approval holds](../../engineering/kurafs/space-and-alerts.md) (current)
- engineering · [Rehearse KuraFS qualification](../../engineering/kurafs/qualification.md) (current)
- reference · [kura restore](../../reference/kurafs/file-recovery.md) (current)
- reference · [Recovery commands and permissions](../../reference/kurafs/independent-recovery.md) (current)
- reference · [Space diagnostics and alert timing](../../reference/kurafs/space-and-alerts.md) (current)
- reference · [kura-qualify](../../reference/kurafs/qualification.md) (current)

<!-- sumi:topics:end -->

## Contracts and evidence

- [Storage invariants](../../invariants.md#16-kura-phase-10) cover retained
  blocks (K1), checksums (K2), durability (K3) and permissions (K6).
- Trace a decision from the [terminal](../../../user-std/tools/src/bin/kura/browser.rs)
  through the [service planner](../../../crates/sumi-kurafs-serve/src/tree/history/recovery/plan.rs)
  to [publication](../../../crates/sumi-kurafs/src/recovery.rs).
- Compare [service tests](../../../crates/sumi-kurafs-serve/src/tests/history.rs)
  with [interrupted publication tests](../../../crates/sumi-kurafs/src/tests/snapshot/recovery.rs).
- Consult the [interactive recovery design](../../superpowers/specs/2026-12-15-sumi-kura-stage5-m-restore-design.md)
  and its [qualification record](../../superpowers/plans/2026-12-15-sumi-kura-stage5-m-restore-plan.md)
  for engineering history.

[All Sumi documentation](../../README.md)
