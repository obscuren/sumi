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

1. [ ] Add host tests in windowd for signed output geometry, stable scale
   ties, hot removal, panel bounds, odd splits, restoration and overflow.
   Implement shared layout policy, rejecting invalid topology atomically.
2. [ ] Add old/new peer and oversized registration cases to sumi-proto,
   sumi-window and windowd. Extend configure, transport and buffer checks.
   Recalculate budget.rs, desktop-window.conf, controller and pinned config
   tests. Keep the 9.3 limits for peers without negotiated support.
3. [ ] Extend Desk, Stack, interaction and client sync with four workspaces,
   focus history, minimise/restore, snap, maximise, fullscreen and system
   drag. Repaint old and new bounds. Preserve the reference renderer.
4. [ ] Exercise shortcuts via xtask/src/desktop, verify captures and configure
   serials at both sizes, then repeat all console starts. Commit A.

## B. Families, recovery and dispatch

1. [ ] Exercise invalid parent, cyclic ancestry, wrong stamp, exhausted
   aggregate and lost client in tests. Bind each child to the same launch
   through a distinct endpoint and a bounded reservation.
2. [ ] Implement the role table, decoration policy, work-area reservations,
   clipped regions, outside dismissal and keyboard menu. Test with actual
   frameless and unresponsive clients. Recover the surface independently.
3. [ ] Extend sumi-app and the windowtest paths for focus within one app,
   separate first responder, visibility and ordered close decisions. Test
   L3, L6, L8 and L11, including stale tokens and parent death. Commit B.

## C. Input, text and trusted gestures

1. [ ] Test reserved chord precedence, physical repeats, drag cancellation,
   confinement escape, scroll, composition and focus loss at each event.
   Audit dispd and sumi-input for lost transitions. Preserve console controls.
2. [ ] Add negotiated text and pointer events and session-bound activation.
   Test wrong origin, scope, synthetic input, expiry, reuse and revocation.
   Trace a composed character exactly once in both dispatch paths. Commit C.

## D. Public observation and management

1. [ ] Test grant intersection, stale generation, overflow/resync, protected
   filtering, cancelled picks and revocation. Encode only authorised fields
   in sumi-proto. Expose bounded operations in sumi-window. Check creator
   channel charges before adding endpoints.
2. [ ] Implement filtering, subscriptions, picking, hotkeys and scoped
   management in windowd. Exercise independently launched pet and tiler
   clients. Capture geometry tracking and tiling. Deny title, pixel and
   process access. Remove each owner and repeat seat recovery.
3. [ ] Rerun targeted tests, cross-build, Clippy, both graphical boots,
   fault boot and cargo xtask test. Record evidence, budgets, recovery and
   any limitations in this plan, the master and docs/invariants.md. Commit D.

Keep a failed case open until it has a regression check. Roll back in reverse
order through the affected milestone. Disable the optional desktop image on
integration failure. Preserve the console-only boot and all existing disks.
