# Phase 9.4 — Window policy implementation plan

[Master](2026-12-14-sumi-phase9-desktop-master.md) · [Design](../specs/2026-12-14-sumi-phase9_4-window-policy-design.md) · Base `9b740677`

## Review against the integration tree

* The scene currently uses the last visible layer for input and draws only
  positive pixel coordinates. Separate logical output policy from the seat
  renderer. Keep hidden storage out of painted snapshots. Avoid holes in
  the packed layer array. Preserve in-flight acknowledgement metadata.
* The wire, transport, allocator, policy, validator and admission tests
  all assume a single 800 × 600 content limit. Relaxing just the renderer
  would make an accepted resize impossible to fulfil. Negotiate sizes
  together and bound them by real work areas. For 1920 × 1200 allow
  2,250 pages per image. Charge three registered images plus client state,
  two private images per surface and the 2,194-page seat separately. Test
  insufficient funds without evicting an existing mapping.
* A controller slot identifies a launch and one surface today. Introduce
  separate surface IDs and aggregate charges before admitting families.
  The controller remains a test-image issuer. A request on a client
  endpoint cannot mint rights. Keep supervisor watches and stamped ownership.
* The 9.2 dispatcher represents one window. Test the multi-window sequence
  before changing callbacks. F6 loss, hidden coverage, deactivation and
  application exit must remain distinct. Do not start a recursive event loop.
* Main still points at the stage 3 Kura integration. Recheck before 9.5.
  The in-progress stage 4 branch changes image assembly, service configuration,
  executable paths and device views. No policy test should depend on those
  unreleased filesystem paths. Check the shipped paths again before merging
  that work.

## A. Placement, desktop switching and window states

1. [x] Add host tests in windowd for signed output geometry, stable scale
   ties, hot removal, panel bounds, odd splits, restoration and overflow.
   Implement shared layout policy, rejecting invalid topology atomically.
2. [x] Add old/new peer and oversized registration cases to sumi-proto,
   sumi-window and windowd. Extend configure, transport and buffer checks.
   Recalculate budget.rs, desktop-window.conf, controller and pinned config
   tests. Keep the 9.3 limits for peers without negotiated support.
3. [x] Extend Desk, Stack, interaction and client sync with four workspaces,
   focus history, minimise/restore, snap, maximise, fullscreen and system
   drag. Repaint old and new bounds. Preserve the reference renderer.
4. [x] Exercise shortcuts via xtask/src/desktop, verify captures and configure
   serials at both sizes, then repeat all console starts. Commit A.

## B. Families, recovery and dispatch

1. [x] Exercise invalid parent, cyclic ancestry, wrong stamp, exhausted
   aggregate and lost client in tests. Bind each child to the same launch
   through a distinct endpoint and a bounded reservation.
2. [x] Implement the application roles, decoration policy,
   clipped regions, outside dismissal and keyboard menu. Test with actual
   frameless and unresponsive clients. Recover the surface independently.
3. [x] Extend sumi-app and the windowtest paths for focus within one app,
   separate first responder, visibility and ordered close decisions. Test
   L3, L6, L8 and L11, including stale tokens and parent death. Commit B.

## Application fullscreen amendment

The desktop and graphical designs describe an app request. A implemented
placement by keyboard only. The owner explicitly confirmed the app path
for games. Add this work on the same branch, with a separate verified commit.

1. Test authority, startup, identical requests, stale commits and returning
   to normal, maximised and snapped windows. Check an older peer.
2. Extend sumi-proto and sumi-window with a negotiated request on the
   owning surface. Have windowd apply the existing placement policy and
   resize coalescer. Keep every accepted seat submission frozen.
3. Route effective transitions through sumi-app in both styles. Drive the
   example app's own command through QEMU. Verify key release, buffer size,
   previous state and user override. Include fullscreen in the C binding
   review in 9.9. Recheck trusted interruption and all pixels at 9.8.
4. Roll back by disabling the negotiated request. Keep the system gesture
   and console recovery independent of application participation.

## C. Input, text and trusted gestures

1. [x] Test reserved chord precedence, physical repeats, drag cancellation,
   confinement escape, scroll, composition and focus loss at each event.
   Audit dispd and sumi-input for lost transitions. Preserve console controls.
