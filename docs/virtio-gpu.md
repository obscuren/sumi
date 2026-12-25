# VirtIO GPU 2D

`cargo xtask` starts the native guest with VirtIO. Add `--arch x86_64`
or `--arch aarch64` to choose another guest. This uses the usual interactive
[desktop disk and account configuration](desktop.md). For disposable boots
use the checks below. Changing the display does not select a different disk.

| Option | ARM virt | x86 Q35 |
| --- | --- | --- |
| `--gpu auto` or omitted | VirtIO with Bochs for boot | VirtIO with VGA for boot |
| `--gpu virtio` | VirtIO with Bochs for boot | VirtIO with VGA for boot |
| `--gpu bochs` | Bochs | Bochs |
| `--gpu vga` | Rejected | Standard VGA |

With VirtIO the [cursor plane](#cursor-plane) is on unless
`SUMI_CURSOR=software` is set. In the Stage 1.5.5 qualification VirtIO
with the cursor plane did two to three and a half times the mixed work
of Bochs and VGA, at lower CPU, on every guest
([results](graphics-stage1.md#qualification-155)), so it became the
automatic selection. Select `--gpu bochs`, or `--gpu vga` on x86, for a
single legacy display.

The QEMU device list is checked before `run`, `gpu-check`, `desktop`,
`applications-check`, `editor-check`, `elements-check`, `kokoro-check`, `open-check`,
`starter-check`, `desktop-power`, `desktop-pressure`, `screenshot` and `cargo sumi run`.
Other guest launches, such as `test`, start QEMU with the same devices unchecked, so
a missing device fails there when QEMU starts. A missing GPU, failed
bind or unsupported pixel layout at startup is an error. For a runtime
driver loss, look for `using boot display` and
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
`dispd` stops forwarding ordinary input and uses the independent boot head
for recovery. It requests a lock for an authenticated desktop, keeps the
old DMA source untouched and retries the device about once a second.
A new exclusive bind permits a fresh private upload. Its completion
allows input routing to resume. The greeter must still complete its
own paint before it accepts credentials. The host console selection stays
unchanged. A hung physical head cannot be guaranteed to erase its pixels.

## Interface and ownership

* Only the VirtIO profile adds the PCI driver and the `/dev/gpu0` binding
  for `dispd`. The driver runs without a namespace. On ARM the ITS permits
  the new slot only for PCI ID `1af4:1050`. Both split queues share one
  MSI-X route. The public window protocol and the original single-image
  seat protocol remain available.
* [The scanout protocol](../crates/sumi-proto/src/scanout.rs) has one
  client. `SetMode` lends a pixel VMO and returns mode and cursor capability
  bits and advertises optional pool support. Width and height describe the visible area. Stride is in pixels.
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
  the current logical mode. A production desktop keeps its boot dimensions.
  There is no live desktop relayout or multi-monitor compositor.
* The cursor queue accepts a 64×64 BGRA image, hotspot, moves and hide.
  Hiding releases the image. Upload again to show it. The desktop draws
  its software pointer on Bochs and VGA, and on VirtIO built with
  `SUMI_CURSOR=software`; otherwise the [cursor plane](#cursor-plane)
  moves the pointer to this queue.
  All rendering is on the CPU.

## Stage 1 architecture

The [graphics plan](superpowers/plans/2026-12-16-sumi-graphics.md) tracks
the remaining stages. The first implementation checkpoint is `e9f17be8`.
Integration at `115b70cb` includes the desktop session through `81ed6f50`.
The generated test profiles opt into client frame timing. The owner
profile keeps that diagnostic disabled.

### Seat and buffer ownership

`windowd` queries the private desktop connection before transferring a
quota. [Seat v2 and v3](../crates/sumi-proto/src/window/seat.rs) return two
charged, tightly packed images and a dedicated channel. Only a bare
`UNSUPPORTED` reply selects the original protocol. A malformed reply
or changed service stamp ends registration. V2 uses the copy path and
its existing response layout. V3 adds a direct transfer clock. The
request advertises versions 2 through 3. The selected attachment version
authorizes its events. A v3 seat can still use the copied path.
Only the non-graphical VirtIO test service advertises the v3 test
resize bit. The empty desktop fixture requires that bit before treating
F12 as a request to change modes. The bit describes the service protocol
and stays stable if the driver disconnects between query and attachment.
A driver without mode support keeps the current geometry.

Each submission carries its generation, seat epoch, sequence and slot.
The [lease table](../crates/sumi-graphics/src/present.rs) tracks results
and releases independently. A successful presentation alone never
authorizes a new writer. The current consumer returns results and
releases in FIFO order. Only when the last device reader has retired
and the direct transfer succeeded can a v3 DirectDone carry both facts
in one channel write. A full channel retains both obligations. While it reads one image, the producer may
paint the other. The compositor repairs each slot from its own last
scene and computes output damage relative to the preceding submission.
An epoch change invalidates both histories and fences off old readers.

On VGA, Bochs, a legacy seat or a protected view, `dispd` copies through private scratch in strips of up to 64 rows and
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

The display service returns to its port after submitting a private or
direct frame. It can revoke the seat and dispatch a barrier while waiting.
The transfer, scanout selection and flush share one deadline. While work
is pending the driver rechecks both rings at least every 10 ms in case an
interrupt was lost. An idle driver sleeps without a polling timer.

[The pool extension](../crates/sumi-proto/src/scanout/pool.rs) has fixed
64-byte requests. A validated query lets the exclusive display client
import two charged images. Each import transfers two reduced handles.
No frame transfers a handle. The driver tracks damage separately for
each resource. On a resource switch the driver populates the missing
area, selects the resource, then flushes the entire visible region. On
reuse it issues a partial flush. An already queued release can avoid a
switch. Progress never depends on waiting for that release when another
image is available.

The direct path avoids the intermediate seat read and CPU copy. VirtIO
still transfers pixels to its private host resource. Only that private
copy stays selected after the guest writer receives its release. Future
adapters that scan out the original memory must retain a reader until
deselection. CPU rendering, application surface copies and the software
pointer remain in place.

On a protected transition the driver drains both queues and removes
the old selection and cursor before returning a barrier acknowledgement.
Late work cannot reselect an old desktop. Uncertain replies invalidate
the connection. A replacement must complete a private frame before the
old loan may be returned. An unavailable replacement ends the loan by
closing the seat after five seconds, without issuing a writer credit.
During committed shutdown the supervisor's ordered stop replaces that
timeout. The pending loan remains unavailable through peer teardown.

A private upload freezes all writers to its backing. An old password
upload cannot arm the replacement prompt. Ordinary input resumes only
after the covering view is repainted and acknowledged, and input with
older event timestamps is dropped. A lost display cancels pending
password boxes and consent. The one-shot control wake for borrowed
images stays deferred until the output reader has released the backing.
The [invariant](invariants.md) and [ownership tests](../crates/sumi-graphics/tests/)
cover both response orders and blocked channels.

### Cursor plane

Stage 1.5 adds a hardware pointer. Every VirtIO image (`--gpu auto`,
omitted or `virtio`) starts `dispd` with `cursor-plane` unless it is
built with `SUMI_CURSOR=software`, which keeps the software pointer.
`SUMI_CURSOR=auto` or unset selects the plane with VirtIO and the
software pointer with Bochs or VGA. `SUMI_CURSOR=hardware` with Bochs or
VGA, or an unknown value, is refused before boot. A working cursor queue
does not prove that the local QEMU frontend draws the sprite. The
VNC frontend that the guest checks use receives it: the cursor
fixtures below read the arrow from QEMU's VNC cursor channel. QEMU
11.1.4's Cocoa window draws it as well: on 20 December 2026 the owner
moved the mouse over an interactive `cargo xtask desktop --arch aarch64`
(ARM HVF, new default) and saw the arrow follow it.

* **Negotiation.** `dispd` offers [seat v4](../crates/sumi-proto/src/window/seat.rs)
  with the pointer feature only with the profile flag and a live driver
  that reports `CAP_CURSOR` and `CAP_POOL`. `CAP_POST` only enables the
  combined update below. Without it a move travels on its own. Older desktops
  and services still settle on v2 or v3 and keep the software pointer.
  The flag is part of the generated service profile checks.
* **Credit.** `Pointer` carries generation, epoch, serial, the hotspot's
  position in output pixels and the ink and paper colours. The hotspot
  offset within the image is fixed per shape. Both current shapes use
  (0, 0), so `dispd` sends a zero offset. A shape with another offset
  would need `dispd` to supply it. It uses its own single
  credit and never a frame credit or a handle. `PointerDone` reports
  presented or declined. A pointer acknowledgement never retires an image
  or completes an application frame. `windowd` keeps the wanted cursor in
  the live scene and sends the latest state whenever the credit returns,
  so motion coalesces under load.
* **Combined updates.** When a frame and a pointer are both ready,
  `SubmitPointer` carries them in one packet. The driver's `Post`
  request transfers and flushes up to two damage rectangles and moves
  the cursor, then sends one completion. A successful `PostDone`
  releases both credits. Failures and staggered completions stay
  separate. The joined reply is best effort: when the move and the
  frame finish apart, `windowd` gets a `PointerDone` and a `DirectDone`
  instead, so reports must not count every `Post` as one wakeup.
* **Sparse damage (all direct frames).** Independently of the plane,
  every VirtIO direct frame may use `Pair` (`CAP_PAIR`) for two distant
  rectangles. The driver then transfers the two rectangles instead of
  their bounding box, under one loan, deadline and flush. This applies
  with the software pointer too.
* **Shapes and motion.** The arrow and picking shapes come from
  [`sumi-style`](../crates/sumi-style/src/pointer.rs). A shape change
  paints a 16 KiB BGRA image into a fresh VMO in `dispd` and uploads it.
  A move sends only coordinates on the cursor queue. A pure cursor move
  transfers no desktop pixels and flushes nothing.
* **Authority.** Only a successful direct presentation in the current
  epoch enables the plane. A lock, logout, console switch, watch, prompt,
  consent, recovery or seat death changes the epoch. The driver's barrier
  hides the cursor before acknowledging. A pointer for an old epoch gets a
  declined reply. After a failed device command `dispd` revokes the old
  view before it routes any queued input, so that input never reaches the
  old desktop. The emergency console shortcut still works meanwhile.
* **Fallback.** A refused or failed upload or an unsupported mode hides
  any old shape before the reply. On a lost device or driver no hide can
  be acknowledged; the shape goes with the driver's disconnect handling
  or the device reset while the display moves to the boot head. `windowd` then repaints the software pointer
  into the next frame. The fallback fixture refuses the replacement upload
  on purpose and checks that the software pointer appears.
* **Device neutrality.** The interface is position, hotspot, a 64×64
  BGRA image and hide. A physical display controller's cursor plane can
  implement the same contract behind `dispd`.

The guest fixtures `SUMI_GRAPHICS_STRESS=cursor` and `cursor-fallback`
start a host observer on QEMU's VNC cursor channel
([`cursor-report.py`](../xtask/scripts/cursor-report.py)). The observer
checks the shape and colours of the arrow and the pressed shape. QEMU's
device trace checks position and hide. QEMU's screendump omits the cursor, so the
pixel check also requires the desktop image to carry no pointer. Between
two traced moves the fixture requires zero framebuffer or cursor-backing
transfers.

### Memory and compatibility

The small image, for 1 GiB, keeps a 16,384-page margin for other jobs,
all five console slots, both client families and the existing copy credits.
`windowd` reserves 11,344 pages for service, shell, retained pixels and
candidate copies, plus its verified seat charge. Of these, 2,274 are for the
sheet that comes down from the top of the desktop. They are kept whether it
is there or not. Kernel memory is limited to 49 MiB: 4 MiB for the service
and 15 MiB each for two windows and the sheet. The root job has 56 MiB on
this machine. Six console images and service overhead fit in 16,384 display
pages. The VirtIO profile budgets 17,920 including the padded private
scanout. Graphical login adds 2,560 display pages for a frozen HD
dialog backdrop and allocator overhead, at both memory sizes. The
caps of the small graphical image and the margin add up to 97,378
frames for x86 VirtIO, 99,628 for ARM VirtIO and 98,092 for a linear
display. The 1 GiB machine has more than twice that. Its boot must
expose at least 229,376 root job frames. Pixel loans charge the
borrower's quota.

| Profile | Maximum windowd pages | 1280×800 slots | 1920×1200 slots |
| --- | ---: | ---: | ---: |
| Desktop fixture and terminal, either architecture | 15,844 | 2 | 2 |
| Graphical login, either architecture at 8 GiB | 27,000 | 2 | 2 |
| Graphical login, linear display or ARM VirtIO at 1 GiB | 15,844 | 2 | 2 |
| Graphical login, x86 VirtIO at 1 GiB | 13,594 | 2 | 1 |

The last profile keeps one HD image alongside the larger authenticated
session and private DMA surface. Its generated `compact-seat` setting
rejects a two-image request above 2,250 pages before allocation. The
login script checks the negotiated pitch, charge and count on both
initial boot and remount. An output pitch of 2,048 pixels never pads the
shared desktop images.

The small x86 terminal fixture checks a 4,500-page HD seat even
while two Suzuri jobs are live. Limine keeps the boot ELF resident.
The fixture uses `llvm-objcopy --strip-debug` on a separate kernel
copy for the ESP. The full executable stays in the build directory
for debugging. Other images keep their existing boot files. This
recovers about 2,300 pages without reducing service reserves.

The desktop defaults to 8 GiB on x86 and ARM. The `desktop` command
accepts `SUMI_DESKTOP_MEMORY_MIB=1024` or `SUMI_DESKTOP_MEMORY_MIB=8192`.
A single selection drives the machine size, generated service limits,
image validation and boot checks. Each boot must expose at least seven
eighths of its machine as root job frames, 7 GiB at 8 GiB. ARM uses high
memory for RAM and keeps device windows low. The GPU selection stays
independent of RAM size.

At 8 GiB the graphical session allows five apps, six roots and six
transients, and the sheet beside them. The 27,000-page limit covers a
25,504-page HD admission floor including both images. Kernel memory has a
separate 109 MiB limit, of the 120 MiB that the root job has there.
The login job's cap rises by 36,352 frames for desktop clients.
Its reservation stays at 12,648 frames for the service and five console
starts. The desktop client job has no frame reservation.
Smaller images reduce the seat charge without changing the credits
available to applications. The standalone desktop and terminal fixtures
keep their two-client limits at either memory size.

### Reading diagnostics

F8 and F9 keep the original first timestamp field. For CPU copies it
marks the last copy. On direct frames there is no seat copy, so it
marks readiness for driver dispatch. The first interval includes the
queue wait. The wire record has a separate readiness field for direct
frames and carries no CPU copy sample. Both v2 and v3 client callbacks
use actual backend completion. The diagnostics additionally record
`backend` (copy end to backend completion) and `input_to_backend`
(synthetic input receipt to backend completion). Samples report p50,
p95, p99 and maximum in microseconds. With 60 samples the nearest-rank
p99 is the maximum. VirtIO logs cumulative transfer and flush times.
None of these timestamps measures physical scanout or input-to-photon
latency. The historical comparison in [Measurements](#measurements)
predates Stage 1.

### Reproducible Stage 1 exercises

The following opt-in workloads use only the empty, headless test seat.
They leave interactive and standard walkthrough behaviour unchanged.
Since 1.5.5 `--gpu virtio` also brings the cursor plane; the Stage 1
figures were taken with the software pointer, which
`SUMI_CURSOR=software` restores.

```sh
export SUMI_ARM_ACCEL=hvf
for workload in smoke modes rollback overlap loss disconnect bench mixed pipeline paced
do
  SUMI_GRAPHICS_STRESS=$workload cargo xtask desktop --arch aarch64 --gpu virtio --headless --timeout 335
done
```

`smoke` runs a thousand mixed samples and two mode changes. `modes`
alternates the native size and 640×480 a hundred times, then performs
fifty round trips to the console. Every captured pixel is checked.
`rollback` fails the second charged allocation and checks native
reconstruction with a new generation and zero old charges. `overlap`
withholds the first reply, requires admission of another image and
switches to the console before consuming the old response. `loss`
uses a real driver restart from a console. `disconnect` closes the
driver channel after publication, before the display service reads its
first direct completion. `pipeline` (Stage 1.5.3, Ctrl+F11 on the test
seat) changes a 480×300 tile on every frame and makes the next change as
soon as a slot is free, so two images can be with the display at once;
it reports `pipeline frames=600 fps=… high=…` and the time from each
change to the backend's completion. `paced` (Stage 1.5.4,
Ctrl+Shift+F11) makes the same changes under the desktop's frame pace and
reports `pipeline paced frames=600 fps=…` and requires at most 65
frames a second. The other exercises measure
capacity and run unpaced. `bench`, `mixed`, `pipeline` and `paced` also
accept linear displays.
For 1920×1200 add `--large`. Use `SUMI_ARM_ACCEL=tcg` for emulation,
or `--arch x86_64` for Q35.

The additional driver tests compile the fault hooks only into the
selected disposable desktop guest. The privileged display service arms
the requested fault over its existing exclusive channel. Test names
refer to the operation interrupted, including a forced lost interrupt,
bad fence and stalled transfer. The shutdown cases initiate a supervised
power-off during a blocked transfer, a driver crash and an unavailable
rebind. The exhaustion case runs through the supervisor restart budget.

~~~sh
for fault in pin create attach transfer select flush detach unref unpin stuck lost-irq stale-fence
do
  SUMI_GRAPHICS_STRESS=fail-$fault SUMI_ARM_ACCEL=hvf cargo xtask desktop --headless --timeout 335 --arch aarch64 --gpu virtio
done
for workload in power-stuck power-crash power-rebind exhaust
do
  SUMI_GRAPHICS_STRESS=$workload SUMI_ARM_ACCEL=hvf cargo xtask desktop --headless --timeout 335 --arch aarch64 --gpu virtio
done
~~~

See [the measurements](graphics-stage1.md) for the frozen reference,
paired timing protocol, stress evidence and limitations.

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

Before the five-app integration, an x86 VirtIO 8 GiB run reported 2,059,479 root frames and 4,500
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
avoided work. At that checkpoint, mount time consumed the seat
registration budget. The [integrated startup checks](graphics-validation.md#login-restoration-and-startup)
now allow up to 30 seconds for the login service to signal readiness
before the 10-second registration deadline starts.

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
cargo xtask desktop --arch x86_64 --gpu virtio --headless --login --large --timeout 450
SUMI_DESKTOP_MEMORY_MIB=1024 cargo xtask desktop --arch x86_64 --gpu virtio --headless --login --large --timeout 335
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
