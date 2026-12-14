# Phase 9.2 — A window on F6

**Detailed implementation plan · 14 December 2026 · Revised after review**

**Goal.** Boot a dedicated desktop test image. Press Ctrl+Alt+F6. A separate
Rust program draws a patterned window. A key changes its contents. Drag it,
resize it, switch to a console, come back and close it. Repeat with the other
event delivery API. Kill the client, stall the compositor and restart the
display service in separate runs. F1–F5 and F12 must remain recoverable.

**Status.** The [Milestone B pointer](2026-12-14-sumi-phase9_2-milestone-b.md)
is ready for hands-on review. The [Milestone A record](2026-12-14-sumi-phase9_2-milestone-a.md)
covers the underlying seat and resource bounds. The B measurements use
charged synthetic surfaces. Application protocol and lifecycle checks
remain host fixtures. Client routing, window interactions, pressure and
fault injection remain open for C and D. Stop here for review.
The [master plan](2026-12-14-sumi-phase9-desktop-master.md) sets the stage
boundary. The [graphical API](../specs/2026-12-14-sumi-phase9_1-graphical-api-design.md)
and [application lifecycle](../specs/2026-12-14-sumi-phase9_1a-application-lifecycle-design.md)
are the contracts. Names and numeric limits below are proposals for this slice.

## 1. Scope and dependency order

**Deliver here.** One optional F6 seat, one live application connection with
one opaque ordinary window, software composition at 1×, a cursor, title drag,
one resize grip, a close control, basic keyboard and pointer delivery, and the
smallest shared Rust dispatcher that proves the delegate and explicit loops.
Use real jobs, channels, quotas, memory objects and supervised processes.

**Keep out.** No graphical login, account bypass, installed bundles, permanent
grants, public desktop discovery, arbitrary owner transfer, multiple windows,
text composition, clipboard, document framework, C ABI or theme redesign.
The normal image continues to boot exactly as before. Preserve the console
configuration and the meanings of ordinary F6, borrow and administrator input.

**Milestone rule.** Every significant graphical milestone must boot, show
its result and respond to hands-on interaction before the next milestone starts.
For each letter below, preserve a runnable image recipe, the interactive launch
command, the scripted boot, a named capture, a trace and a short record of the
manual interaction and defects. Headless checks complement the live walkthrough.
A mock, host test or static screenshot alone cannot close a milestone.

| Milestone | Tasks in order | Hands-on demonstration required to proceed |
|---|---|---|
| A · Desk | 1 baseline → 2 contracts → 3 image → 4 registration → 5 desk | Switch to a live empty F6 desk, back to a console, then back to the desk. |
| B · Pointer | 6 input and reset → 7 measurements and basic damage | Move the cursor, exercise keyboard feedback, switch seats and recover from input loss. |
| C · Application | 8 window model → 9 buffers and connection → 10 independent client | Type in a separate process, see its content change, close and reopen it. |
| D · Window system | 11 interaction → 12 both dispatch paths → 13 faults → 14 review | Move, resize, close, stall and recover. Run the same interaction with both APIs. |

Within each task add a failing test or fixture for the named behaviour first,
make the smallest change that satisfies it, then repeat the relevant regressions.
Keep a stage record with the integration revision, decisions, test names, results,
measurements and remaining gaps. Never mark a later invariant complete on the
strength of a one-window demonstration.

## 2. Reviewed scope and engineering choices

| Choice | Reason and boundary |
|---|---|
| Keep the trusted console status row on F6 for 9.2 | Use the area above the row and display an attached F6 indicator. This keeps the existing trusted mark visible. Revisit full-height handoff before the real bar in 9.8. |
| A dedicated display node for `windowd` | Only a supervisor-issued connection can register the desktop. Existing `Attach(6)` remains invalid. No framebuffer or device handles leave `dispd`. |
| One controlled test client at a time | A narrow fixture connection exercises the public protocol without building the launcher in advance. A second window receives a bounded refusal. |
| Shared client buffers with a private retained copy | Use `vmo_read` into service-owned bytes for this first build, following the borrow path. The app can reuse its buffer after the copy. Measure the extra copy before choosing 9.3 optimisations. |
| Fixed initial layout and an opaque test pattern | Gives the host an independent pixel oracle. No dependence on host fonts, animation, clock or initial application data. |
| Recovery by invalidation and fresh registration | Lost generation means old IDs, pending work and input are discarded. No automatic transfer or revival of an old window. |

The owner approved early QEMU integration, basic damage tracking, a slow
client fixture and permanent-hang plus restart-exhaustion tests. The protocol
details, fixture topology and performance targets below are engineering choices
to verify in the integration checkout.

**Two ownership boundaries**

    test client                           windowd                         dispd
    writable A/B ── commit ─────────────► read via charged VMO
                 ◄─ released ──────────── private retained content
                                          frame + cursor + content
                                          seat buffer ── damage ────────► copy to framebuffer
                                                      ◄─ shown ───────── finish or skip
                 ◄─ frame done/discard ── correlate result
    key/button   ◄─ local input ───────── route ◄──────────────────────── devices and seat keys

`Released` ends reads of client memory. `Shown` releases the display submission.
`FrameDone` describes an actually displayed client commit. They are distinct.
The existing console `Shown` can mean “skipped while hidden”. Never translate it
unconditionally into a presentation callback.

## 3. Milestone A — boot the empty desk

### Task 1. Verify the baseline, authority and budget

**Read:** [display program](../../../user-std/dispd/src/program.rs),
[screen protocol](../../../crates/sumi-proto/src/screen.rs),
[ABI](../../../crates/sumi-abi/src/lib.rs), [service loop](../../../user/sumi-rt/src/serve.rs),
[session budget](../../../user-std/logind/src/budget.rs) and
[shipped services](../../../user/conf/services.conf).

- [x] Record the branch, commit and clean starting diff for implementation.
  This plan was written against `7d68989`, with Kura through stage 3. Compare
  the merged Kura changes to boot placement, configuration, node publication,
  frozen program loading, protocol ordinal ranges, and measured pool headroom.
  Use the integrated layout. Do not copy obsolete `/boot` assumptions forward.
- [x] Run the baseline commands in §8. Preserve the console and login serial
  logs, framebuffer dimensions, `dispd` copy measurement, root frames,
  console reservations and boot times. Record toolchain and QEMU settings.
  Identify any failures that already exist before attributing regressions.
- [x] Trace `Own::Nothing`, `SCREENS`, fixed-size state arrays, `slot`,
  `valid_screen`, prompt selection by zero ticket, releases on switch,
  `Outbox` retry and test-only frame comparisons. Record which invariants
  in [the ledger](../../invariants.md) constrain each change.
- [x] Sketch the connections proposed in Task 3. For each channel record
  creator, queue payer, endpoint holder, stamp checked, rights, close path and
  restart owner. Confirm how the controller observes actual process death.
  A nonduplicable endpoint can still be transferred. A matching UID alone
  cannot establish ownership.
- [x] Record the planned graphical session budget separately from the five
  text slots. Identify the later trusted consent path through `dispd` and the
  controller needed for a scoped **End program**. Neither path is delegated to
  the test app. Keep the protocol experimental until the 9.1 §12 dependencies
  are resolved.

**Memory worksheet.** Use checked byte arithmetic and round each object up to
4 KiB independently. Measure both the firmware mode and 1920 × 1200. For the
current 30-pixel row a packed 1920 × 1170 seat needs 8,985,600 bytes or 2,194
pages. Confirm the actual stride before allocation.

