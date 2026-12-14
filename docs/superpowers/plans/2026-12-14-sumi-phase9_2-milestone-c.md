# Phase 9.2 C — the first independent graphical application

14 December 2026 · [Implementation plan](2026-12-14-sumi-phase9_2-first-window.md) · Tasks 8–10 · Based on `7dea29b`

## Try it

Run `cargo xtask desktop` in the Phase 9 worktree. Click inside the QEMU
window. Wait for **6 desktop** on the trusted row. No login is needed.
Use Option for Alt on a Mac and hold Fn if the function keys need it.

| Input | Expected result |
|---|---|
| Ctrl+Alt+F6, release the modifiers, then F5 | A new process opens **Colour study**. The arrow starts over its title. |
| A | The cream square turns dark. Hold the key to check that repeats do nothing. Press again to reverse it. |
| Ctrl+Alt+F12, then Ctrl+Alt+F6 | The same process and colour state return. It gets a fresh focus epoch and a redraw opportunity. |
| Plain F4 | A close request reaches the client. The client destroys the surface, then exits. The empty desk returns. |
| Plain F5 | A fresh process and app ID start with the original cream square. |
| Ctrl+Alt+F1 | Return to the console. |

The window covers 488 × 332 pixels at (96,80), including the frame. The
content starts at (100,108). The 30-pixel trusted row belongs to `dispd`.
The title, close target and grip have rendering and hit tests. Drag, resize,
click-to-close and the `sumi-app` callback dispatcher are D work. Stop for
hands-on review here.

## What runs

- [windowtest](../../../user-std/windowtest/src/controller.rs) is a test
  launcher limited to the Desktop image. It opens a private control leaf
  and takes a fresh basic endpoint for each launch. It watches the child
  process itself, checks the single full-width PID in its job and authorises
  that PID, app and UID before opening the child's start gate.
- [windowprobe](../../../user-std/windowtest/src/probe.rs) runs directly
  from `/boot/bin/windowprobe`. It uses the 9.1
  [sumi-window transport](../../../user-std/sumi-window/src/transport.rs)
  with one explicit event loop. It supplies the title and every content
  pixel. SAB discovery, manifest policy and installed `.app` launch are
  [9.5 work](2026-12-14-sumi-phase9-desktop-master.md).
- [windowd](../../../user-std/windowd/src/client.rs) authenticates requests
  on the basic and dedicated surface channels. The binding includes seat
  generation and a never-reused launch number. This slice uses one surface
  per connection. Only [the fixture](../../../user-std/windowd/src/program/hub.rs)
  knows the launch and diagnostic keys. It accepts a single controller
  through the supervisor's private nodes. General owner tracking is due
  in 9.4.
- The child inherits UID 0 from this test service. Its fresh job has a new
  app ID. The launcher loads the executable and supplies an empty derived
  view with a 64-page quota. The only startup names are `ctl`, `ns`, `report`
  and `window`. The app checks this list and negative opens of both test
  nodes, the private and public displays, keyboard, mouse and its executable.
  Standard streams are null and it has no session, terminal marks or job
  handle. This exercises capability isolation. Per-user launch policy is
  still pending.

## Ownership and limits

A free mapping lends exclusive pixels to the client. Dropping an unsubmitted
lease cancels it. The server validates registration, serial, geometry, damage
and commit ID before allocating a candidate. It creates a fixed-size VMO
charged to the supplied quota, keeps read access and sends a reduced writer.
The two mappings alternate. The server reads at most 64 KiB per port turn,
converts B,G,R,X into the seat format and retains only a complete image.
An unsuccessful read leaves the previous image intact.

A release ends the read. The single commit credit returns on the matching
presentation or discard. A focus reset advances the client input epoch.
Backpressure drops input with an owed reset, retries sends after 20 ms
and retires a peer blocked for two seconds. Closing either endpoint or
observing owner exit retires both. Old notifications cannot retire a
replacement. The seat still has a separate, single outstanding copy.

| Account | Bounds in the test image |
|---|---|
| `windowd` | 5,120 frames and 16 MiB kernel. At 1920 × 1200 the seat costs 2,194 pages. Two 800 × 600 images cost 938 pages, leaving 1,988 before process and allocator costs. |
| Client | 2,048 frames, 4 MiB kernel, one process, two threads. Two 480 × 300 buffers cost 282 pages. Two maximum buffers cost 938. The model admits at most three across sizes and no more than two of the current size. |
| Controller | 4,096 frames and 12 MiB kernel including child jobs. One control watch across launches, one process watch per launch. The transfer check adds a separate child job. |
| Channels | One basic and one surface endpoint per client. Two full incoming directions can consume 8 MiB of payload at the creator before metadata. Replies and events are bounded. The surface outbox holds 12 entries, stops admitting work at seven and suppresses input at four. Excess traffic can disconnect the peer. |

These are configured limits and arithmetic bounds. Measuring worst-case
kernel charges, simultaneous pressure and restart overlap remains part of D.

## Verification

The following three boots passed. The two desktop runs also exercise the
B pointer, driver restart and compositor recovery checks.

```sh
cargo xtask desktop --headless --timeout 48
cargo xtask desktop --headless --large --timeout 48
cargo xtask desktop --headless --control --timeout 48
```

[The runner](../../../xtask/src/desktop.rs) checks the initial, changed,
resumed and replacement images against independently specified colours and
geometry. It checks the empty desk between children. Captures include
`target/sumi/boots/desk/{app,changed}.png` and the corresponding `desk-hd`
files. The app supplies 576,000 bytes for a full frame. Timings below are
individual guest observations in microseconds, in first / A / resume order.
The second interval runs from seat submission to presentation.

| Mode | Seat pages | Read and convert | Submit to shown | Sampled free root frames while open |
|---|---:|---|---|---:|
| 1280 × 800 | 963 | 2705 / 2459 / 2444 | 5005 / 4568 / 3974 | 49,432 |
| 1920 × 1200 | 2,194 | 2717 / 2432 / 2459 | 4775 / 4384 / 4080 | 40,209 |

In the standard run the controller had PID 17 and app 27. The two normal
children had PID/app pairs 27/38 and 28/39. Both exited with zero frames.
The launcher also checks a second controller, a wrong first Hello and
replayed exit notices. The empty-desk diagnostics exercise three more cases.

| Plain key | Check |
|---|---|
| F1 | Kill before authorisation and release the reservation. |
| F2 | Queue a request, transfer both ends and exit with two registered buffers. The controller observes 282 charged frames, reports death and verifies both ends revoked and zero frames. |
| F3 | A second child attempts to use a transferred surface while its owner is alive. The server denies the new sender. |

The targeted host runs passed 392 root-workspace and 163 user-std tests.
The 16 added tests cover wire identity and discard reasons, lease ownership,
geometry and damage, admission, partial failures, late completions and
outbox retry and teardown. Default-feature windowd tests and targeted host
Clippy passed too. The full boot matrix was last run at B. Repeat the
complete release checks at the D gate.
