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
  MSI-X route. The existing display, seat and compositor protocols stay
  in place.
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

## Reproducing the checks

```sh
cargo test -p xtask -p sumi-proto -p sumi-config -p sumi-virtio
cargo test --manifest-path user-std/Cargo.toml --target-dir target/user-std-host -p dispd
cargo xtask gpu-check --arch x86_64 --gpu virtio
cargo xtask gpu-check --arch aarch64 --gpu virtio
SUMI_ARM_ACCEL=hvf cargo xtask gpu-check --arch aarch64 --gpu virtio --large
cargo xtask desktop --arch x86_64 --gpu virtio --headless --login --timeout 260
cargo xtask desktop --arch aarch64 --gpu virtio --headless --timeout 260
cargo xtask desktop --arch aarch64 --gpu virtio --headless --faults --timeout 260
cargo xtask desktop-power --arch aarch64 --gpu virtio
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
