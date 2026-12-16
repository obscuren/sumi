# Phase 9 — Desktop master implementation plan

**15 December 2026 · 9.10 release review · normal graphical startup on hold**

See the [desktop guide](../../desktop.md) and [release evidence](../../desktop-release.md).
The [Kura handoff and proposed 9.11 and Phase 10 roadmap](2026-12-15-sumi-kura-desktop-roadmap.md) records the next steps.
A checked task records the stated scope. Where an isolated proof and
a login path differ, the release matrix identifies both.

**Finish line.** On the 512 MiB QEMU machine, boot to a graphical login, open
Suzuri, build a small C program with TCC, run it directly, move its window to
another desktop and recover from a hung client. Switch to a working console,
return to F6, log out and sign in as another user. The second session sees none
of the first one's windows, input, clipboard or authority.

The [9.1 graphical API design](../specs/2026-12-14-sumi-phase9_1-graphical-api-design.md)
defines the graphical contract and G1–G12 checks. The
[9.1a application framework and lifecycle design](../specs/2026-12-14-sumi-phase9_1a-application-lifecycle-design.md)
adds the event contract and L1–L11 traces. This plan assigns the work
and evidence to stages. Individual patches, exact protocol fields and test
scripts belong in the stage plans. Each graphical milestone includes an automated interaction check.

## Implementation status on this branch

Use the stage plans for individual commit evidence. Open tasks below
remain release work even when their isolated implementation has passed.

| Stage | Verified milestones | Remaining scope |
|---|---|---|
| 9.1 and 9.1a | Graphical and lifecycle contracts | See the G and L evidence by row. |
| 9.2 | A–D, first window through interactive client lifecycle | The normal profile stays console-only. |
| 9.3 | A–B, bounded composition and multiple clients | Measurements cover a single software output. |
| 9.4 | A–D, policy, surfaces, fullscreen, input and scoped extensions | Authenticated extension selection is open. |
| 9.5 | A–C, D1, D2a, D3 and E, including consent and the scoped picker | D2 needs the installed runtime and broad file views. |
| 9.6 | A–D, drawing, typography, appearance and gallery | Font coverage is limited. |
| 9.7 | A–B, C semantics and text paths, D editor and reader | C still needs richer transfers and integrated clients. |
| 9.8 | A, B1–B3, B4a, C and D isolated checks | Background controls, notification actions and watch recovery remain open. |
| 9.9 | A–C, D login, lock, logout, console link and restore, E review | D3 and D4 have open integration work. The image has one verified bundle. |
| 9.10 | A image and storage checks, B sustained use, C regression and release decision | Rerun on the merged storage tree before sign-off. |

## 1. Design baseline and next review

- [x] 9.1 records the graphical API and application model.
- [x] 9.1a records the approved lifecycle choices A–J, proposed event ordering,
  equivalent Rust and C examples, and acceptance traces. Both design documents
  are complete. See the release matrix for runtime coverage and gaps.
- [x] Review the 9.2 plan against the contracts and current services. The
  revised plan assigns R1–R12 to tasks and tests.

**Delivery through 9.10.** The owner completed the final hands-on review
at 9.2 D and authorised continuous work through the Phase 9 release review.
Keep the same worktree and branch. Verify and commit each milestone before
moving to the next. Exercise visible changes through real input in QEMU,
check captures and logs, fix failures and preserve the interactive launch
recipe. Review design choices against the approved specifications and record
assumptions. No further owner walkthrough is needed. A failing check remains
open until there is evidence of a fix.

The same events drive standard application delegates and a low-level loop.
Installed apps participate even without windows. A direct graphical program
can run without a bundle. In 9.5 the Sumi App Bundle (SAB) design maps
manifest keys, associations, installation identity, instance preferences and
action declarations onto this contract. The first client need not wait for
manifest parsing or a document framework.

## 2. Delivery order

