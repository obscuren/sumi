# KuraFS

If you lost a paragraph in `note`, keep today's file and recover a separate
copy. Start with the [step-by-step guide](../../users/kurafs/file-recovery.md).
If you want to understand why the earlier bytes survived the edit, follow
the two roots in Sumi Internals below.

KuraFS stores files in volumes. A snapshot retains an earlier view of a
volume. Item recovery reads that view and writes into the live filesystem.
It leaves unrelated paths in place. Rewinding an entire pool has a much
wider effect and is outside this guide.

## File recovery

<!-- sumi:topics:start -->

- users · [Get an earlier copy of a file](../../users/kurafs/file-recovery.md) (current)
- developers · [Recover a saved file from a script](../../developers/kurafs/file-recovery.md) (current)
- administration · [Decide whether a home can support recovery](../../administration/kurafs/file-recovery.md) (current)
- internals · [How a saved file survives an edit](../../internals/kurafs/file-recovery.md) (current)
- contributing · [Change file recovery without losing a concurrent edit](../../contributing/kurafs/file-recovery.md) (current)
- engineering · [Interrupt a file replacement at every recorded disk step](../../engineering/kurafs/file-recovery.md) (current)
- reference · [kura restore](../../reference/kurafs/file-recovery.md) (current)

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