2. [x] Add negotiated text and pointer events and session-bound activation.
   Test wrong origin, scope, synthetic input, expiry, reuse and revocation.
   Trace a composed character exactly once in both dispatch paths. Commit C.

## D. Public observation and management

1. [x] Test grant intersection, stale generation, overflow/resync, protected
   filtering, cancelled picks and revocation. Encode only authorised fields
   in sumi-proto. Expose bounded operations in sumi-window. Check creator
   channel charges before adding endpoints.
2. [x] Check grants for desktop, panel, tray and overlay roles and enforce
   work-area reservations. The tray host arrives in 9.8.
   Implement filtering, subscriptions, picking, hotkeys and scoped
   management in windowd. Exercise independently launched pet and tiler
   clients. Capture geometry tracking and tiling. Deny title, pixel and
   process access. Remove each owner and repeat seat recovery.
3. [x] Rerun targeted tests, cross-build, Clippy, both graphical boots,
   fault boot and cargo xtask test. Record evidence, budgets, recovery and
   any limitations in this plan, the master and docs/invariants.md. Commit D.

Keep a failed case open until it has a regression check. Roll back in reverse
order through the affected milestone. Disable the optional desktop image on
integration failure. Preserve the console-only boot and all existing disks.

## A implementation and review

The workspace owns a bounded focus history with dormant layer metadata.
Hiding a window keeps its last complete pixels in the existing store.
Restacking skips minimised and off-desktop windows. Removing the owner
also removes parked content. The seat still freezes a copy of the exact
presented stack. Keyboard routing handles a shortcut at its position in
the batch, including suppressed repeats and releases. Keep Super+F free
for Files. Super+Shift+F toggles fullscreen on the current F6 seat.

Old peers keep the 800 × 600 limit. A peer negotiating FEATURE_POLICY
can register up to 1920 × 1200. Width and height in Configure are logical.
sumi-window validates scale products against both advertised and absolute
limits and uses buffer dimensions for quota, mapping and damage. Real F6
uses scale one. Simulated signed layouts exercise scale two, removal,
stable ties and reserved insets. The physical protected row stayed outside
the seat in 9.4. Phase 9.8 A gives F6 the entire output while enabled
and restores the trusted row during protected interaction.

At 2,250 pages per image, three registered images plus retained and
candidate storage cost at most 11,250 pages (43.95 MiB) per launch.
Two fit below the 128 MiB session ceiling. The 14,336-page windowd cap
includes 9,000 private image pages, 2,194 seat pages and 2,048 service
pages. The 18,432-page test launcher holds two 8,192-page apps and
2,048 pages of launcher overhead. Kernel byte and process limits stay
unchanged. Check admission again in B before adding child surfaces.

Replay with `cargo xtask desktop --headless --timeout 120` and with
`--large`. The real delegate goes to desktop four and is restored,
snapped, maximised, made fullscreen, restored to normal, minimised and
recalled with Super+Tab. Captures check the uncovered desktop, the
client mark above the grip, the grip itself, both fullscreen corners
and restored pixels. An early assertion sampled the server grip as if
it belonged to the client. The updated test checks both colours. The
large case keeps a fullscreen pressure client alive during the five
console starts and verifies both resume and subsequent input.

The large case presented the delegate at 952 × 1138, 1912 × 1138,
1920 × 1170 and 480 × 300 with configure serials 2–5. The first
fullscreen copy and conversion took 36,229 µs and submission to
presentation took 36,877 µs. A complete replacement at this size is
expensive. Retain the damage and idle checks. The highest reported
windowd sample was 8,821 frames. The pressure app reached 4,525 and
minimum observed free root headroom was 29,310. These are sampled values.
The 76 protocol tests, focused configuration test and 59 user-std tests
passed, along with focused Clippy and the Sumi cross-build. The original
frozen-resize test retains the legacy limit. A separate policy test
exercises the larger grip extent.
Both 1280 × 800 and 1920 × 1200 graphical boots passed.

## B1. Dedicated child surfaces

