# Phase 9.2 B — pointer, input recovery and damage

14 December 2026 · [Implementation plan](2026-12-14-sumi-phase9_2-first-window.md) · Tasks 6–7 · Based on `389fd49`

## Try it

Run `cargo xtask desktop` in the Phase 9 worktree. Wait for **6 desktop**
on the trusted row. Click in QEMU to capture input. No login is needed
for switching. On a Mac, use Option for Alt and hold Fn if needed.

| Action | What to look for |
|---|---|
| Ctrl+Alt+F6 or Super+F6 | Ink arrow with a paper outline in the centre of the desk. |
| Move and hold any button | The pointer inverts. Release to restore it. Move to the bottom edge to check clipping above the row. |
| Release the modifiers and tap Space or plain F6 | A square near the upper left cycles through green, ochre and hidden. Holding the key does not cycle it. |
| Hold the button, switch to F12 with Ctrl+Alt+F12, then return to F6 | Same position and marker, released pointer. Let go and press again to engage it. |
| Ctrl+Alt+F1 | Return to the console. |

The arrow, button state and damage path belong to `windowd`. Only the
disposable image enables the marker and diagnostic keys. F7 reports
completed frames. F8 measures partial updates and F9 forces full redraws.
F10 exercises the existing detach and supervisor restart. The coloured
rectangle during measurement is a synthetic surface. No client, window
drag or application callback dispatcher runs yet.

## Recovery

- The failing tests first delivered a press, then dropped the last release.
  At the 1,024-event limit the old implementation delivered 16 stale batches.
  A refused send produced no later message at all. Neither case had another
  interrupt to expose the loss.
- [Input nodes](../../../crates/sumi-input/src/lib.rs) store one owed
  reset per reader outside the bounded queue. Refused delivery schedules a
  20 ms port deadline. Other readers continue. A successful reset precedes
  any remaining batches. Closure discards the connection's debt.
  [The codec](../../../crates/sumi-proto/src/input.rs) preserves `Events`
  at 0x200. `InputReset` at 0x201 has the normal zeroed event envelope and
  one strictly increasing nonzero little-endian u64 generation per connection.
  Unknown or malformed messages close that reader in `dispd`.
- The driver retains physical key and button history on in-band loss.
  [Display state](../../../user-std/dispd/src/state/desktop.rs) releases
  delivered console keys, clears logical ownership and modifiers and
  advances the seat epoch. A blocked seat retains the latest reset.
  [Recovery tests](../../../user-std/windowd/tests/recovery.rs) inject
  faults at both queue boundaries through the real codecs and renderer.
  A released pointer reappears without any fresh input.
- The first QEMU driver restart test failed. A held button reappeared as
  a press on the first motion from the new decoder. The display now waits
  for a break on controls known to be down at disconnect. If a release
  happens entirely during the outage, the next press of that same control
  can be suppressed until its release. The conservative choice prevents
  starting an action from a held key or button.
- [The boot check](../../../xtask/src/desktop.rs) uses real emulated
  keyboard and mouse events. It holds a button across F12 and F1, restarts
  i8042 through the authenticated console, waits for both devices to reopen
  and checks the first motion back on F6. It then releases the button,
  changes the marker, restarts the compositor and checks the fresh desk.
  Pixel checks cover the entire usable output, plus the trusted row's face,
  seal and selection colours.

## Redraw contract

[Damage](../../../user-std/windowd/src/damage.rs) compares the pending
scene with the last acknowledged one. An in-flight scene stays immutable.
Intermediate moves that never appeared need no erase. Distant moves cost
two clipped rectangles. Overlapping bounds merge when the combined box
costs no more. Overflow or unknown history requires a full reconstruction.
A skipped frame waits for a new eligible epoch. The cursor is drawn last.

[The copy loop](../../../user-std/dispd/src/seat.rs) reads narrow spans
row by row and contiguous full-width strips in one read. A turn covers at
most 64 rows and 256 KiB. Independent source and destination counters
measured **1,848 bytes each** for an eight-pixel move at both resolutions
(22 × 21 × 4). An unclipped distant move costs 2,352 bytes. The seeded
test compares 1,000 incremental images with full reconstruction, including
padding, clipping, switches, button changes and overlapping surfaces.

## Measurements

Apple M5 Max, macOS 27.0.1 arm64, Rust 1.98.1 host, Sumi nightly
2026-12-01 release builds. QEMU 9.1.0, x86-64 q35, max CPU, four
vCPUs, multi-thread TCG, 512 MiB, headless. One run per mode. The
1280 × 800 and 1920 × 1200 outputs have usable heights 770 and 1170
respectively and seat strides 1280 and 1920 pixels. Both reserve 30 rows.