| Stage | Depends on | What the reviewer can see at the end |
|---|---|---|
| 9.1 · Graphical contract | Existing desktop and OS designs | Window, launch and permission requirements |
| 9.1a · Application framework | 9.1 | One lifecycle contract for delegates and explicit loops |
| 9.2 · First window | 9.1 and 9.1a, display and IPC review | A separate client draws, moves, resizes and exits on F6 |
| 9.3 · Composition | 9.2 | Overlap, animation and a stalled client under bounded memory |
| 9.4 · Window management | 9.3 | Four desktops, reliable input and a recoverable custom window |
| 9.5 · Bundles and permissions | 9.4, Kura launch and storage contracts | A sandboxed app opens a selected document and no sibling |
| 9.6 · Graphics and style | 9.3 rendering, 9.5 resource views | A themed drawing gallery at 1× and 2× |
| 9.7 · Toolkit | 9.4–9.6 | A keyboard-operable, accessible application with menus and a picker |
| 9.8 · Desktop shell | 9.5–9.7 | Replaceable bar, launcher, tray and switcher using public interfaces |
| 9.9 · Login and Suzuri | 9.8, real session budgets and recovery | Login through logout, including a locally compiled graphical app |
| 9.10 · Release review | All preceding stages | Reproducible acceptance runs and an explicit Phase 10 handoff |

**Integration strategy.** Through 9.8 use a dedicated desktop test image and
a supervisor-started test session with isolated accounts and a disposable disk.
Exercise real handles, jobs and grants from the start. Never add a test login
bypass to the shipped image. Introduce the real session boundary and budget
design in 9.2, exercise it with the launcher in 9.5, and test authenticated
graphical login in 9.9. Gate normal startup on the release review.
The console-only configuration must stay bootable throughout. Early frame controls and consent fixtures use existing drawing
primitives. Move shared presentation into the toolkit when available.

## 3. Baseline and dependencies

This checkout started at `7d68989` on `main`. It includes Kura through stage 3.
Recheck the integration branch before each stage. The [Kura design §19](../specs/2026-12-11-sumi-phase10-kurafs-design.md)
uses the historical number 10 for today's phase 8. Its stages 4–6 below are
dependencies to verify, not claims about the state of another worktree.

| Existing boundary | What to verify and when |
|---|---|
| [`dispd`](../../../user-std/dispd/src/main.rs) and [screen messages](../../../crates/sumi-proto/src/screen.rs) | 9.2 keeps framebuffer, input devices, switching keys and trusted prompts in `dispd`. F6 registration must be distinct from console attach and temporary screen borrowing. |
| [ABI](../../../crates/sumi-abi/src/lib.rs) and [protocol header](../../../crates/sumi-proto/src/header.rs) | Reuse stamped PID/app/UID, channels, ports, job quotas and charged memory. Before freezing messages prove death detection, peer-close cleanup, scoped process control and safe pixel reads. A PID alone grants no process control. |
| [Session budgets](../../../user-std/logind/src/budget.rs) and [view policy](../../../crates/sumi-config/src/session_view.rs) | Five console startup reserves already exist. Measure F6 separately before adding it. Test all five console starts under desktop pressure. Review namespace, launch and service configuration together. |
| Kura stage 3 | Verify own-storage restart, per-user state, sync failure and recovery using a two-boot disk. No permission database in an app-writable home. |
| Kura stage 4 | Before 9.5 integration verify actual `/applications` and `~/applications` views, sealed runtime, executable and library snapshots and the [R81 raw-device resolution](2026-12-14-sumi-phase10-followups.md). Never give a new desktop service the entire `/dev` tree. |
| Kura stage 5 | Verify watch, overflow recovery and limits before automatic discovery in 9.8. Use bounded rescans on explicit refresh until watching is available. Folder history stays with Phase 10 Files. |
| Kura stage 6 | Check degraded storage, rescue and the console-only boot before enabling desktop startup by default. Keep recovery independent of graphical services. |