FEATURE_FAMILY adds CreateChild on the original authenticated application
session. The server verifies the mapped, visible and focused root and its
stamp before creating a dedicated child surface. A child has no session
endpoint. Its ID uses a disjoint range, the root and a non-wrapping
sequence. A port packet left behind after retirement cannot target another
child. The root and child have independent replies, input epochs, buffer
leases and frame acknowledgements. On teardown remove both, including
parked descendants. The single child slot permits a helper, dialog,
popup or tooltip. Deeper nesting and a second child are refused. A modal
dialog blocks its own parent. A tooltip takes neither focus nor input.

The current test image allows two roots with one simultaneous child each.
A child is limited to 480 × 300, or 141 pages per image. Five images of
each size cost at most 11,955 pages per application, below 48 MiB. The
windowd job covers 2,194 seat pages, 2,048 service pages and four copies
of 2,391 pages, within 14,336 pages. Each child adds one 4 MiB inbound
queue and 1 MiB metadata allowance. The windowd kernel cap becomes 34 MiB.
Retain the per-client frame bounds. No child is charged to a sibling.

I opens an inspector in the delegate or loop application. A changes the
inspector when it is key. F4 closes it. Use A again on the document,
then reopen the inspector. The client also tries to create an extra
inspector while the first is alive and requires BUSY.

The 1280 × 800 boot showed a 480 × 300 document and two successive
240 × 160 inspector IDs in one PID. Input after the first close reached
the original surface. Retirement returned zero frames and kernel bytes.
The separate control boot, 77 protocol tests, focused user-std suite,
five family checks, configuration check, cross-build and Clippy passed.
The remaining B work covers recovery controls and app-level focus
transitions across endpoints.

## B2. Frameless interaction and recovery

SetShape is optional. Validate at most four nonempty, non-wrapping
content-local rectangles. Intersect with the current extent at every hit
test. Whole and explicit masks are separate. An empty explicit mask
passes through. The renderer still samples the same pixels. Use G in
the document to toggle a frameless surface with a left-half input region.
A reserved Super drag can recover it even outside that mask.

Super+Escape opens the windowd menu over the current surface. Arrows and
Enter select, Escape cancels. R restores, N minimises, F toggles
fullscreen, C requests close and X detaches the surface. The menu renders
into the seat after app content and before the cursor. A seat change or
owner loss cancels it. A popup also dismisses on outside press or Escape.
Detachment withdraws the endpoint. It carries no job or process authority.
The hostile-reader fixture has a separate supervisor deadline for its
own job. Check that the uncovered sibling repaints and accepts A before
that deadline and survives the other job's termination.

The overlay, desktop, panel and tray grants depend on issuer-side rights
and filters. They remain part of the 9.4 D grant checks and the public tray
host in 9.8. The 9.4 B2 API does not grant those roles to a basic caller.


The 78 protocol tests, 67 selected user-std tests, configuration test,
Clippy and Sumi cross-build passed. The normal-size boot showed a redraw
32 ms after detachment and a keyboard-driven frame before supervisor
cleanup. The 1920 × 1200 replay passed with separate menu heading and
selection colours and suppression of the fixture shortcuts in the menu.
The fault boot passed with the new input mask representation.

## B3. Activity across surface endpoints

The root receives a negotiated, serialised Activity event whenever the
app's key window, main or child visibility or family membership changes.
The dispatcher rejects the wrong generation, a hidden key recipient and
obsolete serials. It stores a first responder per window, clears retired
child targets and keeps the document main during inspector interactions.
Off-desktop and obscured windows differ. A partially exposed background
surface can draw without keyboard focus. Close decisions keep their original
target and single-use token. Desktop loss invalidates pending votes.

The 1280 × 800 delegate boot observed document 13 remain main throughout.
The inspector received responder 2 with activation count one. F1 removed
the key and responder. Returning to F6 restored the inspector at count two.
Closing it restored responder 1 on the document at count two. Reopening
did not increment that count. The same application state machine backs
explicit polling. Nine sumi-app tests, the protocol suite, focused Clippy
and the Sumi cross-build passed. Automatic geometry restoration and
panel integration still need their own checks.

The first run surfaced an obsolete assumption in the trace validator.
It now requires the exact resignation and reactivation before commits
three and six for both applications. The replay and four runner tests
passed, including deliberately corrupted responder, owner and count.

## B4. Application fullscreen API

