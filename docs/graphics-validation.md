# Graphics validation after desktop integration

The tested code revision is `43c35858`. It includes Gitea
desktop `2ac6a817` and main `d4543715`. The integrated desktop supplies
the 8 GiB memory support. Stage 1 keeps the existing kernel interfaces,
storage layout, compositor policy and public application protocol.
Mesa, Vulkan, physical scanout, render devices and refresh scheduling
are outside this qualification.

## What passed

QEMU 11.1.4 ran four virtual CPUs per guest. Both Cargo and rustc were
1.98.1. Each row ran standard and large pixel checks, walkthroughs
and login with remount, plus control, terminal, service faults, pressure
and power. The counts include independent checks of the requested device
and accelerator. The last column covers the extra `auto` and omitted
selections on each machine.

| Guest | Explicit devices | Explicit | Automatic selection | Defaults |
| --- | --- | ---: | --- | ---: |
| x86_64 Q35 TCG | VGA, Bochs, VirtIO | 33/33 | VGA | 2/2 |
| aarch64 virt TCG | Bochs, VirtIO | 22/22 | Bochs | 2/2 |
| aarch64 virt HVF | Bochs, VirtIO | 22/22 | Bochs | 2/2 |

* All 83 cases passed. The 20 pixel runs checked 71,219,200 pixels
  across output patterns and verified the boot display's panic page
  20 times. ARM VGA, unknown, repeated and missing GPU values were
  rejected. The 14 walkthroughs recorded zero or one intervening wakeup
  each during their idle check. The selected cases had no service stop timeouts.