| Account | Initial bound to check |
|---|---|
| `dispd` | Existing display and six console/log slots. One F6 attachment with a separately charged pixel object. Include scratch, channel queues and page tables. |
| `windowd` | Seat quota, retained content, temporary candidate during resize, copy scratch, decoration and cursor, service heap, stack, mappings and endpoint records |
| Client | Initially 480 × 300, bounded to 800 × 600 content pixels. Two maximum packed objects use 938 pages. Allow one more during resize only if budgeted. |
| Whole machine | 512 MiB with Kura running, five console startup reserves, system image, app and service jobs, test controller and restart overlap |

- [ ] Derive config caps from measured startup plus worst transient use. Include
  the kernel bytes charged to a channel's creator even when its peer writes.
  Pin reserve arithmetic in host tests. If the machine cannot fit the proposed
  limits, reduce fixture size or remove unrelated fixture binaries. Keep the
  five console guarantees, resolution coverage and recovery headroom.

- [x] Give the controller, client, `windowd` and `dispd` separate rows for
  steady state, transient peaks, failed sends and restart overlap. Bound
  incoming and outgoing bytes, open channels, handles carried by queued
  messages, registrations, work items, watches and timers. A full direction
  can hold 64 × 65,536 bytes = 4 MiB of payload plus metadata and up to
  1,024 carried handles. Charge the creator even for peer writes. Count both
  directions and all concurrently reachable channels. Application message
  size checks happen after queueing and cannot bound this cost alone.
- [ ] Pin admission limits before exposing endpoints. Budget a separate
  recovery margin for essential watches, releases, teardown and a replacement
  instance. If a creator cannot safely fund its channels, move creation to
  the bounded requester where the protocol permits, or reduce exposed channels
  and prove failure recovery. Record the chosen caps and margins in bytes
  and pages. Retain read-only quota monitors for the recovery tests.

**Exit.** A reviewer can identify every holder of display authority and every
new allocation's payer. The original boot suite has a recorded baseline.

### Task 2. Pin the protocol, authority and lifecycle transitions

**Files:** `crates/sumi-proto/src/{lib,header,screen,tests}.rs` and proposed
`window.rs`. Reuse the header and codec helpers. Keep codecs host-testable,
`no_std` and free of service policy.

- [x] Check the actual integration tree for ordinal collisions. Proposed
  ranges are `0x840–0x84f` within screen and `0x1200–0x12ff` for windows.
  Reserve no space by changing deployed ordinals. Add fixture assertions
  for every assigned value and exact field order.
- [x] Encode the exchanges below. All numbers are little endian. Reuse the
  16-byte header, nonzero transaction IDs for requests and matching replies,
  zero for events, zero flags and bare error replies. No native struct dumps.
  Zero handles unless explicitly stated. Use fixed-width fields and bound
  every variable-length element before allocation.

| Private seat channel | Direction and payload |
|---|---|
| `840 AttachDesktop` | Request with one `windowd` quota. Reply with nonzero seat generation (u64), width, usable height and stride in pixels (u32), three channel shifts (u8) and two handles in order, writable pixel VMO then dedicated duplex seat endpoint. No marks or prompt ticket. |
| `841 SeatState` | Event to `windowd` with increasing epoch (u64), foreground and input-enabled flags (u8 each). Emit an initial state after registration and a reset on every lost input boundary. |
| `842 SeatInput` | To `windowd` with epoch and bounded `ScreenInput` batch in existing wire order. Accept only the current enabled epoch. |
| `843 SeatDamage` | To `dispd` with epoch, increasing submission ID (u64) and bounded screen rectangles. One submission in flight. |
| `844 SeatShown` | To `windowd` with submission ID and result (presented or skipped), then monotonic copy-completion time (u64 ns, zero if skipped). Stop old-epoch copies as soon as the epoch changes. |

Only `AttachDesktop` travels over the service registration connection.
After the reply, close that bootstrap connection. Send state, input, damage
and acknowledgements over the dedicated channel. Its lifetime owns the seat.
Use raw port keys below `serve::KEY_BASE` without colliding with existing
device, timer or borrow keys. Keep the two endpoint holders explicit. Raw
channel closure is sufficient to revoke the seat.

Seat and window table ordinals are hexadecimal. Each connection is bound to
its generation. A fresh registration creates a new generation independent of
PID reuse or service restart. IDs are nonzero u64 values local to their
generation. Reject wrap. Session requests precede surface traffic.

| Window endpoint | Request → reply or server event |
|---|---|
| `1200 Hello` | Major and minor (u16 each), desired features (u64) → selected version, feature and right masks (u64), generation, max width and height (u32), max buffers (u8). Advertise only this slice. |
| `1201 CreateSurface` | Window role (u8), preferred logical width and height (u32), title (u16 byte count, at most 128 UTF-8 bytes) → surface ID and one dedicated endpoint. |
| `1202 Configure` | Event on that endpoint with serial, logical width and height (u32), scale and state (u8 each). Only normal at 1× here. First commit maps the window. |
| `1203 RegisterBuffer` | Width, height (u32), format (u8, XRGB8888 only) and one client quota → buffer ID, byte stride (u32) and one writable VMO. |
| `1204 Commit` | Buffer ID, configure serial, commit ID and damage → accepted or refused. A complete image is required. Full repaint is valid for this stage. |
| `1205 Released` | Event with buffer and commit IDs. Exactly one for each accepted use while connected. |
| `1206 FrameDone`, `1207 Discarded` | Terminal outcome for an accepted commit, with commit ID and monotonic presentation time (u64 ns) or discard reason (u8). |
| `1208 Unregister`, `1209 Destroy` | Buffer ID → status for an idle buffer. Empty destroy → status then endpoint closure. |
| `120a Focus`, `120b Input` | Focus/reset flags and epoch. Input carries epoch and local key, pointer or button events as described below. |
| `120c CloseRequested` | Empty event. Client may close through Destroy. Client disconnect also removes the window. |
| `120d RequestFrame`, `120e Redraw` | Empty request → status. Coalesce to one redraw opportunity event when drawable. No animation clock or event storm. |

- [x] Use 1–64 nonempty rectangles with a u8 count and four u32 fields
  (x, y, width, height). Check ends, multiplication and containment before
  use. Seat coordinates cover the usable output. Client damage is in buffer
  pixels. Encode input with a bounded u8 count, monotonic ns, kind/code
  (u16), value (i32), modifiers (u16) and local signed i32 x/y for pointer
  records. Pin discriminants, masks, defaults and absent fields in fixtures.
- [x] Distinguish invalid encoding, missing authority, unsupported version,
  stale serial, busy resource and exhausted quota. Reject an unknown mandatory
  operation without changing state. On malformed events with no reply route,
  terminate the offending connection. Close all unexpected handles exactly
  once. A failed request never leaves an accepted resource behind.
- [x] Test golden bytes, truncation at every offset, trailing bytes, bad
  transaction direction, flags, handles, empty/overflowing geometry, invalid
  UTF-8, future features and incompatible major versions. Test the transport
  for handle counts and types separately from byte decoding. Add bounded
  random-input tests following existing protocol tests.

**Four invariants for the state-machine tests (R3).** Track buffer ID,
commit ID and display submission ID separately. Include generation and surface
in every lookup, with epoch on seat work. Use increasing commit IDs independent
of configuration serial. A buffer ID can appear again before its earlier
commit has a display outcome.

1. An accepted buffer use gets exactly one `Released` while connected,
   only after the final read. A refused commit gets none.
2. An accepted commit gets exactly one `FrameDone` or `Discarded` while
   connected. Failure before acceptance gets neither. Losing the connection
   invalidates pending IDs and ends waits without promising further callbacks.