**Kernel scope.** No kernel feature is assumed necessary. If a probe exposes
a missing primitive, document the failing case, the smallest change and a
regression test in the affected stage plan. Keep window policy in userspace.
Never substitute a broad job, device or namespace grant to make a test pass.

## 4. Stage plans and exit evidence

### 9.2 — A window on F6

[Detailed 9.2 implementation plan](2026-12-14-sumi-phase9_2-first-window.md) · Tasks 1–14 deliver four interactive milestones.

[Milestone A record and launch instructions](2026-12-14-sumi-phase9_2-milestone-a.md).
[Milestone B record, controls and measurements](2026-12-14-sumi-phase9_2-milestone-b.md).
[Milestone C record and application controls](2026-12-14-sumi-phase9_2-milestone-c.md).
[Milestone D record, dispatch paths and failure recovery](2026-12-14-sumi-phase9_2-milestone-d.md).
The same Rust client runs with a delegate or an explicit loop. It is
launched directly. The Sumi App Bundle and its launcher remain in 9.5.

1. [x] **A · Desk (1–5).** Establish budgets, authority and protocol tests.
   Boot the isolated QEMU image early. Register a dedicated F6 channel and
   demonstrate a switchable empty desk while preserving trusted display control.
2. [x] **B · Pointer (6–7).** Prove reliable input reset from driver to seat.
   Measure full copies, add basic damage and compare cursor work and pixels
   with the full redraw path. Record performance targets on the test machine.
3. [x] **C · Application (8–10).** Bind one real client to its verified
   process, isolate its namespace and test distinct buffer, commit and display
   lifetimes. Type in the new window, close it and start another child.
4. [x] **D · Window system (11–14).** Demonstrate move, resize, focus and
   close in delegate and explicit-loop modes. Exercise slow clients, real
   resource exhaustion, a permanent compositor hang, independent termination,
   restart exhaustion and recovery with all five consoles and the log screen.

**Exit.** Attach evidence for A–D and R1–R12. The normal image remains
unchanged. Carry measured costs and a full redraw reference into 9.3.

### 9.3 — Safe and responsive composition

[Design](../specs/2026-12-14-sumi-phase9_3-composition-design.md) · [Implementation plan](2026-12-14-sumi-phase9_3-composition.md)

1. [x] Extend the 9.2 scene, clipping, basic damage and buffer model to
   overlapping windows. Recheck the shared-pixel read strategy against
   measured copy costs. Treat foreign pixels as mutable even after submission.
2. [x] Add premultiplied-alpha composition, occlusion and multi-window damage.
   Verify the existing cursor, frame pacing, releases, serial-based resizing
   and complete repaint on resume across clients. Compare incremental results
   with a full redraw after every step of seeded scene changes.
3. [x] Enforce per-surface, app and session budgets. Include scratch, mappings,
   old resize buffers and **queued messages charged to the channel creator**.
   Reject excess growth while preserving the previous usable frame.
4. [x] Stress overlapping windows, hidden animation, stalled readers, exhausted
   quota and clients dying during resize. Profile before optimising.

**Exit.** No stale pixels, double release, unbounded backlog or hidden frame
loop. Another client and the console remain responsive. Publish measured costs
against the provisional limits in spec §7 before fixing the defaults.

### 9.4 — Window policy and input

[Design](../specs/2026-12-14-sumi-phase9_4-window-policy-design.md) · [Implementation plan](2026-12-14-sumi-phase9_4-window-policy.md)

1. [x] Implement stacking, placement, focus history, minimise, maximise, snap,
   fullscreen and four configurable virtual desktops. Model logical coordinates,
   integer scaling and work areas. Simulate multiple outputs and removal.
   - [x] App-requested fullscreen, including startup, granted-state callbacks and user override.
2. [x] Add dialogs, helpers, anchored popups, tooltips, panels, tray roles,
   desk drawings and overlays. Test shaped windows, clipped input regions,
   click-through and keyboard recovery for a frameless or hung client.
