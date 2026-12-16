# VirtIO GPU 2D

Use `cargo xtask --gpu virtio` for the native guest. Add `--arch x86_64`
or `--arch aarch64` to choose another guest. This uses the usual interactive
[desktop disk and account configuration](desktop.md). For disposable boots
use the checks below. Changing the display does not select a different disk.

| Option | ARM virt | x86 Q35 |
| --- | --- | --- |
| `--gpu auto` or omitted | Bochs | QEMU default VGA |
| `--gpu bochs` | Bochs | Bochs |
| `--gpu vga` | Rejected | Standard VGA |
| `--gpu virtio` | VirtIO with Bochs for boot | VirtIO with VGA for boot |

The QEMU device list is checked before interactive launch with an explicit
selection. A missing GPU, failed bind or unsupported pixel layout at startup
is an error. For a runtime driver loss, look for `using boot display` and
`GPU reopened, restoring scanout` on serial.

## Two displays with VirtIO

QEMU console 0 (`scanout`, PCI 00:06.0) is the userspace desktop. The
second console (`bootdisplay`) carries firmware, kernel startup and panic
output. If an early boot looks blank on the first console, check the second
console or serial. QEMU frontends differ in their console controls. The
monitor can capture each with `screendump /tmp/desktop.ppm scanout` and
`screendump /tmp/boot.ppm bootdisplay`. The panic path never needs a GPU
driver, working queues or a userspace round trip. Kernel-only diagnostics
use the firmware display. With one legacy display the same console handles
both stages.

The existing display manager retains its exclusive framebuffer claim. It
clears the boot display on successful handoff. If a running driver fails,
`dispd` copies the current CPU image to that display and continues there.
It retries the device about once a second. After rebinding it clears the
recovery display and sends a full frame to the GPU. This does not switch
the host's selected console.

## Interface and ownership

* Only the VirtIO profile adds the PCI driver and the `/dev/gpu0` binding
  for `dispd`. The driver runs without a namespace. On ARM the ITS permits
  the new slot only for PCI ID `1af4:1050`. Both split queues share one
  MSI-X route. The public window protocol and the original single-image
  seat protocol remain available.
* [The scanout protocol](../crates/sumi-proto/src/scanout.rs) has one
  client. `SetMode` lends a pixel VMO and returns mode and cursor capability
  bits. Width and height describe the visible area. Stride is in pixels.
  BGRX and RGBX use four bytes per pixel. The resource uses the full pitch
  and scanout crops its padding. The client keeps its mapping. The driver
  receives read, write and transfer rights for DMA and no mapping rights.
* `Present` takes a bounded, nonempty rectangle. The driver pins the backing
  pages at bind time. It issues a fenced transfer at the rectangle's byte
  offset followed by a flush, checking the used descriptor, response and
  fence. The client may write again after completion. The display manager
  combines pending damage, batches small console writes and finishes a
  desktop submission before acknowledging it. VGA and Bochs share direct
  framebuffer writes.
* Mode replacement disables the old scanout, detaches and unreferences
  its resources, then unpins them. Device errors trigger reset and driver
  restart. Host display changes are checked on presentation and reassert
  the current logical mode. A running desktop keeps its boot dimensions.
  There is no live desktop relayout or multi-monitor compositor.
* The cursor queue accepts a 64×64 BGRA image, hotspot, moves and hide.
  Hiding releases the image. Upload again to show it. The desktop continues
  to use its existing software pointer on all backends. The driver tests
  exercise cursor commands separately to avoid rendering two pointers.
  All rendering is on the CPU.

## Stage 1 progress

The [graphics plan](superpowers/plans/2026-12-16-sumi-graphics.md) tracks
the remaining stages. The first implementation checkpoint is `e9f17be8`.
Integration at `115b70cb` includes the desktop session through `81ed6f50`.
The generated test profiles opt into client frame timing. The owner
profile keeps that diagnostic disabled.

### Seat and buffer ownership

`windowd` queries the private desktop connection before transferring a
quota. [Seat v2](../crates/sumi-proto/src/window/seat.rs) returns two
charged, tightly packed images and a dedicated channel. Only a bare
`UNSUPPORTED` reply selects the original protocol. A malformed reply
or changed service stamp ends registration.