3. Only one seat submission may be outstanding. Keep its pixels untouched
   until the matching `SeatShown` or physical retirement of the old VMO.
   A timeout or new epoch alone cannot unlock the same storage.
4. An acknowledgement from an old generation never mutates a new one.
   Within a generation an old-epoch acknowledgement can retire only its
   exact outstanding submission. It cannot grant focus or complete a newer
   commit. On loss discard unpresented work and suppress double completion.

**9.2 admission choice.** Allow one accepted client commit awaiting a terminal
outcome. Return `BUSY` for a second commit until the first resolves, even
after its buffer is released. Resume on a completion or fresh redraw opportunity,
never by polling in a busy loop. Cursor and frame-only submissions do not emit
client completions. A pure geometry change can coalesce while a copy runs.

- [x] Host-test this interleaving: accept A, copy and release A, submit S,
  refuse B as busy, switch to F1, receive S skipped, discard A, close the
  client, return to F6. Repeat with the acknowledgement before the switch,
  after replacement and after disconnection. Verify all four invariants.
- [x] Cover 9.1a launch → ready → configure → first commit → close → quit
  and disconnect without normal last-window exit. Fix event ownership and
  ordering before implementing either Rust interface.

**Exit.** Both sides can consume the same fixtures, old screen ordinals and
`valid_screen(6) == false` stay pinned, and a client can identify every
completion without relying on ordering between different channels.

### Task 3. Package an isolated Desktop image

**Files:** proposed `user/testconf/desktop.conf`, `crates/sumi-config/src/tests.rs`,
`user-std/logind/tests/budget.rs`, `user-std/consoled/tests/fits.rs`,
`xtask/src/{image,user,main,qemu}.rs` and related exhaustive matches.

- [x] Derive a dedicated configuration from the integration branch's
  [login fixture](../../../user/testconf/login.conf). Retain device startup,
  `dispd`, log screen, five consoles, Kura, normal authentication, test
  accounts and existing login reserves. Exclude unrelated test programs.
  Give each boot a private seeded disk. Never touch the developer's Kura image.
- [x] Add `Ramdisk::Desktop`, explicit placement and config selection.
  Audit `In::holds`, pool, session, account and shared-library selection,
  boot versus system image placement, binary discovery, resolution and boot
  enumeration. Keep `Desktop` out of other test groups unless intentionally
  shared. Do not copy all login-only fixtures by default.
- [x] Stage the service graph below as each binary lands. Use separate jobs
  under init with measured caps. Task 3 must boot with F6 absent. Add
  registration and the compositor in Tasks 4–5 and fixtures in Tasks 9–10.
  Preserve start order and bind only narrow nodes. Check the actual effective
  views after all later binds, including parent paths and forwarded opens.

| Holder | New visibility or grant in this image |
|---|---|
| `dispd` | Publishes `desktop:/admin/display/desktop` in addition to its existing screen, marks and prompt nodes. Retains the sole framebuffer grant. |
| `windowd` | Keeps only the private seat node and required loader resources. Publishes a fixture bootstrap at `/test/window` and separate control node at `/test/window-control`. Supervised restart. |
| Controller | Holds only its own scoped child-job grant, the two fixture nodes and required runtime resources. The permanent-hang boot also gives it a one-use request channel scoped to the current compositor instance. Opens a fresh client connection and passes it unused to each child. |
| UI child | Receives one basic bootstrap, reporting path and explicitly narrowed runtime view. No access to control, display nodes, process management, raw devices, whole `/svc` or administrative view. |
| Other services and interactive sessions | No access to either fixture endpoint or the private seat node. Test denial through ordinary display access too. |

- [x] Test both positive and negative visibility. Extend configuration
  allowlists and reserve checks for this image. Verify new paths cannot be
  reached via the ordinary service node, a parent keep or arbitrary NODE open.
  Verify unchanged normal image membership, console settings and boot policy.
  Keep all test registrations, accounts and fault hooks out of normal startup.
- [x] Extend the [boot runner](../../../xtask/src/main.rs) using
  `consoles_boot_check`, `services_resolution` and isolated `Place` paths.
  Register cases incrementally in the boot suite. Keep timeouts per
  boot. Update the command usage and runner tests to describe actual coverage.

- [x] Add a reproducible interactive launch for this image, proposed
  `cargo xtask desktop`. Use the same image, service config, mode and
  private disk rules as its headless counterpart. Document how to select
  the milestone fixture and resolution. A bare `cargo xtask run` must keep
  selecting the normal image. Keep keyboard/mouse routing real.
- [x] Boot the skeleton before linking any new service. Authenticate on a
  text console, exercise F12 and confirm both F6 chords leave focus alone.
  Test that missing future fixture binaries are never referenced.

**Exit.** A repeatable interactive and headless test boot exists before
the first display change. Retain the no-desktop control case for later runs.

### Task 4. Register and retire a private F6 seat

**Files:** `user-std/dispd/src/{keys,state,status,outbox}.rs`,
`state/{prompt,borrow,tests}.rs` and an optional `state/desktop.rs`.

- [x] Add host cases for absent, registered in back, front, protected, lost
  and detached. Keep ordinary attachment restricted to 1–5 and 12 even if
  slot storage now includes 6. Derive array lengths from the slot table and
  audit all loops, ticket lookups, log-screen indexing and attach counters.
  Never let the F6 slot enter console borrow, unseen-log or mark operations.
- [x] Route both Ctrl+Alt+F6 and Super+F6 through an explicit desktop action.
  Consume press, release and repeat. Without a registered service, keep the
  current front and existing `6 —` text. Plain F6 remains ordinary input.
  Registration alone never changes the foreground. Preserve F1–F5 and F12.
- [x] On entry release old keys and switch away from any active borrow using
  the existing loss path. Clear only the usable area until the first current
  frame. Retain the status row. On exit cancel capture and composition,
  invalidate the epoch, skip late pending damage, then restore the selected
  console or borrow and its row state. On foreground detach select a live
  text console, preferably the previous one, with F1 as fallback. A background
  detach never changes focus. Do not copy stale pixels on reattachment.
- [x] Treat prompt acquisition, cancellation, input device loss, seat change
  and queue loss as input boundaries. Deal explicitly with zero-ticket prompts
  targeting the front seat. Show the trusted mark and box through `dispd`,
  suppress ordinary input and presentation while covered, and force a fresh
  epoch and repaint on return. Resolve queued prompts on detach. No input
  goes to the test client just because it has the same UID.
- [x] Existing `Outbox` can drop input and preserves key releases only.
  Add a distinct bounded seat path. Preserve button/key transitions or force
  an ordered reset that cancels held input before any new press. Keep the
  newest seat state and the one owed submission outcome across backpressure.
  Reuse retry pacing. If the peer cannot recover, tear down only F6.
- [x] Exercise F6 → F1 → F12 → F6 in one drain, switching with Ctrl held,
  a lost button release, rapid attach/detach, a prompt racing damage
  and overflow during a switch. Check exact action order and final state.
  Keep all pre-existing console, admin and borrow tests passing.
- [ ] Repeat the lost-button case during a real drag in Task 11.

**Files:** `user-std/dispd/src/{main,program,copy}.rs`, proposed
`program/desktop.rs`, `program/{devices,prompt,borrow}.rs` as needed.
Follow the existing [borrow allocation path](../../../user-std/dispd/src/program/borrow.rs)
and [serving contract](../../../user/sumi-rt/src/serve.rs).

