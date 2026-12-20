# Sumi graphics subsystem · implementation and acceptance plan

**20 December 2026 · Stages 1 and 1.5 merged · VirtIO with the cursor plane is the default · Stage 2 deferred**

Baseline `codex/virtio-gpu-2d` at `51316725`, one commit above the ARM64/HVF integration at `ca0aeabc`. Checkmarks record completed work. Partial items stay open. The two stages have separate acceptance criteria.

| Stage | Deliverable | How to tell it is done |
| --- | --- | --- |
| **1. Graphics architecture with current drivers** | A bounded, asynchronous presentation path for the existing CPU desktop. It runs on VirtIO GPU 2D and the shared VGA/Bochs framebuffer path. | The complete existing desktop runs through the new contracts on both architectures. Pixel, protection, lifetime, reset, memory and performance checks pass. No Mesa, Vulkan, host 3D or board is needed. **Stop here.** |
| **1.5. Integration and presentation performance** | A hardware cursor plane, a leaner presentation pipeline and better damage scheduling on the same drivers, then qualification and a default decision. | [Stage 1.5](#stage-15) gates pass on the integrated desktop. Defaults change only on like-for-like evidence. |
| **2. Iro, Mesa and Vulkan, deferred** | Native rendering on one physical GPU, Sumi window-system integration, accelerated applications and composition, with software recovery. | Real board tests prove device execution, safe sharing, correct presentation, recovery and sustained performance against a reference on the same board. Virtual acceleration has its own results. |

The [display architecture](../../virtio-gpu.md#stage-1-architecture) now includes leased images, asynchronous private uploads, direct transfers, protected transitions and driver recovery. The [evidence ledger](../../graphics-stage1.md) distinguishes implementation checkpoints from final qualification. The automatic selection stayed on VGA and Bochs until Stage 1.5 removed the cursor-only regression; since 1.5.5 it is VirtIO with the cursor plane.

Stage 2 has its own prerequisites, hardware decision and authorization. Stage 1 can ship independently and remains the recovery and compatibility path after Stage 2.

[Design brief](#design-brief) · [Stage 1](#stage-1) · [Stage 1 release checklist](#stage-1-release-checklist) · [Stage 1.5](#stage-15) · [Stage 2](#stage-2) · [Execution and handoff](#execution-and-handoff)

## Design brief

Keep applications, the desktop, the display manager and device drivers in their existing trust domains. Let a producer submit an image, describe the changes and declare when its writes are complete. Let the consumer return ownership once all reads have finished. The producer may be the CPU today or a GPU queue later. A display can read a compatible image directly, receive a copy or use an intermediate conversion. These decisions belong behind the interface.

Three contracts need to survive the first physical port.

1. **Image allocation and import.** Agree on usage, layout and access before allocating. Account for the backing and every reference to it. CPU access is optional.
2. **Execution and ownership.** A completion identifies a particular operation and device generation. A buffer remains busy for as long as any reader, including a display engine, may access it.
3. **Presentation.** The display authority decides which image may appear, where and when. Distinguish acceptance, rendering completion, display feedback and safe reuse. Each has a different meaning on real hardware.

The [OS design, section 7, phase 16](../specs/2026-12-06-os-design.md) names Raspberry Pi as the first hardware family. The model remains open. Use Pi 4 and Pi 5 as design checks. On these boards Mesa's V3D/V3DV rendering stack and the VC4 display driver cooperate on buffer management. They are distinct device functions. [Mesa V3D architecture](https://docs.mesa3d.org/drivers/v3d.html) describes this split. Preserve it even when a virtual device supplies both functions. An ARM or x86 CPU choice must never imply a particular GPU.

### Ownership and boundaries

| Owner | Remains responsible for | Change in this plan |
| --- | --- | --- |
| Kernel | Capabilities, jobs and quotas, VMOs, mappings, ports, IRQs, DMA lifetime, early console and panic | Reuse existing primitives in Stage 1. Stage 2 may need narrowly scoped platform memory and isolation mechanisms. Keep device policy, rendering, parsing GPU command streams and Vulkan out of the kernel. |
| `devd` | Device discovery, device grants, driver lifecycle and quarantine | Preserve PCI ownership and the existing driver restart policy. Introduce platform devices only in Stage 2. |
| `dispd` | Sole framebuffer claimant, active seat, input routing, protected content, display mode and recovery | Own display negotiation, protected image allocation, present admission, queue cancellation and recovery. Keep the display endpoint private. |
| `windowd` | Scene, composition, damage, client accounting, visibility, software cursor, desktop input | Paint into a leased image and correlate outcomes. Keep UI policy independent of CPU versus GPU rendering. |
| Applications and `sumi-window` | Surface lifecycle and bounded client buffers | Existing apps keep their protocol throughout Stage 1. Stage 2 adds an optional import route for rendered images. |
| Display driver | Private device resources, scanout, transfers, cursor, interrupts and reset | Accept registered images and asynchronous presents. Keep PCI details and hardware identifiers local. |
| Iro client library and native render driver | Contexts, submitted work, GPU resources and synchronization | Grant access per authorized client. A render connection never grants display control, raw MMIO, IRQs, DMA authority or another client's buffers. |

```text
Application pixels ──► windowd ──► desktop image + ready signal ──► dispd
                          ▲                                        │
                          └──────── outcome and release ───────────┤
                         private trusted content ─────────────────►│
                                                                  ▼
                                               VirtIO 2D or linear framebuffer

Stage 2 adds application and compositor render queues producing the same
kind of image and ready signal. Only dispd selects images for display.
```

Preserve Sumi's startup graph, ticket and stamp checks, quotas, sealed system configuration, W^X, input ownership, console switching and shutdown order. Keep the software renderer, graphical login, terminal, UI, apps and storage behaviour. Leave KuraFS, recovery formats and desktop feature work with their existing owners. No permanent GPU test control in production images. CPU optimization, general VM work and a compositor rewrite are outside Stage 1.

### Read before editing

- [Current GPU behaviour and evidence](../../virtio-gpu.md), [ARM launch options](../../arm64.md), [desktop release measurements](../../desktop-release.md), [first window ownership rules](2026-12-14-sumi-phase9_2-first-window.md) and [composition](2026-12-14-sumi-phase9_3-composition.md).
- [System invariants](../../invariants.md), especially memory and quota rules, D1–D8, D11 and A7. The [services design](../specs/2026-12-06-sumi-services-design.md) describes the current trust placed in drivers without an IOMMU.
- [Window wire format](../../../crates/sumi-proto/src/window.rs), [scanout messages](../../../crates/sumi-proto/src/scanout.rs), [seat copy](../../../user-std/dispd/src/seat.rs), [display output](../../../user-std/dispd/src/program/output.rs), [GPU lifecycle](../../../user/virtio-gpu/src/main.rs) and [queue transport](../../../user/virtio-gpu/src/transport.rs).

### Baseline facts and consequences

| At `51316725` | Consequence for the work |
| --- | --- |
| `RegisterBuffer`, `Commit`, `Released`, `FrameDone` and `Discarded` already separate client reuse from display outcome. `windowd` retains private client content. | Preserve those guarantees. Directly scanning an arbitrary app's writable mapping would bypass them. |
| `AttachDesktop` transfers a quota, then returns one VMO and a channel. `Desk::outstanding` stores a single submission. `dispd` reads 256 KiB strips and limits each turn to 64 rows. Narrow damage can require a `vmo_read` per row. | The first useful optimization is the seat handoff. Measure row reads, strip copies and queue waits separately. Preserve the opportunity to handle protected input between strips. |
| `SeatShown.time_ns` is sampled at copy completion. The current GPU path waits for transfer and flush before delivering the acknowledgement. | Keep historical copy measurements and add timestamps for driver completion and actual display feedback where available. |
| `SetMode` binds a VMO. The driver uses one primary resource ID, one cursor resource ID, one outstanding command, fixed request and response storage and a shared IRQ. | Separate mode lifetime from buffer lifetime. Async conversion requires per-request ownership of all storage, descriptors and fence IDs. |
| ARM 1920×1200 can have a 2048-pixel pitch. The low-memory guest has 512 MiB and desktop admission is already budgeted for two window families. | Make the stride unit explicit. Account for the entire pool and all transition peaks before adding images. |
| QEMU 11.1.4 in this checkout exposes `virtio-gpu-pci` on both targets. The installed binaries lack the accelerated GPU variants. | The virtual driver can prove the architecture, synchronization and fallback. Physical GPU performance must be measured independently. |

Current tests found a faster raw VirtIO full-frame fill on ARM TCG and slower small synchronous updates on every platform. The desktop timings also include guest CPU, memory, scheduling and IPC costs. Some measurements ran concurrently. Treat those numbers as leads for profiling, never as an acceptance baseline for a new build.

## Stage 1

**Graphics architecture with the current drivers.** Complete 1.1–1.9 on the current GPU branch or a descendant. The numbered tasks are ordered by dependency. Where a gate refers to a later adapter, prove the contract with a fake first, then repeat against the integrated implementation.

### 1.1 Establish the baseline and build the ownership model

**Areas** · `xtask/src/gpu{.rs,/check.rs}`, `xtask/src/desktop{.rs,/evidence.rs}`, `user-std/windowd/src/program/bench.rs`, `user-std/dispd/src/program/output/check.rs`, proposed `crates/sumi-graphics`.

- [x] Start from a clean, isolated descendant of the GPU commit. Record the base, toolchains, QEMU executable and firmware, machine, RAM, CPU, display and accelerator. Recheck changes to `windowd`, `dispd` and image configuration before each integration. Keep changes to shared files in small commits. Use disposable guest disks, accounts and test packages only.
- [ ] Run the Stage 1 matrix below against the unchanged baseline first. Save serial logs, PPM checksums, pixel counts, quota high-water marks and timing distributions under ignored `target/graphics-evidence/<revision>/<case>/<run>/`. Keep production credentials and private screen contents out of the evidence.

  **Historical exception** · All 83 reference cases were recorded.
  Only the seven pixel and panic cases ran before development. The
  remaining 76 ran against the same archived revision later. The order
  cannot be recovered. See [the baseline results](../../graphics-validation.md#reproducing-the-results).
- [x] Add failing tests for reuse before release, completion after a seat switch, a lost notification, an old frame arriving after lock and a buffer one generation behind the latest damage. Reproduce the one-outstanding-frame limitation with a deliberately delayed backend.
- [x] Introduce one small `no_std` and `alloc` compatible library for shared checked image arithmetic, capability negotiation and pure state transitions. Keep serialization in `sumi-proto`, syscalls in adapters, device code in drivers and UI drawing in the existing `user-std/sumi-gfx`. Use a deterministic clock and a fake backend in host tests. Avoid new mandatory services.
- [x] Add correlated test records for client commit, scene snapshot, seat submission, copy start/end, queue wait, transfer, flush, reported presentation, release and recovery. Use generation and submission IDs. Record clock domain and missing stages. Enable detailed tracing only in test builds.

**Gate** · A baseline report exists for the actual checkout. Host tests can drive two buffers through success, delay, refusal, cancellation and reset independently of QEMU. The original matrix passes or has documented reproducible pre-existing failures with unaffected checks still running.

### 1.2 Define the contracts and wire compatibility

**Areas** · `crates/sumi-proto/src/{scanout,window,screen}.rs` and their tests, `crates/sumi-graphics`, `user-std/dispd/src/program/desktop.rs`, `user-std/windowd/src/program.rs`. Names below describe proposed messages. Assign unused ordinals after checking the registry and wire tests.

- [x] Keep existing message lengths, rights and ordinals. Add a versioned query on the privileged desktop bootstrap channel **before** transferring a quota. For the driver, query its capabilities on the existing exclusive `/dev/gpu0` connection. Negotiate each edge independently. Fall back to the old protocol only on a known unsupported response or an explicitly identified legacy endpoint. Reopen cleanly if the legacy endpoint closes on an unknown request. Treat malformed, unauthorized or timed-out replies as failures.
- [x] Use a separate attachment message for the new seat. Keep the existing authority check on `/admin/display/desktop` and keep `/dev/gpu0` out of every other service view. Check this in generated service images on both architectures. Keep `AttachDesktop` and `SeatShown` working for old clients. Never send new events to a peer that did not opt in. Keep public app protocol version 1 and current `sumi-window` behaviour unchanged. Test old/new combinations in both directions.
- [x] Define fixed-width, little-endian records with exact lengths and handle counts. Reject duplicate handles, unknown required features, reserved bits, unexpected handles, overflow, oversized lists, invalid rectangles and unsupported combinations before allocating or pinning. Use existing `Status` codes with documented retryability. Respect the channel ABI and the actual receiver's smaller buffer limits. Close every unconsumed handle on every exit.
- [x] Bind each object to the authenticated connection and a fresh generation. Keep device generation, mode generation, seat epoch, slot ID, submission number, surface serial and app commit distinct. Numeric IDs are local lookup keys. Authority comes from handles and the authenticated connection. Never accept physical addresses or driver-private resource IDs from a client. Retire on counter exhaustion.

| Proposed operation | Request and result | Contract |
| --- | --- | --- |
| Query display | Version range, usages → selected version, modes and limits | Report dimensions, known refresh or unknown, accepted format/layout pairs, alignments, damage limit, queue depth, cursor bounds, supported timing and mode operations. |
| Prepare and activate mode | Current generation, output, mode → validated configuration and new generation on success | Test first, commit once. Keep the existing mode usable if validation fails. Layout belongs to an image, independent of the mode. |
| Create seat pool | Epoch, requested count, quota → actual count and slot descriptors | `dispd` allocates against the producer's quota. Transfer writer handles once. Bind them to this seat only. Roll back the complete pool on partial setup. |
| Register and retire image | Descriptor plus backing handle(s) → opaque slot ID | Import once per generation. Refuse an in-use retirement or defer it until release. Registration never grants scanout control. |
| Submit | Slot, epoch, submission, damage and optional readiness point → accepted or refused | Reserve completion capacity before accepting. A refusal consumes no credit or ownership. A queued channel write alone does not grant permission to reuse a slot. |
| Outcome and release | Submission, generation and result, plus separate release of the slot | Exactly one terminal outcome and one safe release per accepted operation while connected. Allow either to arrive first. On disconnect resolve local waiters as lost and independently retire device references. |
| Cursor and disable | Optional image, hotspot, position and visibility, or output disable | Advertise hardware limits. Hide and retire previous resources on loss or epoch change. Keep the software pointer as the fallback; since 1.5.5 the plane is the VirtIO default and `SUMI_CURSOR=software` keeps the software pointer. |

**Image descriptor.** Include logical extent, named pixel format and byte order, alpha convention, color space, usage flags, storage layout or modifier, backing length, and one to four planes with backing index, offset and pitch **in bytes**. Separate logical crop from allocation extent. Carry CPU access and coherency requirements with the allocation. Use checked 64-bit arithmetic for sizes and offsets, then checked narrowing at an ABI boundary. For linear planes validate row size, alignment, last touched byte, full pitched allocation where required, plane overlap and crop. A tiled layout needs a backend-specific validator. Reject unsupported layouts as a unit. Follow the [pixel buffer exchange rules](https://docs.kernel.org/userspace-api/dma-buf-alloc-exchange.html) for negotiating compatible formats and modifiers.

Stage 1 implements single-plane linear, four-byte display pixels matching the existing BGRX/RGBX conversions. Preserve the client protocol's XRGB and premultiplied ARGB semantics and the driver's distinct BGRA cursor. Convert old pixel pitches exactly once at the adapter. Keep the current desktop size limits even where the wire accepts larger images. Fake devices must exercise an opaque, CPU-unmappable image, incompatible layouts, separate render and display devices, a noncoherent mapping and a display requiring contiguous memory. Do not advertise physical capabilities based on these fakes.

**Gate** · Round-trip and malformed-message tests cover every field and transfer. Include truncated input at each byte, unknown versions, conversion overflow, padded 2048-pixel rows, last-pixel access, hostile plane offsets, unsupported modifiers and old-client compatibility. No handle or credit leak on rejection.

### 1.3 Account for and lease image storage

**Areas** · `user-std/windowd/src/{lib,budget}.rs`, `user-std/dispd/src/{seat,program/desktop,program/output}.rs`, `user/sumi-rt/src/{vm,driver}.rs`, `user/testconf/desktop*.conf`, `xtask/src/image{.rs,/desktop.rs}`.

- [x] Choose the intersection of producer, consumer and allocator requirements before allocating. Ask for CPU-write, CPU-read, render-target, sampled, transfer and scanout usage independently. For incompatible pairs choose one explicit, measured conversion or copy. With no safe path return unsupported. Fence and charge intermediate storage too.
- [x] Start with two tightly packed seat images and bounded FIFO scheduling. Keep a single-image compatibility path. Enable three only after measured missed deadlines justify the memory and an explicit budget passes. Keep a separate `dispd`-private image for protected output and recovery. Do not share that image or framebuffer mapping with `windowd`.
- [x] Use `quota_create`, `vmo_create_charged`, reduced-rights duplicates, `quota_used` and the existing mapping API. `dispd` retains control of each seat allocation. Send `windowd` a writer with `READ | WRITE | MAP | TRANSFER` and no duplication right, as the current attachment does. Map and close the handle promptly. Transfer rights are needed to send the handle. Closing the handle does not invalidate its mapping. Forward `READ | WRITE | TRANSFER` without `MAP` or `DUPLICATE` only to the authorized driver for `dma.pin`. The current DMA grant is powerful even when the device is expected only to read an image. Never grant execute permission. Check sender stamps on the dedicated seat channel.
- [x] Describe ownership in one lease record per slot. Hold all VMO references, mappings, pins, pending sequence numbers and job charges until their real final user retires. Unmapping, closing a handle, dropping an IPC channel and revoking a previous mapping have different semantics. Never transfer an image into another security domain while an earlier writable mapping may exist. Destroy the old pool and allocate new zeroed storage across trust changes.
- [x] Keep application VMOs behind the existing retained-copy boundary. Never rely on an untrusted client following an ownership promise. For CPU access to writable cross-process storage, retain checked `vmo_read` or use a reviewed access primitive with explicit concurrent-mutation semantics. Do not create a Rust reference claiming exclusivity over memory another party can change. Direct device reads are limited to explicitly admitted desktop images and may affect only that desktop's pixels.
- [x] Test rollback after each create, duplicate, map, import, channel write, pin and device attach. On send failure the sender keeps all handles. On success queued handles remain charged until delivered or dropped. Include creator-paid channel queues, port waits, private scratch space, pinned page lists, descriptors, cursors and simultaneous old/new generations in the ledger.

#### Required memory calculation

All figures below are **4 KiB guest pages** and exclude bookkeeping. `ceil(pitch_bytes × height / 4096)` applies to the current single-plane linear images.

| Layout | One image | Two | Three |
| --- | ---: | ---: | ---: |
| 1280×800 tight | 1,000 | 2,000 | 3,000 |
| 1920×1200 tight | 2,250 | 4,500 | 6,750 |
| 1920×1200 with 2048 pixels per row | 2,400 | 4,800 | 7,200 |

The original `Limits::desktop` allowance was 11,320 pages and 34 MiB of kernel memory. At the maximum admission profile the page formula consumes all 11,320, including one 2,250-page seat. Two tight HD seats would require **13,570 pages** with everything else unchanged. Two padded seats would require **13,870**. These are estimates for admission, not approved limits. A retained private HD recovery image adds up to 2,400 pages to its own job if not already counted.

- [x] Author one checked budget calculation for the chosen profile. Update the formula, tests, every affected service profile and generated-image checks together. Measure actual service and root job peaks on the 512 MiB machine. Preserve two normal families, shell slots, six screens, protected operations, restart reserves and existing pressure behaviour. Keep the pool tight when the output alone needs padding.
- [x] If the target pool cannot fit, first remove redundant storage or drain an old generation before allocating the next. Under runtime pressure negotiate a smaller pool explicitly or reject activation and keep the last safe mode. Preserve the 512 MiB regression independently of the 8 GiB desktop. A reduced client limit, an unbudgeted allocation or a larger guest replacing the low-memory test fails the gate.

**Memory profiles** · At 8 GiB require two tight images on all desktop paths, including authenticated 1920×1200 x86 VirtIO. At 512 MiB require two normal images everywhere. Only authenticated x86 VirtIO may negotiate one HD image. Verify the negotiated pages and slot count on both initial login and remount, plus the 16,384-page margin and five console slots. Keep the existing firmware and kernel memory policy until platform integration.

**Gate** · Normal and HD profiles demonstrate the specified image counts with existing app capacity. Exhaustion, repeated resize, logout, process death and failed import return all transient resources to baseline. A single-slot fallback passes the same ownership tests. Verify page and kernel-byte limits separately.

### 1.4 Build synchronization and presentation as deterministic state machines

**Areas** · `crates/sumi-graphics`, `user/sumi-rt/src/{serve,call}.rs` as existing helpers, `user-std/dispd/src/program/output.rs`, `user-std/windowd/src/{lib,state,outbox}.rs`.

Use a generation-scoped timeline with nonzero, increasing point values. In Stage 1 a CPU writer can publish readiness with the submit message after its last write. For delayed producers use events on an authenticated channel watched by a port. A device fence is driver evidence that a command completed. A process cannot signal another producer's point. Reserve the ability to import/export native synchronization objects in Stage 2 without exposing hardware sequence numbers in the app protocol.

| State or event | Ownership and allowed transition |
| --- | --- |
| Free → acquired | One producer can write this slot. Capture the slot's content version and generation. |
| Acquired → offered | Producer stops writing and submits its image, damage and ready point. Keep the slot unavailable until explicit refusal or release. Failed send retains ownership. |
| Offered → accepted | Consumer validates the whole request and reserves bounded accounting, feedback and retirement space. A delayed ready point holds the slot without blocking the port loop. |
| Ready → in use | Consumer reads, copies, renders or scans out the image. Track every reader's last-use point, including conversion and display. |
| Outcome | Report committed, skipped, superseded or lost with its evidence and timestamp kind. Admission is never proof of display. Old epochs can retire work but cannot change the active scene. |
| Release | Signal once after the last reader, any required cache maintenance and device retirement. A copied input can be released before its result. A scanned-out input may remain busy after its result until replaced or disabled. |
| Lost → retiring | Fail dependants, stop new writes and quarantine referenced storage. Return credits only when the last access has been ruled out. Allocate fresh IDs on rebind. |

- [x] Keep readiness, result and release as independent facts per submission. Track a contiguous completed prefix plus bounded pending points for out-of-order completions. A later fence must never imply an earlier unfinished read is safe. Reject cycles, unknown points, duplicate submits and stale ownership. Use checked counter advancement.
- [x] Bound accepted frames by registered slots and negotiated queue depth. Begin with two slots, one ordered presentation stream and at most one waiting frame behind the active one. Permit painting the next image while the previous frame is with the driver. Coalesce pending **scene changes** before acceptance. Deliver one terminal result for every accepted commit even when it is superseded.
- [x] Prevent two-slot head-of-line stalls. An unavailable slot must never make the UI wait synchronously for device progress. While both are busy, continue input and coalesce new scene damage. Retain the last good front only until replacement or safe disable, with one terminal cancellation on expiry.
- [x] Keep input, lifecycle, protected transitions and completed releases serviceable under backlog. Use the existing port, `wait_async` and explicit deadlines. Initially keep the current two-second driver command deadline as a maximum, measured from first submission. Use the nearest pending deadline for the port wait. A timeout ends the wait, while quarantine determines when storage is safe. For the driver reuse `Server::dispatch` and `send_reply` or bounded events with retry. Reserve storage for non-droppable replies. Do not silently drop a release on `ShouldWait`. Stop admitting work before capacity runs out. Disconnect a permanently stalled peer under a tested bounded policy.
- [x] Report timestamp kinds separately for CPU copy, device completion and physical flip. An unsupported kind stays absent. Use monotonic nanoseconds and per-generation counters. For FIFO on a physical display require real refresh feedback. A QEMU timer can pace diagnostics only. Keep the legacy copy clock for comparable F8/F9 measurements.

**Gate** · Run deterministic permutations of two and three slots and at least 100,000 seeded transitions with delayed, duplicated, reordered and missing events. Check exclusive write ownership, no premature reuse, exact terminal accounting, bounded storage, no stale-frame exposure and progress after pressure clears. Repeat with a permanently withheld fence and a disconnect in every state.

### 1.5 Convert VirtIO 2D to an asynchronous backend

**Areas** · `user/virtio-gpu/src/{main,transport}.rs`, proposed private resource and request modules, `crates/sumi-virtio/src/queue.rs` only if a shared primitive is missing. Use the [VirtIO GPU device specification](https://raw.githubusercontent.com/oasis-tcs/virtio-spec/master/device-types/gpu/description.tex) for queue ordering, command sizes and cursor dependencies. Pin the reviewed revision when implementation starts.

- [x] Extract the command encoder, response validator, descriptor budget and request table into host-testable Rust. Separate device bring-up, mode, primary resource selection, image lifetime and cursor lifetime. Keep the legacy single-buffer messages as an adapter over these paths.
- [x] Replace the single scratch request/reply pair with independent, bounded records indexed by queue, descriptor head, device generation and fence ID. Keep large attachment commands on a serialized setup path or allocate their page lists separately. Reserve descriptors for control and recovery. Reject oversize and fragmented backing safely.
- [x] For each admitted image, accept backing from the authorized allocator only. The current DMA API has no general VMO size query. Use the allocator's recorded size and a checked page count. Pin once, require exactly the expected page count and bound the final entry by the recorded length. Reject mismatches and roll back an acquired pin. Create a 2D resource, attach its scatter/gather entries and track device ownership. Keep the resource's physical pitch distinct from the visible crop. Do not recreate, pin or bind memory on every repaint. On partial failure unwind successful steps in reverse order or reset before releasing uncertain pins.
- [x] Publish requests, arm IRQ and lifecycle waits, and return to the port. Drain both split rings on a shared interrupt, acknowledge and recheck for a completion racing rearm. Validate used length, live descriptor chain, response type, returned fence and generation before advancing. Preserve DMA ordering barriers. Enforce an absolute deadline even under repeated unrelated interrupts. No per-frame blocking `wait_one` in either display event loop.
- [x] On first use populate the entire visible resource. For a known up-to-date resource, issue transfers for validated dirty areas with `y × pitch_bytes + x × bytes_per_pixel`. Merge overlapping work, bound fragmentation and fall back to full transfer when cheaper or uncertain. Batch only independent commands. Wait for the required transfer completions before selecting a resource and flushing it. Serialize output selection so an older job cannot reappear. A resource switch needs a complete current image and a full output refresh unless partial refresh is proven correct.
- [x] Test both a stable resource and alternating resources. Compare transferred bytes, command count and correctness. Keep the lower-cost safe route where changing scanout negates damage savings. A matching flush response proves device completion only. During release track whether the device reads the guest backing or a private host copy.
- [x] Upload a cursor only after its control-queue transfer completes. Retain the image through cursor queue consumption. Coalesce moves, order hide before release and disable on recovery. Exercise the hardware queue in diagnostics. Keep the existing software pointer unless a single negotiated owner removes it from the composed image and the hardware path passes visibility and fallback checks.
- [x] On retirement deselect the resource, detach, unreference and unpin in dependency order. A lost fence, unexpected response or reset-needed state stops new work, marks the generation lost and resets the device. If reset cannot be confirmed, let `devd` apply the existing quarantine and restart process. Never release pinned storage on a timeout alone.

**Gate** · Fake queues cover noncontiguous pages, ring wrap, descriptor shortage, stale responses, invalid lengths, wrong fences, duplicate interrupts, late cursor completion and reset at every transition. Run real QEMU against both CPU targets. With a completion withheld, continuing input, service shutdown and a second eligible submission prove that the path is asynchronous. Verify no per-frame VMO allocation or DMA pin after warmup.

### 1.6 Move the desktop onto leased images without changing its behaviour

**Areas** · `user-std/windowd/src/{lib,damage,render,state,program}.rs`, `program/hub.rs` and `program/hub/`, `user-std/dispd/src/{seat,program}.rs`, `program/{desktop,output,borrow,login,prompt,consent}.rs`, `user-std/sumi-window/src/transport.rs` for compatibility tests.

- [x] Move `Desk::paint` and `Desk::shown` from a single `outstanding` tuple to a bounded table of immutable submission records. Record the scene snapshot, epoch, image version, covered commit IDs, damage, client outcomes and outstanding readers. Keep the latest desired scene distinct from the last successful presentation. Adapt `hub.submitted`, `hub.shown`, watch barriers and test diagnostics together.
- [x] Preserve the current app-side retained content and exact `Released`, `FrameDone` and `Discarded` obligations. Snapshot retained versions or finish reading them before reuse. Only credit a commit that actually contributed to a successful current presentation. An old failure cannot undo a newer success. Never send input to a newly visible surface based only on submission acceptance.
- [x] Track damage separately for **painting a slot** and **updating the output**. Keep bounded per-slot history or a content serial plus an accumulated damage journal. When alternating A, B, A, repair everything A missed since it was painted. The visible output also needs every change since its last successful frame. Include old and new window bounds, cursor trails, occlusion, alpha, scaling, moves, removals and overlays. Unknown age, clipped history, stale epoch or failed transfer forces full repair.
- [x] Prove the copied path first. Adapt the current strip copier and shared VGA/Bochs output to the same asynchronous events. Preserve the 256 KiB and 64-row fairness bounds, trusted row clipping, partial-read error handling, padding and immediate protected work. A copied slot may be released after all source reads complete. Continue servicing port packets between strips.
- [x] Then implement a compatible VirtIO seat path. Register the desktop pool once and transfer from the completed seat image directly when `dispd` approves. Avoid the intermediate full desktop `vmo_read` and CPU copy into the driver's backing. Retain control of output selection in `dispd`. Count remaining device transfers separately. Do not claim end-to-end zero-copy for VirtIO 2D.
- [x] Restrict that path to the live, authorized desktop with matching layout, safe producer ownership and no trusted row, watch, prompt, protected input, console borrow or competing overlay. Do not use app-supplied memory for scanout. Never write privileged pixels into a desktop-owned image. If the necessary access guarantees cannot be established, use the private copy path and record the reason. Demonstrate a safe direct transfer in the isolated fixture at this step. Enable it for the ordinary desktop only after 1.7 passes.
- [x] Keep a recoverable current scene. With two slots, retain the last good source until the replacement succeeds, then release the old slot. If a replacement fails, retire the failed slot and recover from the last safe image or request a fresh full repaint. Break a potential two-slot deadlock by explicitly retiring or cancelling failed work. An epoch change invalidates both sources for privileged use.

**Gate** · Run a full-render reference against randomized incremental scenes while alternating slots and delaying feedback. Compare every visible pixel and sentinel padding. Include a lost middle frame, disjoint damage, cursor-only changes, partial off-screen windows and a delayed old success. The direct case records zero intermediate seat-copy bytes after warmup. The compatible fallback produces the same visible result. UI and app protocol golden tests stay unchanged.

### 1.7 Protect the seat and make transitions atomic from the user's perspective

**Areas** · `user-std/dispd/src/program.rs` and its `desktop`, `output`, `prompt`, `login`, `consent`, `borrow` and `devices` modules, `user-std/dispd/src/state/`, `user-std/windowd/src/program/hub.rs`, `user-std/windowtest`.

- [x] Give the display loop one priority path for trusted work. On lock, logout, console switch, watch, password prompt, consent, shutdown or seat death, invalidate the old epoch and stop input to the old owner before draining requests. Cancel waiting desktop frames, retire issued work safely and reject late output selection. Reset held buttons, keyboard state, focus and cursor ownership as the current seat rules require.
- [x] Enforce ordering **in the driver**, including operations already sent to the device. Introduce a generation barrier that prevents scheduling older flips after a protected switch. Drain outstanding hardware changes, or disable/reset the old path on deadline. Merely ignoring a late reply in `dispd` cannot prevent a stale frame from appearing.
- [x] Construct protected pixels in private, initialized storage. Never paint a prompt, password state, trusted mark or protected row into a returned desktop image. Keep the existing clipping for watched sessions. Only call `login_painted` or arm review and protected input after authoritative output completion for that epoch. While waiting, suppress sensitive input and keep emergency switching operational.
- [x] Clear or disable every inactive head that can expose prior session pixels. For a failed primary display, bring up the independent recovery surface. If the driver cannot prove an old head is retired, reset/quarantine it and keep the seat locked. Report the failure over the existing diagnostic path. Do not promise to erase a physically hung display. Prove a safe route before allowing credentials or resumption.
- [x] Resume with a new epoch, restored input routing and a full fresh repaint. Discard old client callbacks and input. Preserve the existing behaviour for login and lock, consent, command prompts, screen borrowing, five text consoles, F6, the log screen, protected status row and terminal return.

**Gate** · Issue every transition during acquire, partial copy, queued transfer, pending scanout, completion and release. Feed a unique nonsecret pattern to each epoch. Capture both heads where available. Assert no old pattern after the trusted barrier and no protected pixels in any client-readable image. Delayed or stalled peers cannot strand protected input. Run the existing keyboard, pointer, application, focus, screenshot, consent and login checks.

### 1.8 Mode changes, fallback, driver loss and shutdown

**Areas** · `user-std/dispd/src/program/output{.rs,/check.rs}`, `user/virtio-gpu`, existing `devd` restart and shutdown hooks, `xtask/src/{gpu/check,desktop,shutdown}.rs`. Check the existing [DMA teardown](../../../kernel/src/object/dma.rs) and [ARM ITS](../../../kernel/src/arch/aarch64/its.rs) whenever changing device lifetime.

- [x] Keep `auto` on the current defaults (Stage 1; switched to VirtIO in 1.5.5). Preserve explicit `virtio`, `bochs` and x86 `vga`, fail unsupported configurations before touching a personal disk, and report initialization errors explicitly. Keep the kernel's independent early and panic display, exclusive claim and separate VirtIO boot head. Add no graphics-server dependency to panic handling.
- [x] Model a mode change as prepare, validate, freeze admissions, drain or cancel, activate, publish fresh generation, fully repaint, then retire the previous pool. Reject stale configuration acknowledgements. Preserve or restore the old configuration on allocation, pin or commit failure. If memory prevents two pools coexisting, blank privately, safely retire the old pool and rebuild with a tested rollback path.
- [x] Support end-to-end reconfiguration in the disposable desktop fixture with a new attachment, renegotiated image count and pitch, bounded geometry, corrected pointer bounds and a new full frame. Exercise 1280×800, 640×480 and restoration, plus the 1920×1200 padded case. If the desktop cannot fit a requested mode, refuse it cleanly and test the smaller mode at the driver boundary. Legacy fixed-mode displays advertise their single mode. No new settings UI.
- [x] Separate virtual host-resize notification from authority to change the desktop mode. Reassert the current mode when required. For hardware adapters reserve output IDs, connection generation, refresh rate, optional plane capabilities and a test-only configuration operation. A fake second output must exercise hot-unplug and stale-event handling without changing desktop layout policy.
- [x] Kill the driver after each resource operation and with both slots busy. Fail waiters exactly once, fall back to a safe current CPU image or private recovery frame, keep control responsive, retry with bounded backoff and follow existing restart limits. Rebind fresh resources and repaint fully before switching back. Clear the recovery head and verify it independently. Do not reuse stale VMO or fence IDs.
- [x] Kill and restart `windowd` and `dispd` independently. Verify registration rollback, release after a dead writer, no unexpected supervisor capability grant, lock on loss and complete job cleanup. On shutdown stop submissions first, safely retire device access and honour the existing service and storage order. Test shutdown during a blocked frame, a GPU crash and failed rebind.

**Gate** · Deliberate panic still produces the kernel page without userspace. Verify boot, restart, recovery and both head contents with pixels, including a supported test-only panic after handoff if a safe mechanism exists. Record the latter separately if unavailable. Inject a stuck command, lost IRQ, device reset, stale fence, channel overflow, failed allocation and restart exhaustion. No unbounded waits, release-before-retire or blank recovery loop.

### 1.9 Measure, optimize and close Stage 1

**Areas** · `xtask/src/{gpu,desktop,qemu}.rs` and their existing test modules, `user-std/windowd/src/program/{bench,checks}.rs`, `user-std/dispd/src/program/output/check.rs`, `docs/{invariants,virtio-gpu,desktop-release}.md`. Update the implementation and user documentation only during execution.

- [x] Extend the current GPU and desktop checks with event counters, deterministic failures, pixel oracles and machine-readable timing results. Keep injection behind test features in disposable images. Compare the selected backend against the requested backend. Fail a benchmark if it silently ran a recovery path.
- [x] Record frames offered, admitted, completed, displayed where measurable, skipped and released. Count VMO reads and bytes, CPU copies and conversions, transferred areas, descriptor kicks, interrupts, wait times, allocations, pins, queue high-water marks and idle wakeups. Measure input to copy, input to backend completion and, where available, input to visible refresh separately. Report throughput in the appropriate unit.
- [x] Run serial, alternating baseline and candidate on the same host, QEMU, guest CPU and image configuration. Use at least five measured runs per comparison with warmup. Keep the current 60-frame desktop cases and raw 120-full-frame and 1,024-patch loops for continuity. Add a sustained run with at least 1,000 completions for p99. Include cursor-only, 93×61, 480×300 and 800×600 motion, text, mixed damage, whole frames, scrolling, video-like updates and idle.
- [x] Report median, p95, p99, worst-case queue age, missed deadlines and host QEMU CPU per completed frame with sampling resolution. Separate steady state from shader or allocation warmup in later stages. Compare identical completion points. Keep synthetic uncapped rates separate from monitor refresh. Do not interpret ARM TCG versus x86 TCG as a hardware ranking.
- [x] First optimize avoidable copies and synchronous waits. For a remaining bottleneck isolate `vmo_read` by row count and size, ARM byte-wise user-copy, IPC, address-space switches, rendering and device time. Changes to `kernel/src/arch/aarch64/{uaccess,paging}.rs` require separate measured work with permission, fault-fixup, page-boundary and multicore TLB tests. Do not add a general kernel optimization project to this stage.

#### Test matrix and commands

Run these existing entry points in the implementation checkout. Include the proposed `sumi-graphics` package and the extracted driver model in host tests once they exist. Add protocol, queue, budget, state-machine and fault cases directly to the owning test suites.

```sh
cargo test -p sumi-proto -p sumi-config -p sumi-virtio -p xtask
cargo test --manifest-path user-std/Cargo.toml --target-dir target/user-std-host -p dispd -p windowd -p sumi-window -p sumi-gfx
cargo clippy -p xtask --no-deps -- -D warnings
cargo clippy -p virtio-gpu --target aarch64-unknown-none --no-deps -- -D warnings
cargo clippy -p virtio-gpu --target x86_64-unknown-none --no-deps -- -D warnings
cargo xtask test --all-arch --jobs 1
```

| Target | Explicit selections | Also verify |
| --- | --- | --- |
| x86_64 Q35 TCG | `vga`, `bochs`, `virtio` | `auto` and omitted select VirtIO with the cursor plane (since 1.5.5; VGA before) |
| aarch64 virt TCG | `bochs`, `virtio` | Force `SUMI_ARM_ACCEL=tcg`. Reject VGA. |
| aarch64 virt HVF | `bochs`, `virtio` | Force `SUMI_ARM_ACCEL=hvf` on compatible Apple hardware and verify actual acceleration. No silent TCG pass. |

For each row set `arch` and `gpu` to each supported pair, and export the indicated ARM accelerator. Use the existing per-target locks. Run `--faults`, `--control`, `--terminal` and `--login` separately. Run default and large pixel, walkthrough and login cases. Test omitted and `auto` paths with at least boot and pixel checks. Record unavailable infrastructure as an open matrix cell.

```sh
cargo xtask gpu-check --arch "$arch" --gpu "$gpu"
cargo xtask gpu-check --arch "$arch" --gpu "$gpu" --large
cargo xtask desktop --arch "$arch" --gpu "$gpu" --headless --timeout 260
cargo xtask desktop --arch "$arch" --gpu "$gpu" --headless --large --timeout 260
cargo xtask desktop --arch "$arch" --gpu "$gpu" --headless --login --timeout 260
cargo xtask desktop --arch "$arch" --gpu "$gpu" --headless --login --large --timeout 260
cargo xtask desktop --arch "$arch" --gpu "$gpu" --headless --control --timeout 260
cargo xtask desktop --arch "$arch" --gpu "$gpu" --headless --terminal --timeout 260
cargo xtask desktop --arch "$arch" --gpu "$gpu" --headless --faults --timeout 260
cargo xtask desktop-pressure --arch "$arch" --gpu "$gpu"
cargo xtask desktop-power --arch "$arch" --gpu "$gpu"
```

#### Stage 1 release checklist

See [the integrated validation record](../../graphics-validation.md) for
the tested revision, reruns, measured limits and the opt-in rollout.

- [x] All host, full guest and seven explicit display combinations pass their applicable checks. Verify invalid CLI combinations, malformed peers, early boot, handoff, panic, desktop and input, switch, modes, fallback, recovery, pressure, logout, reboot and shutdown. Test default, legacy-only and version-mixed profiles.
- [x] No pixel, padding, stale epoch, input-routing or protection failures. After warmup, stress at least 100 mode and seat transitions and 20 driver-loss cycles across fresh test boots as required by restart limits. Account for all outstanding operations, pins, charges and handle counts. Confirm no growing resource trend and zero residual retired-job resources.
- [x] Two-slot overlap is demonstrated under delayed completion. No allocation, import or pin per steady-state frame. No busy loop on idle or blocked output. No intermediate CPU seat copy on the eligible VirtIO path. The protected and incompatible paths preserve correctness and fairness.
- [x] Compare against the recorded baseline. Investigate a repeatable regression above 10% in median CPU per completion, throughput or p95 latency on like-for-like workloads. This is a proposed investigation threshold. Reproduce noisy results with alternating serial runs. Resolve material regressions or keep the affected path opt-in with a named blocker. Do not select a new default based on a single benchmark.
- [x] Produce a manifest of commands, build revisions, seeds, logs, screenshots of test patterns, memory tables, timings, limitations and unsupported capabilities. Each commit remains bootable or keeps its unfinished path behind negotiation. Roll back by selecting the old protocol or existing linear output without changing disks or app data.

**Stop after Stage 1.** Keep Mesa, Vulkan, render-device access, physical board changes and accelerated compositor code out of the Stage 1 change set. The handoff consists of the tested contracts, reference images, mock device fixtures, memory ledger and performance baseline.

## Stage 1.5

**Integration, cursor plane and presentation performance on the current drivers.** Requested on 17 December 2026 after Stage 1 merged into `main` at `c6c61824`. It runs on the same branch and stays within the Stage 1 boundary: CPU rendering, VirtIO GPU 2D, Bochs and VGA. Mesa, Vulkan, render devices and boards remain Stage 2. VirtIO and its cursor plane stay opt-in unless measurements on like-for-like runs justify a new default. Each step keeps the Stage 1 contracts, protection rules and recovery paths, and reruns the affected matrix rows.

Run timing comparisons serially. Other sessions on the same Mac also boot guests. Record the number of foreign emulators at the start and the maximum during each run. Treat a timing run with overlap as a functional result only. Compare like for like within one series and one build where possible.

### 1.5.1 Integration and performance baseline

**Areas** · `xtask/src/desktop/graphics{.rs,/cursor.rs}`, `xtask/scripts/{graphics,cursor}-report.py`, `user-std/windowd/src/{workload,program/bench}.rs`.

- [x] Measure the integrated desktop afresh on the Stage 1 merge. Use the existing F8/F9 bench and the 1,000-completion F11 mixed workload on ARM HVF with VirtIO, VirtIO with the cursor plane and Bochs.
- [x] Split each completion into IPC, scheduling, composition, submission, device and completion time where the clocks allow it. Report CPU per completion and latency distributions (p50, p95, p99, maximum, samples over 16.67 ms). The traced stage split covers sampled frames only, and on those frames diagnostic logging inflates the return stages. 1.5.3 corrects the tracing before it relies on those stages.
- [x] Repeat the like-for-like series on the final candidate of each later step, with foreign emulator counts recorded. Each step's series records its counts; the closing series on the final Stage 1.5 code ran with no other emulator ([1.5.5](../../graphics-stage1.md#qualification-155)).

### 1.5.2 Hardware cursor

**Areas** · `crates/sumi-proto/src/{scanout/pool,window/seat}.rs`, `crates/sumi-style/src/pointer.rs`, `crates/sumi-virtio/src/gpu/scanout.rs`, `user-std/dispd/src/{pointer,scanout,seat,program/desktop,program/output}.rs`, `user-std/windowd/src/{plane,damage,render,program}.rs`, `user/virtio-gpu/src/{main,present}.rs`.

- [x] Negotiate the plane explicitly: seat protocol version 4 with a pointer feature bit, only when `dispd` was started with `cursor-plane` and the driver advertises a cursor and a pool (`CAP_CURSOR`, `CAP_POOL`). Older peers keep version 2 or 3 and the software pointer.
- [x] Keep position, appearance and hotspot independent of desktop frames. One pointer credit, separate from frame credit. A pointer acknowledgement never retires an image or completes an application frame.
- [x] Coalesce movement. `windowd` samples the desired cursor from the live scene whenever the credit returns. A move that also has a frame ready travels in one packet and may complete with one message.
- [x] Fall back to the software pointer automatically on a refused or failed cursor command, an unsupported mode, a stale epoch or a lost device. Hide the hardware shape before the software pointer appears.
- [x] Keep ownership correct across login, lock, console switch, watch, prompt and recovery. Only a successful direct presentation in the current epoch enables the plane. Every epoch change hides it. Input queued for the old desktop never reaches it after a cursor failure.
- [x] Verify the result visually. A host observer on QEMU's VNC cursor channel checks shape and colours. The QEMU device trace checks position and hide. Pixel checks confirm that the desktop image carries no pointer while the plane is active.
- [x] A pure cursor move transfers zero desktop pixels and needs no resource flush.
- [x] Send sparse damage as two rectangles (`Pair`) on every VirtIO direct frame, with or without the plane, so two distant changes do not transfer their bounding box. This is an early part of 1.5.4.
- [x] Keep the interface device-neutral (position, hotspot, a 64×64 BGRA image, hide) so a physical display controller's cursor plane can implement it.

**Gate** · Host tests cover negotiation in both directions, credit misuse, stale epochs, refusals and fallback. Guest cursor and fallback fixtures pass on x86 TCG, ARM TCG and ARM HVF, with the recovery, fault, power, login and compact profiles rerun on the final tree. Recorded result: the plane is faster on mixed work, but Bochs still wins pointer-only updates, so the plane stayed opt-in (`SUMI_CURSOR=hardware` with `--gpu virtio`) until the 1.5.5 switch.

### 1.5.3 Presentation pipeline optimization

- [x] Correct the stage tracing first: write the sampled diagnostic lines after the driver and `dispd` replies, so traced frames represent untraced ones. Writing after the reply was not enough. The kernel's serial log is synchronous with interrupts off, so the driver and `dispd` now hold a traced frame's lines for 5 ms, and `windowd` writes its scene line with the lease. `dispd` adds a `returned` line that splits the return into wake, handling and reply. Traced return stages fell from about 1 ms each to 321 µs and 526 µs.
- [x] Remove avoidable IPC round trips, wakeups, redundant completions, resource switches and full-frame flushes on the direct path. Measure each removal on its own. First removal: the consoles no longer trade `Damage` and `Shown` without end, outside insert mode (invariant D14). `alacritty_terminal` names the cursor's cell on every call, so each console redrew it after every `Shown`, idle or not. That put about 340 µs of `Shown` writes on each frame's reply path in `dispd`. Without it, cursor-plane mixed updates rose from about 459 to 1,431 per second on ARM HVF, and pointer-only updates on the plane now beat Bochs ([results](../../graphics-stage1.md)). The rest was measured and kept. Each direct frame takes one request from `windowd` to `dispd`, one from `dispd` to the driver and back, and one credit back to `windowd`. A frame with a pointer move completes once (`Post`, 1.5.2). The `dispd` hop is the display authority's and stays. Resource switches and full-frame flushes happen only when a frame uses the other slot. Single-frame work keeps one slot, because a queued release is taken before a slot is chosen. Pipelined work switches on every frame. A switch adds one `SET_SCANOUT` of about 85 µs. Its full-frame flush averaged about 95 µs, where the mixed series' damage flushes averaged about 65 µs. Cutting that flush to the damage would save about 30 µs of a 600 µs frame, and it would rely on the host showing the whole new resource after `SET_SCANOUT`, which the specification leaves open. Issuing the three commands without waiting would need ordering the VirtIO specification does not promise ([results](../../graphics-stage1.md)).
- [x] Provide real double buffering: paint the next image while the previous one is with the device, without extra copies or a stall when both slots are busy. Stage 1 already painted a free slot from the scene while the other was with the device, with no copy between slots and no wait for the device while input arrives. The new `pipeline` exercise (Ctrl+F11) shows it at work: two images in flight, about 1,680 frames per second on ARM HVF VirtIO, limited by the driver's serialized commands. Bochs gave 225 frames per second in the same exercise: `dispd` reads a narrow rectangle one row per call (300 reads, about 4.3 ms for the tile), a lead for 1.5.4.

### 1.5.4 Damage and frame scheduling

- [x] Merge damage, skip superseded frames and keep small regions small through to the device. Two-rectangle `Pair` transfers landed with 1.5.2. Already true of Stage 1, checked here: `windowd` draws the difference between the current scene and the latest submission, so changes made while both slots are busy, or while the new frame pace holds a frame, fold into one frame (`distant_move_damages_two_spans_and_freezes_the_submission`: three moves, one frame of two spans, 2,352 bytes). `dispd` copies only the damaged rectangles and the driver transfers only those. Bochs's row-by-row reads of narrow rectangles stay small but slow ([results](../../graphics-stage1.md)).
- [x] Schedule frames against the refresh where known and keep a synthetic pace otherwise. Render nothing while idle. Keep input responsive under load. No display reports its refresh, so `windowd` paces a continuous stream of frames to a synthetic 60 Hz grid (invariant D15). The first change after a pause is painted at once, the cursor plane is not paced, and the capacity exercises run unpaced. A new `paced` exercise runs at 60 frames per second where the unpaced one ran at about 1,600 to 1,800 with VirtIO and 210 with Bochs, for about a twelfth of the host CPU with VirtIO and a third with Bochs. Idle cost nothing already: the walkthrough's idle probe counts the shown frame and at most one wakeup in about 0.9 s, and the consoles stopped drawing with D14 ([results](../../graphics-stage1.md)).

### 1.5.5 Qualification and default selection

- [x] Run the qualification matrix: ARM64 HVF (VirtIO, Bochs), ARM64 TCG (VirtIO, Bochs) and x86_64 TCG (VirtIO, Bochs, VGA). Cover both resolutions, the 8 GiB double-buffered desktop and the 512 MiB regression profile, device failure, recovery, Doom and ordinary applications. 98 of 99 functional runs passed on `385a3053`; the failure was an x86 time-zone check in `fude-tools`, unrelated to graphics. The 39 timing runs ran with no other emulator ([results](../../graphics-stage1.md#qualification-155)).
- [x] Decide the defaults from like-for-like results. Record the decision and its evidence. Without a clear win, keep the current automatic selection and the opt-in cursor plane. VirtIO with the cursor plane won clearly on every guest: about two to three and a half times the mixed work of the legacy display, about a third to two thirds of the CPU per completion and no mixed-work completion over 16.67 ms. The owner chose on 19 December 2026 to switch the defaults in a separate change.
- [x] Make `--gpu auto` and an omitted option select VirtIO with the cursor plane on ARM and x86, in its own change after Stage 1.5 merges, and make `SUMI_CURSOR=auto` choose the plane with VirtIO. Update the selection table and tests, the Stage 1 contract row that keeps the software pointer as the default and the matrix row for `auto` and an omitted option, check that the QEMU frontends in use draw the cursor sprite, and rerun the affected matrix rows. Done after the merge at `a2a56e38`. The first pass failed the x86 login and `desk-hd` boots under VirtIO for lack of memory, so commit `9b84a403` first returns Limine's bootloader-reclaimable memory, and commit `886d453c` keeps the 8 GiB boot's device memory above 4 GiB after that return. On that base with the switch, all 40 guest runs passed on QEMU 11.1.4, each started with no other emulator running: the x86 suite, the ARM suite under TCG, the ARM boot suite and 37 desktop rows, and the four applications and editor rows also passed with the fix alone on the old defaults. The VNC cursor channel carries the sprite, and on 20 December 2026 the owner saw the arrow follow the mouse in the Cocoa window of an interactive ARM HVF `cargo xtask desktop` on the new default ([details](../../graphics-stage1.md#default-switch-155)).
- [ ] Tell the other sessions, whose guest runs move to two QEMU consoles, once the switch is on `main`: `--gpu bochs`, `--gpu vga` on x86 or `SUMI_CURSOR=software` keep the old behaviour.

## Stage 2

**Iro, Mesa and Vulkan on physical hardware. Deferred.**

**Entry** · Begin only on a later request. Use the accepted Stage 1 revision and its tests. Recheck hardware documentation, upstream versions, target ABI, licensing and device isolation before pinning dependencies. Software rendering remains a supported runtime and the reference for correctness.

### Iro

The [Iro design draft](../specs/2026-12-20-iro-design.md) compares Fuchsia’s
Magma with Sumi and proposes a first connection protocol for review.

[**Iro** (色, colour)](../../names.md#iro) is Sumi’s GPU driver architecture.
An application using Vulkan will load a Mesa driver such as V3DV into its
own process. That driver will use Iro to submit work to a separate, trusted
userspace driver such as `v3d`.

```text
Application process                         Trusted driver process
Vulkan → Mesa V3DV → libiro ── Iro IPC ──→ v3d → GPU
```

The C library is `libiro`, the Rust bindings are `iro` and the wire protocol
lives in `sumi-proto::iro`. The client library runs with the caller’s rights.
The trusted driver enforces ownership and quotas, schedules work and handles
faults. Each Mesa adapter and its matching driver own the chip-specific
commands. Future GPUs can reuse the common interface and its tests.

`devd` discovers hardware and manages driver processes. The Vulkan loader
selects the application-side driver under the startup policy in 2.4.
Loading that library grants no GPU access. A client needs a separate render
capability. Window presentation stays with `windowd` and `dispd` under 2.5.

### 2.1 Select one board and prove the physical prerequisites

**Areas** · Board-specific discovery under `kernel/src/arch/aarch64/`, `user/devd`, `crates/sumi-proto/src/device.rs`, machine descriptions in `xtask`, proposed device-specific userspace driver packages.

- [ ] Select one exact Pi model, revision, RAM configuration, firmware and display. Pi 4 uses V3D 4.2 and Pi 5 uses V3D 7.1 according to [Mesa's hardware notes](https://docs.mesa3d.org/drivers/v3d.html). Keep the same graphics contracts across them. Commit to one board after checking boot firmware, available documentation, bring-up tools and access to a Linux reference system.
- [ ] Identify dependencies on the physical platform effort. Require reproducible boot, serial diagnostics, timers, SMP, memory reservation, interrupt routing, firmware handoff, safe power control and a disposable boot image. Establish a recovery console first. A QEMU `virt` boot is insufficient evidence of board readiness.
- [ ] Inventory device-tree resources, address translations, reserved ranges, clocks, power domains, resets, display controller, hotplug and coherency. Validate the board description before issuing device-scoped capabilities. Extend `devd` discovery to platform devices without requiring PCI identity, BARs, MSI-X or a single shared bus function. Avoid a general hardware authority in either graphics driver.
- [ ] Capture a same-board reference using the vendor-supported or upstream Linux stack. Record Mesa revision, CPU/GPU clocks, cooling, mode, workload, presentation policy and power conditions. Save equivalent offscreen, composition and presentation workloads. Identify which timing and memory counters are trustworthy.

**Gate** · The chosen board repeatedly boots Sumi, reports exact hardware resources, runs the software desktop on a recoverable display path and survives restart. Independent components such as cross-builds can advance before hardware is available. Leave physical gates open until measured.

### 2.2 Native display and graphics memory

**Areas** · Proposed VC4 display backend below `dispd`, proposed V3D memory manager, existing VMOs, quotas, `kernel/src/object/{memory,dma}.rs` and platform memory code.

- [ ] Bring up native output independently of GPU rendering. Enumerate connectors and safe modes, handle connection loss, program a known-good linear image, then add a second image, synchronized page flips, refresh feedback and optional cursor planes. Preserve boot or panic output across handoff. If reprogramming the only display displaces firmware scanout, provide a tested panic-safe restore or reserved path before enabling takeover by default.
- [ ] Implement the Stage 1 negotiation against real constraints. Distinguish CPU virtual addresses, CPU physical pages, device-visible bus addresses and GPU virtual addresses. Track alignment, aperture limits, contiguous allocations where required, device page sizes, cacheability and coherency. Import and export only validated, charged objects. Negotiate one compatible layout or schedule an explicit GPU conversion into an approved display image.
- [ ] Introduce the minimum missing kernel mechanisms for safe platform DMA, cache synchronization and mapping lifetime. Document rights, lock ordering, accounting, failure rollback, address limits and teardown for each extension. Preserve existing ABI numbers and all existing DMA users. Keep allocation policy and device-specific page tables in the appropriate trusted driver wherever possible.
- [ ] Test explicit CPU begin/end access, GPU write followed by scanout, device import, cache flush and invalidation on noncoherent paths, readback, concurrent teardown and memory pressure. Verify that backing survives until the final device read. Prevent old data exposure when pages, contexts and mappings are reused.

**Gate** · A hardware scanout test alternates distinctive images at the selected mode. Verify visible output, pitch, refresh timestamps, hot-unplug, power transitions and no tearing using external observation or capture. Exercise failure during live display handoff and recovery. No general application receives a physical mapping.

### 2.3 Implement a trusted native render driver and prove isolation

**Areas** · Proposed userspace `v3d` driver and private render protocol, `devd` device grants, per-client job accounting, admission and service configuration. The Stage 1 display interface stays independent of the render protocol.

- [ ] Design the Iro interface before implementing the first render driver. Specify device queries, context lifetime, buffer allocation and import, mapping, submission, synchronization and device loss. Document which handles each operation consumes or returns. Exercise the same ownership, completion and reset cases through the C and Rust interfaces.
- [ ] Build a feature inventory from the selected Mesa driver revision. Map its buffer-object, GPU address-space, job submission, synchronization, performance query, reset and capability needs onto Sumi objects. Keep generic lifecycle and wait operations shared. Keep chip-specific command layouts private to the matching driver and Mesa adapter.
- [ ] Begin with a single trusted diagnostic client. Establish clock and reset sequences, hardware identity and safe MMU tables. Allocate a bounded context, run one known workload to a private offscreen image and verify exact readback. Add dependent bin, render, transfer and compute work as supported by that revision. Track each job's referenced storage, dependencies and completion.
- [ ] Add bounded per-client queues, fair scheduling, cancellation, deadline enforcement, progress checks, hang recovery and generation loss. Preserve input and desktop progress under a saturated client. On reset retire all contexts, wake every waiter with an appropriate result, rebuild trusted resources and fall back to CPU rendering as needed.
- [ ] Prove the protection boundary before exposing accelerated clients. A GPU MMU alone does not establish client isolation. The [V3D driver documentation](https://docs.kernel.org/gpu/v3d.html) describes a shared address-space implementation. Review address-space switching, the platform's DMA containment, firmware, command validation, shader memory access and synchronization separately. Trust neither a client application nor its in-process Mesa library with arbitrary device access.
- [ ] Where isolation cannot be guaranteed, restrict native submission to the trusted compositor or a separately confined trusted renderer with a validated interface. Keep untrusted apps on the existing safe route until they can be supported. A trusted triangle alone leaves the application-acceleration gate open.

**Gate** · Prove real hardware work using matched submissions, device completion counters and image readback. Test invalid handles and ranges, cross-client ownership, quota exhaustion, client termination mid-job, GPU hang, watchdog reset and resource reuse. No job outlives its safe storage. Document which clients are actually authorized.

### 2.4 Cross-build Mesa and connect Vulkan without a Linux subsystem

**Areas** · `xtask/src/{c,musl,std_toolchain,user,image}.rs`, `user-std/sumi-posix/src/` where standard APIs are genuinely missing, proposed dependency recipes and a Sumi-specific Mesa platform adapter.

- [ ] Pin Mesa, Vulkan headers, the chosen loader or static dispatch arrangement, shader tools, required compiler pieces and build generators by immutable revision and checksum. Review licenses per component against Sumi's [source policy](../specs/2026-12-06-os-design.md). Keep reproducible patches, attribution, source provenance and build instructions. Use separate host tools and target outputs. Review firmware distribution separately.
- [ ] Create Meson cross files for both Sumi ABIs. Audit libc, C/C++ runtime and unwinding, atomics, TLS, threads, monotonic clocks, shared objects, file descriptors, mapping, events, shader cache and code generation. For each dependency record existing support, a small required addition or a disabled optional feature. Keep Linux-only dependencies behind a narrow adapter. Do not copy a kernel driver into the tree or expose a general DRM ioctl passthrough.
- [ ] Compile only selected drivers and supporting components. Reuse [Mesa's Vulkan runtime](https://docs.mesa3d.org/vulkan/index.html), compiler infrastructure and V3DV for the selected board. Keep architecture-independent Vulkan headers, loader glue and application tests buildable on x86_64. Report absence of a native x86 GPU honestly until a backend exists.
- [ ] Connect V3DV to `libiro` through the Sumi Mesa adapter. Implement the required Mesa operating-system hooks for allocation, import, mapping, GPU addresses, job submission, synchronization, cache maintenance and error translation. Audit all assumptions about DRM file descriptors, shared Linux sync objects and implicit synchronization. The adapter may emulate a narrow semantic requirement internally. Sumi handles remain the authority.
- [ ] Use a startup-controlled allowlist for driver selection and code loading. Cache compiled shaders by device, compiler and ABI identity with per-job bounds. Treat cache contents as untrusted. Keep a working cache-disabled path. Prove a cold, offline rebuild from the pinned input cache.

**Gate** · Build and link on both targets. On the board, enumerate the actual hardware driver, create a device and queue, allocate and bind memory, clear an image, draw an offscreen triangle, sample a texture and verify readback. Confirm that software fallback was not selected. Unsupported features return documented errors.

### 2.5 Vulkan window-system integration and application acceleration

**Areas** · Mesa platform and WSI glue, a versioned opt-in extension to `crates/sumi-proto/src/window.rs`, `user-std/sumi-window`, `user-std/windowd/src/program/hub/`, application admission and test packages.

- [ ] Define how a Sumi surface becomes a Vulkan presentation target. Select loader integration and platform declarations explicitly. Follow the [Vulkan WSI rules](https://docs.vulkan.org/spec/latest/chapters/VK_KHR_surface/wsi.html). Avoid inventing a standardized extension name or advertising unsupported extensions. An offscreen device is a useful independent test milestone.
- [ ] Implement per-surface capability queries, supported formats and color spaces, extents, transforms, usage, image counts and present modes. Begin with FIFO where the presentation path can honour it. Add mailbox or immediate presentation only when the corresponding lifetime, replacement and tearing semantics are testable.
- [ ] Back each swapchain image with the negotiated allocation. Translate acquire and present waits into Stage 1 ready and release points. Signal acquire only for a safe image. The compositor must wait for rendering and retain the image while sampling it. A presentation result alone cannot free the backing. Check reuse of synchronization objects, cancellation and pending work on destruction.
- [ ] Map configure serial changes, resize, hidden surfaces, revoked seats, session loss, device reset and disconnection to the appropriate Vulkan surface, swapchain or device results. Handle a stale swapchain, lost surface and lost device separately. A temporary occlusion alone must not destroy a valid device. Test replacement while the old swapchain drains. Keep application release and presentation callbacks distinct. Maintain the CPU client path and test mixed CPU/GPU windows.
- [ ] Add a disposable Vulkan application that renders animation, textures, depth and transparency. Test movement, clipping, obscuration, minimize/restore, scaling, resize, sleep, lock, login, application termination and device loss. Verify that a client cannot acquire display authority, protected pixels or another client's synchronization handle.

**Gate** · Present a real GPU-rendered application inside a normal Sumi window, with the CPU compositor available as a reference. Use a synchronized linear image or an explicitly measured readback for that reference if the device image has no CPU mapping. Prove correct synchronization, no stale pixels, no leaked images on repeated recreation and responsive input. Run applicable Vulkan CTS cases and record unsupported coverage separately. Passing selected tests is insufficient for a conformance claim.

### 2.6 Accelerate the compositor while keeping protected output independent

**Areas** · `user-std/windowd/src/{render,damage,layers,lib}.rs`, proposed private renderer adapters, `user-std/sumi-gfx` only where a reusable drawing contract is actually needed. Preserve the Stage 1 seat and display interfaces.

- [ ] Extract the existing scene traversal into a backend-independent description of visible surfaces, ordering, clips, transforms, damage and decorations. Keep input, focus, layout, policy and the application protocol intact. Make the current CPU path the reference renderer. Share text shaping and pixel semantics with the accelerated path.
- [ ] Add a Vulkan composition backend using a render-only capability for `windowd`. Import compatible application textures, upload only dirty CPU content and composite into a Stage 1 image. Cache immutable resources and glyphs with bounded eviction. Verify alpha, color encoding, transparent edges, clipping, filtered scaling, cursor hotspots and damage at both existing desktop scales.
- [ ] Keep rendered images on the device when possible. A compatible app image may be sampled without CPU readback. A compatible completed output may be scanned out without another copy. Negotiate a GPU blit or CPU conversion for incompatible layouts. Instrument every fallback. A buffer is shareable only if both devices can import it and the required synchronization is enforceable.
- [ ] Consider direct fullscreen scanout and cursor/overlay planes only after composited correctness. Require visibility, format, transform, exclusivity, capture policy, session authority and protection checks for each commit. Test a transition back to composition before displaying any trusted overlay. Direct scanout must be withdrawable even if the app stops responding.
- [ ] Keep a private CPU-rendered login, consent, console and recovery path usable with a stalled renderer. On device loss cancel outstanding composition, invalidate caches, restore a safe CPU frame and request fresh content from clients. Resume acceleration only after a new device generation and a successful full repaint.

**Gate** · Compare identical recorded scenes through both renderers. Require exact agreement for coverage, ordering, protected regions and untouched pixels. Define per-operation rounding tolerances in advance for filtering and blending. Exercise live renderer loss with pending buffers, mixed apps and display hotplug. The desktop remains usable through recovery without a reboot.

### 2.7 Additional backends and portability

These are follow-on choices within Stage 2. Keep the first physical backend and its measurements independently releasable.

| Workstream | Reuse | Additional work and acceptance |
| --- | --- | --- |
| Accelerated QEMU | Image contracts, WSI, presentation and test scenes | On a compatible host, evaluate Mesa Venus. Probe the actual QEMU device, protocol capabilities, host renderer, memory sharing, contexts and mapped resources before advertising acceleration. Preserve VirtIO 2D for incompatible hosts. Verify host GPU work and recovery independently. |
| Second Pi generation | V3DV port, native services, display and renderer contracts | Recheck firmware, memory map, interrupt routes, display timing, GPU revision, counters and reset. Run the same complete board suite. |
| Physical x86_64 | Generic Vulkan runtime, Sumi WSI, compositor, quotas and tests | Choose one documented GPU/device ID. Inventory the matching Mesa driver's driver-interface, firmware, memory, scheduling, display and isolation requirements. Implement its own device adapters. Require the same functional and performance gates. |
| OpenGL or GLES applications | Existing window and image paths | Evaluate Mesa's appropriate native driver or translation layer only when required. Test mixed clients and resource sharing. Preserve Vulkan and CPU clients without adding API-specific display messages. |

[QEMU's VirtIO GPU documentation](https://www.qemu.org/docs/master/system/devices/virtio/virtio-gpu.html) distinguishes the available graphics backends. [Mesa's Venus requirements](https://docs.mesa3d.org/drivers/venus.html) include platform-specific host memory assumptions. Check them against the actual future test host. HVF availability establishes CPU virtualization only. Neither host GPU support nor physical-board throughput follows from that result.

### 2.8 Performance and release decision

Define the board, resolution, refresh, color format, workload, concurrent jobs and thermal conditions before collecting numbers. Use the same workload definition as Stage 1 and add textured 3D, transparency, scrolling, app switching, background GPU load, video-like texture updates, cursor movement and repeated renderer loss.

- [ ] Establish a performance budget from the chosen refresh. At 60 Hz one interval is 16.67 ms, at 120 Hz it is 8.33 ms. Pipeline work may overlap. Report render duration, end-to-end latency and queue depth independently. Cap queued frames so high throughput cannot hide input lag.
- [ ] Proposed first physical target is a 1920×1080 desktop at 60 Hz on a board and output supporting it. After warmup, sample at least ten minutes of continuous representative interaction. Target at least 99% of scheduled refreshes meeting their intended presentation deadline with no sustained backlog. Evaluate 120 Hz separately where hardware supports it. Treat these as goals to confirm against the board reference, never measured results in this plan.
- [ ] Compare CPU time per frame, GPU busy time, actual flips, missed refreshes, p50/p95/p99 latency, bandwidth, resident and pinned bytes, idle wakeups and temperature against the same board running the reference stack. Record copies by cause. Confirm the eligible accelerated route has no steady-state CPU frame readback. Use external measurement for any input-to-photon claim.
- [ ] Exercise power cycles, sleep or display blanking where supported, repeated login/lock/logout, recovery during GPU work, quota exhaustion and a prolonged mixed-client soak. Check device, session and global budgets after teardown. No accumulation of orphaned contexts, fences, pins, images or privileged grants.
- [ ] Publish separate support entries for CPU rendering, native scanout, trusted GPU diagnostics, accelerated composition, authorized application Vulkan, virtual acceleration and any additional boards. Each entry names exact models and driver versions, measured limits, rollback steps and unresolved gaps. Do not enable a hardware default on an unverified device.

**Stage 2 exit** · Demonstrate one complete protected desktop on real hardware with a GPU-rendered client and GPU-composited frames, bounded latency, native display feedback, robust teardown and working software recovery. Include a reproducible build, test evidence, a device-loss demonstration and a same-board comparison. Unmet isolation, correctness or performance criteria remain explicit blockers for the affected capability.

## Execution and handoff

| Order | Parallel work that is safe after dependencies | Integration checkpoint |
| --- | --- | --- |
| 1.1 → 1.2 | Baseline measurements, compatibility fixtures and memory audit | Shared wire tests and ownership model |
| 1.3 and 1.4 → 1.5 | Allocation and queue logic can develop against fake devices | Two sound, charged images and a nonblocking driver |
| 1.6 → 1.7 → 1.8 | Build hostile transition fixtures beside the copied path. Activate direct transfers only with the protection barrier in place. | Current desktop, safe handoff, fault and mode tests |
| 1.9 | Repeat the complete matrix after integrating shared desktop changes | **Release Stage 1 and stop** |
| 2.1 → 2.2 → 2.3 | After Stage 2 starts, cross-build preparation in 2.4 can overlap board bring-up | Native output, proven GPU work and a documented trust boundary |
| 2.4 → 2.5 → 2.6 | WSI host fixtures and renderer comparison scenes can proceed independently | Physical end-to-end application and desktop |
| 2.8 and selected 2.7 targets | Run the same release procedure for each target | Publish only capabilities with matching device evidence |

For each task, commit the failing regression or fixture alongside the fix in a reviewable change, run the focused gate, then rerun the dependent integration cases. Record baseline and candidate revisions, exact commands, hardware, seeds, duration, counters, artifacts and any unsupported coverage. A failed gate stays open through retries. After interruption resume from the first unverified dependency. During concurrent desktop and storage work, rebase the plan's path references onto the integrated source, preserve the owning session's changes and repeat affected checks. No change of GPU default other than the 1.5.5 switch the owner approved on 19 December 2026, and no publication, merge into `main` or hardware purchase, is part of this plan.
