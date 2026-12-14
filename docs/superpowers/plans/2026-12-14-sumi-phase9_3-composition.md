# Phase 9.3 — Composition implementation plan

[Master plan](2026-12-14-sumi-phase9-desktop-master.md) · [Design](../specs/2026-12-14-sumi-phase9_3-composition-design.md) · Integration base `bc58f232`

## A. Render a stack safely

1. [x] Add wire and host tests first. Negotiate the alpha feature by
   intersection in `crates/sumi-proto/src/window.rs`. Keep old wire images
   valid and reject unknown formats. Extend `sumi-window/src/transport.rs`
   with explicit opt-in. Reject unnegotiated formats at the server.
2. [x] Carry format through registration, admission and the private copy.
   Test alpha 0, 1, 128 and 255, invalid colour components and channel
   permutations. Do not retain references to client memory.
3. [x] Extend `windowd/src/{lib,damage,render,interaction}.rs` with an
   ordered stack and separately owned backing store. Invalidate bounds on
   move, resize, reorder and removal. Preserve existing single-window
   controls and cursor behaviour. Compare a seeded trace with full redraw
   and check that opaque coverage skips hidden content.
4. [x] Run protocol, transport and compositor host tests, cross-build and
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

## A review

The renderer keeps eight metadata slots. Admission is tighter than this
storage bound. Only the current scene owns pixels. The coverage test walks
horizontal bands and extends a covered prefix across opaque windows. A
one-pixel slit keeps the lower client visible. The full redraw oracle bypasses
this optimisation. Protocol negotiation intersects supported feature bits.
Unnegotiated alpha fails before buffer allocation. The VMO reader copies
16,384 pixels per step and converts opaque input into the display's channel
order. Alpha input stays in premultiplied BGRA order until composition.

The 75 protocol and 38 selected user-std tests passed. The latter include
240 seeded stack changes, all 256 alpha values in three channel orders,
slot exhaustion and reuse, frozen seat pixels, negotiated registration,
adjacent occluders and stride padding. Default-feature tests, focused
Clippy and the Sumi cross-build passed. The standard QEMU boot exercises
the single-client regression before B adds concurrent applications. An
early run stopped at the immediate post-exit assertion. The launcher now
allows up to one second for asynchronous reclamation and reports residual
charges separately from bad exit status. Two subsequent boots passed,
including the bounded-drain build.

## B review before implementation

`sumi_rt::call` discards unmatched replies. Sharing its endpoint between
application supervisors would lose replies or launch notifications. Keep
the notification route separate. Give each launch a private request channel
and process watch. Bind and retire on that same channel with controller
stamp and exact launch identity. A failure closes its own reservation. Loss
of the controller revokes all reservations. Keep the fault controls outside
the application view and use the same release path for both clients.

The chosen live limit is two distinct applications in the 512 MiB image.
Two double-buffered 800 × 600 clients consume 1,876 pages for registered
images. A third old buffer per client raises that to 2,814. The compositor
can hold two retained and two candidate images at once, an additional
1,876 pages on top of the seat. The 9.2 sample reached 3,728 pages with
one client. Include allocator retention and kernel queue charges when
setting the new job caps and repeat the five-console test.