- [x] Add distinct node and opened-connection access states for
  `desktop:/admin/display/desktop`. Require a supervisor NODE open on
  outgoing with no forwarded requester, then an empty child open on that
  node. Deny path traversal, ordinary screen requests and forwarded node
  creation. Require one successful private attach, reject a second as busy.
  Check the attaching sender's PID, app and UID on subsequent traffic.
- [x] Validate the request before allocating. Create the seat VMO against
  the supplied quota. Give only READ, WRITE, MAP and TRANSFER to the producer.
  Keep a read-only service handle, close the quota and excess rights. Roll back
  partial handles, attachment state and watches if any step or reply fails.
- [x] Use the trusted forwarded opener stamp on the node and compare it with
  the attaching process. Reject an absent or mismatched identity. Check the
  actual serving path before adoption. The controller handoff in Task 9 is
  specific to the client endpoint and cannot authorise a seat.
- [x] Allocate the raw pair specified in Task 2 and arm peer-closed/readable watches
  before publishing the reply. Drop both ends and the VMO on pre-send failure.
  After transfer, closing the registration connection must leave the seat
  alive. Closing the raw endpoint retires only that generation. Exercise the
  difference between a failed reply, a successful transfer and early peer loss.
- [x] Give `dispd` one idempotent retirement path for peer closure, invalid
  traffic, failed watches or an expired backpressure deadline. Invalidate the
  generation, cancel timers and pending strips, forget queued actions, drop
  the endpoint and VMO and return to the console if foreground. A delayed
  packet from a retired watch cannot affect a replacement. Keep registration cleanup separate from
  seat cleanup. No general server disconnect API is required.
- [x] Test explicit close, disconnection under a full queue, malformed input
  and concurrent replacement. Do not equate an idle desktop with a hung one.
  A timeout on outstanding work may retire a seat. It never grants authority
  to kill a process. Input-loss signalling upstream follows in Task 6.

**Exit.** All existing console, log, prompt and borrow cases pass. The
private attach and forced-detach transitions pass host tests. Boot the
skeleton again with no authorised peer and verify unchanged switching.

### Task 5. Present the first empty desktop