3. [x] Separate physical keys from text and composition. Define pointer
   capture, cancellation, shortcut precedence, focus transfer and activation
   tokens. Reconcile system move/resize and escape gestures with console keys.
4. [x] Publish filtered snapshots, subscriptions, picking and management.
   Exercise them with narrowly granted test clients. Verify owner death,
   resynchronisation and the distinction between close and forced termination.
5. [x] Trace active app, main window, key window and first responder separately.
   Move focus between a document and inspector. Check ordered transitions,
   visibility, deferred close, obsolete replies and disconnect during close.
   Exercise automatic geometry restoration against synthetic display changes.

The 9.4 test seat supplies two application slots. The 9.8 shell needs
new admission measurements, interactive regions for panels, a tray host
and full-height F6. The current tray role cannot mint an independent
surface. The [stage plan](2026-12-14-sumi-phase9_4-window-policy.md)
records the pressure limits and observed headroom. The 9.4 snapshot
at `16ce32b5` passed the full four-job regression in 546.0 seconds.

**Exit.** Demonstrate a geometry-only desktop pet and an independent tiler.
The pet sees no titles or pixels. The tiler cannot end processes. A hung window
can be moved and dismissed without ending its parent shell.

### 9.5 — Sumi App Bundle, launch and permissions

[Design](../specs/2026-12-15-sumi-phase9_5-bundles-launch-permissions-design.md) · [Implementation plan](2026-12-15-sumi-phase9_5-bundles-launch-permissions.md)

1. [ ] Check the SAB schema against the approved application model. Define discovery, duplicate IDs,
   association choice, install, move, upgrade and removal. Bind decisions to
   verified code identity across execution and library loads. Test replacement
   between review and launch. Leave signing and distribution for later.
2. [ ] Build the launcher boundary (`appd`), app jobs, per-user
   limits, private state and narrowed views. Separate installed, direct shell,
   development and explicitly authorised console launches. Race two opens
   against single-instance startup. Apply the 9.1a §4 default and multi-instance
   opt-in. Test cold, starting, ready, reopen, action-only and tray-only paths.
   Track request completion and handle ownership across cancellation and exit.
3. [ ] Implement essential review at first launch, optional review on use,
   remembered denials, scoped updates and revocation. Exercise trusted consent
   through `dispd`. On policy-store failure withhold uncertain grants. Offer
   review and reset before granting persistent rights, even before Settings.
4. [ ] Prove picker handoff, directory confinement, cancellation, safe Save As,
   full-home and traditional access with a small trusted test picker. Check
   inherited handles, shell escapes, actions and device access. Test a Kura
   restart. If a scope cannot be enforced, withhold it and record the blocker.
5. [x] Bind exported actions to typed argument checks, caller policy and
   authenticated instances. Keep launch, activation and quit observable through
   the `app` tool. Make continuing background apps discoverable.
   Deliver I2 typed calls and results first. Keep I3 object, property and event
   operations unadvertised until their individual permissions are enforced.

**Exit.** A basic app opens without prompts. An overlay app gets one combined
review and no repeat on relaunch. A denied feature stays quiet. A selected
document opens in the intended instance, with no sibling access. Replacing
the executable cannot inherit its predecessor's privileges by name.

**9.5 integration.** The isolated launch, consent, picker, typed action and
Fude paths passed the four-job suite. See the detailed plan E3 for evidence.
Installed and dynamic bundles and the two broad file views await Kura
stage 4 and further integration. The 9.9 login runs only the verified
system terminal bundle. Retest the remaining profiles before release.

### 9.6 — Drawing, typography and theme

[Design](../specs/2026-12-15-sumi-phase9_6-drawing-typography-theme-design.md) · [Implementation plan](2026-12-15-sumi-phase9_6-drawing-typography-theme.md)

1. [x] Reuse `sumi-blit`, `sumi-style`, `sumi-font` and `sumi-glyphs` where
   applicable. Define `sumi-gfx` over ordinary offscreen and window buffers.
   Cover clipping, images, text metrics, alpha, primitives and bounded caches.
