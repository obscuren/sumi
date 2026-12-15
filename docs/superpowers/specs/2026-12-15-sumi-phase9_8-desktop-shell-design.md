# Phase 9.8 — Desktop shell and replaceable components

[Plan](../plans/2026-12-15-sumi-phase9_8-desktop-shell.md) ·
[Graphical API](2026-12-14-sumi-phase9_1-graphical-api-design.md) ·
[Lifecycle](2026-12-14-sumi-phase9_1a-application-lifecycle-design.md) ·
[Desktop layout](2026-12-06-desktop-design.md#83-layout-decided)

## 1. Ownership

Keep framebuffer, hardware input, secure switching and protected interaction
in `dispd`. Keep composition, stacking, seat policy, focus, reserved edges
and shortcuts in `windowd`. The user session owns application launch,
role grants, attention policy and the live tray registry. The bar, tray
host, launcher and switcher each run in a separate application job. Each
uses an ordinary window endpoint with an explicit role grant. The public
interface must also serve a replacement. No program name or PID grants a
role. Only the issuer may supply a verified identity and user.

The test image may install a temporary issuer. The normal image requires
an authenticated session and a protected recovery path in 9.9. A shell
program never gets the raw device namespace, the admission service, the
issuer's whole session namespace or the ability to approve prompts.

## 2. Display and focus

On F6 use the physical output height, including the pixels occupied by the
console row on F1–F5 and F12. The console cell geometry stays unchanged.
Keep stride padding intact. Switch owners at a frame boundary and cancel
outstanding copies on loss. Repaint the entire output on recovery.
A protected prompt, fault or marked state takes precedence over every
ordinary plane, including an opaque game. Restore the trusted row on
entry to a protected state. Do not copy client pixels onto a protected
surface. Cancel outstanding gestures and text composition before resuming.

A live bottom panel reserves one edge. Ordinary maximisation and snapping
use the work area. Fullscreen covers the panel and tray without changing
their registration. Keep the application-requested mode, independent
user override, original placement and focus history. The bar is passive
for keyboard focus and can receive pointer input. Its menu, launcher and
switcher may temporarily take keys. A dismissal, lost client or revoked
grant restores a valid focus target and releases any capture. No component
can suppress trusted keys. Preserve an independent keyboard fallback for
switching and closing windows.

Use the existing public observation and management requests. All IDs
expire with their generation. A fresh snapshot replaces a missed update.
Keep application windows separate from service surfaces in the lists.
An observer with titles receives no process, input or pixel access by
implication. Reserve memory for small shell surfaces separately from full
application surfaces. Count retained images, in-flight copies, client
mappings, font data and queues. Reject excess admission before allocating.

## 3. Programs and input

Follow mockups 06–10. Place the Sumi button at the left, followed by
desktops 1–4, buttons for the current desktop's windows in creation order,
the tray and a clock with the user, date and time. Mark occupied desktops,
invert the current one and show the active window pressed. Shrink and
scroll window buttons without displacing fixed controls. Activation may
restore a minimised window. Selecting the active window minimises it.
The context menu offers applicable state changes, moving to a desktop
and polite close. The Sumi menu opens upward. Present only available
destinations and disable unavailable operations.

Super+Space opens a programs-only launcher. Search names and aliases
from approved origins, preserving the distinction between an installed
bundle and a command. Keep directory access in the broker. Keep the
selected identity stable during refresh. Revalidate it before launch.
Limit the visible list to eight rows. Support arrows, Enter and Escape.
When Suzuri is present Super+Enter opens it. A typed command is a separate
deliberate action. Never turn a display label into a command line.
Super+Tab traverses a recent-first list across desktops. Display the
desktop number. Confirm on modifier release, cancel with Escape and skip
vanished targets. A single physical shortcut selects at most one action.

Use explicit refresh while the Kura watch service is unavailable. On
overflow invalidate the listing and rescan. Do not advertise automatic
discovery or installed code until the corresponding Kura checks pass.

## 4. Tray and notifications

Use connection-local item IDs, bounded labels, tooltips and icons. The
session broker owns the registry. The tray host subscribes to snapshots,
forwards activation or a menu choice to the verified owner and holds no
application process handles. On owner death withdraw the item. On host
death keep the entries for a replacement. Tray-only and background tasks
need a discoverable quit path even if the host is missing.

Key notices by verified sender and scoped ID. Bound each sender and
the aggregate count, byte length, history, action count and expiry.
Support update, progress, withdrawal, expiry and quiet mode. A replacement
invalidates previously presented actions. Resolve an action against its
live owner and registered export once. A failed or uncertain send cannot
be retried automatically. Do not display details over a protected
screen. Retire registrations, offers, history and action tokens on logout.
The full notification centre is Phase 10 work.

## 5. Sensitive operations

Capture and automation require distinct grants with a named target.
Validate the active session, target generation and permission on each
operation. Exclude protected pixels, overlays and other windows from
window capture. Preserve synthetic origin through dispatch. A synthetic
event cannot authorise a paste, new privilege or trusted operation.
An ongoing sensitive grant requires an independently drawn indication
and trusted stop operation. Disable it if either is unavailable. Revocation
takes effect before acknowledgement even if a component is unresponsive.

## 6. Recovery

Kill and replace components one by one while an ordinary application
continues presenting. Check focus, reserved area, registry recovery,
shortcut release and stale identifiers. Exercise both display sizes and
return to a real console. Recovery must also work without any shell.