Full redraw was measured before implementing damage. The initial large
mode completed 26 cursor updates/s and 24 and 22 moving rectangles/s.
The table repeats full and incremental under the same final executable.
Each case warms up four frames, then counts 60 matching completions.
A guest-controlled stream alternates horizontal movements of eight pixels
as soon as the preceding copy completes. The rectangle moves eight pixels
and is read in full from a charged VMO on each step. Source reads are
0, 576,000 or 1,920,000 bytes per frame. Seat bytes are per frame **in
each direction** from the seat VMO to scratch and scratch to framebuffer.
The larger rectangle covers the cursor at the smaller resolution.

Times are median / p95 in microseconds on the guest monotonic clock.
Preparation includes input handling, composition and encoding with the
source read subtracted. Submit starts just before the channel write.
Both submit and input end at the matching final framebuffer copy in
`dispd`. Input starts on receipt of the synthetic motion by the compositor.
Rate is completed copies per guest second. It excludes host HMP pacing
and cannot predict monitor refresh, physical scanout or hardware latency.

| Output | Path | Work | Seat bytes | Read µs | Prepare µs | Submit µs | Input µs | Copies/s |
|---|---|---|---:|---:|---:|---:|---:|---:|
| 1280 | Full | Cursor | 3942400 | 0 / 0 | 611 / 673 | 16176 / 16381 | 16790 / 17096 | 59 |
| 1280 | Full | 480 × 300 | 3942400 | 1823 / 1922 | 814 / 848 | 14914 / 16196 | 17573 / 18894 | 55 |
| 1280 | Full | 800 × 600 | 3942400 | 6211 / 6452 | 1332 / 1398 | 16201 / 16732 | 23731 / 24312 | 42 |
| 1280 | Partial | Cursor | 1848 | 0 / 0 | 8 / 10 | 135 / 168 | 145 / 178 | 5428 |
| 1280 | Partial | 480 × 300 | 587448 | 1914 / 1952 | 346 / 412 | 4164 / 4262 | 6411 / 6557 | 155 |
| 1280 | Partial | 800 × 600 | 1939200 | 6234 / 6544 | 1088 / 1136 | 10518 / 10842 | 17812 / 18227 | 56 |
| 1920 | Full | Cursor | 8985600 | 0 / 0 | 1368 / 1405 | 36292 / 36672 | 37674 / 38049 | 26 |
| 1920 | Full | 480 × 300 | 8985600 | 1822 / 1866 | 1596 / 1645 | 36173 / 37165 | 39580 / 40632 | 25 |
| 1920 | Full | 800 × 600 | 8985600 | 6113 / 6346 | 2049 / 2103 | 36254 / 36833 | 44379 / 45172 | 22 |
| 1920 | Partial | Cursor | 1848 | 0 / 0 | 8 / 11 | 138 / 165 | 147 / 174 | 5517 |
| 1920 | Partial | 480 × 300 | 587448 | 1925 / 1968 | 369 / 412 | 4076 / 4199 | 6372 / 6507 | 155 |
| 1920 | Partial | 800 × 600 | 1941048 | 6107 / 6384 | 1080 / 1132 | 10335 / 10622 | 17546 / 17931 | 56 |

For the first HMP mouse motion through i8042, the guest measured 579 µs
at 1280 and 521 µs at 1920 from receipt in windowd to the matching
copy. Each is a single functional sample outside the synthetic workload.

The idle check found exactly one initial presentation and zero extra
frames after settling for at least 500 ms. Keep zero idle redraws, 60
cursor copies/s, 30 moving rectangle copies/s and p95 below 50 ms as
engineering targets on this host. The full path misses rate targets at
the larger mode and narrowly misses the cursor target at 1280. Repeat with real client traffic in C and D.

## Reproduce

```sh
cargo test -p xtask -p sumi-input -p sumi-proto -p sumi-config -p sumi-supervise
cargo test --manifest-path user-std/Cargo.toml -p dispd -p windowd -p logind -p consoled --features windowd/desktop-tests
cargo test --manifest-path user-std/Cargo.toml -p windowd
cargo xtask test --boots --jobs 4
cargo xtask desktop --headless --control
cargo xtask desktop --headless
cargo xtask desktop --headless --large
```

539 host tests passed, including 13 added in B. The 11 windowd tests also
passed with the default feature set. All 33 boot cases passed. One account
verification took 980 ms, above the 800 ms warning level and within the
2,000 ms bound. No thresholds changed. After the integration tests and
guest motion timer were added, all three desktop boots passed again.
Clippy reported two pre-existing warnings outside the changed code.

The interactive QEMU walkthrough used a private copy of the tested
1280 × 800 image. Motion and the return from F12 to F6 were visible. Console input overlapped
the interactive button and marker check, so the isolated scripted boots
provide the evidence for those interactions. The live trace is
`live/serial.log` under the evidence directory.

The scripted checks save `desk.png`, `pressed.png`, `moved.ppm`,
`returned.ppm`, `reopened.ppm`, `released.ppm` and `recovered.ppm`
under `target/sumi/boots/desk` and `desk-hd`. Capture stdout and stderr
to preserve the serial trace and benchmark summaries. Local evidence
is under `target/desktop-b`. The user review stops here, before C.