2. [x] Implement versioned theme snapshots, role colours, metrics, cursors,
   locale fallback and invalidation. Keep system defaults available before
   login. Load per-user preferences only inside the session. Deliver theme,
   locale and display changes on the main thread. Prove typed local observers
   can unsubscribe or post another change without nested callbacks.
3. [x] Review the drawing gallery against the ink palette and approved
   typography. Exercise long translated strings, direction changes, missing
   glyphs and synthetic 1×/2× outputs. Document initial font coverage and
   review missing-glyph cases before adopting screenshot baselines.

**Exit.** Standard frames and controls measure and render consistently.
Theme and scale changes repaint correctly. A custom-skinned client retains
its own appearance. Neither the compositor nor raw clients depend on widgets.

The 9.6 drawing and notification APIs passed the four-job suite on
2b712326. The gallery switches local preferences and raster scale.
The 9.9 login loads per-user appearance settings with safe defaults.
The initial fonts still use replacements for uncovered scripts.

### 9.7 — Toolkit, commands and accessibility

[Design](../specs/2026-12-15-sumi-phase9_7-toolkit-commands-accessibility-design.md) · [Implementation plan](2026-12-15-sumi-phase9_7-toolkit-commands-accessibility.md)

1. [x] Build retained layout, focus traversal, invalidation and custom canvases.
   Start with labels, buttons, text and password fields, lists, menus, scrolling
   and dialogs. Add controls as required by the shell, login and picker.
2. [x] Connect shortcuts, menus, toolbar actions and the optional palette to
   the same command state. Require explicit export for external actions.
   Route through the first responder, key and main windows, then the app.
   Test unsupported versus disabled commands and revalidate at execution.
   Wire the real picker to the broker tested in 9.5.
3. [ ] Add semantic nodes, redaction, bounded snapshots and authorised actions.
   Test inspection and invocation separately. Add session clipboard offers,
   explicit paste, configurable primary selection and drag/drop negotiation.
4. [ ] Build a gallery and small editor fixture. Exercise disabled, focused,
   active and inactive states, keyboard-only navigation, cancellation, lazy
   data transfer, a dead provider and an unsuccessful move. Use a minimal
   document provider to test two views, delayed Save As, newer edits during
   a save and last-view close. Keep the general framework for Phase 10.

**Exit.** A user can open, edit and save a selected file using the keyboard.
A permitted accessibility client can invoke Save without raw input injection.
No protected value appears in the tree or primary selection.

The editor and gallery run in the test image. A separate reader has
exercised scoped semantic Save. The text clipboard path is verified
within the editor. The authenticated 9.9 login adds terminal-to-terminal
text offers, opt-in primary selection and drag and drop. Richer transfer
and installed assistive clients still need integration.

### 9.8 — Desktop shell and replaceable components

[Design](../specs/2026-12-15-sumi-phase9_8-desktop-shell-design.md) · [Implementation plan](2026-12-15-sumi-phase9_8-desktop-shell.md)

1. [ ] Give F6 the full output, cover ordinary panels in fullscreen and preserve trusted interruption.
   Build the bottom bar, Sumi menu, workspace and window lists, tray and
   clock as public clients. Add Super+Space, Super+Tab, application discovery,
   background app review and shell-level shortcuts.
2. [ ] Wire activation, menus, window picking and management through public
   requests. Exercise scoped capture and automation, revocation and protected
   exclusions. Any ongoing sensitive access must have a trusted visible stop
   control independent of the bar before enabling that access.
3. [ ] Supply notification posting, replacement, dismissal, action dispatch,
   quotas and quiet mode. Test progress and history isolation. Keep the full
   notification centre for Phase 10.
4. [ ] Kill and replace the bar, tray host, launcher, switcher and an extension
   independently. Confirm Reopen and last-window behaviour, including a
   tray-only app, a background app and termination of a transient action.
   Recover reserved edges and shortcuts. Verify discovery after
   dropped watch events. Compare live renders with mockups 06–10.

