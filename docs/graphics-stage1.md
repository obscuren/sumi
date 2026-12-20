# Stage 1 graphics measurements

CPU rendering, one logical output and two independent display protocols.
[Operation and memory budgets](virtio-gpu.md#stage-1-architecture) and
[the acceptance matrix](superpowers/plans/2026-12-16-sumi-graphics.md#test-matrix-and-commands)
describe the supported configurations. See the [integrated results](graphics-validation.md)
for the 8 GiB desktop, compact regression and final release checks.

## Decision

The [Stage 1.5.5 qualification](#qualification-155) found a clear win
for VirtIO with the cursor plane on every guest, so `--gpu auto` and an
omitted option now select VirtIO with the cursor plane on ARM and x86.
The switch landed in a change of its own after Stage 1.5 merged, with
its own matrix run, because it moves every guest run to two QEMU
consoles. `SUMI_CURSOR=software` keeps the software pointer with VirtIO.
On ARM HVF the full desktop and moving surfaces benefited substantially
from eliminating the intermediate seat copy. Cursor-only throughput and
CPU cost had kept VirtIO from being the default until the
[Stage 1.5 cursor plane](#stage-15-cursor-plane) and the console fix of
Stage 1.5.3. Applications still draw on the CPU and submit retained
content.

An operator can select `--gpu bochs` on either architecture or
`--gpu vga` on Q35 for a single legacy display. These routes use the
same seat leases with bounded CPU copies. Switching display profiles
leaves storage unchanged.
No changes to kernel scheduling, virtual memory, driver privileges or
the public application protocol were required.

## Comparison method

The reference is `51316725`. The development series used the branch
through `28fd1fa0` plus the pool implementation under test. The second
also checked for an already queued release before choosing another
image. This permits reuse of a current resource while keeping the other
one available immediately. The reference guest used the old graphics
code with the matching workload and timing markers. Each series alternated
five reference and five candidate runs per workload. The raw series
that encountered a concurrent toolchain construction error was set aside
in full and repeated after serializing that construction.

The host ran QEMU 11.1.4 with four guest CPUs, ARM virt, HVF, host CPU,
VirtIO 2D and a 1280×800 desktop with 512 MiB of RAM. Runs within a
comparison were serial. Other development tests shared the Mac, so
compare within each series. The CPU sample is the host QEMU process
time difference in 10 ms ticks divided by completions. It includes all
virtual CPUs and the device model. Rates are uncapped synthetic work
rates. No refresh clock, input-to-photon timing or physical GPU is
available in these observations.

### Desktop

The table gives medians of five runs in the second series. F9 repaints
the full scene and F8 updates damage. Each case runs four warmups and
60 measured frames. The arrow goes from the reference to the candidate.
The two rightmost columns separate the original guest input diagnostic
from the actual candidate backend completion. The reference clock stops
at CPU copy end. Direct dispatch has no such copy, so the corresponding
field marks readiness to send. The full loop still needs an acknowledgement
to advance. The rate divides 60 by the elapsed seconds up to the
last copy or dispatch readiness. The reference lacks a separate
backend percentile.

| Damage policy and moving surface | 60-frame rate/s | QEMU CPU µs/frame | Input to copy or ready p95 µs | Input to backend p95 µs |
| --- | ---: | ---: | ---: | ---: |
| Full, pointer only | 28 → 199 | 66,833 → 11,167 | 40,330 → 2,923 | 4,283 |
| Full, 480×300 | 32 → 189 | 64,000 → 12,333 | 34,495 → 3,393 | 4,620 |
| Full, 800×600 | 30 → 114 | 69,000 → 21,333 | 34,302 → 6,850 | 8,399 |
| Incremental, pointer only | 311 → 199 | 5,000 → 7,833 | 2,532 → 2,132 | 3,967 |
| Incremental, 480×300 | 43 → 157 | 38,000 → 13,500 | 22,875 → 3,982 | 5,618 |
| Incremental, 800×600 | 23 → 112 | 69,333 → 20,500 | 43,361 → 7,552 | 9,698 |

The first series had the same direction for all six rates. Incremental
pointer throughput fell from 494 to 271 and CPU rose from 3,833 to
8,333 µs. A stable resource avoids most selection commands and full
flushes. The latest traced mixed run issued 30 selections through the
first 1,005 direct completions. Reuse alone did not remove the pointer
regression. Small updates still pay for channel traffic, wakeups and
ordered result and release. A separate measurement of those costs is
needed before attributing the remainder to any one of them.

A third five-pair series combined the direct completion and release
into a single message after both conditions were met. For incremental
pointer updates the median changed from 261 to 207 frames/s and
from 5,000 to 8,667 µs of CPU. Candidate input to backend p95 was
4,077 µs. The same series measured 39 → 132 frames/s at 480×300
and 19 → 100 at 800×600. Combining the messages retained the benefit
on larger updates while the pointer-only blocker remained. Comparison
across these series is sensitive to other host workloads.

### Raw device loops

These measurements bypass the desktop and use the private presentation
path. An earlier sample exceeded the 10% investigation threshold. The
repeat series still showed lower rates, with smaller differences. No
display default is inferred from these numbers.

| Loop | Series | Completions/s | QEMU CPU µs/completion |
| --- | --- | ---: | ---: |
| 120 full frames | First | 1,376 → 1,223 | 833 → 917 |
| 1,024 patches | First | 2,394 → 1,979 | 527 → 635 |
| 120 full frames | Repeat | 1,135 → 1,075 | 1,083 → 1,083 |
| 1,024 patches | Repeat | 1,938 → 1,808 | 664 → 693 |

### Sustained mixed work

F11 mixes pointer-only motion, 93×61, 480×300 and 800×600 updates,
text, scrolling, video-like damage and whole frames. Each run samples
1,000 completions after warmup, with 690 source reads. Each latency
below is in microseconds from synthetic input receipt to backend
completion. The last column counts samples above 16,666,667 ns.
A single run on each configuration illustrates the spread. TCG results
reflect emulation on this host and cannot rank physical processors.

| Guest and output | Completions/s | QEMU CPU µs/frame | p50 | p95 | p99 | Maximum | Over budget |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| ARM HVF VirtIO | 222 | 10,540 | 2,675 | 4,826 | 7,270 | 8,632 | 0 |
| ARM TCG VirtIO | 117 | 20,250 | 5,346 | 12,957 | 20,409 | 36,717 | 42 |
| ARM HVF Bochs | 102 | 18,090 | 6,230 | 31,080 | 38,768 | 46,703 | 212 |
| x86 TCG VirtIO | 292 | 11,390 | 1,383 | 6,677 | 17,561 | 18,390 | 22 |

The longest measured submission-to-backend intervals were 5.77 ms on
ARM HVF VirtIO and 23.68 ms on ARM TCG VirtIO. These include IPC and
execution. The x86 sample predates that extra clock. In both traced
VirtIO cases the job reached two outstanding leases and finished with
1,005 offers, admissions, completions and releases including warmups
and initial paint. No stale or skipped outcomes were recorded. Sampled
direct frames reported zero seat reads and zero CPU bytes written by
`dispd`. The workload's historical `seat_bytes` field counts logical
damage. Actual host transfers and resource switches have separate
driver counters.

## Stage 1.5 cursor plane

[The cursor plane](virtio-gpu.md#cursor-plane) moves the pointer to
VirtIO's cursor queue. A pure move then transfers no desktop pixels.
These series ran on ARM HVF, 1280×800 and the default 8 GiB desktop, with five runs per
configuration and medians reported. CPU per completion is the host QEMU
process time divided by completions, as above. Rates are uncapped
synthetic work rates.

| Configuration | Pointer-only rate/s | Pointer CPU µs | Pointer input to backend p50 / p95 / max µs | Mixed rate/s | Mixed CPU µs | Mixed input to backend p50 / p95 / p99 / max µs |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Bochs, software pointer | 682 | 3,000 | 1,231 / 1,394 / 2,384 | 156 | 12,080 | 3,987 / 20,329 / 25,950 / 30,152 |
| VirtIO, software pointer | 390 | 5,833 | 1,709 / 1,923 / 2,957 | 362 | 6,790 | 1,677 / 3,152 / 4,899 / 5,843 |
| VirtIO, cursor plane | 444 | 5,333 | 1,523 / 1,649 / 1,774 | 375 | 6,520 | 1,612 / 3,084 / 4,766 / 5,586 |
| Stage 1 VirtIO reference build | 429 | 5,500 | 1,579 / 2,029 / 3,096 | 348 | 6,900 | 1,780 / 3,330 / 4,951 / 5,819 |

The maxima are medians of the per-run maxima. The first three rows come
from one build of the candidate before the final review fixes (tree
`89ac7f1e`). Those fixes changed only how a lost output is withdrawn. The
reference row is a Stage 1 VirtIO build with the same workload markers
(tree `e971f71a`, the tree of the Stage 1 merge `c6c61824`). Its runs were interleaved with the cursor-plane runs
in the same rounds. All 5,000 measured mixed updates of the plane series
finished within 16.67 ms at the backend.

Against the Stage 1 build the plane gains little on pointer-only updates
(429 → 444/s, 5,500 → 5,333 µs) and a little on mixed work (348 → 375/s,
6,900 → 6,520 µs). Its main effect is the tail: pointer-only maxima fell
from about 3.1 ms to 1.8 ms. Within the candidate, the software pointer
on VirtIO is slower than either. Per-run ranges are wide (pointer-only
VirtIO runs ranged from 337 to 550/s across the three VirtIO series), so these are small differences. Bochs
still wins pointer-only updates by about half again. **VirtIO and its
cursor plane stay opt-in.** The emulator count of other sessions was not
recorded for these series. Treat small differences as leads.

**Repeat on the committed code.** The series was repeated on the final
reviewed candidate, later committed as `f4202733` (the runs record their
base commit and changed paths, not a tree id), five runs each,
alternating, with no other emulator running during any run (medians of
the per-run values, the maximum column included):

| Series | Rate/s (min–max) | CPU µs | Input to backend p50 / p95 / p99 / max µs |
| --- | ---: | ---: | ---: |
| Bochs, pointer-only | 800 (789–811) | 2,667 | 1,027 / 1,125 / 2,114 / 2,114 |
| VirtIO plane, pointer-only | 550 (387–566) | 4,500 | 1,273 / 1,361 / 1,424 / 1,424 |
| VirtIO soft, pointer-only | 531 (492–545) | 4,667 | 1,312 / 1,387 / 2,299 / 2,299 |
| Bochs, mixed | 189 | 10,130 | 3,345 / 16,101 / 20,735 / 22,897 |
| VirtIO plane, mixed | 459 | 5,450 | 1,339 / 2,301 / 4,005 / 4,144 |
| VirtIO soft, mixed | 459 | 5,500 | 1,362 / 2,491 / 3,910 / 5,008 |

Absolute figures are higher than in the first series because no other
guest competed for the host. The ordering holds: the plane trims the
pointer-only tail, mixed work is a tie, Bochs still leads pointer-only
updates by about 45 %, and Bochs missed 16.67 ms on about 50 of each run's 1,000 mixed
updates (255 of 5,000 in all) while VirtIO missed none. The runs are kept under
`target/graphics-evidence/stage15/c1s-*`.

**Where a move's time goes.** With the plane, a pointer-only update
moves no pixels, and the device command itself is short. The traced
driver averaged about 205 µs per `MOVE_CURSOR` from submission to used
descriptor. The median input-to-backend time of 1,523 µs splits into
about 830 µs from input receipt in `windowd` to a sent update and about
700 µs from there to the backend completion. The first part covers the
input event from `dispd`, the scene update and the seat send. The second
covers `dispd` receiving the pointer, validating the epoch, the request
to the driver process, the virtqueue round trip and interrupt, and both
replies. Most of the remaining time is IPC, scheduling and service wakeups; the
current traces cannot yet separate the three.
It is not pixel work. Bochs does the whole pointer update inside `dispd` with
a 1,848-byte CPU copy and no driver hop, which is why it was faster
here until the console fix below.

**Stage split.** The report also splits the traced direct frames: the
first and every 256th submission, three per run. These traces first came
out badly inflated. The kernel writes every log line, user lines included,
to serial synchronously and holds interrupts off on that core meanwhile
(`kernel/src/klog.rs`). Under HVF each serial byte is a VM exit, so a
traced frame's own diagnostic lines in the driver, `dispd` and `windowd`
slowed the path being measured. Since 1.5.3 the driver and `dispd` keep
a traced frame's lines for 5 ms, past its whole round trip (other
summary lines stay immediate, as checks wait on them), and
`windowd` writes its scene line together with the lease line when the
credit returns. `dispd` also writes a `returned` line with the wake that
delivered the driver's reply (`woke_ns`) and the time its own replies were
sent (`replied_ns`).

| Stage, cursor-plane mixed series (medians, µs) | Before the correction (15 frames) | After (9 frames) |
| --- | ---: | ---: |
| Scene snapshot to readiness | 1,240 | 688 |
| Dispatch to the driver | 125 | 143 |
| Transfer | 275 | 271 |
| Driver start to flush and joined move | 350 | 345 |
| Driver completion to `dispd` handling | 928 | 321 |
| … of which the wake | — | 293 |
| Handling to credit received by `windowd` | 1,019 | 526 |
| … of which before `dispd`'s reply was sent | — | 435 |

The "after" figures are from three runs on the corrected build (series
`t4-mixed-plane-*`, no other emulator running). The all-frame medians above did not
change (input to backend p50 1,340–1,359 µs, 453–460 updates/s), as
expected: only traced frames were slowed. The remaining return costs were
real. About 290 µs passed between the driver's reply and `dispd` waking,
and up to about 430 µs between `dispd` retiring a frame and sending its
credit. Most of both came from the consoles, below.

**Idle consoles (1.5.3).** Temporary stamps in `dispd`'s loop put the
430 µs in one place: the actions `dispd` takes after retiring a frame,
where six `Shown` writes, one to each console, took about 340 µs. The
consoles had not drawn anything new. `alacritty_terminal` names the
cursor's cell as damaged on every call, so each console redrew that cell
and sent `Damage` after every `Shown`. The six consoles and `dispd`
traded the two messages without end, idle or not, on every backend.
`sumi-term` now drops the cursor's cell when it is all that is named and
it looks as before (invariant D14, which notes the insert-mode exception). The traced stages of the cursor-plane
mixed series, three runs each (series `t4-` before, `u1-` after, the
`u1-` build without the change's driver tidy; no other emulator running):

| Stage (medians of 9 frames, µs) | Before | After |
| --- | ---: | ---: |
| Scene snapshot to readiness | 688 | 226 |
| Dispatch to the driver | 143 | 79 |
| Transfer | 271 | 228 |
| Driver start to flush and joined move | 345 | 295 |
| Driver completion to `dispd` handling | 321 | 97 |
| … of which the wake | 293 | 54 |
| Handling to credit received by `windowd` | 526 | 102 |
| … of which before `dispd`'s reply was sent | 435 | 36 |

The whole comparison, repeated on the final tree of the change, three
alternating runs per series with no other emulator running (`v1-*`;
per-run medians, worst maximum, misses over 16.67 ms summed; the
pointer-only runs count no misses, so that column is empty for them):

| Series | Rate/s (min–max) | CPU µs | Input to backend p50 / p95 / p99 / max µs | Over 16.67 ms |
| --- | ---: | ---: | ---: | ---: |
| Bochs, pointer-only | 1,111 (1,091–1,111) | 1,167 | 579 / 928 / 1,089 / 1,184 | — |
| VirtIO plane, pointer-only | 1,364 (1,364–1,395) | 1,167 | 519 / 748 / 1,470 / 1,533 | — |
| VirtIO soft, pointer-only | 1,176 (1,154–1,176) | 1,333 | 582 / 927 / 2,339 / 2,436 | — |
| Bochs, mixed | 419 (419–419) | 2,500 | 1,264 / 6,144 / 10,251 / 11,509 | 0 of 3,000 |
| VirtIO plane, mixed | 1,431 (1,431–1,431) | 920 | 444 / 1,023 / 1,957 / 2,215 | 0 of 3,000 |
| VirtIO soft, mixed | 1,340 (1,332–1,342) | 1,000 | 502 / 989 / 1,954 / 2,355 | 0 of 3,000 |

Against the repeat on the committed code above, every series gained.
CPU per completion fell by more than half in every series, and by about
five sixths for VirtIO mixed work. The ordering of
pointer-only updates changed: the plane now leads Bochs by about 23 %,
where Bochs led by about 45 % before. Bochs mixed work no longer misses
16.67 ms. These are ARM HVF results only. The defaults were left as
they were until the qualification matrix of
[Stage 1.5.5](superpowers/plans/2026-12-16-sumi-graphics.md#155-qualification-and-default-selection)
had run on all backends and architectures.

**Pipelined frames (1.5.3).** Every series above waits for each update
to complete before it makes the next, so at most one image is ever with
the display (`windowd` reports a high-water mark of 1). The `pipeline`
exercise (Ctrl+F11 on the test seat) changes a 480×300 tile on every
frame and makes the next change as soon as a slot is free. Three
alternating runs per series on ARM HVF, no other emulator running
(`p0-pipe-*`; medians of the per-run values, worst maximum):

| Series | Frames/s (min–max) | Change to backend p50 / p95 / p99 / max µs | Images in flight | Slot switches |
| --- | ---: | ---: | ---: | ---: |
| VirtIO plane | 1,680 (1,672–1,681) | 961 / 1,357 / 2,131 / 2,728 | 2 | every direct frame |
| VirtIO soft | 1,678 (1,656–1,679) | 960 / 1,374 / 2,194 / 2,587 | 2 | every direct frame |
| Bochs | 225 (225–225) | 8,579 / 8,822 / 10,619 / 12,502 | 2 | — |

Both slots are in use, and `windowd` paints one while the device works
on the other, with no copy between them. With VirtIO the driver is the
limit. Its mean time per presented frame (first 512 frames):

| Driver time per frame (µs) | Queued | Transfer | Flush | Scanout switch |
| --- | ---: | ---: | ---: | ---: |
| Pipelined, VirtIO plane | 324 | 143 | 96 | 83 |
| Mixed series (`v1-mixed-plane`) | 184 | 113 | 67 | 2 |

Alternating slots costs one `SET_SCANOUT` per frame and a full-frame
flush in place of a damage flush. The driver issues transfer, scanout
switch and flush one after another, each waiting for the device, because
the VirtIO specification guarantees completion only for a fenced command.
Shrinking the flush after a switch to the damage would save about
30 µs a frame, and would rely on the host showing the whole new resource
after `SET_SCANOUT`. Both stay as they are. Bochs is limited by its copy:
`dispd` reads the tile from the seat image one row at a time, so a
traced 480×300 copy made 300 reads of 1,920 bytes and took about 4.3 ms,
while the first full-screen copy moved 4 MB in 16 reads in about 7.7 ms
(7.6–8.2). Fewer,
larger reads for narrow rectangles are a lead for
[Stage 1.5.4](superpowers/plans/2026-12-16-sumi-graphics.md#154-damage-and-frame-scheduling).

**Frame pace (1.5.4).** No display reports its refresh, so a continuous
stream of desktop frames now follows a synthetic 60 Hz grid (invariant
D15). The first change after a pause is painted at once, the cursor
plane is not paced, and the exercises above, which measure capacity, run
unpaced. The `paced` exercise (Ctrl+Shift+F11) makes the `pipeline`
exercise's changes under the pace. Host CPU is the QEMU process's user
and system time between the exercise's first and last report lines, per
second of the exercise (100 % is one host core; QEMU runs four guest
CPUs). One run per series on ARM HVF unless counted, all on the same
tree, with no other emulator running:

| Series | Frames/s | Change to backend p50 / p95 / p99 / max µs | Host CPU |
| --- | ---: | ---: | ---: |
| VirtIO plane, unpaced (2 runs) | 1,784, 1,634 | 933–968 / 1,026–1,582 / 2,120–2,242 / 2,646 | 220 %, 218 % |
| VirtIO plane, paced | 60 | 16,421 / 21,450 / 21,912 / 22,505 | 18 % |
| VirtIO soft, unpaced | 1,563 | 1,004 / 1,584 / 2,513 / 3,247 | 208 % |
| VirtIO soft, paced | 60 | 16,445 / 21,596 / 26,659 / 41,021 | 16 % |
| Bochs, unpaced | 210 | 9,212 / 9,337 / 10,238 / 13,188 | 109 % |
| Bochs, paced | 60 | 21,065 / 27,483 / 28,547 / 29,387 | 36 % |
| x86 TCG VirtIO plane, paced | 60 | 16,243 / 20,428 / 20,960 / 21,159 | 11 % |

Under the pace each frame waits for the next point of the grid, so a
change made just after a frame waits about one interval: the median of
about 16.4 ms is that interval, and the tail of about 21 ms adds the
kernel's 4 ms timer tick. The pace cut host CPU to about a twelfth with
VirtIO and to about a third with Bochs, whose copy costs more per frame.
Paced runs on ARM TCG (60 frames/s) and x86 VGA (59) passed too, with
another emulator running for part of each, so they count as functional
results only.

A first version restarted the interval from each paint. The kernel wakes
a timed wait only on its 250 Hz tick, so every interval rounded up and
the exercise ran at 49 frames per second; the grid fixed that. A second
fault let the unpaced frames of the `smoke` exercise advance the grid by
one interval each, so the next paced frame, the first image after a mode
change, waited out the change's 10 s deadline. A frame painted before
its point now starts a new grid.

Input stays responsive. In the standard walkthrough the first pointer
move after a pause reached the backend in 936 µs (ARM HVF VirtIO),
1,132 µs (Bochs) and 587 µs (x86 VGA), in line with earlier runs; the
x86 VirtIO walkthrough passed with another emulator running and gives no
timing. With the second fault above, the same probe had taken 1.1 to
5.4 s, because the walkthrough's F9 and F8 benches run unpaced just
before it; the walkthrough checks only that the line appears. The same walkthroughs show idle costing nothing: from
the desk's first frame to the probe about 0.9 s later, `windowd`
completed only that frame and woke at most once. Since D14 the consoles
behind the desktop do no work either.

### Qualification (1.5.5)

All runs used tree `4d6257c4` (commit `385a3053`). Their evidence is in
the `m-*` directories under `target/graphics-evidence/stage15/`.

**Functional matrix.** 99 headless runs, one after another, with another
(interactive) emulator running, so they are functional results only.
Seven configurations each ran the pixel, walkthrough and login checks at
1280×800 and 1920×1200 and the control, terminal, fault, memory pressure
and power checks: VirtIO and Bochs on ARM HVF, the same two on ARM TCG,
and VirtIO, Bochs and VGA on x86 TCG. On top of that: the cursor plane
through login (HVF, TCG, x86) and the walkthrough (HVF); the 512 MiB
regression profile through login on HVF and x86; device loss and
recovery on HVF, TCG and x86; overlap, mode changes and
cursor fallback on HVF; Doom on HVF with VirtIO and Bochs, TCG with
Bochs and x86 with VirtIO and Bochs; `--gpu auto` and the option
omitted, which chose Bochs on ARM TCG and VGA on x86 as documented; and
`cargo xtask test --all-arch --jobs 1`. 98 passed. The one failure was
the x86 `fude-tools` boot inside `test --all-arch`: its time-zone check
compares the hour of `date` with a test program's output and ran at
02:59 local time, while the same check passed on ARM in the same run.
It does not involve graphics.

**Timing series.** Three alternating rounds of 13 runs, 39 in all, with
no other emulator running at the start or at any sample during each
run (`foreign=0/0`). Mixed work is the 1,000-completion F11 workload;
"over" counts completions over 16.67 ms, summed over the three runs.
Other columns are medians of three, with the range of rates; latencies
are input to backend, worst maximum shown:

| Guest | Display | Mixed updates/s | CPU µs per completion | p50 / p95 / p99 / max µs | Over |
| --- | --- | ---: | ---: | ---: | ---: |
| ARM HVF | VirtIO plane | 1,387 (1,376–1,424) | 940 | 448 / 1,195 / 2,085 / 2,917 | 0 of 3,000 |
| ARM HVF | VirtIO soft | 1,326 (1,312–1,341) | 1,010 | 511 / 1,018 / 1,987 / 2,350 | 0 of 3,000 |
| ARM HVF | Bochs | 399 (395–419) | 2,630 | 1,338 / 7,729 / 11,021 / 13,812 | 0 of 3,000 |
| ARM TCG | VirtIO plane | 826 (739–829) | 1,640 | 592 / 2,160 / 5,130 / 10,614 | 0 of 3,000 |
| ARM TCG | Bochs | 420 (403–425) | 2,610 | 702 / 10,477 / 12,768 / 14,612 | 0 of 3,000 |
| x86 TCG | VirtIO plane | 640 (626–648) | 1,850 | 425 / 3,579 / 10,321 / 11,143 | 0 of 3,000 |
| x86 TCG | VGA | 293 (291–295) | 3,590 | 673 / 12,948 / 22,103 / 23,364 | 150 of 3,000 |
| x86 TCG | Bochs | 267 (256–308) | 3,990 | 746 / 14,342 / 24,485 / 26,180 | 150 of 3,000 |

The plane did about two to three and a half times the mixed work of
the legacy display on each guest (ARM TCG 2.0, x86 2.2 against VGA and 2.4
against Bochs, ARM HVF 3.5), for about a third to two thirds of the CPU
per completion (ARM HVF 0.36, x86 0.52 against VGA and 0.46 against
Bochs, ARM TCG 0.63), and kept every completion within a 60 Hz
interval. The pointer-only F8 bench (60 completions) on ARM HVF was a
tie within its spread: VirtIO plane 1,463 per second (1,364–2,222),
VirtIO soft 1,500 (1,200–1,818), Bochs 1,579 (1,132–1,622). It did not
reproduce the plane's lead of Stage 1.5.3; the difference lies within
this bench's run-to-run spread. The paced exercise kept within its 65 frames per second
bound on ARM HVF in all six runs: VirtIO plane 59 frames per second,
change to backend 18,328 / 19,129 / 19,259 µs (p50 / p95 / p99), worst
22,927, at 8–18 % host CPU; Bochs 60 frames per second, 21,003 /
25,740 / 26,301, worst 28,920, at 32–43 %. The plane's median of about
18.3 ms is about 2 ms above the single 1.5.4 run (16.4 ms) and its rate
59 rather than 60 frames per second. Both stay within the exercise's
bounds; the cause of the difference was not investigated.

Under the plan's rule, a clear like-for-like win changes the defaults.
Mixed work, frame-time misses and CPU decide it; the pointer-only tie
does not argue against it, since with the plane a pure move transfers
no desktop pixels. The owner chose on 19 December 2026 to switch
`--gpu auto` to VirtIO with the cursor plane in a separate change after
Stage 1.5 merged, so other sessions' guest runs were not moved
mid-series. That change is recorded under
[default switch](#default-switch-155).

### Default switch (1.5.5)

After the merge at `a2a56e38`, `--gpu auto` and an omitted option
select VirtIO with the cursor plane on both guests, with Bochs (ARM) or
VGA (x86) kept for boot and panic output. QEMU therefore shows two
consoles: the desktop on console 0 and the boot display on the other.
`SUMI_CURSOR=software` keeps the software pointer, and `--gpu bochs`, or
`--gpu vga` on x86, selects the single legacy display. The device list is
checked before the desktop and interactive launches listed in
[VirtIO GPU 2D](virtio-gpu.md), so there a QEMU without
`virtio-gpu-pci` is refused with that advice instead of starting a
different display; other guest launches fail when QEMU starts.

The first guest pass, on `a2a56e38` with the switch applied, failed two
x86 boots of the full suite under VirtIO. In the login boot `ramfsd`
reported that the account's ramdisk could grow 0 KiB more, against the
1024 KiB the check requires (VGA runs had at least 4096), and in
`desk-hd` the window test stopped at 1920×1200, as Stage 1's x86 VirtIO
large walk had. The kernel had never returned the memory Limine marks
bootloader-reclaimable, 41 to 60 MiB of the 512 MiB guest, and with
OVMF's share of it and the VirtIO scanout resource too little was left.
Commit `9b84a403` returns that memory once every processor has started
([invariant M16](invariants.md)). Its own pass failed the applications
and editor rows on ARM HVF and x86 TCG: their 8 GiB boot never reported
virtio-blk queues above 4 GiB, because returning the low memory had
moved the frame allocator's next-fit hint below 4 GiB. Commit
`886d453c` leaves the hint where it is.

The final pass ran on QEMU 11.1.4, one run at a time, on `9b84a403`
with that fix and the switch applied. No other emulator was running
when any run started; the five-second samples saw one or two during the
ARM boot suite and the ARM HVF walk with the option omitted, so those
count as functional results.
All 40 runs passed, with the option omitted unless named:

* the x86 suite (`cargo xtask test --arch x86_64 --jobs 1`), with the
  login boot's ramdisk able to grow at least 4096 KiB and `desk-hd`
  passing; the ARM suite under TCG (`SUMI_ARM_ACCEL=tcg cargo xtask test
  --arch aarch64 --jobs 1`), including `long_debug_write_keeps_ticking`,
  which had failed in earlier runs before and after the switch; and the
  ARM boot suite once more on its own (`cargo xtask test --boots --arch
  aarch64 --jobs 1`), since the full suite skips the boots when the
  ARM kernel tests fail;
* the pixel check and pointer walk at both resolutions, on ARM HVF and
  x86 TCG, and both again at the standard resolution with `--gpu auto`
  (the ARM HVF walk also with `SUMI_CURSOR=auto`);
* graphical login (also at the large resolution on ARM HVF), device
  faults and power on ARM HVF and x86 TCG, the control panel and the
  terminal on ARM HVF;
* the cursor fixtures `cursor` (ARM HVF, x86 TCG) and `cursor-fallback`
  (ARM HVF) without `SUMI_CURSOR`;
* pixel, walk, login, faults and power on ARM TCG;
* the walk with `SUMI_CURSOR=software`, `--gpu bochs` on ARM HVF and
  `--gpu vga` on x86 TCG;
* applications and the editor on ARM HVF and x86 TCG, each 8 GiB boot
  reporting both the high frame and the virtio-blk queues above 4 GiB,
  and the paced exercise on ARM HVF.

The same four applications and editor rows also passed with the fix
alone, on the old defaults (Bochs on ARM HVF, VGA on x86). The run
records are in `target/graphics-evidence/`, under `switch`, `switch2`,
`switch3` and `hintfix-legacy`.
QEMU's VNC cursor channel carries the sprite. The Cocoa window draws it
too: on 20 December 2026 the owner moved the mouse over an interactive
`cargo xtask desktop --arch aarch64` (ARM HVF, new default) and saw the
arrow follow it.

## Evidence and reproduction

Use [the full command matrix](superpowers/plans/2026-12-16-sumi-graphics.md#test-matrix-and-commands)
and the [disposable stress exercises](virtio-gpu.md#reproducible-stage-1-exercises).
The recorded guest timeout for desktop checks was 335 seconds, with 390
seconds for pressure and power. Preserve the actual launcher command,
revision, dirty paths, tool versions, start and stop times and exit
result in each run's `meta` next to `run.log`. Local run records are in
`target/graphics-evidence/{51316725,stage1}/<case>/1/`. The logs and
synthetic screenshots are ignored build output. Never use a personal
disk or an interactive session for captures.

~~~sh
python3 -B -m unittest discover -s xtask/scripts
runs=target/graphics-evidence/stage1
python3 xtask/scripts/graphics-report.py --group pair-hvf-virtio-reuse "$runs"
python3 xtask/scripts/graphics-report.py --group pair-hvf-virtio-direct "$runs"
python3 xtask/scripts/graphics-report.py --group raw-hvf-virtio-reuse "$runs"
python3 xtask/scripts/graphics-report.py --single "$runs/verified-v3-smoke/1"
~~~

The offline report checks the actual guest backend, mode, accelerator,
sample counts, ordered CPU markers, monotonic percentiles and matching
revisions within each side. Its comparison input uses alternating
`pair-{ref,new}-<series>-<n>/1` or `raw-{ref,new}-<series>-<n>/1`
directories. A new measurement needs its own series. A recovery in the
measurement window invalidates a direct benchmark. Historical logs with
no device clock cannot supply a backend percentile. Each desktop group
reports the stopping point for `input_p95_us` under `input_clock` for
each side. When one side ends at copy and the other at readiness, that
percentage describes the change in preparation time. Only
`input_to_backend_p95_us` includes the backend completion.

### Correlation and limits

* Application events carry a surface and commit number. The submitted
  scene associates contributors with a generation, epoch and submission.
  Test traces use the guest monotonic clock in nanoseconds. A send
  timestamp taken after the syscall can follow receipt on another core.
* Copied submissions sample first strip, last strip, VMO read count and
  bytes copied, backend completion and release receipt. Direct samples
  replace the strip clocks with dispatch readiness, transfer, optional
  selection and flush. They distinguish the driver's own pool generation
  from the seat generation. The first submission and every 256th
  submission are sampled. A recovered reader carries its old identity
  and retirement time. An abandoned attachment gets no release.
* The oldest interval starts at submission and includes queueing and
  backend execution. A frame over 16.667 ms misses a synthetic 60 Hz
  budget. Hardware vblank, physical presentation and input-to-photon
  timing remain unknown. ARM and x86 TCG results describe these virtual
  machines on this host.
* The first v3 ARM HVF mixed run completed 1,000 measured frames at
  202/s and 11,200 µs of host CPU per completion. Input to backend was
  3,004 / 6,126 / 7,803 / 9,441 µs at p50 / p95 / p99 / maximum.
  The oldest submission took 6.61 ms. All 1,005 loans including setup
  retired with no skips or stale completions. A sequential workload
  reused one slot. The separate withheld-reply test required the second
  image to be admitted before the first reply.

A separate ARM HVF Bochs run captured 16 reads and 4,096,000 copied
bytes for its first full frame. Submission 256 read and wrote 26,492
bytes in 82 reads. The script verifies matching generation, slot,
copy end, backend completion and release before reporting these rows.

On x86 VirtIO with the explicit 8 GiB setting both HD login boots
reported 2,059,116 root frames and five session slots. Both negotiated
a 1,920-pixel seat stride and two slots totalling 4,500 pages. The
first boot used slot 1 on submission 168 and the remount used it on
submission 3. This test precedes integration of the five-app profile.

### Terminal resize under memory pressure

The 512 MiB x86 VirtIO terminal test reproduced a resize failure on
`28fd1fa0` and the candidate. A temporary diagnostic boot showed a
4,456,448-byte allocation refusal in `windowd`. The service had used
6,966 of 13,570 frames. Its parent had claimed 90,953 of 90,979
frames including reservations, leaving only 26 for a 1,088-frame
request. The root's free-frame sample alone hid that limit.

Leaving debug sections out of the disposable x86 terminal boot copy
preserves the full host build. The diagnostic boot had 93,148
root frames. A trial without debug sections had 95,455. The guest retained both
slots and completed the resize. The walkthrough waits for actual
borrower pixels, terminal visibility and launcher presentation before
sending input. The two sibling fixtures expose different strips so
both frames must appear in one capture regardless of stacking order.

### Ownership and resource checks

| Boundary | Check |
| --- | --- |
| Image and ownership | Seed `0xab183ef7` drives 100,000 transitions each at depths one through three. Reader and waiter state are compared against an independent model. |
| Incremental desktop | Seed `0x7d2539a5` drives 600 scene changes. The test compares repaired images, visible pixels and padding against full reconstruction. |
| Allocation and IPC | Host tests unwind each partial pool. The guest fills the bootstrap reply queue, observes peer close and checks the original quota returns to zero. A short VMO in each slot must fail mapping before the real pool is admitted. |
| Mode and seat | The disposable mode fixture checks 100 changes and 100 console transitions. The old quota must read zero after each replacement. A second allocation failure restores the previous size in a new generation. |
| Device loss | Twenty successful restart cycles use fresh guests to respect the supervisor budget. A separate exhaustion test runs through all attempts. Disconnect after publication quarantines a reader until a private replacement completes. |
| Versions | The archived reference image was booted with every proper subset of the three replacement services, then with both directions of v2/v3 seat negotiation. Ten ARM HVF VirtIO runs checked full image contents and excluded direct imports on incompatible combinations. |
| Shutdown | Blocked transfer, driver crash and failed rebind each reached clean storage shutdown with orderly graphics service exits. The test fixture also reported supervisor timeouts for `windowtest` and `appd`. These results cover the graphics stop order only. |

Use [the seat budget](virtio-gpu.md#memory-and-compatibility) for image
pages. The kernel-byte budget separately bounds three creator-paid
queues per application, handle metadata and service allocations. Private
strip scratch is bounded at 256 KiB. The driver keeps the two rings, a
34-page control area for up to 8,640 backing entries, one reply page
and one cursor command page. The optional 64×64 cursor image is four
additional pages. Device pins retain the existing guest pages. Count
their driver records separately from the VMO charge. A barrier retires
the old device import before the next generation is allocated. Report
sampled job peaks as observations, never as a replacement for the
quota calculation or a proof that every interleaving was exercised.
