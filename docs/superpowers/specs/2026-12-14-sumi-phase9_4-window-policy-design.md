# Phase 9.4 — Window policy and input

14 December 2026 · [Graphical API](2026-12-14-sumi-phase9_1-graphical-api-design.md) §§5–8 · [Lifecycle](2026-12-14-sumi-phase9_1a-application-lifecycle-design.md) §§5, 8–9 · [Implementation plan](../plans/2026-12-14-sumi-phase9_4-window-policy.md)

## Observable contract

On F6 one user owns a single workspace spanning the outputs. Start with
four virtual desktops, configurable from one to sixteen. Each ordinary
window belongs to one. Changing desktops cancels input, hides the old group
and restores the most recently used eligible window on the new desktop.
Sending the active window to a different desktop leaves focus with its
previous eligible neighbour. Activation through the switcher can change
desktops. The current desk can be empty. Removing a desktop migrates
stranded groups to the last surviving one.

Keep the display switch, protected row, prompts and emergency termination
in dispd. Its seat epoch invalidates desktop input. Window management lives
in windowd. Extensions are separate applications with no privileged hooks
in the compositor. Continue using the isolated image through 9.8. No new
raw devices, shell privileges, grants by executable name or changes to
normal login.

## Layout

Use signed logical origins and positive logical sizes. Each output has
a stable nonzero ID, bounds, integral scale, physical size and a work area
after panel reservations. Validate arithmetic in wider types before
converting to pixel indices. Reject duplicate IDs, empty extents, ambiguous
overlaps, invalid scales and missing primary output atomically. Use 1× and
2× for Phase 9. Keep the existing seat as one real output. Exercise other
topologies through the same policy with simulated outputs.

Use largest logical intersection, then retain the previous output on a tie,
then primary, then stable ID. A stranded window returns to the primary work
area. Preserve normal bounds through snap, maximise, fullscreen and minimise.
Fit to the available work area on restore. Split odd widths without a lost
pixel. Fullscreen covers one output, excludes decorations and cannot cover
protected UI. Maximised windows retain their frame. Minimise remembers the
state to resume. A change to topology, scale or panel geometry reflows
affected windows and invalidates obsolete configure serials. Remember
normal bounds, state and workspace by user, verified application and stable
role. Skip transient and protected content. Use a bounded session cache
until the persistent identity and store are available.

Extend the negotiated protocol. Preserve the 9.2 contract for old clients.
A policy client receives logical content dimensions, scale and state before
painting at the new pixel extent. Registration, stride, commits and damage
stay in buffer pixels. A resize keeps the last complete source clipped or
padded. New dimensions supersede old ones without stretching client pixels.
The server continues to check owner, extent, serial and lease. An allocation
failure keeps a usable prior frame. Do not spend console startup reserves.

## Fullscreen requested by the application

An ordinary app, including a game, can request fullscreen for its own
window without a MANAGE grant or a permission dialog. Use the same policy
as the keyboard command. The direct Rust API is
`Window::request_fullscreen(enabled)`. The return value reports acceptance.
A subsequent Configure carries the effective state, size and scale. The
delegate receives `did_change_fullscreen(window, enabled)` for transitions
and the explicit loop receives the equivalent event. Read the initial
window state as normal. Repeating the current request succeeds without
another transition. Unsupported peers decline through feature negotiation.

The session must be active. A mapped root must be key. Accept before first
map on an otherwise empty seat, so a game can submit its first frame at
the correct size. Decline a hidden, background or transient requester.
Do not raise it, switch desktops or transfer focus. Preserve the previous
snap, maximised or floating state and the normal rectangle. Leaving via
the API or Super+Shift+F restores that state, while Super+Down requests
normal. Reject obsolete-size commits under the existing serial rules.
Keep keyboard escape and the system window menu available.

Cover one output, including ordinary shell panels. During the isolated
image stages the protected dispd strip is outside the seat. The full-height
F6 transition in 9.8 must keep the display manager able to interrupt
fullscreen for trusted prompts, recovery and console selection. This is
composited fullscreen. The API confers no raw framebuffer, input grab,
display mode switching or exclusive hardware ownership.