**Exit.** No component needs a private compositor shortcut to perform its job.
Restarting a shell program preserves unrelated windows. Losing the bar leaves
keyboard recovery, active permission indicators and a way to stop background
apps available.

**9.8 integration.** The isolated shell, notifications, one-window
capture and synthetic commands passed the complete d9b07b97 regression.
The 9.9 login starts all four components and drains them on logout.
The launcher offers the verified system terminal. User selection of
sensitive targets and background policy still need integrated clients.
Automatic discovery needs Kura watch recovery. The normal image
remains console-only.

### 9.9 — Graphical session and basic Suzuri

[Design](../specs/2026-12-15-sumi-phase9_9-graphical-session-design.md) · [Implementation plan](2026-12-15-sumi-phase9_9-graphical-session.md)

1. [x] Integrate graphical boot, F6 startup modes, greeter, lock, login,
   administrative prompts and logout with `dispd`, `logind`, `accountd` and
   `privd`. Verify recovery with the desktop off, started on demand and started
   at boot. Document the normal startup choice and verify the protected UI.
2. [ ] Run the shell under the authenticated user's job. Exercise policy,
   settings and logout across users and reboots. Test prepare, abort, commit
   and force with two participants and a pending save. Reject stale tokens,
   session connections and handles. Checkpoint versioned state and test the
   user preference for reopening apps, changed authority, corrupt state and
   crash-loop suppression. Never replay shell commands on restore.
3. [x] Host one Fude session per Suzuri window. Reuse `sumi-term` and the
   existing terminal job protocol. Check raw mode, resize, Ctrl+C, selection,
   paste and a foreground borrower drawing inside the same window. Demonstrate
   return to text after a hung borrower without affecting other windows.
4. [x] Provide the minimal C window/event/frame interface alongside Rust.
   Run the 9.1a Hello examples with TCC in Suzuri for the C client and
   the Rust toolchain for the Rust client. Compare callback and explicit-loop
   traces, null callbacks and a short versioned C table. Test direct execution,
   restricted inheritance, authorised console activation and refusal when locked.
5. [ ] Enable the normal desktop path only after the trusted login, console
   reserve and recovery checks pass. Remove test-only grants from that path.

**Exit.** Demonstrate the finish-line workflow on the normal image. Verify
the five text sessions, log screen, protected prompts and administrator action
still work. No test account, fixture or test authority enters the shipped image.

**9.9 B3.** The isolated terminal image now runs two verified Suzuri
instances with their own Fude sessions. Both resolutions passed the
clipboard, resize, foreground loan, hung borrower and cleanup checks.
The authenticated login and normal image remain separate gates.

**9.9 C2.** Both terminal images compiled and launched C Hello. Rust
and C clients produced the same ten lifecycle events. Static and dynamic
C, a short callback table and revocation also passed. Direct siblings and
locked admission were exercised with an isolated coordinator. D6 added an authenticated console-to-desktop consent check.

**9.9 integrated evidence.** The authenticated image starts the
greeter, private application broker, four shell jobs and verified system
Suzuri.app. Both output sizes cover five text sessions, clipboard and
drag, an administrator prompt, lock, a second user, guest compilation
and the opt-in restoration of fresh terminal windows after a reboot.
Ctrl+Alt+G links one authenticated console until revocation or lock.
Fude in Suzuri can list, inspect and start the system bundle.

The normal image remains console-only pending the integrated Kura
system migration, device isolation, executable snapshots, watches and
rescue. The test broker's optional, background, capture, accessibility
and action scenarios do not prove the corresponding end-user workflows.
Keep those and broad file views open for integrated acceptance.

### 9.10 — Integration, recovery and release review

[Design](../specs/2026-12-15-sumi-phase9_10-desktop-release-design.md) · [Implementation plan](2026-12-15-sumi-phase9_10-desktop-release.md)