Each submission carries its generation, seat epoch, sequence and slot.
The [lease table](../crates/sumi-graphics/src/present.rs) tracks results
and releases independently. A successful presentation alone never
authorizes a new writer. The current consumer returns results and
releases in FIFO order. While it reads one image, the producer may
paint the other. The compositor repairs each slot from its own last
scene and computes output damage relative to the preceding submission.
An epoch change invalidates both histories and fences off old readers.

`dispd` copies through private scratch in strips of up to 64 rows and
256 KiB. It services the port between strips. A switch cancels obsolete
work before another source read. Input, protected pixels and the screen
selection stay with `dispd`. Application surfaces keep the existing
retained-copy boundary.

With a boot splash, the hidden log still receives `Shown` and its first
pixel check. Subsequent log traffic no longer repaints the whole splash.
A trusted prompt takes precedence. Cancelling startup restores the
current console from its complete buffer.

### VirtIO completion

The driver owns one command range per queue, a dedicated control reply
page and a bounded request table. Both rings use the shared IRQ. A
normal present defers its IPC reply while the driver handles port
events. The transfer fence permits the dependent flush. Both commands
share the original two-second deadline. A visible cursor move can use
the other queue during a frame. Resource creation, upload, changes of
mode and teardown still run exclusively. A closed peer cannot acquire
another connection's reply or retire a live DMA reader.

The display service still waits for the driver reply before modifying
the private scanout. Removing that wait requires protecting the backing
through device completion and ordering protected transitions in the
driver. Direct seat DMA, arbitrary live desktop modes, GPU composition,
Mesa and Vulkan remain future work.

### Memory and compatibility

The 512 MiB image keeps a 16,384-page margin for other jobs, all five
console slots, both client families and the existing copy credits.
`windowd` reserves 9,070 pages for service, shell, retained pixels and
candidate copies, plus its verified seat charge. Kernel memory remains
34 MiB. Six console images and service overhead fit in 16,384 display
pages. The VirtIO profile budgets 17,920 including the padded private
scanout. Pixel loans charge the borrower's quota.

| Profile | Maximum windowd pages | 1280×800 slots | 1920×1200 slots |
| --- | ---: | ---: | ---: |
| Desktop fixture and terminal, either architecture | 13,570 | 2 | 2 |
| Graphical login, linear display or ARM VirtIO | 13,570 | 2 | 2 |
| Graphical login, x86 VirtIO at 8 GiB | 13,570 | 2 | 2 |
| Graphical login, x86 VirtIO at 512 MiB | 11,320 | 2 | 1 |

The last profile cannot reserve a second HD image alongside the larger
authenticated session and private DMA surface. Its generated
`compact-seat` setting rejects a two-image request above 2,250 pages
before allocation. The login script checks the negotiated pitch, charge
and count on both initial boot and remount. An output pitch of 2,048
pixels never pads the shared desktop images.

The `desktop` command accepts `SUMI_DESKTOP_MEMORY_MIB=512` or
`SUMI_DESKTOP_MEMORY_MIB=8192`. A single selection drives the x86
machine size, generated service limits, image validation and boot checks.
The 8 GiB boot must expose at least 7 GiB of root job frames. The
platform default remains 512 MiB until the shared memory change lands.
The current ARM machine uses `highmem=off` and rejects an explicit
8 GiB request. Its 512 MiB profile already has two HD images.

### Reading diagnostics