* The 49 `desktop` cases ran at 8 GiB. Pixel, pressure and power cases
  ran at 512 MiB. The highest sampled job charges in this matrix were
  11,178 frames and 192,608 kernel bytes for `windowd` and 16,655
  frames and 295,104 kernel bytes for `dispd`. Each maximum is
  independent. The [memory budget](virtio-gpu.md#memory-and-compatibility)
  accounts for queues, handles, images and driver resources.
* The focused suites recorded 1,063 Rust passes including runs with
  `desktop-tests`, plus nine Python tests. The plan's strict xtask
  and two target-specific driver Clippy checks passed. An earlier
  opt-in SDK check built and ran an external bundle on both guests.
* Seven additional `doom-boot` runs each exercised the desktop and
  console with the existing local configuration. All 14 boots passed.
  Their logs reported the requested device and accelerator. The test
  used the repository's pinned source `e257a095`. Game data stays local.

The complete `cargo xtask test --all-arch --jobs 1` run passed on
17 December 2026. All 5,450 tracked files in the test archive matched
`43c35858`. The two main kernel batches passed 457 x86 and 441 ARM
tests. The log contains 97 `boot passed` markers. Some tests use
multiple boots. The run included both pressure checks, the ARM boot
matrix, x86 → ARM → x86 disk exchange, HVF services, login and remount
at both resolutions and HVF desktop power-off.

An earlier combined run failed the ARM loader's shared-image allocation
sweep. It measured five frames shared and eight copied, a difference of
three where the test expected two. The unchanged loader passed 20 focused
repetitions, the standalone ARM suite and the final combined run. The last
run measured five and seven frames on ARM. The cause of the earlier
discrepancy remains unknown. No checks were relaxed to pass it.

### Pixel references

The complete patch PPM files were byte-identical across all seven
explicit configurations at each size. Each VirtIO fallback, restored
mode and recovered image matched its original patch digest. The six
automatic and omitted cases matched the standard patch. The SHA-256
values below include the QEMU PPM header. Use the runner's pixel
comparisons when the encoding differs. Panic checks use the visible
page contents because diagnostic text can change. They use separate
kernel test boots before driver startup. Loss after handoff is covered
by device and service recovery. There is no live desktop panic injection
in this suite.

| Captured image | SHA-256 |
| --- | --- |
| 1280×800 patch | `2a2aa1e7e52962fdf64114d1291c3150f9033e04472465a472105bf6346566ec` |
| 1920×1200 patch | `279a0454418ac934a9ddfeaa7102fddf5edaa9ac4bbd66165c060bdd22ea8b03` |
| 640×480 mode | `a6087ec5178c7619d8136de2aa159dde7161d56f9e4c3b899b7165935d0353d8` |
| 1280×800 cleared | `d4e96a65fd4f8e97bc1d762fc90cf2593bc2efb53a3125a72502fdae0f09395c` |
| 1920×1200 cleared | `85951969e246e65ac15ea1f8fc8de9dd933758ada2a9cadd2d3f5e7e66c9fc1c` |

## Login, restoration and startup

The display service sends the one-shot request at boot. Init can spend
up to 30 seconds opening the system configuration before it processes
that request. The old registration timer could expire while the system
was still mounting. In the ARM TCG VirtIO pressure case this happened
before the pool mounted at 25.779 s. The subsequently registered desktop
correctly stayed in the background.

Only a graphical splash waits for the private login service's first
authenticated, accepted `Ready`. This wait has its own 30-second limit.
The existing 10-second seat registration budget starts at that signal.
These clocks use separate starting points from init's mount deadline.
An expired or cancelled request cannot be revived by reconnecting.
Escape, console selection, input device loss, missing system, shutdown
and loss of the login link cancel automatic foregrounding. An admin
prompt retains priority. The F6 and ordinary desktop startup paths
keep their existing limits. The pressure test still requires protected
entry within 35 seconds of restart.

| Pressure guest | Display | Second mount (s) | Protected entry (s) |
| --- | --- | ---: | ---: |
| x86 TCG | VGA | 7.254 | 7.666 |
| x86 TCG | Bochs | 5.899 | 6.285 |
| x86 TCG | VirtIO | 5.865 | 6.244 |
| ARM TCG | Bochs | 13.795 | 14.360 |
| ARM TCG | VirtIO | 13.953 | 14.495 |
| ARM HVF | Bochs | 9.309 | 9.540 |
| ARM HVF | VirtIO | 9.359 | 9.594 |

All seven 512 MiB pressure cases closed their test pools cleanly, logged
in again and powered off. The timestamps come from guest logs on a shared host.
The new startup sequence makes the dependency explicit. The cost of the
storage operation remains.

Suzuri now consumes activity with the window generation and identifier.
The broker's instance and clipboard session stay separate. This lets a
covered terminal register before it contributes to a displayed frame.
The host test starts with an obscured window and distinct generations,
rejects the wrong generation and checks that opening grants no focus.
The guest checks both mappings and both sizes across the switch and
compares the two restored prompts. A repaint of a sibling cannot stand
in for an additional mapped terminal. The capacity test keeps its
overflow checks active through a visible edit and requires the last
close to drain the application counters to zero.

Both clipboard reference capture and selection now wait for a visible
glyph sample before proceeding. Reusing the earlier prompt or starting
the drag on the unselected word caused intermittent failures. The
samples gate the input sequence. The complete eight-cell comparisons,
cancellation, indicator removal and checks for disclosure before release
remain mandatory.

### VirtIO login at 1920×1200

All entries are from fresh graphical boots followed by remount on the
same disposable disk. Each boot reserved five console slots. Page counts
are for the seat. Free root pages are the lowest observations on each
boot. These include the effects of other services and their allocations.

| Machine | RAM | Images | Seat pages | First slot 1 submission, initial / remount | Free root pages, initial / remount |
| --- | ---: | ---: | ---: | ---: | ---: |
| x86 TCG | 8 GiB | 2 | 4,500 | 184 / 15 | 1,971,700 / 1,967,871 |
| ARM TCG | 8 GiB | 2 | 4,500 | 179 / 15 | 1,975,705 / 1,971,649 |
| ARM HVF | 8 GiB | 2 | 4,500 | 213 / 5 | 1,976,240 / 1,972,281 |
| x86 TCG | 512 MiB | 1 | 2,250 | unavailable | 25,748 / 27,349 |

The 8 GiB checks exercised five concurrent terminals. The compact x86
fixture exercised two. The latter is a deliberate memory limit. Its regression
run retains the reserve and session cleanup assertions.

## Ownership and measurement

On ARM HVF VirtIO at 1280×800 the integrated mixed check took 1,000
measured frames at 243/s and 9,450 µs of host CPU per completion. Input
to backend completion took 2,514 / 4,584 / 6,726 / 7,881 µs at p50 /
p95 / p99 / maximum. The oldest submission took 5.800 ms. None missed
the synthetic 16.667 ms budget. This is a single functional run. Use
the [alternating series](graphics-stage1.md#comparison-method) for
performance decisions.

* The run reported 690 source reads, 233,687,600 source bytes and
  302,317,520 logical seat bytes. Sampled direct submissions each had
  zero display service reads and zero CPU bytes written. Setup plus
  the workload counted 1,005 offers, admissions, completions and
  releases with zero skipped or stale outcomes.
* At driver frame 1,024 the counters included 822 direct updates, two
  selections, one import, three pins, three live resources, 2,057 kicks
  and 1,140 interrupts. Those totals include early private frames.
  The sequential workload reached only one pending submission.
  With the first driver reply withheld, the overlap test admitted the
  second image, switched to the console and checked the restored output.
* The disconnect test held the old reader until a fresh private
  completion. The mode exercise checked 101 full captures across 100
  changes and 100 console transitions. Each retired generation
  returned its seat page charge to zero. At frame 512 the driver had
  recorded 101 imports and 303 pins with three resources live. At
  frame 1,024 those three counters were unchanged.

## The slide of the desktop

When the sheet comes, `windowd` moves every window and paints most of the screen for 0.3
seconds. At 60 frames a second that is 19 frames, and each has 16.7 ms. A slow machine paints
fewer of them, and the slide takes the same time.

`cargo xtask desktop --headless` slides ten times with two windows at 1280x800, and with
`--large` at 1920x1200. For each slide `windowd` writes a line
`slide of … frames in … ms, painted in us: …`. Nothing fails if a frame takes long.

These are the ten slides of each of four boots on 25 December 2026.
All were emulated (`accel=tcg`).

| Boot | Frames in a slide | Shortest slide | Longest slide | A frame took to paint |
|---|---|---|---|---|
| x86, 1280x800 | 4 | 457 ms | 533 ms | 88 to 158 ms |
| x86, 1920x1200 | 3 | 665 ms | 760 ms | 179 to 281 ms |
| ARM, 1280x800 | 5 or 6 | 363 ms | 473 ms | 54 to 91 ms |
| ARM, 1920x1200 | 3 | 490 ms | 506 ms | 133 to 191 ms |

Each frame paints nearly the whole screen again: all that the sheet and the windows cover before
and after the step, which is one rectangle down to the bar. So the time grows with the screen.

Each boot has five more such lines, for the letter and the drags after that. They have 3 to 6
frames, and the longest one took 1171 ms (ARM, 1920x1200). In three boots before the last changes
to the code, with much other work on the Mac, the ten slides had 2 to 4 frames and took up to 850 ms.

No times from a machine that is not emulated are recorded yet.

## Recovery and shutdown

All 41 isolated ARM HVF VirtIO runs used the 8 GiB profile. In addition
to the mixed, mode, overlap and disconnect exercises, allocation rollback
reconstructed the old size with a fresh generation. Twelve cases injected
faults in pin, create, attach, transfer, select, flush, detach, unref and
unpin, plus a stuck command, lost interrupt and stale fence. Twenty fresh
guests each restarted the driver once. A separate boot exhausted the
supervisor restart budget. The driver cannot release backing memory on
the evidence of a timeout alone.

Three cases initiated power-off with a blocked transfer, a
crashed driver or an unavailable replacement. Graphics services exited
in order and the pool closed cleanly. In this synthetic fixture init
killed `windowtest` and `appd` after two seconds each. These three
tests cover graphics and storage shutdown only. The seven independent
`desktop-power` runs check the authenticated shutdown path.

The `--faults` path exercises window service failure and display service
failure separately, including registration rollback and recovery of
the boot head. An earlier disposable ARM HVF VirtIO experiment also
killed the display service with a user logged in at both resolutions.
The login service reported an empty old job. The experiment compared
the restored protected login form, checked refusal of a bad password
and entered a new session. This used a local host harness recorded as
`restart-harness-v2.patch` with the evidence. It is separate from the
normal matrix. See also the [mixed service checks](graphics-stage1.md#ownership-and-resource-checks).

## Reproducing the results

Use the [matrix commands](superpowers/plans/2026-12-16-sumi-graphics.md#test-matrix-and-commands)
and the [fault recipes](virtio-gpu.md#reproducible-stage-1-exercises)
on disposable disks. The integrated desktop commands passed
`--headless --timeout 450`. Even with this option, `desktop-pressure`
and `desktop-power` used fixed overall limits of 390 and 240 seconds
respectively. Stress used 335 seconds. The per-step limits still apply.
Use a separate guest per loss to avoid testing restart exhaustion by
accident.

For the Doom checks, configure the local game as described in
`conf/doom.local.example` with the pinned source present. An isolated checkout can also set
`SUMI_DOOM_CONF` to an existing configuration file. Without these
inputs the runner reports a skip. The offline Python report needs a
saved run with its log and metadata. The small machine has 1 GiB, so its
free root pages are not those of the 512 MiB runs above.

~~~sh
cargo test -p xtask -p sumi-graphics -p sumi-proto -p sumi-virtio -p sumi-config
cargo test --manifest-path user-std/Cargo.toml --target-dir target/user-std-host -p dispd -p windowd -p sumi-window -p sumi-gfx -p suzuri -p sumi-app
cargo test --manifest-path user-std/Cargo.toml --target-dir target/user-std-host -p dispd -p windowd --features desktop-tests --lib
python3 -B -m unittest discover -s xtask/scripts
CARGO_BUILD_JOBS=3 cargo test -p xtask --test cargo_sumi external_build_bundle_run -- --ignored --exact
SUMI_DESKTOP_MEMORY_MIB=1024 cargo xtask desktop --headless --large --login --timeout 450 --arch x86_64 --gpu virtio
CARGO_BUILD_JOBS=4 cargo xtask test --all-arch --jobs 1
SUMI_ARM_ACCEL=tcg cargo xtask ktest sumi_kernel::user::loader::tests::shared_load_out_of_memory_sweep --arch aarch64 --cores 4 --repeat 20
SUMI_ARM_ACCEL=hvf cargo xtask doom-boot --arch aarch64 --gpu virtio
python3 xtask/scripts/graphics-report.py --single target/graphics-evidence/stage1/release-probe-smoke/1
~~~

The local manifest lives under `target/graphics-evidence/stage1/` in
`checkpoint.json`. Its `stage1_matrix` maps cases to runs. Each run
has a `meta` and `run.log` under `<case>/1/`. The manifest preserves
unsuccessful attempts, commands, revisions, tool versions, log digests,
available image hashes, memory observations and timings. Raw logs and
synthetic screenshots stay in ignored build output. All 70 pixel-case
captures had distinct paths and matched their recorded hashes during
verification. Desktop scripts can reuse a filename across boots. The
hash records the capture at the time of the test, even when a later
run has replaced the file. The [measurement notes](graphics-stage1.md)
include both deterministic seeds and the paired timing records.

The original seven handoff checks on `51316725` covered 20,377,600
pixels and seven panic captures. The other 76 reference checks used a
separate archive after development began. The `baseline_matrix` entry records
71 passes out of 83, with four HD login failures, six pressure failures
and two terminal failures. There was no clean full matrix run before
development.

Stage 1 kept automatic selection on VGA for x86 and Bochs for ARM, and
VirtIO 2D opt-in, while incremental pointer-only throughput and host CPU
cost regressed. Stage 1.5 removed both regressions, and the automatic
selection is now VirtIO with the cursor plane; see the
[decision](graphics-stage1.md#decision). Selecting a linear display
again on the next boot needs no change to application files or storage.