**Files:** new `user-std/windowd/{Cargo.toml,src/lib.rs,src/state.rs,src/tests.rs}`.
Add the member and host-testable library to `user-std/Cargo.toml`, updating its
lock as needed. Follow [dispd's workspace pattern](../../../user-std/dispd/Cargo.toml).
Keep target-only system calls out of host tests.

**Files:** `user-std/windowd/src/{main,program}.rs` plus target adapters.
Use `sumi-rt` with its std feature and the existing serve/port primitives.

- [x] Open the private display node with bounded startup retries. Register
  with a job quota, map the seat for output and publish readiness only after
  the initial seat state. Separate port keys for the server, seat, surface,
  work and retry timers. Never dispatch a raw surface packet as a service open.
- [x] Use a separate seat copy path. Read checked rows in bounded strips into
  private scratch with `vmo_read`. Never create an immutable Rust slice over
  foreign writable pixels. Honour the framebuffer's actual pitch and shifts.
  Process a bounded amount per turn, then recheck seat, epoch and protected
  state before continuing. Switch keys, prompts and recovery must make progress
  even during a full repaint. Abort stale work and redraw the new seat fully.
- [x] Arm work only while a copy, event retry or timer is outstanding.
  Return one presented or skipped outcome after the last read. A skipped
  outcome must never imply that the client frame reached the screen. On
  service loss forget old watches and queued actions before reusing a slot.
- [x] Cover allocation failure at every step, a refused duplicate attach,
  peer closure with an outstanding submission, colour-channel permutations,
  padded stride and row guards. Confirm ordinary prompt overlays still draw
  last. Keep `dispd` as the sole physical display owner.
- [x] Exercise the actual reply semantics. `serve::Server` can shed a
  connection on reply failure and calls `closed`. Raw channel send failures
  leave handles with the sender. Track pending ownership until the write
  succeeds. On `ShouldWait` use bounded queues and writable watches where
  appropriate. On memory pressure use bounded retry or teardown. No spin
  and no synchronous wait for client code inside dispatch.
- [x] Hook `windowd` into the image as a direct, optional child of `init`
  with bounded restart policy. Fill the desk on entry, keep the F6 indicator
  and never display a console's old pixels. On a static desk sleep. Use a
  bounded continuation wakeup for outstanding strips so a partial repaint
  can finish with no new input. A seat change takes priority over stale work.
- [x] Add a reusable independent host PPM check now. Capture the running
  boot after presentation, sample the corners and centre of the desk and
  verify the protected row survives. Reuse this machinery in Tasks 7 and 12.
  Compare 1280 × 800 and 1920 × 1200, recording actual framebuffer geometry.
- [x] Terminate the seat peer and restart it. Confirm the new registration
  is initially in back and the next switch repaints from scratch.

**Milestone A.** Boot and personally exercise F1 → F6 → F12 → F6 → F1.
Record an empty desk, trusted row, live console and recovery after disconnect.
Resolve any failure before introducing the graphical pointer.

## 4. Milestone B — a responsive pointer

### Task 6. Route the pointer and recover from input loss

**Files:** [input nodes](../../../crates/sumi-input/src/lib.rs) and their
tests, `crates/sumi-proto/src/input.rs`, [driver adapter](../../../user/sumi-rt/src/driver.rs),
`user/i8042/src/main.rs`, `dispd/src/program/devices.rs`, seat state, outbox
and `windowd` input handling. Audit all readers of the existing event batches.

- [x] Reproduce loss before fixing it. Have a button press reach the reader,
  lose its release at the driver's pending bound and separately at failed
  channel send. Stop generating input. Demonstrate why a sequence gap on
  the next physical event alone is insufficient.
- [x] Add a reliable, per-reader reset barrier, `InputReset` with
  increasing generation on the ordered device channel. Pin a compatible
  encoding, update both peers and test unknown messages. Keep the existing
  event batch layout where possible. A new connection starts with clean state.
- [x] On first lost transition, invalidate queued unsent deltas and record
  reset debt independently of the full queue. Do not send post-loss input
  ahead of the barrier. Rearm on writable or a bounded retry timer even when
  no device interrupt follows. On persistent failure retire and reopen the
  reader through a defined disconnect path. If the driver adapter cannot
  close an individual reader, retain the owed reset and paced retry until
  delivery or peer closure. Never clear debt merely because a flush ran.
- [x] Reset logical modifiers, key owners, button state and shortcuts.
  Keep enough physical press history in the driver to suppress autorepeat
  from a held key until release. Ignore orphaned repeats/releases.
  Require a fresh press before a shortcut starts.
  Apply the same cancellation on reconnect and device loss. Ensure the
  console path also releases already-delivered held keys. Do not synthesize
  a command, confirmation or typed character during reset.
- [x] Propagate loss through `dispd` by advancing the seat epoch. Deliver
  the reset before new input. Keep seat-generation, input-epoch and device-reader
  counters distinct. Test blocked queues at each hop independently.
- [ ] **C, Tasks 8–10.** Repeat this rule for client `Focus` and `Input`
  once the independent client exists.
- [ ] **D, Task 11.** Cancel capture and drag on the same reset, and
  require a fresh press before a drag can start.
- [x] Draw a software pointer with bounded relative motion. Exercise a
  keyboard-controlled colour marker on the desk in the test variant. Verify
  both reserved F6 chords, plain F6 and releases across a switch. Reuse
  the real HMP input procedure in Task 12. Remove the desk marker when
  exercising the real app scenario in C.

**Exit.** Pointer motion and keyboard feedback are visible. A last-event
loss resets held state with no additional physical input. The first later
motion cannot continue a prior drag. Repeat under a blocked driver queue,
a blocked seat queue and a driver restart.

### Task 7. Measure the path and implement basic damage

**Files:** `windowd/src/{render,damage}.rs`, seat-copy tests in `dispd`,
`xtask/src/desktop.rs` and the fixture measurement path. Keep a complete
software redraw as a correctness oracle and fallback.

- [x] Before optimising, measure full redraw at both resolutions. Use
  synthetic client-sized charged VMOs and a fixed opaque test rectangle
  until the real client arrives. Measure 480 × 300 and 800 × 600 reads,
  cursor-sized and full-seat copies, composition of one rectangle, submit
  to copy completion and input to visible-update proxy. Repeat with real
  window traffic in Tasks 10–12.
- [x] Use a monotonic guest clock for input receipt and matching final
  framebuffer copy. Return the copy timestamp in the seat outcome for a
  presented submission. Keep host HMP/screendump timing separate. Report
  the proxy accurately. It does not measure physical scanout latency.
- [x] Record build, host, QEMU settings, output, stride, workload, warm-up,
  sample count, median, p95, frame rate, bytes read/written and idle redraws.
  Measure sustained movement with a controlled stream independent of the
  paced functional HMP script. Count completed frames, not input messages.
  Use the same stream for full and incremental comparisons.
- [x] Evaluate initial engineering targets of zero continuous idle redraws,
  60 FPS cursor movement, 30 FPS dragging and under 50 ms ordinary response.
  Record feasible thresholds and deviations from these targets on the measured
  machine. No assumed QEMU throughput. A static desktop must stop repainting.

| Change | Minimum area to reconstruct from the scene |
|---|---|
| Pointer move | Old and new clipped cursor bounds, including the content underneath |
| Move or resize | Old and new complete outer rectangles plus affected cursor pixels |
| Close | Vacated outer bounds and any exposed desk or cursor |
| Content commit | Full content rectangle is sufficient for 9.2 |
| Focus or frame control | Affected decoration and cursor bounds |
| Seat entry, unknown history, damage overflow or interrupted partial copy | Full usable output |

- [x] Keep a bounded list of clipped rectangles. For distant cursor positions
  keep two small rectangles. Avoid a screen-sized bounding box for an ordinary
  pointer move. Reconstruct desk, frame, content and pointer in order.
  Copy only the affected rows and spans through both services.
- [x] Freeze the current seat image until acknowledgement. Accumulate dirty
  regions for the next image separately. Include the last presented position
  and all newly exposed pixels. After a skip or uncertain partial copy,
  invalidate history. Repaint on the next eligible epoch without a redraw loop.
- [x] Compare incremental and full results after every step of seeded moves,
  overlapping damage, button changes, clipping and rapid switches. Check actual
  copy byte counts. Demonstrate a cursor-only move leaves distant pixels
  untouched. Repeat comparisons with window movement and closing in Task 11.

**Milestone B.** Boot, move the pointer, type, switch away and return. Verify
the movement by eye and by pixel and copy counters. Record measurements before
building the window path. General occlusion, alpha and multi-window damage
remain in 9.3.

## 5. Milestone C — the first independent application

### Task 8. Model and render one decorated window

**Files:** `user-std/windowd/src/{state,render,damage,tests}.rs`. Exercise a
host model first. Keep synthetic content confined to the fixture.

- [ ] Separate pure scene transitions and emitted effects from channels.
  Track generation, owner stamp, client and surface connections, geometry,
  configure serials, active epoch, pointer, grab, buffer state and one pending
  seat submission. Namespace IDs by generation and connection.
- [ ] Use a deterministic test layout at both resolutions. Example fixture:
  outer origin (96,80), 4 px border, 24 px title area, initial 480 × 300
  content, 160 × 100 minimum and 800 × 600 maximum clamped to work area.
  Place the close target at the upper right and the resize grip at the lower
  right. Start the cursor on the title region outside the close target.
- [ ] Render an opaque desk, contrasting frame, title marker, close symbol,
  grip and cursor. Convert XRGB8888 B,G,R,X bytes to the supplied shifts.
  Clip all writes. Never draw below the usable area. Keep the retained image
  independent of writable client storage. Use Task 7 damage and compare
  against a complete redraw. Limit work to one outstanding seat submission.
- [ ] Check clipping at every output edge, empty states, close target and
  grip hit tests, decoration colour, content origin and pointer layering.
  Show a static synthetic rectangle in the interactive fixture. Make no
  claim of an independent client until Task 10.

**Exit.** Rendering and geometry are deterministic. The model accepts
a pixel source without knowing the application, IPC or test pattern.

### Task 9. Connect a bounded client and implement frame ownership

**Files:** proposed `windowd/src/{buffers,render}.rs` and host tests.
Use `sumi-blit` and `sumi-style` for existing operations and colours.

- [ ] Validate buffer format and dimensions before checked multiplication.
  Create only ordinary fixed-size objects via `vmo_create_charged`. Never
  import an arbitrary client pixel VMO. Require a writable quota handle and
  consume it on every outcome. Return a reduced writable handle and retain
  only the read access required for copying. Bound registered bytes even
  when a client supplies many different quotas.
- [ ] Model the lifecycle below with injected I/O failures. Limit to three
  registered buffers during resize, one accepted commit being processed
  and one outstanding seat copy. Retire a spare before replacing a pair.
  Avoid holding an unbounded list of missed frames.

| Transition | Required result |
|---|---|
| Free → submitted | Validate ID, owner, serial, size, damage and budget before acceptance. A refusal leaves the client's lease usable. |
| Submitted → copied | Read into owned candidate bytes. Publish only a complete successful image. Release exactly once when no reads remain. |
| Copied → shown | Match the current epoch and submission. Only an actual presentation earns FrameDone. |
| Superseded, hidden or copy failed | Retire outstanding reads, release if owed and send Discarded. Preserve the prior usable content on failure. |
| Unregister, destroy or disconnect | Reject unregister while busy. Close watches, handles and mappings and invalidate callbacks. A disconnected peer need not receive further events. |

- [ ] Test guard bytes, unusual shifts and pitch, malformed geometry, failed
  reads, client mutation after release, hidden commits, late acknowledgements
  and three-buffer resize exhaustion. Count every allocation and release.
  No redraw tick while static. On return to F6 request a fresh frame once.
- [ ] On the fixture control channel, authenticate the controller using
  the trusted opener stamp. Associate each fresh basic bootstrap with one
  reserved launch ID before passing it on. The child waits for the controller
  to authorise its actual spawned PID, app and UID for that ID. Match Hello
  against that tuple before allocating any surface. Expire unused reservations
  on timeout, child exit, controller loss or new generation. A different
  sender cannot claim a pending registration by sending Hello first.
- [ ] Bind CreateSurface and every surface request to the authenticated
  owner. Record (desktop generation, app ID, PID, UID, connection ID,
  surface ID). Use a nonduplicable endpoint and reject any new sender even
  within the same app job. Close both application endpoints when either
  goes away and complete cleanup exactly once. Queued packets may outlive
  their sender. Once death is recorded ignore them and close their handles.
  Never reuse a retired port key for a new owner.
- [ ] Ensure asynchronous configuration cannot race an unpublished surface.
  Send requests and events through one reader per endpoint, match replies
  by transaction and tolerate another endpoint becoming ready first.
  Dispatch bounded batches and return to seat control between strips.
- [ ] Peer closure, controller-observed owner exit or loss of the display
  invalidates the appropriate state. On `dispd` loss drop the registration and exit for a
  supervised restart with a fresh registration. An unresponsive `windowd`
  can never prevent the user from switching consoles. No production recovery
  depends on a test hook.
- [ ] Exercise the Task 2 invariants under injected I/O failures. Enforce
  admission before allocation. Reserve room for release and terminal events.
  If a raw receive buffer is too small, the kernel leaves the message queued.
  Handle that explicitly by bounded drain or disconnect. Never retry the same
  oversized message indefinitely. Do not consume a disallowed commit on BUSY.
- [ ] Reject identity mismatch after transfer even if the original process
  is still alive. Pair this with independent death observation in Task 10.
  Verify counters for the previous owner are back to baseline before reuse.

**Exit.** With a stub endpoint, verify refusal before acceptance, exactly-once
completion while connected, fresh replacement after disconnect and stable
resources under failed sends. Prove real child ownership in the next boot.

### Task 10. Run a real application with a narrowed view

**Files:** proposed `user-std/windowtest` controller and child,
`user-std/sumi-window` polling transport and the Desktop image list. Use
[CommandExt and ChildExt](../../../third_party/rust-std-sumi/files/std/src/os/sumi/process.rs)
and [logind's derived view](../../../user-std/logind/src/session.rs). The
[termtest example](../../../user-std/termtest/src/main.rs) illustrates child
management only. Copying its default namespace inheritance would leak control.

- [ ] Create a fresh bounded child job. Retain a controller-side handle for
  that job and the actual process handle. Derive a minimal loader-only view
  with `ns::derive` and a bounded quota. Explicitly supply `.handle("ns", …)`
  and `.session(None)` on every spawn. Use null standard streams, no terminal
  marks and a known working directory and environment. Fail closed if view
  construction fails. Never fall back to the controller's default root.
- [ ] Pin the complete startup inventory. Permit the narrowed `ns`, unused
  basic endpoint, private report/control-of-start channel, and required std
  bootstrap such as `ctl`. Document any target loader additions. No parent
  job handle, controller node, session, terminal, debug authority, raw device,
  private display or privileged management endpoint. Passing the spawn job
  to `CommandExt::job` does not give the app a named `job` handle.
- [ ] From the child test denial of fresh opens of `/test/window-control`,
  `/test/window`, `/admin/display/desktop`, `/svc/display` and raw devices.
  Inspect startup handles too. Confirm that the controller's authorised
  control channel still works. Never pass it through the report channel.
- [ ] Arm `SIG_EXITED` on the retained process handle and bind the actual
  full-width PID, app and UID to Task 9's reserved endpoint before allowing
  Hello. Use the sole process in the fresh child job and kernel job/process
  information. Reject ambiguous or vanished children. Check the target
  [process implementation](../../../third_party/rust-std-sumi/files/std/src/sys/pal/sumi/process.rs)
  before using `Child::id()`. Its u32 result alone cannot authenticate a u64
  PID. On exit send the exact generation and binding to `windowd`. On controller
  loss retire that fixture's bindings. Production owner tracking stays in 9.4.
- [ ] Implement the minimal polling and frame-lease path below now. In Task
  12 plug it into the shared dispatcher without building a second protocol.
- [ ] Implement connection negotiation, window creation, configure, focus,
  keyboard and pointer events, frame leases, close and disconnect. Start
  with a supplied endpoint. Expose no globally open desktop capability.
  Implement nonblocking poll and wait on the same state machine.
- [ ] Own a writable mapping for each free buffer. Give a drawing lease
  exclusive access only for its lifetime. Cancel on drop before submission.
  After sending a commit wait for refusal or release before granting access
  again. Take care of replies arriving after cancellation. A lost connection
  invalidates all leases before unmap. Never invalidate a live Rust borrow.
- [ ] Run the explicit-loop payload first. Paint four
  unequal coloured regions, a one-pixel contrasting content edge and a patch
  toggled by one physical A press. Put a second marker at the bottom right
  of the current content to prove resizing produced a fresh image. Ignore
  A releases and repeats for the toggle. Leave the image static otherwise.
- [ ] Test simultaneous controllers, an unauthorised first Hello, owner death
  before registration, a transferred surface used by a helper, owner exit
  while that helper holds the endpoint, a late death notice after replacement
  and messages queued before death. A controlled negative fixture can broker
  transfer between two children without giving either control privileges.

**Milestone C.** Boot the independent app. Observe distinct stamped service
and client identities. Type A, see exactly one patch toggle, close via a
fixture key and open a fresh child. Verify host pixels, the old process exit
and an empty desk between launches. Capture real read and copy measurements.

## 6. Milestone D — a functioning window system

### Task 11. Move, resize, focus and close

**Files:** `windowd/src/{state,render,damage}.rs`, input adapters and
`sumi-window` events. Promote the modelled controls into live interactions.

- [ ] Define hit-test order, half-open rectangles and pointer bounds. Sum
  relative deltas with wide checked arithmetic. Title drag keeps the original
  grab offset. Grip drag changes preferred size. Clamp the outer rectangle
  inside the usable screen. Press and release on the close target sends
  one close request. Decorator clicks never become content clicks.
- [ ] Route physical keys and client-relative pointer input only while mapped,
  focused and enabled. A client drag may leave the content area. Cancel all
  grabs on reset, focus loss or detach. Require a new press after cancellation.
  Consume the first release of a button held across a switch without acting.
- [ ] Issue an initial configure and coalesce resize proposals. Until a new
  serial is answered, clip or pad the previous content without stretching.
  Refuse an obsolete submission before acceptance. A superseded accepted
  submission must still finish its release and outcome path. No new buffer
  or serial is needed merely to move the window.
- [ ] Apply Task 7's old/new damage rules to movement, resize, content,
  focus and removal. During sustained input coalesce positions while retaining
  all exposed damage. Compare final pixels and touched area against a full
  render. Verify an idle pointer never causes another copy.
- [ ] Complete the interactive script in Task 12 with the polling client
  first. Keep window motion and frame controls responsive while waiting for
  new content. Repeat with the slow modes once those are available.

**Exit.** Table-driven traces cover all edges, one-pixel boundary crossings,
offscreen deltas, out-of-order replies, hot switches and a client which never
answers resize or close. The system can still move the last accepted image.

### Task 12. Prove both dispatch paths and a deliberately slow client

**Files:** `user-std/sumi-app`, `user-std/sumi-window`, `user-std/windowtest`,
their workspace membership and tests. Keep the dispatcher window-independent
through an event-source adapter. Extend the Task 3 boot runner.

**Minimum framework (R11).** Share Task 10's negotiation, leases and polling.
Implement only creation, launch/readiness, dispatch, frame events, worker
wakeups, close decisions and termination. Defer command routing, the notification
centre, documents, restoration, scripting, full permissions and session
coordination to their master-plan stages. No second dispatcher or nested loop.

- [ ] Implement launch context, the two launch hooks, readiness, window open,
  key focus, resize, redraw, close, last-window exit, quit and desktop loss.
  Support default actions and scoped allow/cancel/defer tokens. Deliver the
  same events to a delegate or an explicit loop, never to both for one event.
  A redraw callback cannot recursively invoke another callback.
- [ ] Deliver on the main UI thread. Post owned worker completions through a
  wakeable source. No worker touches UI state. Check completion while hidden,
  cancellation and destruction before delivery. Keep large pixel storage off
  the main stack. Verify target stack usage without moving callbacks to a worker.
- [ ] Trace both dispatch paths with synthetic service events. Compare
  required per-endpoint order and final resource counts, ignoring generated
  IDs. Check that close cancellation keeps the window, late deferred replies
  do nothing and generation loss does not synthesize normal last-window exit.
- [ ] Report compact ordered events with mode, generation alias, content
  size, commit, lease counts and close outcome. Never log routine user input,
  passwords or arbitrary buffers. Add a worker completion and a late cancelled
  result. Provide scripted client behaviours for slow, failed and normal exits.
- [ ] Use a separate fixture-control connection for synchronisation and fault
  injection. Restrict its node to the test controller and compile its handling
  only into the test variant. Associate owner-death reports with the controller's
  actual child handle and current registration. A stale report cannot remove
  a replacement window. Production owner tracking remains a 9.4 review item.
- [ ] Add `desktop-slow` using the same real client protocol. Hold the
  first commit for several seconds, periodically delay redraw and configure
  replies, then deliberately stop reading and resume. Distinguish slow work
  with a live event loop from a blocked event loop. Coordinate each case
  through an out-of-band fixture barrier and bounded controller deadline.
  Do not disable compositor protections or change release rules.
- [ ] Before first commit expect a responsive desk and no mapped placeholder.
  After mapping move the last good image while application work is slow.
  Resize twice, release the older reply first, and verify only current
  dimensions win. Keep a recoverable read pause below the disconnect limit.
  Check the resumed client gets fresh focus/input state and can draw and
  close normally. Test a permanently stalled reader separately in Task 13.

**Shared demonstration script**

**Files:** `xtask/src/main.rs`, proposed `xtask/src/desktop.rs` and
[QEMU runner](../../../xtask/src/qemu.rs). Proposed boot labels below are
future test identifiers, not current command options.

- [ ] Use `desktop-delegate` and `desktop-loop` with the same scripted input
  and geometry at 1920 × 1200. Repeat the smoke case at the firmware size
  (1280 × 800 at this baseline). Use `Await` for independent readiness,
  ordered `Expect` or `SeenAfter` after each stimulus and `Within` for progress.
  Never let an earlier copy or attach line satisfy a post-restart check.
- [ ] Use HMP key and relative mouse commands through the real keyboard
  and mouse drivers. Calibrate movement with an observed cursor milestone.
  Avoid assuming host points equal guest device deltas. Send movement in
  bounded steps and require progress before the next button action.
- [ ] Issue a monitor screendump in the running boot after the matching
  display completion. Follow the existing Doom PPM capture pattern. Keep
  one path per named frame, wait for a complete file and check dimensions,
  RGB order and bounded file length. Use a host-side pixel oracle independent
  of the guest renderer. Keep the status clock and cursor out of content
  probes. Fail on missing evidence even when all serial lines match.

| Step | Stimulus | Required evidence |
|---|---|---|
| 1 | Wait for F1, F6 registration and client readiness | F1 login remains visible. No shown client frame while hidden. |
| 2 | Ctrl+Alt+F6 | New foreground epoch and first real presentation of a configured frame. Initial configure may precede the switch. Check desk, all four content colours, border and row. |
| 3 | Press A, then release | Exactly one patch change, stable other samples, matching release and display outcome. |
| 4 | Drag the title and release | Content and frame translate by the measured delta. Old exposed pixels become desk. No content button event for the drag. |
| 5 | Drag the grip to enlarge, then shrink | New dimensions, current serial and fresh bottom-right marker. No stale strips or leaked buffers. |
| 6 | Hold a drag, switch to F1, release there, go to F12, then Super+F6 | Console and log are usable. The next pointer move cannot continue the old drag. One repaint resumes. |
| 7 | Close the window | Close request, decision, retirement, last-window policy and one orderly exit. Desk remains healthy. |
| 8 | Repeat with another child | New ownership, no stale callbacks or old pixels. Return to F1 and authenticate normally. |

- [ ] Compare both traces after normalising identifiers and times. Require
  the same observable focus, position, dimensions, image samples and lifecycle
  outcomes. Record typed results rather than matching a single success string.
- [ ] Store serial logs, PPMs, pixel mismatch coordinates, stage timings,
  memory high-water marks and final live counts in the per-boot directory.
  On timeout capture the last non-sensitive screen and pending step. Keep
  login credentials out of evidence. Collect first-copy and resize timings
  as baselines, without claiming a final frame-rate target.

**Exit.** Rust portions of L1, L5 and L11 have repeatable traces. Host
captures independently verify the complete interaction.

### Task 13. Failure, isolation and recovery matrix

Split the following into bounded boots with fresh configurations or disks as
needed. For every fault require a positive next action after the failure.
Allow only the specifically induced failure at the expected step.

| Boot | Inject | Pass condition |
|---|---|---|
| `desktop-access` | Ordinary Attach(6), wrong node, second private registration by the authorised holder, wrong sender, unsupported version and malformed lengths/handles | Denial or clean disconnect. Existing owner continues and can repaint. |
| `desktop-buffers` | Empty quota, oversized buffer, stale serial, busy unregister, bad damage, skipped hidden frame, rapid resize | No invalid copy, no wait for a nonexistent release, no double release and a later valid commit works. |
| `desktop-client-loss` | Kill the child at the accepted-commit barrier, then again with a seat copy outstanding. Forward an endpoint to a different process in a negative fixture. | Stale sender cannot act. No surviving window after confirmed death. Old completion cannot resurrect it. New child maps. |
| `desktop-seat-loss` | Stall the service, switch to F1 and F12, resume, then cause a controlled compositor exit on F6 | Switching succeeds during the stall. On exit a console takes front, registration returns with a fresh generation and a fresh client works. |
| `desktop-hang` | Permanently block the compositor dispatcher after a proved foreground frame. No self-recovery. | Switch to F1 and F12 while blocked. Terminate externally. Observe a new instance and client interaction. |
| `desktop-give-up` | Repeatedly fail startup inside the configured restart window. | Observe exact capped retries and final give-up. F6 stays unavailable. All text consoles and F12 work. |
| `desktop-input-loss` | Drop the last key-up and button-up separately upstream of `dispd`, at the seat and at the client. Repeat with driver reconnect. | Reset arrives with no further input. First later motion has no grab or held modifier. |
| `desktop-exhaustion` | Exhaust actual channel, handle, quota and transient copy allowances independently. | Observe bounded refusals and successful fresh work after releasing pressure. |
| `desktop-display-restart` | Crash `dispd` using the existing test-only Ctrl+Alt+F11 path | Kernel retakes the framebuffer, display is reclaimed, console screens reattach, stale desktop handles fail and a fresh F6 registration works. |
| `desktop-pressure` | Stall a reader until its queue fills, switch with held keys/buttons, then release and recover. Exercise the maximum budgeted window size while starting the five console sessions. | No stuck modifiers, leaked input or busy retry loop. Bounded queue and frame use. All five console sessions can start. |

**Recovery authority and evidence (R8–R10)**

- [ ] Keep deterministic barriers for “commit accepted, before read”,
  “seat copy outstanding” and “service stalled” in the isolated variant.
  A short stall may resume by timer. The permanent case cannot use a timer,
  another thread in `windowd` or an acknowledgement from the frozen dispatcher
  to release itself. A host timeout fails the test. A VM reboot is no proof.
- [ ] For the hang boot only, propose a one-use private bootstrap channel
  from the controller to a fixture build of [init](../../../user/init/src/main.rs).
  Limit the handler to the configured direct child `windowd` and a previously
  bound live PID. Use [the existing supervisor](../../../user/sumi-rt/src/supervise.rs)
  `Children::pid` and `Children::kill`. Reject stale or repeated requests,
  wrong senders and other children. Never expose a general kill endpoint or
  root job. Verify the extra path is absent from ordinary builds. An equally
  narrow external supervisor fixture is acceptable if the implementation
  review selects it. No kernel changes are assumed.
- [ ] Require host-observed console input and log-screen progress while frozen
  before permitting the external stop. Coordinate through a test-only signal
  independent of the hung service. Keep the parent on its normal port loop.
  On actual exit let the existing restart policy run. Match a replacement
  PID, fresh generation, successful paint and input. For client-only hangs
  keep the last frame movable and terminate via the controller's retained
  child handle without restarting the compositor.
- [ ] For the give-up boot configure a small explicit `max_restarts` and
  `window_s` long enough to contain startup and backoff. Use the existing
  [restart policy](../../../crates/sumi-supervise/src/lib.rs) with non-escalating
  `init`. Count initial attempt plus permitted restarts and check backoff.
  Require the give-up log, absence of another attempt beyond the next expected
  retry, inactive F6 status and usable F1–F5 and F12 afterwards. Repeat a
  normal boot without fault injection to rule out persistent damage.
- [ ] Saturate one existing bounded resource at a time in disposable jobs.
  Drive real maximum-size messages, transferred handles, rejected surface
  creates, repeated quotas, stalled reads, resize allocation failures and
  a fresh launch while previous resources drain. Demonstrate the intended
  refusal instead of accepting any crash or timeout. Observe the creator's
  charges, close every outstanding reference and remeasure. Verify separate
  recovery headroom and the ability to start each console at peak pressure.
- [ ] Add host coverage for a trusted prompt interrupting seat input and
  damage, including detach and zero-ticket cancellation. In QEMU exercise
  existing console admin and borrow regressions. Real graphical consent and
  hostile-client tests remain due in 9.5 and 9.9. Never grant the fixture
  arbitrary prompt authority to simulate success.
- [ ] For cleanup compare live allocations, mappings, watches, outstanding
  submissions and owned handles against the idle baseline after a bounded
  drain. Repeat open/resize/close to distinguish one-time cache growth from
  accumulating leaks. Record unavailable counters and add narrow fixture
  instrumentation where needed. Check the old job teardown as well as the new startup.
- [ ] Test the negative checker itself with an altered pixel, a stale log
  milestone and a missing outcome. Verify each mutation fails the right step.

**Exit.** Every injected fault has an observed recovery or deliberate refusal.
No new path depends on a working graphical client to regain the console.

### Task 14. Close the stage against recorded evidence

- [ ] Inspect the final graph of handles, nodes, jobs and restart paths.
  Compare effective views and grants against the baseline. Verify the normal
  image includes no new test binary or endpoint. Repeat normal login, screen
  borrowing, trusted admin, console-switch and log-screen checks.
- [ ] Run the complete checks in §8, then repeat the desktop boots serially
  and under the runner's ordinary concurrency. Record exact commands, test
  names, commit, image mode, boot durations, caps, copy timings, queue peaks
  and any manual checks. Investigate ordering-dependent failures.
- [ ] Review the visible result with the owner. Demonstrate title drag,
  corner resize, typing, switching, return and close in that order. Compare
  the test image to the intended interaction, without treating temporary
  chrome or the retained console row as final desktop artwork.
- [ ] Update `docs/invariants.md` only with implemented behaviour. Clearly
  distinguish a test-image proof from a shipped invariant. Link tests and
  record residual risks, particularly the test controller's scope and
  recovery after a transferred endpoint. Review the master plan's status
  against evidence before marking tasks complete.
- [ ] Hand 9.3 the reference renderer, deterministic traces, measured copy
  costs, worst-case transient memory and a list of any blockers. Keep the
  full-copy path as an oracle for later damage and occlusion work.

| Contract | Evidence due here | Still open afterwards |
|---|---|---|
| G2 · ownership | Stamped creator, incorrect sender, teardown and generation reuse | General owner-death and picking across applications |
| G6 · protected interaction | Seat input exclusion and trusted row during prompt transitions | Live graphical consent, capture and automation isolation |
| G7 · frames | Safe copies, release accounting, invalid commits and bounded failure | Multiple clients, occlusion, alpha and complete stress coverage |
| G8 · recovery | F6 drag cancellation, consoles, compositor and display restart | Multiple outputs, custom windows and authenticated sessions |
| G10 / L1 · interoperability | Golden wire fixtures, two Rust dispatch paths | C tables, TCC and cross-version binaries |
| L5 / L11 · dispatch and failure | Main-thread delivery, worker wakeup, peer loss and cleanup | Full observers, deferred close during reconnect and session teardown |

**Milestone D.** Boot and operate the finished one-window system in both
modes. Move the deliberately slow app while its last image remains visible.
Show recovery from an independently terminated compositor and the usable
console-only state after restart exhaustion. Attach A–D evidence to the review.

**Rollback.** Keep the prior normal, consoles and login configurations usable
throughout. If the desktop image fails, isolate its failed task and reproduce
on a fresh disposable disk. Revert the affected stage changes in dependency
order after preserving other work. Re-run the prior boot checks. Never repair
a desktop failure by broadening display authority, weakening the existing
assertions or changing a persistent Kura disk.

## 7. Review findings and required evidence

| Review | Tasks | Proof required before closing 9.2 |
|---|---|---|
| R1 · Child isolation | 3, 9–10 | Inventory and denied opens from inside the narrowed child |
| R2 · End-to-end reset | 6, 11, 13 | Last-event loss at each hop and no stuck drag or modifier |
| R3 · Three lifetimes | 2, 9, 13 | Release, outcome and seat retirement checked independently |
| R4 · Disconnect | 2, 4–5 | Dedicated revocable seat and forced retirement under load |
| R5 · Owner identity | 9–10, 13 | Real process exit, forwarding, stale notices and queued traffic |
| R6 · Basic damage | 7–8, 11 | Pixel equality with full redraw and bounded cursor work |
| R7 · Performance | 1, 7, 10–12 | Recorded before/after costs and measured targets |
| R8 · Recovery boundaries | 4–6, 12–13 | Separate app, compositor, display and device failures |
| R9 · Restart exhaustion | 3, 13 | Actual give-up without losing consoles |
| R10 · Resource exhaustion | 1, 9, 13 | Controlled refusal, recovery margin and stable repeated usage |
| R11 · Framework limits | 10, 12 | Same small dispatcher, no broad framework dependency |
| R12 · Slow app | 11–13 | Responsive retained content, delayed resize and successful resumption |

## 8. Verification commands for implementation

Run from the implementation worktree root. These commands are future checks.
New package selectors apply only after their corresponding tasks land.
Use the workspace's pinned toolchain and the repository's existing xtask
target builds.

```sh
# Task 1 and again after integration
cargo xtask doctor
cargo xtask test --boots

# Protocol, configuration and runner logic
cargo test -p sumi-proto -p sumi-config -p sumi-input -p sumi-supervise -p xtask

# Display and existing budget regressions
cargo test --manifest-path user-std/Cargo.toml -p dispd -p logind -p consoled

# New host-testable libraries after Task 12
cargo test --manifest-path user-std/Cargo.toml -p windowd -p sumi-window -p sumi-app --lib

# Integrated images, ordered reproduction and full regression suite
cargo xtask test --boots --jobs 1
cargo xtask test
```

**9.2 is complete when** the four hands-on milestones, independent
pixel assertions, both Rust traces, slow-client checks,
all failure recoveries, five-console startup checks and unchanged normal boot
are green on the recorded integration revision. Keep incomplete evidence
visible in the stage record. A screenshot alone cannot close this stage.