The new optional FEATURE_FULLSCREEN requires FEATURE_POLICY. The owning
surface receives RequestFullscreen. The application cannot name another
target. Before first map the seat must be active and empty. After map
only the key root can change state. An active drag or recovery menu returns
BUSY. The existing configure timer coalesces changes and invalidates old
resizes. The server remembers both the preceding state and normal bounds.

In the Rust client, call `window.request_fullscreen(true)?` to enter or
`window.request_fullscreen(false)?` to leave. Use `window.is_fullscreen()`
for the last read configuration. Forward Configure to
`dispatcher.configured(&config)`. Delegates implement
`did_change_fullscreen(window, enabled)`. Polling apps receive
`Event::FullscreenChanged(window, enabled)` from the same dispatcher.
Handle resize even when fullscreen stays unchanged. Request acceptance
can precede a new configuration and never means a buffer has been shown.

Use F inside either the D or F5 application. This is an app command.
Super+Shift+F is the independent windowd override. L launches a delegate
which requests fullscreen before its first draw. These test bindings
exist only on the disposable image.

The 80 protocol and 72 selected user-std tests passed, including idempotence,
foreground ownership, seat and capture refusal, startup and return to snap,
maximised and normal state. Four runner tests, Clippy and the Sumi cross-build
passed. Both delegate and loop entered from a right snap, left by request,
entered again and left by system gesture. The startup application's first
commit was 1280 × 770 and 1920 × 1170 respectively. It returned to 480 × 300.
At the larger size that first full buffer took 38,599 µs to read and convert
and 37,545 µs to submit and present. The API provides fullscreen placement.
Full-frame software copies at this size remain expensive for animation.

## B5. Automatic session placement

The server remembers at most 128 placements keyed by user, verified
installation and stable window role. Only the test launcher's designated
executable and role receive an identity today. Ordinary direct launches
cannot claim another app's saved position by copying its title or PID.
The cache lives for one windowd session. Appd supplies installation
identities in 9.5. Cross-login storage belongs to session restoration.

The 1280 × 800 boot opened a 480 × 300 document, snapped it left, closed
it, and relaunched it at 632 × 738 on the first configure. Restore returned
to the original 480 × 300. Tests cover signed origins, display removal,
scale changes, clamping, identity isolation, revocation and eviction.
80 protocol, 75 user workspace and four runner tests, focused Clippy,
configuration checks and the cross-build passed.

## C. Input evidence

The new feature keeps physical HID batches. A text client opts into UTF-8
edits with source indices. Only committed edits enter the document. Escape
or Backspace cancels preedit. A focus reset or disabling text clears it.
The initial composer uses the existing US table and acute and grave dead
keys. Other layouts and an input method service remain future work.

An accepted press on a live, stamped surface can authorise one activation
within its own family for two seconds. Repeats, releases, modifiers and
injected client messages cannot issue one. Appd must broker any later
cross-application handoff. No new service, handles or global input feed.
Corrections during review included rejecting repeats across a round trip
between desktops and enabling negotiated input on child endpoints too.

Rechecked dispd's held-key ownership, front switch and shortcut interception.
The desk consumes reserved repeats and releases before client dispatch.
System Escape frees confined and relative motion. Host tests exercise
scroll and hover, boundary crossing at maximum batch size, focus loss,
expiry, scope, modal refusal, consumption and old epochs.

81 protocol, 83 user workspace and four runner tests, Clippy, configuration
and the Sumi cross-build passed. At both seat sizes, both dispatch styles
used a real J press, consumed its gesture, rejected reuse, composed U+00E9
once using Alt+apostrophe then E and released relative mode with Escape.
The normal-size rerun also checked gesture delivery to the inspector.
The full stage regression and final fault boot are part of D.

## D1. Observation, picking and shortcut registration

Use the already charged, owner-checked surface channel. An observer may
keep its surface unmapped. No extra endpoints. A snapshot holds at most
eight records and fits in 2048 bytes with every field present. With eight
windows a bounded replacement on change avoids partial delta application.
Compare filtered records before advancing a connection's revision. Under
pressure discard the subscription and send one resync request. No hidden
fields go on the wire. The protected UI belongs to dispd outside the stack.

Pick authority is separate from passive observation. One crosshair consumes
a click or cancels on Escape, right click, seat reset or owner death.
Super+Shift+letter bindings require an exact chord grant and exclude F.
A press delivers an action number. Repeats and releases stay private.

