# Phase 9.2 A — first desk on F6

14 December 2026 · [Implementation plan](2026-12-14-sumi-phase9_2-first-window.md) · Tasks 1–5

## Try the desk

Run `cargo xtask desktop` from this checkout. The VM boots to F1. Wait
for `6 desktop` on the trusted bottom row. Login is optional for switching.
On a Mac keyboard, Alt is Option. If macOS owns the function keys, hold Fn
as well. Click inside QEMU to give it the keyboard.

| Action | Expected result |
|---|---|
| Ctrl+Alt+F6 or Super+F6 | Empty warm grey desk with the selected **6 desktop** label. |
| Ctrl+Alt+F12 | Live log screen. |
| Ctrl+Alt+F6, then Ctrl+Alt+F1 | Desk again, then the original console. |
| Ctrl+Alt+F6, release the modifiers, then press F10 once | The test process closes its own endpoint. The previous console returns. Wait for the label to come back, then select F6 again. |

Use `--large` for 1920 × 1200, `--control` for the image without the
compositor and `--headless` for the scripted check. Both F6 chords leave
the front alone in the control. Plain F6 remains an ordinary key. The
desktop has no pointer or application yet. The user review stops here.

```sh
cargo xtask desktop --headless --control
cargo xtask desktop --headless
cargo xtask desktop --headless --large
```

All three commands use real hardware input via the emulated keyboard.
Each launch makes a fresh disk in its own boot directory. They never use
the persistent run disk. The only unlocked test account is `shelltest`
from [the fixture](../../../user/testconf/accounts), running Fude.
The [control configuration](../../../user/testconf/desktop.conf) supplies
the ordinary login stack and five consoles. The live image appends
[one service](../../../user/testconf/desktop-window.conf). Only that image
selects Cargo feature `windowd/desktop-tests`, which compiles the refusal
probes and F10 hook. The default executable omits those checks. Ordinary
`cargo xtask run` has neither a compositor nor a published desktop node.

## Integration and baseline

The implementation started from `7d68989` on
`codex/phase9-1-graphical-api`. No tracked diff, four pre-existing
untracked Phase 9 design and plan files. Kura stage 3 is present. Stage 4
was not merged into this checkout. The images use the existing boot
service loader, system image and Kura account seeding. No change to
storage, frozen code loading, kernel ABI or console attachment ordinals.

Rust 1.98 host, Sumi nightly 2026-12-01, QEMU 9.1.0, q35, TCG multi-thread,
four vCPUs and 512 MiB. `cargo xtask doctor` and the original
`cargo xtask test --boots --jobs 1` passed. These single-run observations
include firmware and fixture work in elapsed boot times. The copy column
is the existing display startup benchmark. It does not measure application latency.

| Baseline | Resolution | Root frames | Frame copy | Boot check |
|---|---|---:|---:|---:|
| Normal | 1280 × 800 | 92,905 | 1.4 ms | 2.7 s |
| Consoles | 1920 × 1200 | 95,229 | 3.3 ms | 24.2 s |
| Login | 1920 × 1200 | 92,136 | 3.3 ms | 26.5 s |

## Ownership and recovery

- D3, D7, D8, D11 and N10 in [the ledger](../../invariants.md) apply.
  `dispd` owns the framebuffer, input, chords, status row and prompts.
  Its six existing connections retain their ordinary tickets. The extra slot
  stores trusted prompts only. `Attach(6)` remains invalid. A zero ticket
  can address the front desk for a trusted prompt. The box suspends the desk.
- The supervisor publishes a dedicated node. The namespace grants just
  `/admin/display/desktop` to `windowd`. Its open creates and funds the
  registration pair. The supervisor's NODE open and namespace-forwarded
  leaf open are different checks. `dispd` compares the full opener stamp
  against the attaching sender and each raw message. The reply returns
  a reduced writable pixel handle and the dedicated endpoint. Closing the
  bootstrap does not detach the seat.
- `dispd` creates and funds the raw duplex channel. It holds a READ-only
  pixel handle. `windowd` holds the write mapping and a READ-only quota
  monitor. Only a validated submission may initiate a read. At most
  256 KiB is read per port turn. All damage is checked against the
  usable area. A switch, prompt or reset invalidates outstanding work.
  An old acknowledgement releases just its original submission.
- One private watch key per attempt, no reuse. A failed transfer closes
  the handles through the serving loop. Before enabling the seat, check
  the peer after the reply write. Lose the endpoint, lose the seat. The
  fallback is the last live text console, then the first live one, then F1.
  `init` supervises both services separately. Idle seats have no polling
  timer. A blocked send uses 20 ms retries with a 2 s limit. The limit
  revokes this seat only. No process-control grant is involved.

## Budget and follow-up

