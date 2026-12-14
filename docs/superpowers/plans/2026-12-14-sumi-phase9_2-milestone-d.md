# Phase 9.2 D — move, resize and close

14 December 2026 · [Implementation plan](2026-12-14-sumi-phase9_2-first-window.md) · Tasks 11–14 · Based on `2c516f13`

## Operate the window

Run `cargo xtask desktop`. Switch from F1 with Ctrl+Alt+F6 or Super+F6.
Release the modifiers. The trusted 30 px status row stays with `dispd`.
This optional image deliberately runs one ordinary window at a time.

| Input | What to check |
|---|---|
| D or F5 on the empty desk | D runs the delegate. F5 runs the explicit loop. Both start a fresh copy of **Colour study**. |
| A | One patch changes per press. Repeats leave it alone. Click the desk and press A to check focus exclusion. Click the window to restore focus. |
| Drag the title | The grab offset stays fixed. The contents move without a new client commit. |
| Drag the bottom-right grip | Content ranges from 160 × 100 to 800 × 600, within the usable area. During a resize the previous image is clipped or padded. |
| Switch to F1 during a drag, release, visit F12 and return to F6 | The old drag is cancelled. Only a fresh press starts another. |
| Press and release on X, or use plain F4 | One close decision, destruction, last-window policy and orderly termination. Releasing outside X cancels. |

The owner tested the live delegate build and reported success. The automated
runs exercise both modes and the fault cases. Subsequent milestones retain
a runnable image and automate the review through 9.10.

## From ELF to callback

[windowprobe](../../../user-std/windowtest/src/probe.rs) receives a private
endpoint and connects to `windowd` using [sumi-window](../../../user-std/sumi-window/src/transport.rs).
The [application](../../../user-std/windowtest/src/application.rs) supplies
both delivery styles. The [dispatcher](../../../user-std/sumi-app/src/lib.rs)
has no graphical transport dependency. Each delivery takes one event either
through a typed delegate method or through polling. Both paths use the same
close and quit decisions. A deferred vote is scoped to the current launch,
window, request and sequence. Losing the desktop invalidates the vote.

A bounded [inbox](../../../user-std/sumi-app/src/inbox.rs) wakes the UI
thread on the same port as window readiness. The worker sends an owned
result. Window state and drawing remain on the UI thread. The example uses
a 128 KiB worker stack. Client pixel storage lives in charged mappings.
Bundle discovery, policy and the application launcher are 9.5 work.

The [grab state](../../../user-std/windowd/src/interaction.rs) resolves each
input at its event position. Client grabs keep signed local coordinates
outside the content. The [server](../../../user-std/windowd/src/client.rs)
coalesces resize proposals over 16 ms. It discards incomplete work on a
size change. A submitted seat copy retains its own serial, extent and
completion. The [renderer](../../../user-std/windowd/src/render.rs)
reconstructs the old and new exposed regions against the last shown scene.

## Reproduce

```sh
cargo xtask doctor
cargo xtask desktop --headless
cargo xtask desktop --headless --large
cargo xtask desktop --headless --control
cargo xtask desktop --headless --faults
cargo xtask test --jobs 4
cargo xtask test --boots --jobs 1
```

[The runner](../../../xtask/src/desktop.rs) drives the emulated devices and
compares PPM captures with independent geometry and colour expectations.
The first two children have distinct PIDs in one generation. Each must
deliver six ordered commits, six releases and six presentations. See
[the verifier](../../../xtask/src/desktop/evidence.rs) and
`target/sumi/boots/desk{,-hd}/desktop.log`. Captures include `drag.ppm`,
`enlarge.ppm`, `shrink.delegate.ppm`, `cancel.delegate.ppm`,
`resized.png`, `unmapped.ppm` and `slow.ppm`. Negative tests change a pixel,
an owner, a release or an outcome and require rejection.