1. [ ] Replay every Phase 9 acceptance row below on the integrated branch.
   Record Phase 10 extensions separately from Phase 9 results. Repeat
   under memory pressure, device reconnect, a service restart, a full disk
   and a second login. Repeat resize, open/close and switch loops to expose
   cumulative resource loss.
2. [x] Compare performance with 9.2 and 9.3 baselines under the same machine
   settings. Investigate regressions and review the final visual evidence.
3. [x] Audit service grants, message validation, protected surfaces, app
   isolation, restart paths and feature negotiation. Record measured limits,
   known gaps and each shipped invariant with a named check.
4. [x] Run the complete regression suite and automate the acceptance walkthrough.
   Reconcile the current names and phase references in maintained documentation.
   Hand Phase 10 a list of supported features, explicit omissions and fixtures.

**Exit.** All mandatory Phase 9 evidence is reproducible. Escalate unresolved
isolation, protected-input, data-loss or recovery failures before sign-off.
Record the scope and consequence of any proposed deferral for owner review.

**9.10 decision.** The full regression on `681cd5b4` passed in 730.7 s.
All eight desktop cases passed, including the authenticated walkthrough.
Normal startup remains gated on the integrated Kura image and
the open checks in the [release review](../../desktop-release.md).
In particular, isolated fault injection cannot establish installed
system recovery or full-volume logout.

## 5. Evidence and review

### Test strategy

- **Host.** Exercise state machines, protocol codecs, grant derivation,
  reference composition and command routing with deterministic inputs.
  Inject allocation failure, malformed messages and reordered lifecycle events.
- **QEMU.** Extend the [xtask boot runner](../../../xtask/src/main.rs) and
  [QEMU steps](../../../xtask/src/qemu.rs) with isolated desktop boots.
  Wait for protocol or serial milestones before sending input or capturing
  pixels. Include negative assertions and bounded timeouts. Use a fresh disk
  per test, sharing it only across the two boots of a persistence scenario.
- **Regression.** Establish the baseline with `cargo xtask test --boots`.
  Retain the existing normal, services, console, login, Fude and Kura checks.
  Add desktop cases to the runner as they land. Run `cargo xtask test` before
  each stage closes. Recheck command names against the integration branch.
- **Visual.** Use the [mockup index](../specs/2026-12-06-desktop-mockups/index.html)
  for design review at 1920 × 1200. Compare 01–05 and 13 for boot, login,
  console and admin paths, 06–10 for the shell. Fix theme, fonts, clock,
  locale, pointer and cursor blink in fixtures. Review actual Sumi renders
  before adopting pixel baselines. Keep expected, actual and diff images
  with build IDs. Never capture live credentials in test evidence.
- **Performance.** Record revision, QEMU configuration, resolution, scale and
  active services. Measure idle wakeups, redraw area, input-to-present latency
  (median and p95), frame time, peak pages, mappings, handles and queued bytes.
  Compare stationary, typing, scrolling, dragging, resize and fully hidden cases.
  Agree budgets from measurements in 9.3. A static desktop has no continuous
  repaint, and retired resources must return to a stable bounded baseline.

### Coverage of the 9.1 acceptance criteria

These rows assign responsibility for evidence. None is a pass claim.
The [9.10 matrix](../../desktop-release.md) records the available evidence and gaps.
Simulated output changes and test identities
cover hardware or distribution mechanisms deferred beyond Phase 9.

