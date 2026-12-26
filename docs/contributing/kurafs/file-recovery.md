---
title: Change file recovery without losing a concurrent edit
description: Trace restore approval from the terminal to the storage writer and test the publication boundary.
audience: contributing
subsystem: kurafs
topic: file-recovery
status: current
order: 40
verified_at: "b6b5ab190fae5f9771c2df5d8eb69243fc64bfc8"
sources:
  - user-std/tools/src/bin/kura/restore.rs
  - user-std/tools/src/bin/kura/client.rs
  - user-std/sumi-recovery/src/
  - crates/sumi-proto/src/kura/recovery.rs
  - user-std/kurafsd/src/conn/recover.rs
  - crates/sumi-kurafs-serve/src/tree/history/recovery/
  - crates/sumi-kurafs-serve/src/tests/history.rs
  - crates/sumi-kurafs/src/recovery.rs
  - crates/sumi-kurafs/src/tests/snapshot/recovery.rs
  - crates/sumi-kurafs/src/tests/snapshot/recovery/room.rs
  - xtask/src/shutdown.rs
  - docs/invariants.md
---

# Change file recovery without losing a concurrent edit

Suppose you add a choice to the restore dialog. What happens if an editor
writes the destination after the user reads the review? Start with a
regression that changes the bytes without changing their length. An unchanged
length cannot justify applying an old decision.

## Reproduce the race

From the repository root with the pinned toolchain and cached dependencies,
run the existing [service scenario](../../../crates/sumi-kurafs-serve/src/tests/history.rs).

```sh
cargo test --locked --offline -p sumi-kurafs-serve --lib \
    tests::history::replacing_a_file_requires_home_authority_and_a_fresh_plan \
    -- --exact
```

Look for one passing test. It saves `one` in `note`, writes `two` and asks
for exact replacement. A request without home authority fails. With that
authority review succeeds, but another write changes the file to `six`.
Applying the reviewed plan must fail and leave `six` readable. A fresh plan
can proceed even if a group commit first makes the reviewed bytes durable.
The new object reads `one` and the old file handle no longer reads it.

## Follow the decision

1. **Parse and present.** [The CLI](../../../user-std/tools/src/bin/kura/restore.rs)
   owns argument validation and output completion. The [guest client](../../../user-std/tools/src/bin/kura/client.rs)
   drives the operation. Check both interactive and scripted callers.
   [The recovery transport](../../../user-std/sumi-recovery/src/guest.rs)
   carries the prepared request through confirmation. Keep cancellation
   before submission distinct from a lost reply after submission.
2. **Carry intent.** Trace `Transaction` and `Report` through the
   [wire definitions](../../../crates/sumi-proto/src/kura/recovery.rs).
   If a new choice crosses this boundary, test its encoding, decoding and
   invalid combinations. Assign the protocol change to one owner.
3. **Bind the review.** In [kurafsd](../../../user-std/kurafsd/src/conn/recover.rs),
   `Task::perform` builds the scope from the pinned source, home authority
   and destination. `run_recovery` stores a pending plan on the connection.
   Preserve writer exclusion during execution. Check the service's
   [plan builder](../../../crates/sumi-kurafs-serve/src/tree/history/recovery/plan.rs)
   and [folder logic](../../../crates/sumi-kurafs-serve/src/tree/history/recovery/plan/folders.rs)
   together. Include consequential choices in review and revalidation.
   `execute_restore` checks request identity, operation, digest and consent
   flags, rebuilds the job and rejects a different digest. Keep the
   `UNCHANGED` path free of publication.
4. **Preserve and publish.** In [the pool](../../../crates/sumi-kurafs/src/recovery.rs),
   `restore` checks earlier results and runs `preview_recovery` before
   executing `run_job`. For destructive work, preserve the destination
   home and prepared receipt durably and verify the pre-image before
   changing live entries. Keep the final receipt with the published
   changes. `reserve_job` sets the most metadata that the job may draw. If
   an action or a commit starts to write more, add it to that sum and run the
   [room tests](../../../crates/sumi-kurafs/src/tests/snapshot/recovery/room.rs). For an uncertain result, trace `restore_result` back to
   `recovery_result` with the original operation, caller and source scope.
   Never assume an absent answer permits an automatic retry.

Preserve [K1, K2, K3 and K6](../../invariants.md#16-kura-phase-10).
Keep reachable blocks intact during restore, verify data before use,
respect flush ordering and enforce access checks on saved and current
views. Check the [recovery design](../../superpowers/specs/2026-12-15-sumi-kura-stage5-m-restore-design.md)
before changing authority or publication semantics.

## Extend the regression

For a folder choice, change a kept descendant after review. Assert rejection
and inspect every path, including live-only children. Repeat with fresh
review and check the new contents, displaced bytes in undo and scoped
receipt after reopen. Include a denied descendant and a missing-parent
case. Add the failing case beside the service scenario before changing
the planner. Use the existing
[pool fixtures](../../../crates/sumi-kurafs/src/tests/snapshot/recovery.rs)
for faults between preservation and publication.

```sh
cargo test --locked --offline -p sumi-kurafs-serve --lib tests::history
cargo test --locked --offline -p sumi-kurafs --lib tests::snapshot::recovery
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p sumi-recovery -p tools
```

Check that the filters ran the intended tests. The snapshot command skips
four capacity tests by default, `eight_mib_copy_and_reopen`,
`thousand_entry_publication`, `a_ceiling_holds_all_that_any_shape_uses` and
`a_merge_that_outgrows_the_estimate_is_refused_before_it_writes`. Report those separately from the tests that ran.

Run the [interruption experiment](../../engineering/kurafs/file-recovery.md)
and the [qualification commands](../../superpowers/plans/2026-12-15-sumi-kura-stage5-m-restore-plan.md#test-selection)
for the affected paths. In particular, use `cargo xtask desktop-pressure`
with isolated test accounts and disposable guest storage. In
[the desktop harness](../../../xtask/src/shutdown.rs), inspect the terminal
interaction and the stopped pool. Expect `k5-note` to contain `original`
and its undo point to contain `changed`, each followed by a newline.
Confirm cancellation returns control to the shell.

Record target, commands, observations, skips and remaining risks. Review
all affected publication pages, examples and figures. Changes to recovery,
permissions or shared protocol require the [Full tier](../../../AGENTS.md)
with independent verification and separate specification and quality reviews.
