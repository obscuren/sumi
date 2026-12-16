# KuraFS review handoff · 16 December 2026

**Release blocked.** The post-Stage 5 review reproduced a case where Kura
made a block available for reuse while a live file still referenced it.
The review stopped during quota and reserve accounting. No review fix
has been committed. Finish the filesystem-wide review before Stage 6.

## Starting point

The reviewed revision is `2f000bb8` on `codex/kura-desktop-integration`
in `/Users/jeffrey/.codex/worktrees/phase9-1/os`. At handoff the checkout
was clean and the local tracking ref for the integration branch matched
that revision. The original session ended with an error before publishing
its review. This record separates its observations from proposed follow-up.

| Completed work | Revision | Evidence |
| --- | --- | --- |
| K · Authorised purge and restart | `310fe1c8` | [Purge protocol](../specs/2026-12-15-sumi-kura-purge-recovery.md) |
| L · Mixed purge, recreation and home removal | `4e53ec89` | [Stage 5 plan](2026-12-15-sumi-kura-stage5-plan.md), K completion and L closeout dated 16 December |
| M.1–M.7 · Interactive and scripted file and folder recovery | `db9064c9` through `2f000bb8` | [Recovery plan and acceptance evidence](2026-12-15-sumi-kura-stage5-m-restore-plan.md) |

The 16 December records supersede the earlier checkpoint that disabled
purge. The reviewer also traced interrupted purge through host and guest
restart. Preserve the existing maintenance fence checks in any mount work.

## First priority · Writable mount and block ownership

On a deliberately inconsistent disposable image, the independent checker
reported duplicate ownership. With `ro_compat = 0`, writable open accepted
the image. Subsequent retirement left a still-referenced block marked
free. The corresponding case with `SNAPSHOT_RO` set refused writable open
with tree damage. The review demonstrated unsafe reuse eligibility on
that fixture. It did not establish an overwrite on a normal desktop disk
or show that ordinary writes create the initial inconsistency.

In the reviewed revision, [Pool::open_inner](../../../crates/sumi-kurafs/src/pool.rs)
calls [validate_history_before_write](../../../crates/sumi-kurafs/src/check.rs)
only for writable opens with a recognised read-only compatibility bit.
Check the ownership guarantee across both paths, including older retained
roots. A sampled guest's newest root had history features enabled while
an older root had no flags. Checking only the current desktop root would
miss this distinction.

**Acceptance for closing the blocker.** Move the observation into a
permanent regression on a disposable pool. Require both feature states to
refuse unsafe writable access before any destructive change. Verify the
source is unchanged on refusal, valid pools still open, and every live or
retained block remains allocated through retirement and reopen. Check
both the physical allocation map and independently expected file contents.

## Other observations

- **Interrupted service write.** After a simulated power cut the old
  commit reopened, the file remained empty and the checker reported a
  clean pool. One copy of the uncommitted data remained in free space.
  [KuraFS ruling R15](../specs/2026-12-11-sumi-phase10-kurafs-design.md)
  explicitly accepts this limitation until encryption in v2. The wipe
  guarantee covers released service blocks. Keep these cases separate
  when assessing purge and documenting confidentiality.
- **Repeated exact restore.** Three separately requested restores
  produced three undo points and two commits each. After the first,
  bytes, mode, owner, group, modification time and size already matched
  the saved file. Compare the remaining metadata and effects against
  [the no-op rule in §5](../specs/2026-12-15-sumi-kura-stage5-m-restore-design.md).
  Determine whether a complete no-op unnecessarily consumes undo space.
  Each request used a fresh operation ID, so this says nothing about
  replaying a lost reply.
- **A former parent became a file.** Direct history and selection by ID
  for the old child returned `NOT_DIR`. Browsing the saved parent still
  recovered the child's bytes. Review direct discovery and alternate
  copy behaviour while preserving the prohibition on writing through a
  live file.
- **Nested browsing cost.** With 1,000 unrelated directories, 32 saved
  reads from a nested handle took 11,994 µs versus 133 µs from the home
  handle for the same file. With no unrelated directories both took
  about 68 µs. This was one debug run. Measure in release mode before
  drawing a performance conclusion. See [browse](../../../crates/sumi-kurafs-serve/src/tree/history/recovery.rs)
  and [entry_path](../../../crates/sumi-kurafs-serve/src/tree/history.rs).

## Where the review stopped

The last inspection covered [quota projections and admission](../../../crates/sumi-kurafs/src/quota.rs),
[namespace operations](../../../crates/sumi-kurafs/src/dir.rs) and
[service policy](../../../crates/sumi-kurafs-serve/src/policy.rs).
No quota failure was recorded. Compare actual charges for pending writes,
retained data, unlink and rename against [Writes and pressure](../specs/2026-12-15-sumi-kura-stage5-design.md#writes-and-pressure).
Check that an over-limit home can still shrink and that ordinary growth
cannot consume capacity reserved for freeing work or system services.

Resume the review separately from implementation. Record which invariants
were checked, what remains untested and which findings require fixes.
The [stage follow-ups](2026-12-14-sumi-phase10-followups.md) and
[roadmap](2026-12-15-sumi-kura-desktop-roadmap.md) put integrity, scrub,
repair, status and rescue in Stage 6 after this review.

## Test evidence and its limits

| Existing run | Recorded result |
| --- | --- |
| Final M.7 `cargo xtask test --jobs 4` | Passed in 902.5 s. 2,333 host and 457 kernel tests passed. Ten extended engine tests were excluded. Both stopped guest images passed independent checks. |
| Separate opt-in engine run | All 10 passed in 6,272.31 s, including the damaged-image and power-cut sweeps, full-pool recovery and both recovery size cases. This run began on an earlier M engine build. |

The extended run finished after the M.7 record was written. It provides
the missing final count for that run. Neither suite resolves the separate
ownership finding. The temporary review tests succeeded in **observing**
the behaviours above. Their passing exit codes do not certify correctness.

Local evidence at handoff was in `target/kura5/` under the integration
worktree. `m7final.log` and `m-ext.log` contain the two suite results.
`review1.log` and `review2.log` cover ownership and service writes.
`review3.log` covers the three restore observations. The temporary
`review_*` tests were in the disposable source copy under `target/d/`.
These build artifacts are untracked and may disappear on cleanup.
Keep future fault checks on disposable images, away from the persistent
development disk and personal account data.