| Spec check | First evidence → integrated proof |
|---|---|
| G1 Public shell | 9.4 tiler → 9.8 component replacement |
| G2 Ownership | 9.2 peer loss → 9.4 picking → 9.5 forged identity and stale handles |
| G3 Least authority | 9.4 filtered observers → 9.5 live revocation → 9.8 shell |
| G4 Quiet consent | 9.5 first launch and updates → 9.9 persistent decisions across logins |
| G5 File isolation | 9.5 broker and namespace → 9.7 trusted picker → 9.9 direct launch |
| G6 Protected interaction | 9.2 seat control → 9.5 consent → 9.9 login and admin with hostile clients |
| G7 Frame safety | 9.2 ownership and basic damage → 9.3 stress and reference rendering → 9.10 soak |
| G8 Input and recovery | 9.2 reset, switching, hang and give-up → 9.4 synthetic output loss → 9.9 recovery |
| G9 Session boundaries | 9.5 launch restrictions → 9.9 lock, logout and second user |
| G10 Interoperation | 9.2 wire fixtures → 9.9 Rust and C, old minors and unsupported features |
| G11 Application behaviour | 9.5 instance races and actions → 9.8 background controls → 9.9 logout |
| G12 Usability | 9.6 locale gallery → 9.7 keyboard, semantics and offers → 9.8 quiet mode |

### Coverage of the 9.1a lifecycle traces

Use the same trace vocabulary in host tests and QEMU boots. Record recipient,
event, request ID, disposition and remaining resources. Compare required order
within each endpoint. Keep protected payloads out of traces. In 9.10 replay
the Phase 9 column. An entry in the final column remains open for Phase 10.

| Trace | Phase 9 evidence | Phase 10 extension |
|---|---|---|
| L1 Dispatch | 9.2 delegate and loop → 9.9 C and Rust parity, defaults and table size | — |
| L2 Instances | 9.5 startup races and app identity → 9.9 direct shell siblings | — |
| L3 Focus | 9.4 inspector and F6 → 9.9 lock and resume | — |
| L4 Commands | 9.7 focused editor fixture and validation → 9.8 exported actions | Repeat in Files with its shell pane |
| L5 Dispatch safety | 9.2 main thread and wakeups → 9.6 local observers → 9.7 dead targets | — |
| L6 Close | 9.4 window decisions → 9.7 shared document fixture → 9.8 background policy | — |
| L7 Session termination | 9.9 multi-app prepare, cancel, commit and forced exit | — |
| L8 Restoration | 9.4 geometry → 9.9 opt-in session restore, lost authority and crash loop | Recover unsaved drafts with Notes |
| L9 Scripting | 9.5 typed actions and uncertain completion → 9.8 shell callers | I3 object, property and subscription checks |
| L10 Documents | 9.5 scoped handles → 9.7 small provider, revision and failure cases | Full provider, revert, recovery and Kura history |
| L11 Failure | 9.2 process death → 9.4 generation loss → 9.9 session cleanup | — |

### How each stage closes

Before each stage from 9.3 through 9.10, write and review its own design
specification and detailed implementation plan against the actual integration
commit. Keep the approved 9.1 and 9.1a contracts authoritative. Include affected files, ordered test-first tasks, owner decisions,
failure cases and a rollback path to the previous bootable configuration.
Review the plan before coding. At close review fixes, record evidence, update
[the invariant ledger](../../invariants.md) for implemented behaviour only,
and assign every remaining gap to a named stage. If a dependency is missing,
keep the test image separate and the affected feature unadvertised.

## 6. Phase 10 handoff

| Phase 9 provides | Phase 10 owns |
|---|---|
| Basic Suzuri, direct launch and same-window borrowing | Complete terminal experience and Fude host integration |
| Picker, scoped document transfer, directory discovery and drop protocol | Files, linked shell, dual panes, undo and Kura history |
| Theme, policy review, trusted admin path and service APIs | Full Settings and Devices applications |
| Editor fixture, commands, accessible widgets and localisation | Notes, full `sumi-document` provider, recovery, recent items and authorised Kura versions |
| Typed local notifications, desktop notification service and I2 actions | Desktop notification centre, extensions and I3 scripting with scoped object queries, properties and event subscriptions |
| Native Rust client and minimal C windowing proof | Published SDK, broader C graphics and widget bindings, examples and compatibility review |

Physical multi-monitor enablement, independent workspaces per monitor,
fractional scale, GPU acceleration and signed distribution remain separate
future decisions. Do not make them prerequisites for a working F6 desktop.