| Holder | A allocation and bound | Recovery and later work |
|---|---|---|
| `dispd` | Existing 20,480 frames, 4,096 reserved. Default 50% kernel cap, 2 MiB reserved. One raw channel, one seat watch, one pending submission, one outcome, one latest state and at most 64 input records. Reuses copy scratch. | Old watch packets cannot address a new seat. Drop old handles before replacement. Recheck simultaneous console and borrow load under pressure in D. |
| `windowd` | 4,096 frames, 12 MiB kernel, one process, four threads maximum. Seat quota 2,194 pages. One registration pair during startup, then one seat port watch. | At maximum mode 1,902 frames remain under the cap for process, stack, heap and mappings. No second framebuffer. Verify measured transient peaks again before adding retained client storage. |
| Controller | No process, channels, memory or authority in A. | Before C, budget a child job, an exit watch on its actual process handle and a distinct test control channel. A PID or a transferable connection alone cannot establish exit. |
| Application | No process or handles in A. | Two 800 × 600 packed buffers require 938 pages. Budget a transient replacement separately. Retained and candidate copies charge the compositor separately. |

Count each creator-funded pair as up to 8 MiB of payload, plus metadata
and carried handles, across both directions. Each direction is limited to
64 messages of 65,536 bytes and up to 1,024 carried handles. A failed send
retains the sender's handles. This is a conservative exposure calculation,
not an assertion that all queues can fill simultaneously. No app can
open these endpoints. Before exposing any client endpoint in C, measure
per-job high-water marks, restart overlap, the new queues, quotas and
recovery margin. Five login startup slots remain reserved throughout.
Trusted consent remains with `dispd`. A later scoped End program action
needs an independently held process capability.

## Evidence

The headless runner authenticates on F1, switches to F6, F12, F6 and F1,
then tests a foreground peer exit, restart in back and another presentation.
It checks the entire usable image against RGB 143,142,137 and checks for
the face, seal and selection colours in the bottom 30 rows. The console
and log paths report a match against their backing buffers. The login
and control checks use normal authentication. The control image booted
without the compositor before the first live desktop boot.

| Output | Usable pixels and stride | Actual seat quota |
|---|---|---:|
| 1280 × 800 | 1280 × 770, stride 1280 | 963 pages |
| 1920 × 1200 | 1920 × 1170, stride 1920 | 2,194 pages |

The two PPMs in each of `target/sumi/boots/desk` and
`target/sumi/boots/desk-hd` record the first and recovered desk.
The PNGs record the live console, desk, log and restored console.
Local logs in `target/desktop-a` are ignored build evidence and can be
regenerated. The source of the checks is [xtask](../../../xtask/src/desktop.rs).

The protocol and lifecycle fixtures define the application exchange and
exercise its expected ordering on the host. They do not prove an application
can create a surface yet. That requires the independent client in C and
both dispatch paths in D. This gate establishes the display service and
desk. Deliberate compositor hangs, restart exhaustion and machine pressure
remain separate tests in D.

## Verification on the implementation branch

- 526 host tests passed across the protocol, configuration, input,
  supervision, runner, display, window, console and login packages.
- All 30 pre-existing boot cases passed. The expanded boot suite passed
  all 33 cases in an isolated build under this worktree's target directory.
  The four-way run logged 15 account verification timing warnings over
  800 ms, all within the 2,000 ms bound. No thresholds were changed.
- After gating the diagnostics behind the opt-in Cargo feature, built
  both target variants and reran all three desktop boots directly from
  this checkout. The default executable contains neither diagnostic
  string. Only the test image carries the feature.
- In the final desktop boots the root had 92,865 and 92,864 frames
  respectively. About four seconds into the runs, after login, 51,048
  and 41,818 frames remained free. Both runs preserved five login slots.
  These are samples, not peaks. Final per-job stress budgets remain open.
- In the separate interactive QEMU run, used the monitor to send
  Ctrl+Alt+F6, Ctrl+Alt+F12, Super+F6, Ctrl+Alt+F1, then F6 with its
  chord and plain F10. The active desk showed the expected row. The log
  and returned console matched their buffers. After the peer closed,
  F1 returned and the new service registered in back. Selecting F6
  presented the desk again. The interactive disk is a private copy.
- Host tests cover forced acquisition failures, blocked sends, an
  interleaved switch, prompts, epoch invalidation and pitch guards.
  The actual QEMU runner covers wrong handle type, missing handles,
  insufficient quota, a busy registration, namespace denial and peer
  exit. The final test build fills a registration channel with 64 unread
  replies and requests a valid transfer. The service sheds the full
  connection and rolls back registration. The quota monitor returns
  to zero before a fresh registration. Both resolutions passed the check
  before and after the F10 restart. The interactive run preceded this
  additional diagnostic. Upstream device loss and cancelling a real drag
  still need live coverage when the pointer and window exist.
- Clippy reported existing warnings in the privilege codec and a runner
  assertion outside this change.