## Window families

Keep stacking order distinct from keyboard focus. Within a band maintain
back-to-front order. Raising a document brings its transient group along,
with children above parents. A helper can take keys without replacing the
main document. Validate live parent ownership, generation, allowed roles
and ancestry. Destroy descendants on parent death. Modal dialogs block
only their parent's subtree. Anchor popups and tooltips in the work area.
Dismiss a popup on an outside press, Escape or lost parent. Tooltips pass
through and never become key. Tray items attach to the tray service in 9.8.

Order desktop drawings below windows, panels at granted edges and overlays
above ordinary content. Grants constrain edge, extent and output. Release
reservations on disconnect or revocation. Desktop drawings and overlays
are click-through unless an independent grant approves bounded regions.
Use client-local clipped rectangles for input, independent of alpha. Empty
regions take no pointer input. Frameless clients remain movable, resizable
and closable with system gestures and the keyboard menu.

## Input and recovery

Route each transition using the recipient at that point in the batch.
After dispd reservations, handle Super+1–4, Super+Shift+1–4, Super+Shift+
Left/Right, Super+Left/Right, Super+Up/Down and Super+Tab in the desktop.
Use Super+M to minimise, Super+Shift+F for fullscreen and Super+Escape for the
window menu as development defaults. Leave Super+F for the Files filter. Keep Super+Space and Super+Enter for
the shell. Reserve Super+left drag to move and Super+right drag to resize.
Give the app unconsumed keys, including terminal Ctrl chords. A registered
shortcut receives its action only. Suppress repeats and matching releases
of consumed keys. Drop captures, modifiers, composition, outstanding
activation intent and menu state on a reset. Never replay a press.

A physical press captures its drag until release or cancellation. Deliver
local logical pointer coordinates, enter/leave and scroll. Confinement and
relative input require current focus and a system escape. Physical HID
events are distinct from committed text. Focused text clients receive UTF-8
composition update, commit or cancellation. The app inserts only committed
text. A trusted seat gesture can issue one short-lived activation for one
origin, generation and operation. Consume once. A background app without
one can request attention. Synthetic input creates no such authority.

Polite close runs the 9.1a decision protocol. Merge duplicate requests.
Refusal, expiry and failed saving leave the window intact. Destroy children,
release input and retire buffers on approved close. A compositor recovery
action can detach a hung surface independently. Forced process termination
belongs only to the trusted supervisor with the exact child job. Never give
it to MANAGE or target a PID supplied by a client.

## Observation and lifecycle

A connection carries server-held rights. GEOMETRY reveals session-local
IDs, bounds, order and visibility only. IDENTITY, TITLES and inspection are
independent. Filter before encoding a snapshot, delta, hit or action result.
Exclude protected content throughout. Subscriptions start at a snapshot
revision. On overflow invalidate intermediate changes and require resync.
A user pick consumes one interaction and returns a filtered result or a
cancellation. Scope MANAGE by operation and target. Revoking overlay rights
must not silently widen or revoke observation rights. Dropping the owner
removes its subscriptions, hotkeys and reservations.

Keep app activity, main window, key window, first responder and visibility
separate. Follow 9.1a ordering. An inspector key change within one app
does not reactivate it. A switch out of F6 cancels input before resigning
key. Resume from authoritative state, with a new redraw opportunity for
every exposed window. Disconnect invalidates all pending replies for the
generation. Do not send a fictitious close for a lost desktop.

## Acceptance

Use real F6 input at both seat sizes and compare captures before and after
hiding, switching, restoring and changing decoration state. Demonstrate
a geometry-only pet and an independent tiler. Revoke their rights in
different orders and verify their removal restores input and placement.
Include transfer, stale identity and oversized-queue cases. Check G1–G3,
G7–G8 and L3, L6, L8 and L11 against the master plan. Normal login,
persistent installation identity, real monitor hardware, the final shell
and logout have their own integration gates.