83 protocol, 89 user workspace and four runner tests, Clippy and the
cross-build passed. Cases cover stale generations, title and process changes
invisible to a geometry subscriber, overlay revocation, pick cancellation,
queue overflow, reserved shortcuts, owner loss and malformed records.
The initial protocol build passed the fault boot. The management and role
messages are reserved here. They gain handlers and real consumers in D2–D3.

## D2. Targeted actions and placement roles

Check the peer's operation bit, target and generation before lookup. Window
IDs refer to ordinary root surfaces. Move, activate, switch, state, rectangle
and polite close all use the existing workspace and configuration machinery.
Cross-desktop activation needs switch authority too. No job operation exists
on this endpoint. Admission, queue limits and buffer leases still apply.

The initial background, overlay and bottom panel are click-through and
never take key focus. Only a mapped panel reserves space. A full-output
window covers the panel and teardown reflows maximised and snapped windows.
The real seat currently allows one bottom edge between 16 and 96 pixels.
A tray grant cannot create an independent surface. The tray host and
authorised interactive regions are part of the shell integration in 9.8.
Revocation removes a drawing role independently of subscriptions.

83 protocol, 93 user workspace and four runner tests, Clippy and the
cross-build passed. Coverage includes stale target and generation,
denied close, idempotent polite close, activation scope, occlusion,
click-through, desktop switching, panel removal and reservation limits.

## D3. Independent clients

O and Y in the test image each start a new windowprobe ELF process in a
separate job with only the ordinary surface path. The supervisor binds
the allowed operation and one target. The pet watches geometry, draws a
transparent cat on the window edge and follows a snap. The tiler registers
Super+Shift+T and applies a 520 × 352 outer rectangle. V withdraws their
extra rights. A subsequent geometry event reaches each. Drawing, tiling
and shortcut registration then fail. Neither can read titles, request
inspection, obtain a display connection, pick a window or issue close.

The normal boot checked pixels before and after the pet moved and after
tiling, and verified zero remaining frames and kernel bytes for each job.
Focused host tests, Clippy and the Sumi cross-build passed. The wider
configuration test caught a cap sum of 94,208 before the 16,384-frame
allowance for other jobs. Resolve this in D4 before closing the stage.

## D4. Desktop memory admission

The broader configuration test failed even though ordinary boots worked.
The former maxima totalled 94,208 frames before allowing for system
services. The unchanged assertion requires at least 16,384 frames outside
the console, display, driver and desktop caps on a 92,000-frame baseline.

| Isolated image | Frames | Bound |
|---|---:|---|
| Five consoles and log | 32,768 | Existing history budgets |
| devd | 4,096 | Twice the unchanged startup reserve |
| dispd | 19,456 | Six 2,194-page screens, two 2,250-page borrow buffers and 1,792 overhead |
| windowd | 11,008 | 2,194 seat, 1,500 service, two retained roots, two retained children, 2,532 shared incoming pages |
| Launcher subtree | 8,192 | Shared ceiling, up to 5,632 per application |
| Total | 75,520 | Leaves 16,480 for other services |

The shipped configuration is untouched. No startup reserve was reduced.
The compositor admits incoming copies against one shared pool. A full-size
candidate and two child candidates can progress together. A second large
candidate can retry on redraw after the first releases its credits.
Disconnect, failed read or obsolete resize drop the reservation. An app
that owns a usable released buffer can present with it when allocation of
a second fails. The shared cap does not guarantee two simultaneous full
double-buffered applications.

The focused run passed 402 root tests and 232 desktop workspace tests,
the default windowd tests, focused Clippy and the Sumi cross-build.
The dedicated 1920 × 1200 pressure boot passed, including extension
captures and five console starts. Observed frame peaks were 384 for devd,
14,235 for dispd, 8,932 for windowd and 4,645 for the launcher subtree.
Minimum sampled free root headroom was 29,616 frames. The frozen D4 snapshot passed
`cargo xtask test --jobs 4` in 546.0 seconds, including the 405.1-second
boot run. Desk-off took 7.2 seconds, desk 76.9, desk-hd 95.4 and
desk-faults 23.2. The regression excludes 9.5 work.
