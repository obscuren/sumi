# Phase 9.11 · Desktop implementation plan

16 December 2026 · In progress · Branch `codex/phase9-11` · Base `ca0aeabc`

[Design](../specs/2026-12-16-sumi-phase9-11-desktop-design.md) ·
[Initial findings](2026-12-16-sumi-phase9-11-scope.md) ·
[Release review](../../desktop-release.md) · [Runner guide](../../desktop.md)

## Order and evidence

During Kami, windowing and D1–D2 review, use the
[future context and action questions](../specs/2026-12-16-sumi-local-intelligence-vision.md#decisions-to-preserve-during-earlier-work).
Check that semantic selection and command targets survive ordinary redraws
and that stale targets fail safely in M3 and M5. Record any interface gaps.
Local inference and assistant integration follow networking.

Keep the roadmap letters for traceability. Start with 0, A1 and A2.
A3–A5 deliver public launch and packaging. B and C both precede the
multi-app checks in D and E. Start the basic menu in A3 and qualify it
in C, D, E and F. H can follow B once the watch interface is stable.
Run G after E and F, then I and J on the combined revisions. Close K
before the final J run, or repeat J's visual rows after K.

Each checkbox is a separately reviewable change. Start with a failing
test or a recorded baseline, implement the smallest complete behaviour,
run the indicated checks and commit with its tests and evidence. Record
revision, architecture, accelerator, display path, guest memory, commands,
observed result, skips and remaining issues. Keep raw logs, temporary
pools and test accounts local to this checkout. No passing result is
assumed from another branch. Stop a dependent change if a required
guarantee is missing and record the interface work needed.

### Shared work

| Owner | Coordinate before touching | Integration evidence |
| --- | --- | --- |
| GPU | dispd, protocol exports, QEMU arguments, image setup, xtask desktop and ARM runners | Boot display and GPU path, hot loss, restart, seat switching, timings |
| KuraFS | Code views, directory handles, watches, publication, storage errors, repair and rescue | Verified version binding, remount, overflow, interrupted saves, Stage 6 |
| Desktop | appd, windowd, shell, public crates, Sumi Edit and desktop assertions | Test real accounts only through isolated fixtures and disposable disks |

Use current interfaces while the other sessions proceed. Recheck overlap
at integration. Keep graphical release pending during the storage review.
Do not merge unrelated worktree edits or use a personal development pool.

## 0 · Baseline and frame diagnostics

- [x] **0.1 Inventory.** Record branch tips, runner defaults, available
  tools and optional Doom assets. Run the host selection and desktop,
  login and terminal boots below on the original guest profile. Count
  frame lines and bytes. Capture repeatable continuous redraw and resize
  samples from request to client completion. Keep input latency separate.
- [x] **0.2 Opt in.** In `user-std/windowd/src/client.rs` gate diagnostic
  work at read, conversion, submission and shown. Preserve protocol
  timestamps, deadline clocks, callback delivery, discard and errors.
  Enable explicit diagnostics for the eight frame-string expectations in
  `xtask/src/desktop.rs` or replace them with client-observed assertions.
  Compare identical workloads off/on, completion counts, median/p95 and
  bytes. Default must emit zero client-frame lines. Inject an error and
  confirm it remains visible.

### 0.1 · Baseline evidence, 16 December 2026

Source `110f390e` on `codex/phase9-11`, identical executable sources to
`ca0aeabc`. Both doctor checks passed with Rust 1.98, nightly-2026-12-01,
Clang 21 and QEMU 9.1.0. Optional Doom engine and WAD absent. All 221
focused user-std library tests passed. Native AArch64, four virtual CPUs,
TCG, 512 MiB, 1280×800 boot display, disposable accounts and disks.
No GPU or KuraFS branch merged.

| Original headless command | Result | windowd lines | Client frame lines | Frame bytes |
| --- | --- | ---: | ---: | ---: |
| `cargo xtask desktop --headless` | Pass | 622 | 191 | 18,465 |
| `cargo xtask desktop --login --headless` | Pass | 1,335 | 1,269 | 125,690 |
| `cargo xtask desktop --terminal --headless` | Pass | 845 | 824 | 81,682 |

Count complete windowd log lines matching `client frame <number> pid`
across each command including reboots. Strip ANSI colour escapes, keep
timestamps, service tags and the newline. Local logs in `target/m0/base-*.log`.
The original test exposes server timing only. Use 0.2's paired client
samples for the comparison, since the base has no end-to-end sampler.

### 0.2 · Frame diagnostics and callback evidence

The earlier inventory counted eight frame-number assertions in
`xtask/src/desktop.rs`. Additional waits use the dimensions and serial
from the same line across the login, extension, fault, policy, shutdown
and other desktop scripts. Keep the existing synchronisation by enabling
`--frame-timings` in the isolated window fixture and test-account graphical
profile. The owner profile rejects that argument. The terminal fixture
uses the normal path and rejects any client frame trace. See the
[operator guide](../../desktop.md#frame-diagnostics).

The same isolated client rendered 32 frames at 480×300, snapped to
632×768, drew 32 more frames and restored to 480×300. It repeated this
sequence with timing disabled. The window transport verifies the single
outstanding commit ID before delivering FrameDone. Each pass received
64 redraw callbacks and two resize callbacks. The original fixture's
geometry trace stays enabled across both passes. Count only the timing
lines for this client during the measured interval, excluding initial map.

| Guest | Trace | 480×300 p50 / p95 | 632×768 p50 / p95 | Snap / restore | Timing lines / bytes |
| --- | --- | ---: | ---: | ---: | ---: |
| AArch64 | On | 28,377 / 30,731 | 72,945 / 89,821 | 88,187 / 58,228 | 66 / 6,493 |
| AArch64 | Off | 32,412 / 44,895 | 78,335 / 84,962 | 98,682 / 32,919 | 0 / 0 |
| x86_64 | On | 21,529 / 22,668 | 63,536 / 128,193 | 64,219 / 43,109 | 66 / 6,434 |
| x86_64 | Off | 31,957 / 38,335 | 84,985 / 192,178 | 128,472 / 35,478 | 0 / 0 |

All times in guest microseconds from commit to client handling. Each
resize is a single sample. These first paired runs used TCG, 512 MiB,
four CPUs and the boot display. The on pass ran first and other builds
or guests were active. The measurements demonstrate removal of serial
output with intact callback delivery. They do not establish a latency
improvement. Recheck under controlled load on the integrated GPU path.

Verification on the changes following `ca5d7b2f` passed the 221 focused
host tests and all 348 tests in `cargo test -p xtask -p sumi-config`.
The three headless commands in 0.1 passed on both AArch64 and x86_64.
Both terminal runs had zero timing lines. A further AArch64 walkthrough
with tracing disabled on the deliberately stalled reader still reported
its timeout and recovered. This additional fault assertion was introduced
after the first two walkthroughs. Clippy on xtask tests completed with
warnings in unchanged code. Full release regression remains in J.

Read-only three-way file checks against GPU `51316725` resolved all
three shared xtask files cleanly. KuraFS `858b8f8d` had no shared
changes. Neither integration was built in this milestone.

## A · Launch an ordinary Rust application

- [x] **A1 Static and dynamic verification.** Extend `sumi-bundle/src/{code,guest,installation}.rs`
  and the loader handoff. Keep the existing static extraction strict.
  Add a distinct bound executable and library view. Exercise static ELF,
  sealed-runtime dynamic ELF and a private transitive library. Substitute
  the executable, interpreter and each dependency between listing,
  verification and loading. Assert original pinned bytes or refusal,
  including missing libraries, unsafe links, unapproved late loads and
  storage loss. Record the actual runtime identity on both architectures.
- [x] **A2 Shared broker.** Extract resolution and admission from
  `appd/src/driver/desktop.rs` and `desktop/commands.rs`. Route the
  launcher, Fude and authorised app requests through one operation.
  Reuse `programs.rs` choices and instance tickets. Test simultaneous
  opens, explicit instances, reopen, focus, direct ELF, denied launches
  while locked, failed readiness, crash and clean quit. Prove an ordinary
  client lacks terminal-only handles. Regress Suzuri, drafts and Doom.
- [x] **A3 Public Rust and context menu prototype.** Add `sumi` and
  `kami` in the user-std workspace. Compile a console consumer without
  GUI dependencies, a minimal Kami window and the existing C client.
  Adapt `sumi-app` dispatch and `sumi-ui` retained controls. Test keyed
  reconciliation, bindings, coalescing, focus, semantic roles, custom
  drawing, worker completion after close and idle rendering. Implement
  reusable menu presentation over `sumi-ui/src/command.rs`. Run M1–M3.
- [x] **A4 Host tooling.** Add the Cargo subcommand using existing target
  selection and bundle parsing. Exercise `cargo sumi new`, `run` and
  `bundle --release` in a temporary external crate. Check target ELF,
  layout, resources and dependencies. Keep source and build metadata
  outside the app. A run uses a disposable guest and normal admission.
  Verify malformed packaging fails before publication.
- [x] **A5 Authenticated proof.** Launch an ordinary Rust bundle and a
  dynamic test bundle through both user entry points. Use a catalogue
  fixture for A. Compare lifecycle traces with the low-level C and direct
  clients. Confirm no hardcoded sample identity or per-app launch branch.
  B repeats without changing the image.

### A5 through J · Development verification, 16 December 2026

See the [case ledger, measurements and open work](2026-12-16-sumi-phase9-11-verification.md).
Both architectures passed the installed Rust and dynamic C checks.
On 16 December B1 was verified and B2 through J had partial coverage.
See the [combined results](2026-12-16-sumi-phase9-11-verification.md#combined-desktop-checks-on-17-december) for subsequent checks.

### A1 · Verified runtime evidence, 16 December 2026

On top of `81ed6f50`, the broker reopens the reviewed directory and
pins each executable object. The installation digest covers the main
file, the exact Sumi interpreter and each transitive dependency under
its resolved origin. Musl's built-in aliases use the interpreter.
Other names search bundle `lib/` first and sealed `/sys/lib/` only on
absence. A failed snapshot, invalid name, RPATH or RUNPATH refuses the
launch. An inventory alone cannot authorize a dynamic launch.

A marked dynamic child gets a per-job read-only view serving the search
path and approved snapshots. It uses one broker worker thread with a
128 KiB stack and at most 16 open files per view. The broker stops it on
job cleanup. Static programs and the privileged Suzuri bootstrap retain
their existing launch rules. Measure concurrent worker cost during C.

The terminal guest builds short C fixtures with Sumi's TCC. These exercise
the dynamic ABI independently of the Rust reference app planned for A5.
The static and system-runtime fixtures returned 21. The private chain
returned 42 after the leaf was renamed and replaced, and the direct
library and executable overwritten. A fresh check refused the missing
leaf, the valid replacement under the old approval, and a disconnected
directory. A late load of the renamed file failed even with the bundle
library path in the environment. The interpreter is sealed in the guest.
Host tests substitute its bytes and each other object independently.

| Guest | Interpreter | BLAKE3 of the pinned bytes |
| --- | --- | --- |
| AArch64 | `/sys/lib/ld-musl-aarch64.so.1` | `6389ac631aaf8c48f345173240b5e794d20df06e53c0ab7304509106eb9c5b8d` |
| x86_64 | `/sys/lib/ld-musl-x86_64.so.1` | `cb05841d5d9f2a8bb9b5d2f819e6866152de1a9a44839c43182ef5e4c603b1ce` |

Ran `cargo xtask desktop --terminal --headless` with each explicit
`--arch` from the command list below on four virtual CPUs, TCG, 512 MiB
and the boot display. The focused user-std command passed 226 tests.
`cargo test -p sumi-elf -p xtask -p sumi-config` passed 419 tests.
`cargo test -p sumi-kurafs --lib names_are_checked` passed the simulated
disk check including refusal to create a symbolic link. Clippy passed
for the host libraries and tests of appd and sumi-bundle.

The guest test calls the same command binding as the job launcher.
Authenticated user entry points remain for A2 and A5. No GPU or KuraFS
branch was merged. The disposable storage check simulates a lost channel,
with live pool removal and remount still due at integration.

### A2 · Shared broker, 16 December 2026

Changes after `be9a176f` on `codex/phase9-11`. Named requests use
`appd/src/driver/launch.rs` to resolve the session catalogue, verify
the pinned code and check the installation before reserving a ticket.
`appd/src/launch.rs` admits verified bundles and requests against live
instances. Tray and notification operations cannot restart a retired
owner. A direct ELF keeps the separate child identity from its issuer.
Only the verified system terminal receives a shell subtree, drafts or
a direct issuer. Restore and the fixed panel shortcut stay private.

Fude accepts `app activate NAME --instance ID` and
`app quit NAME --instance ID`. Use the instance number from
`app list --running` to distinguish instances. Without a target, a
request matching multiple live instances returns `Ambiguous`.
A plain `app run NAME` starts another instance for a multi-instance
bundle. Single-instance requests share one start and queue until Ready.

The Rust lifecycle connection's `open_application(gesture, directory)`
returns a waitable result. Keep dispatching lifecycle events while waiting.
The authenticated calling process must be ready and ordinary. Windowd
consumes one current Open gesture on that process's focused window. The
request can only launch an ordinary bundle. It cannot nominate an instance,
pass a command, restore a session or terminate another app. The broker
checks the target's normal permissions. A handled Reopen uses the target
lease to activate its window or modal child. A late reply cannot move
focus. Missing surfaces on headless clients have no focus target.

Host verification passed 731 tests. The focused user-std command below
also included `-p sumi-exchange -p suzuri` (261). Ran
`cargo test -p xtask -p sumi-proto -p sumi-config` (466) and
`cargo test --manifest-path fude/Cargo.toml application::tests` (4).
Clippy passed for the appd, sumi-app, sumi-exchange and windowd host
libraries and tests. The checks include cold-start coalescing, explicit
targets, lock, expired readiness, failed startup, lost and uncertain
delivery, quit, minimized window restoration and late acknowledgements.

The headless desktop and login walkthroughs below passed on both
AArch64 and x86_64. The desktop probe verified its exact startup handle
list and confined filesystem. Map opened Notes with Enter and a repeated
request using the same gesture was denied. An earlier runner waited for
a second rendered frame and timed out. Notes handles the intent without
drawing, so the runner now checks the reply and rejection directly.
Both runs also reported launcher cold start and Reopen after replacement.
The login tests exercised Fude launching Suzuri and ended with empty
session jobs. Explicit instance arguments were exercised in host tests.

Both doctor checks passed. QEMU 9.1.0, TCG, four CPUs, 512 MiB and the
boot display were used with disposable accounts and disks. The x86_64
terminal walkthrough covered the fixed shortcut route, reviewed drafts,
direct sibling identity and independent cleanup. Doom itself was skipped
because the optional engine source and WAD were absent. The authenticated
ordinary reference bundle through both user entry points remains A5.
The GPU branch at `51316725` also edits the desktop runner in a separate
section. No GPU or KuraFS branch was merged.

### A3 · Rust API and in-window menus, 16 December 2026

The [console example](../../../user-std/sumi/examples/console.rs) reads the
Notes manifest. The [Hello window](../../../user-std/kami/examples/hello.rs)
uses the public builder from the design. Run the console example and inspect
its graph with `cargo run --manifest-path user-std/Cargo.toml -p sumi --example console`
and `cargo tree --manifest-path user-std/Cargo.toml -p sumi`. It printed
`Notes (org.sumi.notes)`. The graph excludes the window, UI and graphics
crates. Both examples built as static PIEs for each Sumi target using the
desktop runner's compiler overlay, linker settings and Cargo selection
`-p kami -p sumi --examples`.

Kami uses the direct dispatcher and a single retained scene. The
[view tests](../../../user-std/kami/tests/views.rs) started with a missing
public prelude. They now cover observable bindings, coalescing, keyed reorder,
document rebinding, selection, focus, semantic roles, clipped custom drawing,
idle updates and rejection of late worker results. The
[menu tests](../../../user-std/kami/tests/menus.rs) cover M1–M3.

- M1 preserves a text range or multi-selection under a secondary click,
  moves the caret outside the range, addresses an inactive tab and
  cancels a drag. A dismissed popup consumes the click.
- M2 uses Menu and Shift+F10, arrows, type-ahead, submenus, Escape and
  Enter. Local menu rows expose focus, ordering, checked and disabled
  states. A repeated Enter does not execute twice.
- M3 exercises the same editor through a toolbar button, menu bar,
  shortcut and context menu. Revoking permission stops dispatch.
  Changing selection or closing the target cancels the pending action.

The user-std host command below passed 272 tests. Clippy passed for
`-p sumi -p kami -p sumi-ui --all-targets --no-deps -- -D warnings`.
Both `cargo xtask desktop --terminal --headless --arch aarch64` and the
x86_64 equivalent passed on QEMU TCG with four CPUs, 512 MiB and the
1280×800 boot display. The direct Rust fixture opened a Kami window,
focused the button with Tab and emitted exactly one marker after Shift+F10
and Enter. The C and lower-level Rust clients passed alongside it.
The toolbar comparison and final dismissal checks ran on the host.

This prototype lays out the scene on invalidation and paints a fresh
lease. Menus stay inside the owner. The editor uses a bounded single-line
field and a scene-local clipboard. Authenticated application startup
belongs to A5, owned popup capacity to C, external accessibility to D,
and document editing and exchange to E. No GPU or KuraFS changes were
integrated.

### A4 · Host Cargo tooling, 16 December 2026

The baseline on `aaff47f6` returned “no such command” for `cargo sumi`.
Follow the [host walkthrough](../../desktop.md#build-a-rust-application-from-the-host)
to build the plugin. The two binaries share xtask's architecture parsing,
Rust overlay, linker settings and QEMU runner. The plugin clears Cargo's
inherited toolchain selection so external projects use the checkout's
pinned guest tools. Publication uses a validated snapshot of the manifest,
static PIE and assets. The previous output survives validation failures.

The disposable terminal image carries the external app in its boot
archive. The SDK fixture stages a private user installation to support
executable snapshots and read-only resources. A direct attempt to launch
from the archive failed admission. The issuer now calls the normal
driver's submit path with the discovered directory. Kami registers on
first configure and replies to the broker over its activation connection.
The session instance and the window generation have separate identities.
The authenticated login and dynamic application cases remain in A5.

- `cargo test -p xtask` passed 248 host tests including plugin discovery.
  The external boot test is opt-in and ran separately.
- `cargo test --manifest-path user-std/Cargo.toml -p kami -p sumi -p sumi-ui -p appd -p sumi-app -p sumi-bundle -p windowd --lib --tests`
  passed 226 host tests.
- `cargo test -p xtask --test cargo_sumi -- --ignored --nocapture`
  created Sketch outside both workspaces. On aarch64 and x86_64 it
  verified the ELF machine, layout and resource contents, rejected a bad
  manifest without replacing the prior bundle, then launched and closed
  the app in QEMU TCG with four CPUs, 512 MiB and a 1280×800 boot display.
  Guest code read a nested resource and verified that writing failed.
  The interactive display was not exercised.
- Strict Clippy passed for the xtask library, binaries and CLI integration
  test and for the Kami and appd host targets. An all-targets xtask run
  also checks older unit tests and reports four existing `.err().expect()`
  calls and a constant assertion. No GPU or KuraFS branch was merged.

## B · Install, remove and refresh

See the [combined B2 and C1 evidence](2026-12-16-sumi-phase9-11-verification.md#combined-desktop-checks-on-17-december) for both architectures.

- [x] **B1 Catalogue.** Bind the authenticated catalogue to /applications
  and ~/applications. Preserve trusted terminal bootstrap during migration.
  Implement explicit refresh and discovery of valid copied bundles. Resolve
  duplicates by origin and installation, never an arbitrary first match.
  Show an actionable reason for incomplete or invalid entries.
- [x] **B2 Management.** Cover list, info, run, activate, quit, actions,
  permissions and equivalent install/remove operations in Fude. Review
  syntax against `fude/src/application.rs` before publishing. Exercise
  administrative system installs, user installs without privilege, removal
  while running, replacement, stale associations, grant invalidation and
  two-user separation. Install the external A4 output after image assembly.

## C · 8 GiB and window admission

- [x] **C1 Memory.** Audit `xtask/src/{qemu,arm_boot,desktop}.rs`, guest
  memory maps, `kernel/src/mm/pmm.rs` and device address limits. Replace
  duplicated desktop memory defaults with one 8 GiB selection. Preserve
  intentionally small fixtures. Verify the QEMU command, reported usable
  regions, allocations above 4 GiB, reserved holes, reboot and five text
  logins on both architectures. Check device I/O with high memory.
- [x] **C2 Capacity.** Replace the two-client assumption in
  `windowd/src/{budget,family}.rs`, hub slots and appd job accounting.
  Separate app, root and transient limits. Track pages, handles, queues,
  mapped surfaces and retained pixels at peak and after cleanup. Keep
  shell reserves. Exercise multiple roots per app, three visible windows,
  overlaps, hidden desktops, fullscreen, transfers, pressure refusal,
  crash reclamation and readmission. Publish measured capacity by workload.
  Run M4–M5, including dialog menus and exhausted popup reservations.

## D · Permissions, actions and accessibility

- [x] **D1 Policy.** Connect appd access, optional requests, policy store
  and consent to real session targets. Test grouped approval, quiet denial,
  revocation, background limits, replacement, storage failure and account
  changes. Test protected prompt input against competing clients.
- [x] **D2 Extensions.** Exercise shortcuts, inspection, window management,
  capture, automation and accessibility with least privilege. Verify
  trusted stop, revocation during actions, closed targets, secret fields,
  overlays, login, lock and administration. Keep local commands private
  unless explicitly exported. Run M3 and M5 with access revoked.

## E · Exchange, public documents and Sumi Edit

- [x] **E1 Exchange.** Connect appd picker, files and exchange to two
  independently installed clients. Cover text and rich offers, drag copy
  and move, Open With, defaults, cancellation, dead providers, incomplete
  destinations and account changes. Confirm source retention on failed moves.
- [x] **E2 Documents.** Add the Sumi document API and Kami DocumentApp.
  Test cold open without a blank window, multiple opens, identity
  deduplication, conflict detection, Save As, denied destination, failed
  publication, shared dirty state, deferred quit, cancellation and logout.
  A console test exercises the same provider without Kami.
- [x] **E3 Edit.app.** Package Rust std Sumi Edit using public crates and
  A4 tooling. Implement the [editor slice](../specs/2026-12-16-sumi-phase9-11-desktop-design.md#5-documents-and-sumi-edit).
  Test Unicode and multi-line edits, undo/redo, find/replace, tab reorder,
  multi-window close, syntax highlighting, large files and M1–M5.
  Verify folder browsing never enables project commands. Keep project
  execution and the sample build simulation out of the shipped editor
  pending the project design. Measure cold start, idle CPU and memory,
  typing latency and interaction during slow I/O.

## F · Shell and visual completion

- [x] **F1 Windows and shell.** Update windowd and `sumi-shell/src`
  against [mockups 06–10](2026-12-15-sumi-kura-desktop-roadmap.md#5-visual-acceptance-checklist).
  Check decorations, resize, maximise, title and focus, switcher,
  workspace/task overflow, favourites, app and PATH search, reviewed
  command drafts, tray and notification actions. Run M6. Keep destinations
  tied to installed apps. Document visual deviations per mockup.
- [x] **F2 Protected UI.** Coordinate with GPU before editing dispd.
  Check mockups 01–05 and 13, including full-output greeter, pointer,
  keyboard layout, lock, switching, no console flash, F12 log, no-pool
  state, shutdown and restart. Run login, faults and power checks.

### Context menu acceptance

| ID | Exercise | Required result |
| --- | --- | --- |
| M1 | Secondary click inside and outside text selection, on a multi-selected tree and inactive tab | Correct selection and target, no accidental activation or edit |
| M2 | Menu key, Shift+F10, arrows, type-ahead, submenu, Enter and Escape | Keyboard-only use, accessible state, one invocation, focus restored |
| M3 | Compare shortcuts, toolbar, menu bar and context menu. Change selection, permissions or close target before execution | Matching validation, disabled stops, stale request cancelled, no fallback to another document |
| M4 | All screen edges, scaling, long labels, dialog, panel, nested list and exhausted child slot | Reachable rows, correct work-area placement, bounded fallback, no stuck grab |
| M5 | Outside click, parent death, seat switch, lock, workspace change, logout, protected prompt | No click-through, leaked selection, retained authority or orphan popup |
| M6 | Frame, task, launcher, favourites and tray, including dead icon owner | Correct window or installation and no shell authority granted to apps |

## G–J · Persistence, live updates and qualification

- [x] **G Sessions.** Reboot on the same disposable disk. Check apps,
  settings, grants, geometry and opt-in document restore. Change output
  size, replace a bundle, revoke access and switch users. Check no
  command replay. Fail state reads, fill disk during logout and interrupt
  publication around rename. Inspect remounted state.
- [x] **H Watches.** Subscribe to Stage 5 changes on both roots. Cover
  initial scan races, add, update, removal, event loss, overflow, restart
  and bounded rescan. Repeat A1 replacement tests while delivering stale
  launcher choices. Verify independent launch-time checks.
- [ ] **I Recovery.** Run loss of GPU and fallback, broker and compositor
  failure, service restart and all startup modes. Repeat with Stage 6
  missing and degraded pools, rescue to independent console and normal
  boot after recovery. Keep unavailable Stage 6 rows explicitly blocked.
- [ ] **J Qualification.** On recorded combined revisions repeat each
  [G1–G12](../specs/2026-12-14-sumi-phase9_1-graphical-api-design.md)
  and [L1–L11](../specs/2026-12-14-sumi-phase9_1a-application-lifecycle-design.md)
  case and M1–M6. Run a long session with repeated user changes, pressure,
  redraw, input, logout drain and recovery. Compare median/p95 and peaks
  against 0 and C. Repeat the external developer workflow with Sumi Edit,
  Suzuri and an unrelated app. Attach per-case results, visual evidence,
  regressions, missing assets and unresolved dependencies to the release
  review. Keep Phase 10-only walkthroughs separate. Development startup
  does not imply release approval.

## K · Visual conformance

On 18 December the owner found that the Sumi menu, the bar's tray and
the login screen do not follow the
[mockups](2026-12-15-sumi-kura-desktop-roadmap.md#5-visual-acceptance-checklist).
A strict review of mockups 01–10 and 13 then compared every visible
element with the captures of aca0f966 (1920×1200 desk) and the 1280×800
login run on 924833c9. F1 and F2 passed on function. They did not reach
visual conformance. Deviations that the ledger records as intentional
count as gaps unless the owner approves them. The
[design](../specs/2026-12-06-desktop-design.md) decides the menu layout
and its vertical strip (§8.4). Decision 12 records the owner's
confirmation of the other proposals the gaps rely on.

- [x] **K1 One system.** Make dispd's screens match the desktop:
  bar, proportional text, pointer, dialogs and backdrop (V03, V04, V05,
  V13). The restyled bar and dialogs stay drawn by dispd and keep
  `■ login` and `■ admin` (D8, A7), plus the red rim on admin and
  consent screens (decision 3).
- [x] **K2 Sumi menu and bar.** Build the §8.4 menu and fill the tray
  inside the real bar (V06-1, V06-2, V07).
- [x] **K3 Windows, launcher and switcher.** Fix frames, placement,
  window menu, launcher and switcher against mockups 06, 08 and 10
  (V06-3 to V06-9, V08, V10).
- [x] **K4 Toolkit and theme.** Complete the widgets, masks, fonts and
  layout against mockup 09 (V09).
- [ ] **K5 Review.** Capture every screen below at 1280×800 and
  1920×1200 on both architectures. Compare each element with its mockup
  and record the owner's decision per difference. Gaps that wait for
  Phase 10 or Stage 6 stay separate.

### Owner decisions, 18 December

1. **Layout selector.** Move it out of the login box into the bar of the
   login screen as a small layout indicator. F8 still cycles it. Shut
   down… takes the freed slot.
2. **Restart.** The menu shows Lock, Log out and Shut down…. The Shut
   down… dialog offers Shut down and Restart. Restart stays a separate
   fixed power action under O2, whichever program draws the dialog.
3. **Admin and consent screens.** Show both as a regular framed dialog,
   like an ordinary program's window, over the desktop's last frame on
   F6, with a red rim around the whole screen. On a console the console
   stays visible behind the dialog. dispd still draws dialog, rim and
   bar and keeps compositor input and presentation blocked (D7j). The
   admin box keeps `■ admin` in the bar, takes keys only, and the mouse
   goes nowhere; the arrow may be drawn but stays inert (A7). The
   consent sheet keeps its own "■ app permissions" mark and its pointer
   answers inside the sheet. On F6 this replaces the blanked screen, so
   A7, D7j and their checks change first. A full-screen program could
   draw a fake rim while no dialog is up, as it can fake the status row
   today. Record that limit in A7.
4. **Focus.** Replace the seal-red focus outline with the theme's grey
   outline colour.
5. **Console row.** Keep "12 log". The left side shows "■ Sumi · host"
   while no prompt holds the screen. While logind's login dialogue
   (`login:` and `password:`) or dispd's admin box holds input, it reads
   `■ login` or `■ admin` (D8, A7). While the consent sheet is up it
   keeps reading "■ app permissions". This supersedes mockup 04, whose
   row shows "■ Sumi · sumi" at the login prompt.
6. **Switcher.** Remove the header and counter.
7. **Tray.** Ship no system indicators in 9.11: Sumi has no network
   service and no battery driver yet. The tray box shrinks to nothing
   while empty and shows items that programs register, such as the
   driver warning. A test client in the test image only registers an
   icon to prove the tray inside the real bar.
8. **Phase 10 entries.** Leave Files, Settings and Devices out of the
   menu until their applications exist. Sumi Edit takes the Notes
   favourite.
9. **Resize.** Remove the visible grip. Windows resize horizontally and
   vertically from their borders and diagonally from their corners.
10. **Field values.** Use Mono for the text inside input fields
    everywhere, with proportional labels, as in the mockups.
11. **Shut down before login.** Shut down… on the greeter and the lock
    screen opens dispd's protected box with an editable User field for
    an administrator's name and a password field, and offers Shut down
    and Restart (decision 2). dispd raises this request itself,
    identified by its own stamp; no other caller may. The greeter has no
    session ticket, and the locked user's ticket does not authorise
    another person. So O2, D7j and their checks change first, and A6 and
    A7 for the typed administrator name. The new rule keeps login's
    failure delay, gives one error for an unknown name, a
    non-administrator and a wrong password, and checks the typed name
    against the administrator group.
12. **Design proposals.** Build them as the mockups show, except where
    decision 5 keeps the marks and "12 log": §7.2 status row content,
    the §8.6 cascade and title mark, the §8.4 default favourites with
    Super+Enter, and the §8.2 greeter as decided in 1 and 11.

### Gaps that must close in 9.11

**Trusted screens (greeter, lock, admin, consent)**

- **V03-1** Draw the desktop-style bar on F6 before login and while
  locked: ensō, "Sumi" and the host name on the left, `■ login` while the
  form holds input (D8), sunken date box on the right. Replace dispd's
  console status row there.
- **V03-2** Render dispd text in Plex Sans 13, titles in SemiBold. Field
  values follow decision 10. This needs a trusted proportional text
  path in dispd.
- **V03-3** Add Shut down… left of Log in on the greeter and lock
  screens, routed through privd under the rule of decision 11.
- **V03-4** Use the desktop's arrow on every dispd screen. Remove the
  hollow wedge and the consent crosshair.
- **V03-5** Move the layout selector out of the login box into the
  login screen's bar as a small layout indicator that F8 still cycles.
  Shut down… takes the freed slot (decision 1).
- **V03-6** Pad the "Login incorrect" and Checking… line inside the box.
- **V03-7** Ring default buttons with the theme's 1 px outline instead
  of a 2 px ink border.
- **V03-8** Draw the desk hint ("Ctrl+Alt+F1–F5 …") in Plex in the
  mockup's dim colour.
- **V03-9** Show the user field as fixed while locked.
- **V13-1** Replace the admin text box with the mockup 13 dialog
  (decision 3): title bar with seal, app icon, program and action in
  bold, dim scope line, fixed User field (editable only in the Shut
  down… box of decision 11), bullet Password field, Cancel and default
  Allow. The box keeps keyboard-only answers and one wrap check shared
  by privd and dispd. Changing its size, wrapping or input changes A6
  and A7, and their checks, first.
- **V13-2** Draw the red screen rim over the desktop's last frame, or
  over the console, behind admin and consent, as decision 3 sets out.
- **V13-3** Name the requesting program instead of "session N". Take
  its name and icon from privd's trusted stamp or the app's installed
  identity, never from the request (A6).
- **V13-4** Restyle the consent sheet to match V13-1's look, with the
  same backdrop and rim. It keeps its own mark and pointer answers
  (decision 3).

**Consoles**

- **V04-1** Show "■ Sumi · host" on the left of the status row while no
  prompt holds the screen, and `■ login` or `■ admin` while one does
  (decision 5).
- **V04-2** Draw the current console inverted with equal cells and rule
  separators (decision 12).
- **V04-3** Keep "12 log" in the row (decision 5) and style it like the
  console cells.
- **V04-4** Colour the host name in the console banner as in mockup 04.
- **V05-1** Print the dim "last login … on console N" line.

**Desktop, frames and bar**

- **V06-1** Size the tray box to its contents instead of a fixed 160 px,
  collapsing while empty (decision 7).
- **V06-2** Host tray items inside the real bar and capture them there.
- **V06-3** Draw the seal square on the active window's title and no
  mark on inactive ones (decision 12). Remove the checker icon.
- **V06-4** Use "App — document" titles, for example "Suzuri — ~/src".
- **V06-5** Remove the resize grip and its dark block. Resize from the
  borders and corners (decision 9).
- **V06-6** Match frame button glyph size and weight to the mockup.
- **V06-7** Cascade new windows from the top left of the work area, as
  mockup 06 shows (decision 12).
- **V06-8** Keep snapped and maximised windows off the bar. Keep the bar
  visible under the switcher, launcher and gallery.
- **V06-9** Restyle windowd's window menu: Plex, selection colour, frame
  kept, right-aligned accelerators, Close last.

**Sumi menu**

- **V07-1** Replace the header row with the vertical strip: light ensō
  and "SUMI" bottom-to-top (§8.4).
- **V07-2** Add favourites from launcher pins, Terminal first with
  Super+Enter (decision 12).
- **V07-3** Add "Launch…  Super+Space".
- **V07-4** Session group "Lock", "Log out" and "Shut down…" in the
  mockup's wording. Restart moves into the Shut down… dialog (decision
  2).
- **V07-5** Add a separator row type and etched separators between
  groups.
- **V07-6** Remove the desktop and open-window rows. The bar and switcher
  hold them.
- **V07-7** Draw accelerators as a right-aligned dim column.
- **V07-8** Size the menu to its content, about 268 px wide, without the
  10-row cap. Start the highlight on the first entry.
- **V07-9** Use the selection colour #4A4A47 for highlighted rows in the
  Sumi menu, task menu, launcher and switcher. K2 owns this change for
  all four.

**Switcher and launcher**

- **V08-1** Remove the switcher's header and counter (decision 6).
- **V08-2** Fit the switcher's height to its rows.
- **V08-3** Show the workspace as a right-aligned column and real titles
  without instance prefixes.
- **V10-1** Place the launcher near the top middle without a title row.
- **V10-2** Give the search field a "›" prompt, 16 px UI font and caret.
- **V10-3** Use rows of 30 px, up to eight, dim right-aligned origin and
  accelerators. Fit the panel to its results.
- **V10-4** Emphasise matching letters in SemiBold instead of
  underlining whole names.
- **V10-5** Add the dim key footer and Shift+Enter.

**Toolkit and theme**

- **V09-1** Add menu bar, checkbox, radio button, progress bar, status
  colours, pressed state and ringed default button.
- **V09-2** Apply decision 10's font rule to field values in Kami and
  the greeter.
- **V09-3** Mask Kami passwords with bullets.
- **V09-4** Draw focus with the theme's grey outline (decision 4).
- **V09-5** Ship CJK and Arabic fallback fonts.
- **V09-6** Stop Kami `Row` from stretching buttons across its cross axis.
- **V09-7** Size the gallery to its content at 2× so it does not clip.
- **V09-8** Extend the gallery to every theme role and ANSI 0–15.

### Gaps for Phase 10 or Stage 6

IDs ending in B wait for a Phase 10 application. IDs ending in C wait
for KuraFS Stage 6.

- **V07-B1** Add the Files favourite when Files exists. Sumi Edit holds
  the Notes favourite until Notes exists (decision 8).
- **V07-B2** Add Settings and Devices when their applications exist
  (decision 8).
- **V06-B1** Compose mockup 06 with real Files and Notes in Phase 10.
  For 9.11 use Suzuri, Edit and a third application.
- **V13-B1** Admin request from Devices with its icon.
- **V10-B1** Program icons and descriptions in launcher rows.
- **V01-C1** Capture the graphical boot at both sizes on both guests.
- **V02-C1** Show the boot log as in mockup 02, with an aligned table,
  coloured status, ready time and routing line.
- **V02-C2** Decide whether mockup 02 covers the F12 log or the boot-time
  log. Capture both, including the no-pool and rescue cases.

### Captures for K5

1. Every login-run screen at 1920×1200 on a current revision.
2. Graphical boot at both sizes.
3. The Sumi menu of an ordinary signed-in user.
4. Greeter, lock and admin with a partly typed mask, and cancellation.
5. Mockup 06 composition as an ordinary user, with three real windows
   and tray items in the bar.
6. Launcher and switcher over that desktop with mixed installed and PATH
   results.
7. Gallery and controls in a session with the bar, including hover,
   pressed, disabled and inactive states.
8. The pointer over greeter, desktop, admin (drawn, inert) and consent
   in one run.
9. Log-out and power confirmations.

## Verification commands

Existing entry points from the repository root. Start focused, then run
the affected guest profiles on both architectures. Add new checks to the
runner as each milestone lands. The planned Cargo plugin is not present
on the base revision.

```sh
cargo xtask applications-check --arch aarch64
cargo xtask editor-check --arch aarch64
cargo xtask applications-check --arch x86_64
cargo xtask editor-check --arch x86_64
cargo xtask doctor --arch aarch64
cargo xtask doctor --arch x86_64
cargo test --manifest-path user-std/Cargo.toml -p kami -p sumi -p sumi-app -p sumi-bundle -p sumi-ui -p appd -p windowd -p sumi-exchange -p suzuri -p sumi-shell --lib --tests
cargo xtask desktop --headless
cargo xtask desktop --terminal --headless
cargo xtask desktop --login --headless
cargo xtask desktop --faults --headless
cargo xtask desktop --control --headless
cargo xtask desktop-power
cargo xtask shutdown-boot
cargo xtask doom-boot
cargo xtask test --all-arch --jobs 1
```

Append `--arch x86_64` or `--arch aarch64` to individual guest runs.
Record optional Doom configuration and accelerator availability. Use the
[architecture guide](../../arm64.md) for cross-guest and HVF requirements.

| Milestone | Revision and guest | Evidence | Result |
| --- | --- | --- | --- |
| 0.1 | 110f390e · AArch64 | Baseline above, recorded in ca5d7b2f | Pass |
| 0.2 | This change · AArch64 and x86_64 | Paired measurements and fault check above | Pass |
| A1 | This change · AArch64 and x86_64 | 646 host tests and both headless terminal walkthroughs including verified runtime checks | Pass |
| A2 | This change · AArch64 and x86_64 | 731 host tests, desktop and login on both guests, x86_64 terminal | Pass, optional Doom unavailable |
| A3 | This change · AArch64 and x86_64 | 272 host tests including M1–M3, cross-built examples and both terminal walkthroughs | Pass |
| A4 | This change · AArch64 and x86_64 | 474 host tests and external Cargo walkthrough on both guests | Pass |
| A5–E3 | Both architectures | [Integration results and prior runs](2026-12-16-sumi-phase9-11-verification.md) | Pass |
| F1 | Both architectures | Frame menus, workspace, launcher and visual checks in the ledger | Pass on function, visual conformance in K |
| F2 | Both architectures | [Greeter, pointer, lock, consoles, faults and authenticated power](2026-12-16-sumi-phase9-11-verification.md#combined-shell-and-application-checks) | Pass on function, Stage 6 rescue in I, visual conformance in K |
| G–H | Both architectures | Remounts, logout failure, catalogue and storage restart | Pass |
| I | Both architectures | GPU fallback and service failures | Blocked on Stage 6 rescue |
| J1–J3 | b7c36d7d–924833c9 · Both architectures | Guest checks for worker document I/O, deferred close, frameless recovery, alternating logins, prompt counts, panel reflow, installed observers, translated controls and quiet mode, all exercised in J4. Nested menus have host tests only | Pass |
| J4 | 924833c9 · AArch64 and x86_64 | [Quiet timing, soak, stress, applications and external workflow](2026-12-16-sumi-phase9-11-verification.md#j4--qualification-on-924833c9) | Pass, Stage 6 rows blocked |
| J | Both architectures | [Per-case evidence and gaps](2026-12-16-sumi-phase9-11-verification.md#j--graphical-and-lifecycle-cases) | Partial: Stage 6 rows blocked, release pending |
| K | Both architectures | [Visual conformance gaps](#k--visual-conformance) from the review of 18 December | Open, owner decisions recorded |