| Test-only input | Evidence |
|---|---|
| S | Three-second first-frame hold with an active loop. The desk stays empty until the first commit. A later blocked read and a second resize invalidate the first reply. F7 fills the real channel. The next epoch reaches the app without another key. |
| T | The last image of a permanently blocked reader can move. F7 fills its queue. The service times out the reader after two seconds and the controller terminates the child. |
| P | Exhaust a real quota, handle table, message queue and creator byte budget separately. Reject bad geometry, quota, registration count, stale serial and damage. Then present 800 × 600. |
| Z, X on an empty desk | Kill at acceptance before reading, or after submission before processing the seat reply. The dead job returns to zero frames. |
| Shift+F8, Shift+F9 | Timed stall, then permanent hang. F1 accepts console input and F12 renders. Switching to F2 lets the separate display service signal the supervisor. |
| Ctrl+Alt+F11, Shift+F11 | Force display recovery, then exhaust compositor restarts. Observe backoff and give-up, switch through F1–F5 and F12. |

The [fault script](../../../xtask/src/desktop/faults.rs) runs on a separate
disposable disk. Only the Desktop variant enables [the supervisor hooks](../../../user/init/src/desktop.rs).
The hang has no resume timer. The service arms its own PID. A message
from the current display child consumes the arm once and `init` verifies
the compositor PID again before killing its job. Its existing supervisor
handles the restart. The five-restart budget spans the entire fault boot.

## Measurements and handoff

The four-job integration suite passed in 536.3 s including the host,
kernel and 34 service boot cases. This run preceded the additional queue
and trace checks. With those checks enabled, serial `desk-off`, `desk`,
`desk-hd` and `desk-faults` took 6.2, 45.7, 50.4 and 22.4 s respectively.
Targeted runs passed 394 root and 177 user-std tests. The following
observations are from the delegate on the serial 512 MiB machine. Each
pair gives service read and conversion time / seat submission to presentation
in microseconds. These are individual samples.

| Display | First 480 × 300 | Enlarge to 544 × 348 | Shrink to 448 × 276 |
|---|---:|---:|---:|
| 1280 × 800 | 2532 / 4810 | 3169 / 5704 | 2147 / 4142 |
| 1920 × 1200 | 2303 / 4618 | 3115 / 5277 | 2065 / 3925 |

Keep the [B timing baselines](2026-12-14-sumi-phase9_2-milestone-b.md)
and [C budget calculations](2026-12-14-sumi-phase9_2-milestone-c.md).
Each maximum image takes 469 pages. The seat plus retained and candidate
images take up to 3,132 of the compositor's 5,120 pages before other costs.
Each full channel direction holds 64 messages. The surface outbox rejects
more input at four pending entries, stops admission at seven and caps at 12.
The test client tolerates a burst of 128 queued events during a request.

The extended 1920 × 1200 case starts four more authenticated shells while
F1 and a maximum-sized client remain alive. All five sessions started,
then the client resumed and changed colour on A. The fallback console
after detach was F5, the last selected console. The first run exposed
an F1 assumption in the runner. The corrected test passed. The smallest
reported free root sample during the starts was 38,369 pages of 92,695.

| Job | Highest sampled frames | Highest sampled kernel bytes |
|---|---:|---:|
| `dispd` | 14,235 | 258,240 |
| `windowd` | 3,728 | 82,016 |
| Controller including child | 1,158 | 204,992 |

The supervisor samples on its existing two-second usage tick. The launcher
also samples its child's job at report boundaries. A measurement after
`wait()` initially found 20,480 kernel bytes still held. Dropping the
process and control handles before the measurement returned this to zero
for normal exits, transfers and forced exits. The launcher checks frames,
kernel bytes, processes and threads after retirement.

For 9.3 retain the full redraw oracle. Recheck all admission charges at
multiple-client scale. Sampled job usage cannot establish instantaneous
allocation peaks or exact outstanding mapping and watch counts. The target
has no per-callback stack high-water reading here. Stale worker delivery
is covered by host tests. The live script launches from F6, and does not
exercise a first launch behind F1. The runner saves named safe captures,
without an arbitrary screen dump on timeout. General owner tracking remains
a 9.4 concern. The private controller is specific to the test image.

A four-job rerun on the final D build passed in 560.9 s, including the
additional console-start and usage checks. The earlier serial run of all
34 service boots took 1,343.0 s.