F8 and F9 retain the original copy clock. V2 additionally records
`backend` (copy end to backend completion) and `input_to_backend`
(synthetic input receipt to backend completion). Samples report p50,
p95, p99 and maximum in microseconds. With 60 samples the nearest-rank
p99 is the maximum. VirtIO logs cumulative transfer and flush times.
None of these timestamps measures physical scanout or input-to-photon
latency. The historical comparison in [Measurements](#measurements)
predates Stage 1.

### Checkpoint evidence

The pre-change reference is `51316725`. The development runs used
QEMU 11.1.4, four virtual CPUs and disposable disks. Unless marked
otherwise, each guest had 512 MiB of RAM. Both the reference and the
first Stage 1 candidate passed all seven display combinations, each
covering 20,377,600 checked pixels and seven panic captures across
the matrix. The focused host suite passed 721 tests, plus 187 repeated
with `desktop-tests` enabled. The lease tests compare 300,000 transitions
against an independent reader and waiter model. A separate 600-step
compositor test compares repaired slot contents and the display updated
only by FIFO damage against full redraws, including padded scanlines.

| VirtIO fixture | Seat charge in pages | Sampled windowd peak | Sampled dispd peak | Lowest sampled free root pages |
| --- | ---: | ---: | ---: | ---: |
| x86 TCG 1280×800 desktop | 2,000 | 6,164 | 7,837 | 40,651 |
| ARM HVF 1280×800 desktop | 2,000 | 6,157 | 7,842 | 45,132 |

Both runs completed 32 redraws at each of two sizes first with frame
timings enabled and again with them disabled. Each also reported four
resize callbacks. The HD login checks before integration used 2,250
pages on x86 VirtIO and 4,500 on ARM HVF. They recorded at least
24,844 and 27,087 free root pages respectively at the sampling points.
The profile tests separately check the configured caps and reserves.

One x86 VirtIO 8 GiB run reported 2,059,479 root frames and 4,500
charged seat pages. On initial login it presented slots 0 and 1 on
submissions 1 and 2. On remount they appeared on submissions 1 and 3.
Only scripted timing runs log the first successful presentation of each
slot. The 512 MiB regression reported 2,250 pages and a single slot
on both boots. Both profiles retained five console reservations.

The login script compares the 64×19-pixel word at its destination
against the original source. After release it waits up to two seconds
for an exact match, refreshing only the screenshot. Hover and cancellation
still require the destination to be unchanged. The final comparison also
requires the preview indicator to have disappeared.

The ARM HVF VirtIO pressure script exercises a slow system mount at
reboot. Before suppressing covered log damage, the driver had reported
7,168 full-screen updates before desktop registration. On the repeat
it stayed below the first 256-frame reporting threshold. This measures
avoided work. The time to mount the volume still counts against the
unchanged startup deadline.

For the 800×600 incremental workload in the two merged runs, p95 from
input to backend completion was 34.069 ms on x86 and 41.774 ms on HVF.
The interval from copy end to backend completion had p95 values of
1.037 ms and 1.092 ms. The two distributions are measured separately.
These concurrent test boots exercise the counters. Use the paired,
serial runs in section 1.9 of the plan for performance decisions.

## Reproducing the checks

```sh
cargo test -p xtask -p sumi-proto -p sumi-config -p sumi-virtio -p sumi-graphics
cargo test --manifest-path user-std/Cargo.toml --target-dir target/user-std-host -p dispd -p windowd -p sumi-window -p sumi-gfx
cargo test --manifest-path user-std/Cargo.toml --target-dir target/user-std-host -p dispd -p windowd --lib --features desktop-tests
cargo xtask gpu-check --arch x86_64 --gpu virtio
cargo xtask gpu-check --arch aarch64 --gpu virtio
SUMI_ARM_ACCEL=hvf cargo xtask gpu-check --arch aarch64 --gpu virtio --large
cargo xtask desktop --arch x86_64 --gpu virtio --headless --login --timeout 260
SUMI_DESKTOP_MEMORY_MIB=8192 cargo xtask desktop --arch x86_64 --gpu virtio --headless --login --large --timeout 335
SUMI_DESKTOP_MEMORY_MIB=512 cargo xtask desktop --arch x86_64 --gpu virtio --headless --login --large --timeout 335
SUMI_ARM_ACCEL=hvf cargo xtask desktop --arch aarch64 --gpu virtio --headless --login --large --timeout 335
cargo xtask desktop --arch aarch64 --gpu virtio --headless --timeout 260
cargo xtask desktop --arch aarch64 --gpu virtio --headless --faults --timeout 260
cargo xtask desktop-power --arch aarch64 --gpu virtio
SUMI_ARM_ACCEL=hvf cargo xtask desktop-pressure --arch aarch64 --gpu virtio --headless --timeout 390
```

Repeat with the options in the table. ARM headless defaults to TCG.
`SUMI_ARM_ACCEL=hvf` requires a compatible Apple Silicon host and QEMU.
See [ARM launch options](arm64.md). The default test mode is 1280×800.
`--large` requests 1920×1200 for the desktop or GPU check.

`gpu-check` compares every pixel of a full frame with a 93×61 update at
the bottom right. On VirtIO it also modifies a pixel outside the advertised
damage, checks that it stayed unchanged on screen, switches to 640×480,
exercises the cursor, restores the first mode, then deliberately removes
the resource. It checks the recovery image on the boot display, the
restored GPU image and the cleared boot display. A separate deliberate
panic boot checks the panic page's background, status bar and seal on
the firmware display. The test prints paths to the captured PPM files.
Ordinary boots have no diagnostic command endpoint.

The headless desktop walkthrough independently restarts the running GPU
through `devctl`, waits for fallback and a full presentation after rebind,
and continues testing desktop input. `--login` exercises graphical login
and lock. `--faults` runs the desktop fault checks. The panic test covers
kernel output before driver startup, and the recovery test covers loss
during a session. Neither test establishes the cause of the historical
HVF `isv=0` exit.

## Validation on QEMU 11.1.4

The headless matrix used fresh test accounts and disposable disks. All
seven platform and display combinations passed the pixel and panic checks,
graphical login, the desktop walkthrough and the power tests. Both `auto`
paths also passed the pixel and panic checks. The three VirtIO guests
passed live driver restart, damaged-region checks, 640×480 mode replacement
and restoration, fallback and desktop fault injection. ARM HVF also passed
graphical login and the desktop walkthrough at 1920×1200.
The cursor queue checks establish successful command completion. A QEMU
screendump captures the framebuffer, so the appearance of the separate
host cursor was not verified. These tests did not open a native GUI window.

## Measurements

One headless sample on an Apple Silicon Mac with the workspace QEMU
11.1.4, four guest CPUs and 1280×800. The first pair of columns shows mean
guest time per fill and synchronous presentation. The last pair shows
host QEMU process CPU time across each complete loop, sampled with
`ps -o time=` at the serial markers. Values below the 10 ms host sampling
resolution are marked accordingly.

| Guest | Display | Full frame µs | Patch µs | 120 frames CPU ms | 1,024 patches CPU ms |
| --- | --- | ---: | ---: | ---: | ---: |
| ARM TCG | Bochs | 8,838 | 51 | 1,090 | 50 |
| ARM TCG | VirtIO | 2,343 | 511 | 330 | 760 |
| ARM HVF | Bochs | 273 | 1.5 | 30 | <10 |
| ARM HVF | VirtIO | 753 | 351 | 110 | 490 |
| x86 TCG | VGA | 2,874 | 16 | 360 | 20 |
| x86 TCG | Bochs | 2,814 | 16 | 350 | 20 |
| x86 TCG | VirtIO | 3,325 | 337 | 430 | 410 |

Direct framebuffer writes and fenced transfers provide different completion
guarantees. These loops bypass console batching and do not measure displayed
FPS. The host samples include other guest activity and serial timing, and
some boots ran concurrently. VirtIO reduced full-frame time on ARM TCG
in this sample. Its per-update IPC and queue costs were substantial for
small rectangles on every platform. The previous defaults remain in place.

### Desktop workload

The existing `windowd` diagnostic moved a 480×300 surface on a 1280×800
desktop. Each pass ran 60 measured frames after four warmups. The full
case copied 4,096,000 seat bytes per frame. Incremental damage copied
587,448. The input columns show the 95th percentile in milliseconds from
synthetic input to the guest's seat copy timestamp. That timestamp precedes
the GPU fence. The frame loop also waits for the acknowledgement and so
includes driver work. Neither measure captures physical display latency.

| Guest | Display | Full FPS | Incremental FPS | Full input p95 ms | Incremental input p95 ms |
| --- | --- | ---: | ---: | ---: | ---: |
| ARM TCG | Bochs | 36 | 81 | 28.8 | 13.3 |
| ARM TCG | VirtIO | 22 | 49 | 50.8 | 20.6 |
| ARM HVF | Bochs | 33 | 54 | 32.4 | 19.8 |
| ARM HVF | VirtIO | 28 | 52 | 54.3 | 20.4 |
| x86 TCG | VGA | 35 | 119 | 30.0 | 8.8 |
| x86 TCG | Bochs | 29 | 102 | 45.0 | 10.0 |
| x86 TCG | VirtIO | 37 | 107 | 27.6 | 9.3 |

These are single observations collected during the test matrix, with
varying host load. In particular, the ARM TCG fill speedup did not carry
through to the desktop workload. Use repeated runs on an idle host before
choosing a default based on throughput.
