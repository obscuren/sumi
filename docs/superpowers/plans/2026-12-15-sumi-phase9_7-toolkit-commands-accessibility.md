# Phase 9.7 — Toolkit, commands and accessibility

[Design](../specs/2026-12-15-sumi-phase9_7-toolkit-commands-accessibility-design.md)
· [Master plan](2026-12-14-sumi-phase9-desktop-master.md)

## Review

Reviewed against 2b712326 and 9.1 §§9–11 and 9.1a §§5–8 and 10.
`sumi-window` already separates raw keys from committed text, reports
focus epochs and supplies leased slices. `sumi-gfx` supplies measured
grapheme boundaries, scaled drawing and role colours. Reuse those APIs.
Never reuse the last buffer's contents without a valid lease history.
`sumi-app` owns lifecycle dispatch and asynchronous close decisions.
Use the same command path from both entry styles. Add no privilege to
`windowd` for standard controls.

The existing picker transfers one read-only file and compares original
bytes when publishing. Its two labels and one-message size ceiling require
separate changes. Preserve the existing failure behaviour and the Kura
restart checks. There is no authenticated login issuer on the normal
image yet. Keep the new integration cases on the isolated image, with
real jobs and independent private channels. The 9.5 live policy covers
three window operations. Additional operations require their own enforcing
endpoint and revocation tests before advertising a grant.

## A. Controls and layout

1. [x] Add host-tested `user-std/sumi-ui`. Test pathological dimensions,
   missing IDs, depth, width competition, clipped hit testing, stale focus,
   modal traversal, stopped clicks and node retirement.
2. [x] Implement retained construction and bounded layout, damage, rows,
   columns, grids, splitters, scrolling, labels, buttons, fields, lists,
   menus, dialogs and custom canvases. Check theme and display invalidation.
3. [x] Test editing and password redaction, graphemes, preedit cancellation,
   disabled and inactive visual states. Render at both scales. Commit
   independently tested library parts after Clippy and the release build.

A1 introduced the retained tree and layout. Seven tests passed with strict
Clippy and the Sumi release build. There are at most 256 live nodes, 16
levels and 65536 identities per root lifetime. A structural change clears
pressed state and inhibits hit testing until layout. Hidden, disabled or
retired targets lose focus. Layout clips rather than underflowing when
minimums exceed the available area. A2 adds field editing and masked presentation, stable list and menu row
IDs, focus and selection painting and clipped canvas callbacks. The owner
may consume a secret. The ordinary value and selection APIs return none.
Thirteen tests include 1× and 2× pixel checks, composition cancellation,
cluster movement, the retained row under a click after keyboard scrolling
and a changed appearance. Repaint the entire lease by default.

## B. Commands, documents and picker

1. [x] Test responder order and auxiliary windows, modal and bound commands,
   cycles, disabled and unsupported states, context menus and deferral.
   Implement validation, shortcut lookup and execution. Check I2 stays
   opt-in. Commit the public API.
2. [x] Test the editor provider with two views, delayed Save As, edit during
   save, cancellation, delayed close and an uncertain result. Ensure an old
   result cannot answer for a new model. Commit the fixture provider.
3. [ ] Extend trusted navigation and save staging in appd, dispd and the
   filesystem. Check page changes, stable selection, conflicts and restart.
   Keep the destination outside the application namespace. Commit only
   verified transfer sizes and operations.

B1 exposes standard and namespaced commands in `sumi_ui::command`.
Validate from a focus, contextual or bound origin. Consume a selection
once, cancelling if the route or handler changed. The 17 toolkit tests
include four command cases. Strict Clippy and the release build passed.
Commands register no external actions. That still requires appd's
manifest and live I2 registration.

B2 adds a small model under windowtest. A pending save owns its bytes
and optional new binding. Completion matches a generation and serial.
Five provider tests and the gallery painting test passed, including
edits during Save As, last-view decisions, stale completion and
uncertain publication. Clippy and the desktop release build passed.
The guest still needs the actual editor connection in D.

## C. Access and exchange

1. [ ] Test and implement bounded semantic trees with password redaction,
   revisions, independent read and invoke grants, synthetic origin and stale
   action rejection. Exercise real channel boundaries before enabling them.
2. [ ] Test and implement lazy session offers, primary selection preference,
   paste authorisation, drag type negotiation, cancellation, replacement,
   timeout and provider death. Verify successful and failed moves, including
   destination death after accepting. Retire offers on logout.
3. [ ] Connect each authorised operation to its current session and process.
   Deny unbound requests. Commit semantic and transfer work separately.

## D. Guest and review

1. [ ] Exercise the gallery and editor as independent Sumi jobs in the
   desktop image. Capture keyboard traversal and real open, edit and save.
   Verify the on-disk result and invoke Save from the scoped semantic test
   client. Retain the protected picker and console checks.
2. [ ] Run host, Clippy, release builds, the two resolutions and the full
   four-job suite. Check memory peaks and document any remaining integration
   limits in the master and invariant ledger. Commit stage close.

## Failure and rollback

Revoke outstanding grants, close channels and retire test jobs first.
Keep files and unresolved edits intact. Disable the affected endpoint
when the backing service cannot enforce an operation. Remove test image
wiring before removing libraries. Consoles and direct raw windows must
continue to work without a toolkit.
