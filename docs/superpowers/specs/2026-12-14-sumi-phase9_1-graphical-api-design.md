# Phase 9.1 — Sumi graphical API and application model

**14 December 2026 · Design only · Product decisions approved by the owner.**

This is the contract for the desktop on F6 and the programs that use it. It defines
what callers can depend on and what services must enforce. It does not claim that
these interfaces ship today. No implementation, release ABI or build plan is part
of this change.

**Reading rule.** Sections 1 and 2 record decisions. In the remaining sections,
“must” and “must never” state required behaviour. Names of new requests, service
boundaries other than `windowd` and existing services, numeric budgets, data
layouts and examples are engineering proposals for review before implementation.
“Later” reserves a direction without promising a feature in the first build.

**Numbering and precedence.** The owner now calls Kura phase 8, the desktop
phase 9 and its applications phase 10. Historical documents retain their numbers.
For the graphical API this document supersedes the sketch in
[desktop design §§9–10](2026-12-06-desktop-design.md#9-the-graphics-programming-interface),
the window system entry in [Names](../../names.md) and conflicting earlier
proposals. The [desktop design](2026-12-06-desktop-design.md) remains the visual
reference, with the [wishlist amendments](../../desktop-wishlist.md).
The [console design](2026-12-07-sumi-consoles-design.md),
[IPC design](2026-12-06-security-ipc-design.md),
[Kura design §11](2026-12-11-sumi-phase10-kurafs-design.md),
[filesystem hierarchy](../../hierarchy.md) and
[current invariants](../../invariants.md) supply the underlying contracts.

## 1. Decisions and scope

An ordinary application should take little code. A developer can also write a
fully skinned player, a desktop pet that walks on window edges, a tiler or a
replacement launcher without changing a system service.

| Decision | Contract |
|---|---|
| Naming | The compositor and window manager is **`windowd`** in process lists, logs, diagnostics and documentation. No windowing brand. The application format is **Sumi App Bundle**, extension **`.app`**. |
| A3 · Appearance | Sumi's own interfaces follow the ink theme. Other applications may draw every pixel, including transparent, shaped and frameless windows. The user always retains system controls. |
| B3 · Permissions | Basic access is automatic. Review essential extras together on first launch, optional extras on first use. Remember approvals and denials. Use explicit user actions for individual transfers. |
| C3 · Files | Installed apps start sandboxed. The user can grant a whole home or choose traditional user-level file access. Neither grants desktop privileges or administrative authority. |
| D · Shell | Bar, tray, launcher, switcher, wallpaper and tiling utilities use public APIs. Core window policy remains in `windowd` initially. |
| E · Consoles | An explicitly authorised console can target a graphical session. Matching user IDs alone confer no connection. |
| F2 · Scale | Logical coordinates, integer scale per output. Start at 1×. Preserve room for fractional scale later. |
| G3 · Languages | Rust and C are first-class clients for windowing, drawing and eventually the standard widgets. A standalone executable can open a window without installation. |
| H · Extensions | Support wallpapers, pets, clocks, widgets, docks, effects, custom players, launchers, automation, magnifiers and accessibility tools through grants. |

## 2. Additional decisions

1. Closing the last window normally exits the app. A background app remains
   visible in the tray or system background list.
2. Applications can expose typed actions to Fude and other authorised callers.
3. A system service owns notifications, progress, history and quiet mode.
4. Support a separate, configurable primary selection with middle-click paste.
5. Virtual desktops span monitors by default. Independent desktops per monitor
   can follow later.
6. Include accessibility semantics, keyboard operation and authorised UI
   automation from the start.
7. Provide shared application commands and an optional searchable palette.
8. Every desktop extension runs in its own process. Third-party plugins never
   load into `windowd`.
9. Target long-term compatibility from Sumi 1.0. Development interfaces may
   change before then.
10. Include localisation and regional formatting from the beginning. English
    may be the only initial translation.

## 3. Boundaries and trust

| Component | Owns |
|---|---|
| `dispd` | Physical framebuffer, input devices, console selection, trusted marks and administrator prompts. Routes F6 input and presents desktop damage. |
| `logind`, `accountd`, `privd` | Login and session lifetime, account verification and privileged operations respectively. Existing identity and one-action authorisation rules continue to apply. |
| `windowd` | Per-seat composition, window frames, stacking, focus, placement, desktops, input routing, connection grants and frame scheduling. |
| `appd` (proposed) | Launch jobs, instance discovery, bundle identity, policy records, restricted views and brokering service grants for the session. |
| Session services | Picker, clipboard, notifications, theme, accessible UI and actions. These are protocol boundaries. Process grouping can follow measurements. |
| Shell programs | Ordinary clients with explicit extra rights. Losing the bar leaves windows usable. |
| Client libraries | `sumi-window` handles protocol and events, `sumi-gfx` draws into pixels, `sumi-ui` provides standard controls. Only the protocol is required for a custom client. |

**Trusted path.** Before login only the trusted greeter can use the graphical
login path. `logind` controls authentication. `dispd` keeps the trusted indication,
exclusive input and final draw for protected prompts. Permission consent must
also use a trusted presentation path with verified requester identity. Suspend
ordinary grabs, shortcuts, capture, injection and observers during protected
interaction. Never include protected pixels, keystrokes or field contents in
client buffers, accessibility trees or recordings. On return discard held input
and resynchronise modifiers. A copied picture of a dialog cannot approve a grant.

**Seat lifetime.** F1–F5 and F12 remain available with the desktop disabled,
hung or absent. F6 registration is a distinct grant. A normal app cannot register
a screen. Leaving F6 suspends presentation and frame callbacks, cancels input
capture and keeps jobs alive. Returning requires a fresh input state and repaint.
On compositor failure `dispd` drops its surface and routes to a working console.
Invalidate the old desktop generation, including IDs, grabs, tokens and endpoints.
A replacement starts with a clean scene. Clients receive disconnection and may
recreate windows only through a newly authorised connection. Logout closes the
session's grants and data offers and ends its jobs. Nothing survives into another
login except intentionally persisted policy and app data.

## 4. Launch and identity

### 4.1 Sumi App Bundle

A bundle is a directory under `/applications` or `~/applications`. Files presents
one application with **Show Contents**. Fude can inspect the directory directly.
Copying a valid bundle into an applications directory makes it discoverable.
System-wide installation requires administrative approval. Removing a bundle removes
its launcher entry. User documents and private state are separate. No install
scripts, registry dependency or new distribution extension are required.

    Notes.app/
        app.toml
        icon.svg
        bin/notes
        lib/
        resources/languages/en.toml
        resources/images/
        help/

Illustrative manifest for a single-instance editor with an optional shortcut.

```toml
[application]
id = "org.sumi.notes"
name = "Notes"
version = "1.0"
executable = "bin/notes"
icon = "icon.svg"
category = "Office"

[lifecycle]
single_instance = true
background = false

[files]
accepts = ["text/plain", "text/markdown"]

[permissions.optional]
hotkey = "Create a note from another application"

[actions.new-document]
description = "Create a new document"
arguments = []
```

Essential extras use `[permissions.essential]`. Declarations request access.
Policy grants it. Unknown essential requirements produce an actionable launch
error. Optional unsupported features remain unavailable. Bound manifest and
resource parsing. Reject duplicate keys, escaping paths and executable or library
resolution outside the approved code set. Treat icons, names, descriptions and
translations as untrusted display data. Duplicate IDs from different origins
must remain distinguishable in the launcher and permission UI.

### 4.2 Three different identities

- **Installed identity** binds remembered policy to a verified system origin,
  verified publisher plus app ID, or a system-managed local installation record
  plus verified code contents. A path, icon, manifest ID or title alone never
  inherits grants. Signed distribution is a future option. Until verification
  exists, use the local rule for third-party bundles.
- **Running app** is the kernel-stamped app job (`Stamp.app`). The launcher
  creates a fresh app job with quotas and a restricted namespace. All children
  share its aggregate limits. Use session and app together for live policy.
- **Window owner** is the actual sending process (`Stamp.pid` and `uid`).
  Check stamps on every operation. A claimed app name or PID has no authority.

Bind verification to the executable and libraries actually loaded, including
code loaded after startup. A mutable replacement between review and execution
must trigger revalidation or refusal. Prefer immutable snapshots of the approved
code set. Until this can be enforced, do not persist sensitive grants for mutable
unverified code. Renames and moves preserve grants only with verified continuity.
A changed publisher or unverified replacement requires a fresh decision.

### 4.3 Launch routes

| Route | Result |
|---|---|
| Files, launcher, `open`, `app run` | Resolve the target in the chosen session. Start through the launcher or deliver an activation and selected handles to the registered instance. |
| Direct `./hello` from Suzuri | Inherit the shell's ordinary file view and a basic graphical connection. Keep its app-job accounting. No bundle, installation or development mode required. |
| F1–F5 user targeting F6 | A session broker verifies both sessions and explicit user authorisation. Issue a revocable launch connection to that desktop only. Refuse an absent, locked or unauthorised target. |
| Development session | Approve a bounded set of extras for a visible development session. Rebuilds can reuse these until the session ends. No implicit capture, injection or persistent bundle grants. |

A narrowed shell launch must stay narrowed. Sandboxed code cannot regain home
access by starting a shell, invoking a helper, naming a privileged program or
sending an action. Pass explicit handles and a restricted environment. Enforce
per-user launch limits even across jobs. A program running within a shell job
still has its own stamped PID. Ending its window owner must never accidentally
terminate the whole terminal session.

## 5. Permissions without repeated prompts

### 5.1 Decision procedure

1. Check the live session, authenticated app, operation, scope and existing
   authority. Deny operations outside the caller's ceiling. Never prompt for an
   invalid request, an undeclared extra or a background retry.
2. Satisfy ordinary behaviour and scoped user intent directly. A file selection,
   drop or paste authorises that transfer only. A program cannot mint intent.
3. At first interactive launch review outstanding essential extras together.
   At first user-initiated use of an optional feature review its missing extras.
   Show system-written descriptions of actual access separately from the
   developer's explanation. Display identity and scope. Offer allow once,
   remember and deny. Coalesce concurrent requests for the same decision.
4. A denied essential permission prevents the dependent launch with a clear
   reason. Optional denial leaves the rest usable. Remembered denials return
   silently until changed in Settings. A cancelled review grants nothing.
   Rate-limit requests across features and launches.
5. On a verified update retain unchanged choices, drop removed rights, and
   review only new or widened rights at the applicable point. Changing the
   explanation or repeatedly renaming a feature cannot reset a denial.
6. Store policy per user in service-controlled storage outside the bundle and
   ordinary writable home. If policy cannot be verified, withhold extras.
   A failed durable write must never be shown as a remembered choice.

Settings and Files → Properties show effective grants, scopes, denials, startup
and a reset action. Revocation invalidates derived connections, pending requests,
subscriptions, overlays and tokens immediately at the enforcing service.
Already transferred raw handles can outlive that service decision. Use mediated
connections where live revocation is required. Otherwise explain that closing
the app and all holders is required, and offer to restart it. Never promise to
recover copied bytes.

### 5.2 Authority matrix

Rights are independent and scoped to the logged-in session. A client gets a
specific connection with server-held rights. A derived connection can only
narrow scope and expires with its parent. Protect the issuer endpoint. An open
by pathname alone grants no authority.

| Operation | Default or required authority |
|---|---|
| Own windows, dialogs, popups, themes, fonts, attention, own resources and private state | Basic graphical launch |
| Tray icon, ordinary notifications | Basic, subject to visibility, rate and quiet-mode preferences |
| Paste, open, save, drop | A trusted, single-purpose user gesture or picker result |
| Draw behind windows or above them | Separate `DESKTOP` and `OVERLAY` grants. Pointer interaction requires an additional bounded input region and grant. |
| Observe other windows | `GEOMETRY` gives rectangles, stacking and visibility. `IDENTITY` adds app identity and icon. `TITLES` adds titles. Owner PID/UID requires explicit inspection scope. |
| Activate, move, resize, minimise, restore, politely close or switch desktops | `MANAGE` scoped to intended operations. No pixel or process termination authority. |
| Reserve a screen edge | `PANEL`, limited to an approved output, edge and extent |
| Global shortcut | `HOTKEY` for a specific available chord. Delivers only the action. System reservations win. |
| Capture pixels, read accessibility data, invoke UI actions, inject input, read clipboard history | Separate sensitive grants with explicit scope. None implies another. |
| Admin operation | Existing `privd` policy and trusted single-action approval. No desktop grant substitutes. |

Offer user-driven screenshots without granting continuing capture. Show a
system-controlled active indicator and stop action for ongoing capture, remote
control or comparable monitoring. A replacement bar cannot hide it. Administrative
approval is unnecessary for ordinary personal desktop preferences.

### 5.3 Files and namespace construction

| Mode | Effective file authority |
|---|---|
| Sandboxed bundle (default) | Read-only approved code and resources, required runtime files, private writable state, isolated scratch and selected handles |
| Selected documents or directories | Explicit read or read-write access to the chosen objects. Directory access includes the selected subtree within the granted rights. |
| Whole home | Explicit access to the user's home, subject to ordinary file permissions |
| Traditional | The user's normal filesystem view and file permissions. No identity, service, device or desktop elevation. |

Enforce sandboxing through the namespace and startup handles. Exclude ambient
home, other private state, shared writable search paths, raw devices, privileged
nodes and inherited broad directory handles. Check all channels including
standard streams and actions. A bundle directory in a writable home is editable
by programs with that access. Revalidate it at launch.

The trusted picker runs outside the client. Open under the user's authority
and return only the selected connection and display metadata. Confirm replacement
before overwrite. A Save As operation that needs atomic replacement can use a
brokered write-and-commit transaction restricted to that destination. Never
grant the parent directory merely to save one file. Cancel leaves it untouched.
Persist a selection only by explicit choice and verified object continuity.
Recheck access after restart. A replacement at the same path cannot silently
inherit the grant. If durable identity is unavailable, keep access session-only.

**Integration gate.** Kura's transferable open connections support a handoff.
They do not alone guarantee subtree confinement, revocation or least-privilege
directory mutations. Verify these against the serving protocol before advertising
a sandbox. Broker or withhold any grant the underlying view cannot enforce.
Full-home and traditional programs can alter a user's startup files and code.
Explain that consequence when broad access is approved.

## 6. Window protocol

### 6.1 Transport and negotiation

Use [`sumi-proto` framing](../../../crates/sumi-proto/src/header.rs) and
[the kernel ABI](../../../crates/sumi-abi/src/lib.rs). The existing 16-byte
little-endian header carries transaction ID, ordinal, status and flags. Match
nonzero request IDs with replies. Events use zero. Respect reserved fields,
the 65,536-byte message limit, 16 handles per ordinary message and 64 queued
messages per channel at this baseline. Carry pixels and large payloads in
memory objects or bounded streams.

The launcher supplies an authenticated bootstrap channel. The first request
is `Hello(major, minor, desired_features)`. Select a mutually understood minor
within a common major, returning features, effective rights, limits and a
desktop generation. Refuse incompatible majors before allocating surfaces.
Supported and authorised are separate queries. Negotiate optional events before
sending them. Do not overload reserved header flags.

Proposed messages below define semantics. Fix ordinals, field widths and
codec fixtures together during protocol review. Use fixed-width wire fields,
bounded length-prefixed UTF-8, explicit enums and exact handle counts. Reject
trailing bytes, overflow, unknown mandatory values and invalid object types.
Return the existing protocol status where possible. Close unexpected handles
even on error. A rejected request leaves prior visible state intact.

| Endpoint | Requests | Events or results |
|---|---|---|
| Session | `Hello`, `CreateSurface`, `Derive`, `Outputs`, `Subscribe` | Negotiation, surface endpoint, restricted endpoint, snapshots and ordered changes |
| Surface | `SetTitle`, `SetIcon`, `SetLimits`, `RequestState`, `SetInputRegion`, `SetCursor`, `Destroy` | `Configure`, `Focus`, `CloseRequested`, `Dismissed`, input, `Ping` |
| Presentation | `RegisterBuffer`, `Commit`, `RequestFrame`, `Unregister`, `Pong` on the surface | `Released`, `FrameDone`, `Discarded` and errors |
| Observation | `Windows`, `WindowAt`, `PickWindow`, `Subscribe` | Rights-filtered snapshots, additions, removals, changes, cancellation or resync |
| Management | `Activate`, `SetRect`, `SetState`, `MoveToDesktop`, `SwitchDesktop`, `RequestClose` | Accepted or refused, authoritative state through events |

### 6.2 Ownership, ordering and load

Give each surface a dedicated endpoint and a session-unique ID never reused
within its generation. Bind it to the creating stamp. Use a non-duplicable
client endpoint. Moving a handle alone cannot transfer ownership or privileges.
For an explicit handoff, quiesce the old endpoint, authenticate the accepting
process in the same authorised app, then atomically replace the endpoint and
publish the new owner. Until that transaction exists, reject cross-process
surface use. Clean up on peer closure and app teardown. An abandoned or
forwarded endpoint must never leave a false live owner indefinitely. Verify
owner-death notification or use a bounded lease backed by a process check.

Order events per endpoint. Use serials for cross-stream dependencies. A
subscription returns a snapshot at a revision followed by later changes.
On overflow signal resync and require a fresh filtered snapshot. Never expose
hidden fields through deltas, picking, action results or stable cross-session IDs.

Never wait synchronously for a client in the compositor loop. Bound outstanding
transactions and queued bytes per app. Coalesce motion, damage and obsolete
resize proposals. Preserve key/button transitions, releases and lifecycle events.
Disconnect an irrecoverably stalled peer instead of silently dropping a release
or leaving a stuck key. An app with many connections gets one aggregate budget.

### 6.3 Surface roles

| Role | Placement and input |
|---|---|
| Window | Floating, normally framed, listed on its desktop. May be frameless, transparent or shaped. Fullscreen is a state. |
| Dialog | Parent-relative, optional modality limited to that app's parent subtree |
| Helper | Above parent, no separate bar entry |
| Popup | Anchored, clamped to work area, dismissed on outside interaction or parent loss |
| Tooltip | Anchored, never focused, input passes through |
| Desktop | Behind ordinary windows, pointer only within an approved region |
| Overlay | Above ordinary content, click-through by default, no keyboard focus |
| Panel | Reserves an approved edge and changes the work area. No focus on hover. |
| Tray item | Icon, tooltip and activation/menu events hosted through the public tray interface |

Validate parent ownership, role and acyclic ancestry. Dismiss children on
parent destruction. Hit-test explicit clipped input regions independently of
pixel alpha. An invisible region cannot capture input outside the authorised
surface. The system can move, resize, expose controls for and close any window,
including frameless ones. Reserve Super+left drag and Super+right drag as
proposed move and resize gestures. Provide a keyboard-accessible window menu.

### 6.4 Geometry and focus

Expose output ID, logical bounds, physical size, scale and work area. Support
signed origins, hotplug events, a primary output and per-output fullscreen.
Four virtual desktops by default, configurable. A normal window belongs to
one desktop. The bar lists that desktop. The switcher can cross desktops.
Use one effective integer scale per window, proposed from the largest visible
intersection with stable tie-breaking. Reconfigure on scale change and move
stranded windows back into reach when an output disappears.

The client requests size constraints, state and attention. `windowd` decides
placement and focus. States include normal, maximised, snapped left or right,
fullscreen and minimised. Send `Configure(serial, logical_size, scale, state,
active)`. The first valid commit maps the window. During resize keep the last
accepted content clipped or padded until a matching commit arrives. Discard
superseded serials without changing current geometry or losing buffer ownership.

A real interaction can issue a short-lived, single-use activation token bound
to session, origin and intended operation. This supports opening another app
from a click. Background callers request attention. Management grants allow
explicit shell actions. Synthetic events cannot create trusted user intent.

## 7. Drawing and presentation

### 7.1 Buffers and ownership

The application draws pixels in shared memory. The compositor knows nothing
about the widgets or drawing commands that produced them. Use software composition
first. Keep presentation independent of any future rendering backend.

**Proposed registration.** For v1 `RegisterBuffer(size_px, format, quota)`
asks `windowd` to create a fixed-size ordinary memory object using
`vmo_create_charged` against an app-supplied quota, much like the console
borrow path. Return an ID, byte stride and a writable client mapping handle.
The compositor keeps a read-only mapping and drops excess rights. This gives
the service known backing size and provenance without trusting metadata on
arbitrary imported objects. Do not accept device memory, executable buffers
or shared fill-on-touch objects. Revisit imports only with a checked kernel
contract. No per-frame IPC copy of the app's pixels is required.

- Start with opaque XRGB8888 and premultiplied ARGB8888. Define the little-endian
  bytes as B, G, R, X or A. Ignore X. Validate dimensions, stride, alignment,
  multiplication, mapped extent, scale and clipped damage before reading.
- Snapshot all control metadata into service memory. Treat pixel bytes as
  concurrently mutable even after commit. Use a reviewed shared-memory read
  primitive that tolerates concurrent writes. Never construct ordinary Rust
  references that assume immutable foreign storage. Tearing inside a misbehaving
  client's surface must never affect memory safety or another client's data.
- The library normally owns two buffers. Each is free, being drawn, submitted,
  or current. A failed submission before acceptance leaves it writable. After
  acceptance the client waits for exactly one `Released` before reusing it.
  A connection loss invalidates all IDs and ends the wait.
- `Commit(buffer, configure_serial, commit_id, damage_px)` submits a complete
  image. Damage is an optimisation relative to the last accepted image. Keep
  unchanged regions valid when alternating buffers. On a dropped update combine
  pending damage or redraw fully. First frame, resize and unknown history require
  full damage. Moving or removing a surface damages old and new exposed regions.
- A superseded accepted frame gets `Discarded` and a release when safe.
  `FrameDone(commit_id, monotonic_time)` paces requested animation after a
  presented frame. It never grants buffer reuse. Retain the current image until
  replaced or retired. Hidden clients still receive releases for retired images.
  On becoming visible send a redraw opportunity even if no callback was pending.
- Unregister only free buffers. On destroy stop new presentation, retire pending
  reads, unmap and close all service references. An exit during a composite
  cannot invalidate a live read. Keep application timers independent of visibility.

### 7.2 Resource envelope and failure

At 1920 × 1200, a packed 32-bit image costs 9,216,000 bytes (8.79 MiB).
Two cost 17.58 MiB before page rounding. Ten double-buffered 800 × 600 windows
cost another 36.62 MiB. Include the display path, old buffers during resize,
glyph caches, page tables, endpoints and compositor scratch in measurements
on the 512 MiB QEMU target.

Provisional limits for measurement, enforceable before allocating resources:

| Scope | Starting limit | At the limit |
|---|---|---|
| Surface | Three registered buffers, one pending commit, 64 damage rectangles | Retire before reuse, coalesce pending work, fall back to full damage |
| Running app | 32 live surfaces, 48 MiB registered pixels, 64 outstanding requests | Return a resource error, preserve existing windows |
| Session | 128 surfaces, 128 MiB registered pixels across apps | Refuse growth, retain room for the trusted display and recovery |
| Service | Separate bounded mapping, handle, queue, subscription and cache budgets | Evict disposable caches, disconnect stalled peers, keep serving others |

These caps are ceilings, never reservations or promises of availability. Allow
a resize to retire unused old buffers before allocating a new pair. Admission
must include actual job headroom and transient overlap. Measure with Kura running
before fixing defaults. An idle desktop with no scheduled changes should sleep.
Skip fully occluded work, cache static frames and glyphs, damage both cursor
rectangles and avoid full-screen redraws for local changes.

## 8. Input, text and shell integration

- Deliver physical HID key transitions and repeats with modifiers separately
  from committed UTF-8 text. Support composition updates, commit and cancellation.
  Only the focused surface receives keyboard input. Clear composition and
  pressed state on focus loss. A text field must never insert the same key twice.
- Pointer enter, leave, motion, buttons and smooth or discrete scrolling use
  surface-local logical coordinates. A press implicitly captures its drag until
  release or cancellation. Explicit relative motion and confinement require
  focus, a user escape and immediate release on focus change or seat switch.
- `dispd` consumes seat-switch and recovery keys first. The desktop handles
  reserved shortcuts next. Applications receive remaining shortcuts. Preserve
  Super for desktop and app commands, Ctrl for terminal programs. Follow
  [desktop §8.8](2026-12-06-desktop-design.md#88-keys-super-is-sumis-main-key-decided)
  for configurable defaults, including Super+Space and Super+Tab.
- Suzuri reuses [`sumi-term`](../../../user-std/sumi-term/src/lib.rs). A foreground
  program borrowing the terminal draws inside that same window. Resize with
  whole-pixel scaling where possible, centre unused space, and provide a
  system escape back to text if the borrower hangs. Borrowing grants neither
  a desktop surface nor the physical screen.
- The bar, tray, launcher, switcher and replacement components must exercise
  the published APIs. Host loss releases reserved edges, shortcuts and grabs.
  A replacement tray can rediscover live items. A lost extension must never
  prevent seat recovery.

## 9. Session protocols

### 9.1 Instances, actions and exit

A launch carries a typed activation (new window, open documents, named action)
with optional selected handles and an activation token. Serialise competing
single-instance starts per verified identity and session. Deliver to a ready
instance or start one. Bound registration waits, detect stale instances and
report indeterminate completion instead of replaying a mutating action.

An action descriptor contains a stable name, localised label, typed arguments,
result schema and caller policy. The receiver registers its supported subset.
The broker checks the caller and the receiver validates arguments and authority.
Pass file handles for documents. Never splice action data into shell commands.
A public action is an explicit export. Publishing a command in a menu does
not export it. Restrict discovery as well as invocation.

Illustrative Fude operations:

    app list --running
    app activate Notes
    app send Player pause
    app send Notes new-document
    open ~/Documents/report.txt

Resolve ambiguity before dispatch. Return machine-readable success, denial,
unsupported, cancelled, busy, timeout or disconnected results with request IDs.
No caller gains the target's filesystem access by passing an arbitrary path.

Send `CloseRequested` for a polite close. Allow save, discard or cancel.
When the final window closes the client normally exits. Only an approved,
discoverable background app remains. Startup at login is a separate choice.
On logout ask apps to save, report blockers and let the user cancel or confirm
termination. Forced session teardown cancels requests and releases grants.

After input, probe the UI event loop with a nonce. Three seconds without a
matching reply is a proposed threshold for “Not responding”. Keep moving and
closing controls available even for frameless windows. **End program** routes
through an authorised process or job controller that checks live identity and
scope again. `MANAGE` alone can only request a polite close.

### 9.2 Clipboard, selection and drag and drop

Use session-local typed offers. Advertise formats and supply a chosen format
lazily via bounded data, a memory object, a stream or selected file handles.
Plain UTF-8, images, rich text, file lists and application-specific types share
the negotiation. Changing owners invalidates old requests. A dead producer,
cancelled drop or oversized reply must terminate cleanly.

A focused paste gesture authorises one transfer to its destination. Copy,
cut and paste use Super+C/X/V. When enabled, text selection updates a separate
primary offer and middle-click requests it. Passwords never populate primary
selection. Clipboard history and monitoring require separate permission.
Drag enters, moves, negotiates copy or move, then drops or cancels. Hover
only advertises types. Transfer access on accepted drop. A move requires
destination success before source removal. Logout clears session offers.

### 9.3 Notifications and themes

Applications post, replace or withdraw their own notifications by scoped ID.
Support expiry, persistence, progress, history, quiet mode, per-app controls
and action buttons. The service supplies verified attribution, enforces quotas
and suppresses inappropriate details on protected screens. Dispatch clicks
through the action broker. A stale action cannot activate a different app.

Expose a read-only versioned theme snapshot with role colours, metrics, fonts
and cursors. Broadcast changes and invalidate dependent layouts and caches.
The toolkit uses [Sumi's style](2026-12-06-desktop-design.md#5-the-style-system)
by default. Built-in components follow it consistently. Custom pixels remain
under application control. Load user preferences after login from Kura and
fall back to system defaults when unavailable.

### 9.4 Accessibility and automation

Every standard widget supplies a stable node ID, role, label, value, bounds,
focus, state, children and supported actions. Publish a bounded snapshot and
revisioned changes. Custom widgets can supply equivalent semantics. Redact
secret values and exclude trusted surfaces. Separate inspection, semantic
action and raw injection permissions. Record synthetic origin throughout
dispatch. A test driver can find a button by role and label and invoke it
without permission to watch the physical keyboard.

## 10. Public developer interfaces

| Rust | Proposed C library | Responsibility |
|---|---|---|
| `sumi-window` | `libwindow.so` | Connection, event queue, surfaces, frame leases, session features |
| `sumi-gfx` | `libsumigfx.so` | Optional software drawing into a supplied or offscreen buffer |
| `sumi-ui` | `libsumiui.so` | Retained tree, layout, standard and custom controls, commands and semantics |

One native event loop can own many windows and process worker results, timers
and IPC. Support polling as well as a library-run loop. Keep UI objects on
their owning thread. Never require reentrant dispatch to receive a reply.
A busy worker must not block presentation. The UI loop answers liveness probes.

| Operation | Rust API sketch | C API sketch |
|---|---|---|
| Connect and negotiate | `Connection::open()` | `sumi_connect` |
| Build a window | `app.window().title(...).build()` | `sumi_window_create` |
| Receive an event | `app.next_event()` | `sumi_next_event` |
| Acquire writable frame | `window.frame()` | `sumi_frame_begin` |
| Submit or abandon | `frame.present(damage)` or drop | `sumi_frame_present` or `sumi_frame_cancel` |
| Request animation | `window.request_frame()` | `sumi_window_request_frame` |
| Release resources | scoped ownership and drop | explicit destroy and disconnect |

Rust exposes typed events and results. A writable frame borrows pixels only
until submission or cancellation. C uses opaque handles, fixed-width values,
length-delimited strings, caller-visible status codes and documented ownership
for every pointer and handle. The pixel pointer expires at present or cancel.
An error must specify whether a handle was consumed. No Rust layout, unwind
or allocator ownership crosses the C boundary. Keep shared-library ABI versions
separate from wire versions and bundle schema versions. From 1.0 retain older
entry points and negotiate compatible protocol versions wherever possible.

The drawing library supports clipping, primitives, images, alpha blending,
text measurement and rendering. Leave paths, transforms and hardware backends
independent of the wire format. The toolkit provides declarative construction
over retained rows, columns, grids and splitters with minimum sizes, automatic
layout, focus traversal and incremental repaint. Start with labels, buttons,
text fields, lists, menus and dialogs. Extend to trees, tables, tabs, progress,
scrolling and custom canvases. Use the same command object for menus, toolbar
buttons, shortcuts and the optional palette. Share enabled state and bindings.

Use translation keys, language fallback and regional number, time and date
formatting from the beginning. Keep action IDs and protocol values independent
of display language. Measure translated labels, allow direction-aware layout,
font fallback and input composition. Avoid assuming ASCII or one byte per
character. Sumi's own applications must be keyboard operable throughout.

## 11. Acceptance criteria for later builds

These are future checks. The design review alone passes none of them.

| Invariant | Demonstration |
|---|---|
| G1 · Public shell | Build a bar, switcher, launcher and alternative tiler using only documented requests. Kill each and verify focus, work area and console recovery. |
| G2 · Ownership | Forge an app ID, forward a surface endpoint, kill a client mid-frame and reuse a stale desktop ID. Verify attribution, cleanup and refusal. Pick a window and resolve its actual process. |
| G3 · Least authority | A geometry-only pet follows edges without learning titles, PIDs or pixels. Revoke its overlay while running. Check that the drawing and subscription rights change independently. |
| G4 · Quiet consent | Calculator opens without prompts. Snow gets one combined review. Denial, relaunch, update with one extra, publisher replacement and policy-storage failure follow §5. |
| G5 · File isolation | Open one document in a sandbox, refuse a sibling, test save cancellation, directory escape, raw device access and a replaced remembered file. Exercise whole-home and traditional modes separately. |
| G6 · Protected interaction | Try overlays, clipboard access, capture, automation and shortcut grabs while login or administrator consent is active. Verify exclusive input and no exposed data. |
| G7 · Frame safety | Test malformed sizes, concurrent pixel writes, exhausted quota, resize storms, stale commits, occlusion and queue saturation. Check release accounting, progress of other apps and return to baseline. |
| G8 · Input and recovery | Switch seats during a drag, unplug an output, change scale, hang a frameless client and crash the compositor. Recover via keyboard with consoles intact. |
| G9 · Session boundaries | Deny unlinked console launches, authorise one target, lock it, log out and log in again. Reject old tokens, actions, selections, instances and handles. |
| G10 · Interoperation | Build equivalent Rust and C clients, including a standalone TCC program launched in Suzuri. Test old minor versions, unsupported features and orderly disconnection. |
| G11 · Application behaviour | Race two opens, pass a document, cancel logout with unsaved edits, invoke a typed Fude action, stop a background app and reject an unauthorised action. |
| G12 · Usability | Verify keyboard-only workflows, translated and right-to-left layouts, accessible controls, redaction, primary selection independence, cancelled drops and quiet notifications. |

Use host tests for codecs, state transitions, budgets and grant rules. Use
QEMU integration tests for real handles, service loss, input and rendering.
Compare deterministic captures against approved desktop mockups. Measure idle
wakeups, frame times, input latency, peak memory and recovery under load.
Record the machine, output size and running services alongside results.

## 12. Handoff to implementation planning

The first end-to-end milestone is a separate process drawing one movable
window on F6, receiving input, resizing, exiting and returning to a usable
console. Preserve the full contract above as the target for the shell and
applications. Advertise only implemented features. Multi-output hardware,
independent monitor desktops, fractional scale, advanced effects, signed
distribution and the complete C widget surface need not precede that milestone.

Before freezing the first protocol, resolve these engineering dependencies
against the branch that will build it:

- Prove the trusted F6 handoff, consent path and seat-loss behaviour in `dispd`.
- Verify app-job creation, narrowed namespace construction, code identity,
  owner-death detection and the controller used for **End program**.
- Check scoped picker and Save As semantics against Kura, including service
  restart, durable identity and limits on directory delegation.
- Pin message ordinals, field sizes, handle rights, cancellation and ownership
  on failure. Review the shared-pixel read primitive and measure the limits in §7.
- Record each implemented invariant and its checks in the project's invariant
  ledger as the relevant stage ships. Keep proposals out of the shipped ledger.
