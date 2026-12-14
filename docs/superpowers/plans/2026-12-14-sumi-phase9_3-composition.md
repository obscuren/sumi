# Phase 9.3 — Composition implementation plan

[Master plan](2026-12-14-sumi-phase9-desktop-master.md) · [Design](../specs/2026-12-14-sumi-phase9_3-composition-design.md) · Integration base `bc58f232`

## A. Render a stack safely

1. [ ] Add wire and host tests first. Negotiate the alpha feature by
   intersection in `crates/sumi-proto/src/window.rs`. Keep old wire images
   valid and reject unknown formats. Extend `sumi-window/src/transport.rs`
   with explicit opt-in. Reject unnegotiated formats at the server.
2. [ ] Carry format through registration, admission and the private copy.
   Test alpha 0, 1, 128 and 255, invalid colour components and channel
   permutations. Do not retain references to client memory.
3. [ ] Extend `windowd/src/{lib,damage,render,interaction}.rs` with an
   ordered stack and separately owned backing store. Invalidate bounds on
   move, resize, reorder and removal. Preserve existing single-window
   controls and cursor behaviour. Compare a seeded trace with full redraw
   and check that opaque coverage skips hidden content.
4. [ ] Run protocol, transport and compositor host tests, cross-build and
   replay the real seat check. Commit with rendering evidence.

## B. Route concurrent applications

1. [ ] Test distinct IDs, ownership and budgets, wrong stamps, failure
   rollback and clean retirement. Change `windowd/src/program/hub.rs`
   and `windowtest/src/controller.rs` to supervise independent launch jobs.
   Keep the basic endpoint separate from the controller. Check channel
   costs and configured limits in `user/testconf/desktop-window.conf`.
2. [ ] Dispatch by exact connection and launch. Preserve order across
   capture, activation and loss. Acknowledge only represented commits.
   Bound each turn and suppress requests from covered clients until exposed.
3. [ ] Add a disposable QEMU scenario in `xtask/src/desktop`. Launch two
   real processes. Check blend pixels, raise and move, regain exposed
   content, cover and reveal, close either window, switch seats and type.
   Stress quotas, stalled reads, resizing, owner death and replacement.
4. [ ] Measure the new path at both resolutions, compare with 9.2, rerun
   the complete suite and update `docs/invariants.md` and the master plan.
   Commit on the existing branch.

## Review and rollback

The current scene has a single content vector, the launcher waits for a
single child and seat completion is applied to the sole live client. All
three assumptions must change together for B. Keep D's original cases
as compatibility checks. A stale PID, an unrepresented completion or a
pixel mismatch fails the milestone. If the image fails, reproduce on a
fresh test disk and keep the normal boot independent. Revert B before A
if rollback becomes necessary. No change to a user's persistent disk.
