# Iro GPU driver architecture

**Design draft · 20 December 2026** · Iro targets Vulkan only. Use native
Mesa backends over `libiro`, following Magma's driver split. Minimise the
patches Sumi carries against upstream Mesa. OpenGL, GLES, EGL, GLX and
Gallium are outside this design, including the optional GL work mentioned
in the [graphics roadmap](../plans/2026-12-16-sumi-graphics.md#iro).

V3DV is the first port. Turnip and ANV inform the design. Stage 2 remains
deferred. The operations below are proposals for review before 2.3.
No wire numbers, public ABI or hardware support are committed here.

## 1. What to borrow from Magma

Keep the graphics API in the application and give a separate userspace driver
exclusive control of the render device. Start with one connection per client
per device. Share the code for managing that connection across drivers.
This gives Mesa a small Sumi porting surface without putting a new service
between Mesa and the driver on every submission.

| Fuchsia evidence | Proposed Sumi decision |
| --- | --- |
| [Magma overview](https://fuchsia.dev/fuchsia-src/development/graphics/magma) splits the Vulkan client driver from the system driver. | Keep V3DV, shader compilation and command generation in the caller. The trusted driver owns mappings, scheduling, recovery and hardware access. Treat the caller and its libraries as one trust domain. |
| [Vulkan loader RFC](https://fuchsia.dev/fuchsia-src/contribute/governance/rfcs/0205_vulkan_loader) describes a loader service that supplies driver libraries as VMOs. | Separate selecting code from granting a render connection. Start with the system image and startup allowlist. Decide static dispatch versus a loader in 2.4. Add a discovery service only if dynamic selection needs one. |
| [Magma FIDL](https://fuchsia.dev/reference/fidl/fuchsia.gpu.magma) separates a primary channel and vendor notifications. It counts messages consumed and bytes imported. A flush establishes receipt. | Start with one duplex channel and standard completion events. Bound queued work and retained memory independently. Measure whether vendor traffic needs its own channel. |
| [Magma connection implementation](https://fuchsia.googlesource.com/fuchsia/+/HEAD/src/graphics/magma/lib/magma_service/sys_driver/magma_system_connection.cc) keeps object tables per connection and clears contexts before releasing buffers on shutdown. | Put object lookup and teardown in common driver code. Retain private references for submitted work through hardware retirement. |
| Magma assumes independent client GPU address spaces. The [Linux V3D implementation](https://docs.kernel.org/gpu/v3d.html) describes sharing an address space to avoid costly switching. | Make the permitted client class a board-specific decision. Begin with a trusted diagnostic. A connection-local ID protects lookup but cannot confine shader memory accesses. |

## 2. Mesa compatibility and driver ownership

### What the three Vulkan drivers need

The source study used [Mesa 26.1.8](https://docs.mesa3d.org/relnotes/26.1.8.html).
Paths below are relative to [that release's source tree](https://gitlab.freedesktop.org/mesa/mesa/-/tree/mesa-26.1.8/src).
These are source observations. The port, patch size and hardware behaviour
still need verification against the revision selected for Stage 2.4.

| Driver | Existing boundary in Mesa | Proposed Sumi integration |
| --- | --- | --- |
| Broadcom V3DV | `broadcom/vulkan/v3dv_bo.c` gets a 32-bit GPU offset at allocation. `v3dv_queue.c` embeds offsets in command lists and submits buffer handles separately. Device discovery, sharing and sync setup live in `v3dv_device.c`. Performance counters use `v3dv_query.c`. | Extract small operations for queries, buffers, synchronization and submission. Share the existing command construction between Linux and Iro. Include `broadcom/common/v3d_device_info.c` in the query audit. Keep counter support optional. |
| Qualcomm Turnip | `freedreno/vulkan/tu_knl.h` already dispatches device, queue, buffer and submission operations. `tu_knl.cc` can pass a requested GPU address. `tu_knl_kgsl.cc` supplies its own synchronization type. | Add a `tu_knl_iro.cc` implementation behind the existing table. Use [Fuchsia's Turnip backend](https://fuchsia.googlesource.com/third_party/mesa/+/8a1c80398678ad99e7fee65d2d56b0bf6fb7b776/src/freedreno/vulkan/tu_knl_magma.cc) as a reference for translating resources, waits and signals. |
| Intel ANV | `intel/vulkan/anv_kmd_backend.h` covers allocation, mapping, binding and execution. `anv_allocator.c` chooses addresses before binding. `xe/anv_kmd_backend.c` passes the address and range to the driver. `anv_physical_device.c` expects CPU waits and timeline support. | Add an Iro backend alongside i915 and Xe. Preserve Mesa's address allocator. Audit device discovery, engine creation and DRM synchronization assumptions outside the table before estimating the patch. |

Keep the shader compiler, pipeline construction and hardware command encoding
upstream. Put shared Vulkan synchronization and window-system integration
(WSI) in Mesa's common Vulkan code. Keep hardware translations beside each
driver. Separate build changes, common platform code and per-driver patches
so each can be reviewed and rebased independently. Keep Linux file descriptors
and ioctl layouts out of Iro's public interface. Do not expose a general DRM
passthrough or require Magma binary compatibility.

### Iro Core, driver framework and hardware backends

```text
Application process                         Render driver process
Vulkan → Mesa driver → libiro ── channel ──→ Iro driver framework
Rust clients → iro                               ↓
                                            Hardware backend → GPU

Rendered image + readiness → windowd → dispd → display driver
```

- `devd` grants device resources to the matching driver and supervises it.
  Listing a device or loading an allowed driver library conveys no render rights.
  A trusted launcher supplies a render endpoint and establishes the client
  budget. Never accept a job identity or privilege level from message bytes.
- **Iro Core** defines the device, memory, queue and synchronization operations.
  `libiro` owns the client channel, dispatches replies and completions, and
  presents a C API to Mesa. The `iro` Rust bindings expose the same operations.
  Keep one codec in `sumi-proto::iro`. The library is optional from the
  driver's perspective. Enforce every limit and access check in the driver.
- The **driver framework** runs inside each trusted driver. It owns the
  connection state machine, accounting, object tables, admission, scheduling
  policy and completion delivery. The **hardware backend** owns initialization,
  hardware queues, memory translation, command interpretation and reset.
  Keep device-specific work descriptions versioned per backend. A V3D job
  need not look like a Venus request.
- The [OS actor model](2026-12-06-os-design.md) stays intact. The kernel
  provides capabilities and memory primitives. Iro grants no scanout, seat,
  protected image, interrupt, raw DMA or register access to clients.
  Stage 1 VirtIO 2D continues to work without Iro.

## 3. Objects and submission

Use the [Sumi message header](../../../crates/sumi-proto/src/header.rs).
Requests have nonzero transaction IDs. Events use zero. Negotiate once
before creating objects. Scope every object to its connection and type.
Use monotonically allocated IDs without reuse during a connection. On
exhaustion close orderly and require a new connection. No raw process
handle numbers or physical addresses in the payload.

### Device and execution state

`Open` takes ownership of the supplied endpoint. Agree on a protocol version
and backend ABI before importing anything. `Query` reports identity and
revision, engine classes, queue limits, memory heaps, address width and
alignment, cache modes, synchronization features, timestamps and reset
status. Version chip-specific queries separately. Only expose Vulkan
features that the adapter and the selected device can actually provide.

A **context** holds execution state. An **address space** defines GPU
mappings. A **queue** orders submissions for a context and an advertised
engine class. Bind each context to an address space and validate that every
submitted mapping belongs to it. One connection may use several queues
within a single budget and trust domain. A logical address space alone
provides no hardware isolation.

### Memory and addresses

| Operation | Ownership and result |
| --- | --- |
| CreateBuffer | Request size, alignment, heap and properties. The driver validates and charges the allocation, then returns a local buffer ID and actual properties. Device-local storage may lack a CPU mapping. |
| ImportBuffer | Send a narrowed VMO duplicate and retain the original. A successful send moves the duplicate even on later refusal. On send failure the library closes the duplicate. The driver closes refused attachments. Check rights, range, backing and budget before returning an ID. |
| ExportBuffer | Only export storage created or imported with sharing permission. Return a new, rights-limited handle to eligible backing. Never export unrelated bytes from a larger allocation. |
| CPU access / WaitBuffer | Map host-visible storage under ordinary VMO rules. Wait for conflicting users with a deadline. Specify coherent access or explicit flush before device reads and invalidate before CPU reads. |
| Bind / Unbind | Borrow address-space and buffer IDs. Check offset, length, alignment, permissions, overlap and overflow. Return a mapping ID and stable GPU virtual address. Keep the range occupied until hardware use ends. |
| Release / Destroy | Invalidate the public ID immediately for new work. Defer unmapping, unpinning, storage reuse and charge release until the last reference retires. Closing a connection drops all public IDs. |

Use 64-bit GPU virtual addresses on the wire. The backend enforces its
actual address width. In automatic placement the driver chooses an address
that fits the device, including V3DV's 32-bit range. In explicit placement
the client reserves a range and requests a binding at that address. Honour
it exactly or refuse it. Moving a binding silently would invalidate commands
Mesa already recorded. Advertise explicit placement only when supported.

Keep Mesa's local buffer handles distinct from Iro IDs. For example,
`v3dv_device.h` indexes a sparse array by handle. The adapter can keep
compact local indices and translate them at submission without reusing
wire IDs or leaking Sumi handles.

### Submission and synchronization

`Submit` borrows a queue, referenced mappings and access ranges, wait and
signal points, and bounded, versioned backend data. Encode arrays as checked
records. Never forward a pointer from a Mesa structure. The framework checks
object ownership and budgets. The backend validates device-specific work.
V3DV needs graphics command lists (CL), compute dispatch (CSD), texture
operations (TFU) and coordinated CPU work such as query updates. Keep these
distinct in the adapter even if the device serializes them.

Accept the whole submission or reject it without a ticket or residual
charge. Before acceptance retain every reference and reserve completion
space. Queue the acceptance reply before the `Complete` event, even on
immediate success. The event carries the ticket and result. Report success
only once writes are visible under the agreed cache mode. The library wakes
waiters and bounds outstanding results until the caller consumes them.

A **ticket** identifies the result of one accepted submission. A
**sync object** carries dependencies between operations. A client can enqueue
an upload that signals A and a draw that waits on A and signals B before
either completes. The driver can schedule unrelated ready work while the
draw waits. A failed producer must wake affected waiters with failure and
prevent dependent work from consuming invalid data.

- Support binary objects with CPU wait, signal and reset, bounded wait-any
  and wait-all with deadlines, and GPU waits and signals. Several GPU
  submissions may wait on the same point. Retain the referenced signal
  generation across binary object reset or handle release. A device reset
  fails outstanding waits as described in section 5.
- Support negotiated timelines with increasing 64-bit values, queries,
  waits and signals. Design cross-process synchronization as an explicit
  rights-limited export and import for Stage 2.5. Local IDs never cross
  connection boundaries as authority.
- Implement a shared Mesa `vk_sync_type` for Iro. V3DV and Turnip's KGSL
  backend already use `vk_sync_timeline_get_type`. Mesa's
  `vulkan/runtime/vk_sync_timeline.c` requires binary objects, GPU waits
  including multiple waiters, CPU waits and CPU reset. Test those semantics
  before using Mesa's timeline emulation. ANV's current initialization
  asserts a DRM sync type with timeline support. Adapt that path explicitly
  and verify equivalent semantics before enabling ANV.
- Mesa's `util/u_sync_provider.h` offers useful callbacks, but
  `vulkan/runtime/meson.build` builds `vk_drm_syncobj.c` only with libdrm.
  Audit direct casts, payload copying and sync-file operations. A provider
  substitution alone does not remove that dependency.

## 4. Follow one frame

Use one Sumi WSI implementation for Vulkan surface creation, swapchain
allocation, image acquisition, presentation, resize and surface loss.
Negotiate image format, layout, stride and sharing rights with Kami.
Replace the display and render file descriptor checks in
`broadcom/vulkan/v3dv_wsi.c` with compatibility checks on the actual image
and presentation target. Preserve the separation of render and display
authority even when one device supplies both functions.

1. Mesa records work using an imported image. The driver accepts ticket 41.
   The CPU may prepare another image. Ticket 41 still owns its resources.
2. The GPU finishes and the driver performs required cache maintenance.
   Completion makes the image ready for a reader. For the first window
   integration the client can wait for completion before handing off the image.
3. In Stage 2.5 the window system takes an image lease. A display outcome may
   arrive while the image is still being read. Only an explicit release permits
   the next writer once all other uses have retired. Preserve the existing
   [lease rules](../../../crates/sumi-graphics/src/present.rs).
4. If the device resets between steps 1 and 2, fail outstanding tickets.
   Never forward an incomplete image as ready. If reset occurs after handoff,
   preserve the display reader's backing through its own retirement.

This yields three independently testable facts per frame. The driver accepted
work, the GPU finished writing, and the final reader released the image.

## 5. Pressure, loss and isolation

Apply [H2, C3–C5, M5, X9, D1 and D2](../../invariants.md).
Channel storage stays charged to the creator when an endpoint moves.
Bind the budget to the original grant and treat endpoint transfer as
delegation. Decide whether that delegation is acceptable before admitting
applications. A single client dispatcher owns the endpoint and drains events
while threads wait for replies.

- Bound contexts, address spaces, queues, allocated and imported bytes,
  mappings, sync objects, waiters, pending submissions and undelivered
  results per connection and across the granting job. Account separately for
  channel storage charged to the channel creator. Reserve reply capacity in
  driver memory before accepting work. A full outbound channel must never
  stall another client or hardware retirement. Stop admission, retry on
  writable, then close a persistently stalled connection under a bounded policy.
  A reply or event write can also fail with `NoMemory` despite a writable
  channel (C5). Close that connection without retrying on writability.
- Deliver each accepted ticket's result once while connected. After draining
  queued events, the library resolves any remaining tickets as lost on peer
  closure. A lost reply leaves execution uncertain. Never replay a submission
  automatically. A device reset ends affected connections. Reopen and import
  afresh. Fail outstanding waits on loss. Late interrupts from an old
  generation cannot complete new work.
- End admission on observed peer closure or explicit grant revocation.
  The original client's exit alone is insufficient if it moved its endpoint.
  Under C4, requests sent before closure may be admitted before the driver
  observes closure. On revocation discard unread requests and close their
  attachments. Cancel admitted work that has yet to start and retire active work.
  Keep storage pinned until hardware access has demonstrably stopped. If that
  cannot be established, quarantine the device and backing. The PCI bus-master
  shutdown in X9 needs a board-specific equivalent for an integrated GPU.
- Before granting any untrusted submission, prove isolation of command fetch,
  shader accesses and DMA for the selected board. A list of referenced buffers
  alone is insufficient. Until that proof exists, allow trusted clients only.
  Keep ordinary applications on the existing display path.

## 6. First experiment and decisions

Start with one context, one address space, one ordered queue and automatic
placement in a deterministic test backend when implementation is authorized.
This first test can use imported VMOs and CPU waits. The backend
needs only a delayed operation on a private buffer, injected completion,
a controlled stall and reset. It must not advertise Vulkan or hardware
acceleration. Use the same connection code as a hardware backend.

| Check | Evidence required |
| --- | --- |
| C and Rust clients run the same trace | Identical statuses, handle ownership and final resource counts, including failed sends and rejected imports. |
| Two clients use the same local ID | Independent objects and charges. Closing one leaves the other making progress. |
| Exercise automatic and requested placement in a second test configuration | Return a stable address, reject collisions and width overflow, and prevent reuse while work is pending. |
| Submit an upload and a dependent draw on separate logical queues | Both can be accepted before completion. Check multiple waiters, reset, timeout and failed producers. Run timeline cases only when advertised. |
| Delay completion, then withhold image release | Neither acceptance nor presentation alone allows premature reuse. |
| Fill one client's event queue and exhaust its budget | Bounded memory, continued service to the other client and no orphaned work. |
| Drop the client or reset with work pending | Every waiter terminates, stale completions are ignored and storage survives until safe retirement. |

For the first V3DV port, verify allocation and import, CPU cache transitions,
stable GPU addresses, resource retention, dependency submission and binary
sync before attempting a textured offscreen draw and readback. Record the
upstream files touched and the reason for each change. Keep changes outside
the backend, shared Vulkan code and build integration under explicit review.
Measure the cost of rebasing the patch set on a second Mesa revision.

Defer sparse residency, performance counters, protected contexts, ray
tracing, video and Linux external file descriptor interoperability. Disable
unsupported extensions in device enumeration. The initial port makes no
Vulkan conformance claim.

Before freezing the ABI, compare the proposed operations with a pinned
V3DV submission trace and a second backend. Record required address placement,
buffer allocation, synchronization and cache semantics. Measure round trips
per frame before adding batching or another channel. Confirm how the launcher
binds budgets and how board reset stops DMA. The experiment can establish
protocol behaviour. Stage 2.3 still requires physical execution and isolation
evidence, and 2.4 still owns the Mesa port and loader decision.
