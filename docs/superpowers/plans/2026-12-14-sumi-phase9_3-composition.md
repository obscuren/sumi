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

1. [x] Test distinct IDs, ownership and budgets, wrong stamps, failure
   rollback and clean retirement. Change `windowd/src/program/hub.rs`
   and `windowtest/src/controller.rs` to supervise independent launch jobs.
   Keep the basic endpoint separate from the controller. Check channel
   costs and configured limits in `user/testconf/desktop-window.conf`.
2. [x] Dispatch by exact connection and launch. Preserve order across
   capture, activation and loss. Acknowledge only represented commits.
   Bound each turn and suppress requests from covered clients until exposed.
3. [x] Add a disposable QEMU scenario in `xtask/src/desktop`. Launch two
   real processes. Check blend pixels, raise and move, regain exposed
   content, cover and reveal, close either window, switch seats and type.
   Stress quotas, stalled reads, resizing, owner death and replacement.
4. [x] Measure the new path at both resolutions, compare with 9.2, rerun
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

## B implementation and evidence

Each launch owns a supervisor port and a private leaf. The controller's
event stream carries launch requests only. A second leaf cannot retire the
first leaf's reservation. Losing the controller drops both. The stamp is
checked again on every application request. Each turn advances at most
16,384 pixels per client. A pending seat submission can outlive a slot.
Completion matches the surface, commit, seat epoch and submission.

Admission reserves two launches of one surface each. The 7,168-page
windowd job covers 2,194 seat pages, 1,876 retained and candidate pages,
2,048 service pages and 1,050 pages of slack. The 24 MiB kernel cap covers
four channel queues of 4 MiB plus 2 MiB metadata per app and 4 MiB service
headroom. The controller has 6,144 pages and 20 MiB kernel bytes. Individual
children retain the 2,048-page and 4 MiB limits. A third launch fails
before taking an endpoint. These are limits on this image. Additional
surfaces and larger client buffers need new admission calculations in 9.4.

Run `cargo xtask desktop --headless --timeout 120` and repeat with
`--large`. On F6 open the delegate with D or loop with F5. M opens a second
loop client with alpha. A changes the focused client's colour. Click the
exposed title to raise, then F4 to close. The interaction test compares
16 RGB samples across four captures, including transparent, blended and
opaque pixels. It exhausts admission, closes the raised window, times out
a non-reader covering a live app, kills another app between accepting its
resize commit and reading pixels and checks redraw and input on the
survivor. The final controller records death before releasing the test
barrier so that the two diagnostic streams have a defined order.

The 75 protocol tests, 41 selected user-std tests, four desktop runner
tests, configuration check, focused Clippy, cross-build and the fault boot
passed. The two resolution runs below used the 512 MiB machine. The first
two columns give median / p95 synthetic read-through-presentation time
in µs over 60 damaged frames. The last two give individual first-frame
read and conversion / seat submission to presentation times in µs for
the two clients, in launch order.

| Display | 480 × 300 | 800 × 600 | Opaque 480 × 300 | Alpha 360 × 220 |
|---|---:|---:|---:|---:|
| 1280 × 800 | 6579 / 7335 | 17793 / 18229 | 2832 / 5321 | 1382 / 5831 |
| 1920 × 1200 | 6176 / 6233 | 17426 / 17546 | 2667 / 7588 | 1389 / 6363 |

9.2 D's single-client first read cost 2,532 and 2,303 µs respectively.
These samples support keeping bounded private copies. The higher large
seat submit time on the overlapping run warrants another measurement
after extending buffer sizes. On the large boot the highest reported
windowd sample was 3,436 frames and 102,496 kernel bytes. The controller
subtree reached 1,181 frames and 205,088 bytes. The minimum reported
root headroom was 38,654 pages with all console starts exercised. Usage
samples omit short peaks. Keep kernel caps and post-exit drain checks
independent of sampling. Full output profiling and a release soak remain
9.10 work.

The regression runner passed desk-off, desk, desk-hd and desk-faults
in 6.8, 55.9, 73.1 and 23.0 s respectively. Both active resolutions
also passed after ordering the diagnostic before the barrier reply.
The full four-job regression passed in 559.6 s, including 395.2 s for
the boots. The only subsequent 9.3 source change ordered the diagnostic
before the reply, covered by the two active replays.
