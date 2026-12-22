# Sumi roadmap — Kura handoff, desktop completion and applications

[Full Sumi roadmap · Phases 1–16](../specs/2026-12-06-os-design.md#7-roadmap-phases-each-ends-in-something-visible)

**KuraFS Stage 7 integration · main at `8b73c696` and Stage 7 at `60b202ea`**

**Next visual review is 9.11 K5** after the K2–K4 implementation. Recovery and
release qualification remain open. For storage, the
[Stage 7 plan](2026-12-21-sumi-kura-stage7-plan.md) records the implementation
and the [evidence map](2026-12-21-sumi-kura-stage7-evidence.md) lists the
checks still needed for qualification.

Checked items record work on main. Release decisions are tracked separately
in the [desktop review](../../desktop-release.md) and
[visual checklist](#5-visual-acceptance-checklist).

- [x] **Kura Stages 1–5 and shutdown.** Integrated the sealed system,
  graphical startup, history, watches and interactive restore. The
  post-Stage 5 review and recovery fixes landed in `14ac1ff6`.
- [x] **ARM64 and x86_64 desktop integration.** Both targets share the
  Stage 1 graphics path (`5cc9875c`). See the [ARM guide](../../arm64.md).
- [x] **Graphics 1.5.** VirtIO 2D landed in `a2a56e38`. VirtIO with the
  cursor plane became the default in `2ad68a9b`.
- [x] **Kura Stage 6 merge** (`4c4dfb3d`). The agreed stopping point was
  6K-6a, covering export selection and planning. Guest qualification is open.
- [x] **Desktop 9.11 through H and the K1–K4 implementations.** See the
  [desktop milestones](#desktop-milestones) for the remaining work.

### Longer-term order

Finish the desktop and [Phase 10 applications](#4-proposed-phase-10--desktop-applications).
The GPU work originally scheduled after applications has already begun.
[Physical hardware, Mesa and Vulkan](2026-12-16-sumi-graphics.md#stage-2)
remain deferred pending a separate request. Networking precedes software
distribution and package management, and
[local intelligence](#6-local-intelligence-after-network-integration)
depends on networking. Applications precede the installer.

**Numbering.** In the current roadmap, KuraFS is Phase 8, the desktop is
Phase 9 and desktop applications are Phase 10. The older Kura design,
plan filenames and Git branches call Kura *Phase 10*. Use the Kura stage
number when referring to those sources. The older “10b” storage work is
separate from the application milestones below.

## 1. KuraFS

### Order after Stage 4

- [x] [Stage 5 A–L](2026-12-15-sumi-kura-stage5-plan.md) and
  [M · Interactive restore](2026-12-15-sumi-kura-stage5-m-restore-plan.md).
  See M.7 for the shared `sumi-recovery` evidence and the
  [operator guide](../../kura.md) for bounded purge.
- [x] Stage 6 landed integrity checks, repair, scrub, status, rescue
  startup and parts of recovery and provisioning. The final tree had
  host checks and guest builds only. No guest suite ran at merge.
- [x] [S3](2026-12-21-sumi-s2-baseline.md#s3-follow-up) covered the seven
  host failures. The [owner decisions](../specs/2026-12-21-sumi-kura-stage7-design.md#owner-decisions)
  settle the recovery and retention questions.
- [x] **Stage 7 implementation.** The [recovery design](../specs/2026-12-21-sumi-kura-stage7-design.md)
  covers the independent console, protected reads, menu export, trial
  decisions and guarded rewind. The implementation also includes preserving
  reinstall, blank-disk installation, first boot, Edit provisioning, storage
  warnings and the [manual qualification runner](../../engineering/kurafs/qualification.md).
  Erasing an existing installation stays with the dedicated installer.
- [ ] **Stage 7 verification.** Repeat focused host and guest checks,
  including `desktop_editor_bundles`. Complete the
  [qualification matrix and addendum](2026-12-21-sumi-kura-stage7-qualification.md)
  on one revision. Full suites and 6N campaigns remain held.

Later work also includes the update service, second pools, adopt, send,
serial rescue and configurable health notification actions after networking.

<details>
<summary>Historical Stage 4 handoff and integration review · 15 December 2026</summary>

Claude paused during Task 11. The table records the two branches and
working files **at handoff**, before integration.

| Checkout | Branch and revision | State |
|---|---|---|
| `/Users/jeffrey/dev/os` | `main` · `7d689898` | Kura Stages 1–3 integrated |
| `/Users/jeffrey/dev/os/.worktrees/phase10-stage4` | `phase10-stage4` · `38d6bdbe` | 15 commits ahead of main. Task 10 committed. Task 11 appears to be in progress across 16 changed files, including the staged deletion of `user-std/kurafsd/src/mem.rs`. |
| `/Users/jeffrey/.codex/worktrees/phase9-1/os` | `codex/phase9-1-graphical-api` · `17467495` | Desktop through 9.10 plus the local login change. Normal boot remains console-first. |

### Stage 4 integration record

Read the [Kura design, especially §19 and §23](../specs/2026-12-11-sumi-phase10-kurafs-design.md),
[Stage 4 build record](2026-12-14-sumi-phase10-stage4-system-on-kura.md#rulings-made-during-the-build)
and [follow-ups](2026-12-14-sumi-phase10-followups.md).

1. `11bd3c5b` combines the committed work through Task 10 with desktop
   startup. The early graph supplies storage, display and devices. The
   second stage loads from sealed Kura before starting login services.
2. `a6807b6e` incorporates the complete staged and unstaged handoff,
   including the deletion of the RAM fallback. It preserves the log
   screen without a pool and respects an earlier display switch.
3. `839d93e0` adds command and library search under `/usr`. Privileged
   starts retain their restricted command and loader paths.
4. The integration branch boots graphical login by default. A local
   Doom installation adds a Sumi menu action. The Stage 4 build record
   tracks the combined checks and remaining review items.

### Shutdown integration, 15 December 2026

The [shutdown design](../specs/2026-12-14-sumi-shutdown-design.md)
now covers both service stages and the authenticated desktop. The
[operator guide](../../desktop.md) covers the menu and Fude. Review
`shutdown-boot` and `desktop-power` with the Stage 4 changes.
K1 subsequently added shutdown to the greeter and lock screen.

### Integration review checklist

At handoff, 20 paths changed on both committed branches relative to main.
Including the unfinished Kura work brings the overlap to 24 paths.
These counts identify shared files, not predicted merge conflicts.
Recompute them when the branches change.

- Reconcile R95's removal of the old system image and `sysfsd` with
  desktop image assembly, service startup order and the early boot set.
- Keep raw disk access isolated to `kurafsd`. Check the sealed runtime,
  executable and library versions, and directory restrictions on every
  backend, including `GetSlice`, `GetSnapshot` and their fallbacks.
- Preserve the private per-user `appd` storage leaf across remounts.
  Verify that applications and other users cannot access it. Recheck
  replacement during launch, permission invalidation and storage failure.
- Recheck the no-pool log screen alongside the graphical splash, F6 login
  and F12. Measure the combined service budgets with five text sessions
  and a busy desktop on the 512 MiB machine.

</details>

## 2. What the desktop already does

The [Phase 9 master plan](2026-12-14-sumi-phase9-desktop-master.md),
[release review](../../desktop-release.md) and [operating guide](../../desktop.md)
record the implementation and its limits. The [graphical API](../specs/2026-12-14-sumi-phase9_1-graphical-api-design.md)
and [application lifecycle](../specs/2026-12-14-sumi-phase9_1a-application-lifecycle-design.md)
remain the governing contracts.

- The authenticated image has a graphical login, lock and logout, four
  workspaces, a bar, launcher, tray host, switcher, Suzuri with Fude,
  direct graphical executables and application-requested fullscreen.
  `windowd` is the window server. `dispd` owns protected interaction.
  `appd` brokers applications for the authenticated session.
- `cargo xtask run` uses local accounts and persistent storage for the
  desktop and `--console`. The interactive `desktop --login` command
  builds a disposable disk from the same local seed. Scripted desktop
  checks use test accounts on separate disks.
- With the local engine and WAD configured, **Sumi → Doom** opens a
  dedicated Suzuri game window. The game uses terminal pixel borrowing.
- Fude and the launcher use the installed application catalogue.
  [Sumi Edit](../../desktop.md#install-and-open-an-application) comes
  preinstalled only on fresh x86_64 `desktop --login` disks. Other
  launch paths require installation if Edit is absent.
- The 8 GiB login profile admits five ordinary applications alongside
  the shell, with six window roots total. The small test profile retains
  the two-family limit.
- The 9.10 regression passed all eight desktop boot checks on `681cd5b4`.
  The subsequent account change passed 213 runner tests, an interactive
  VM check with a temporary local account and the scripted login boot.
  Those results predate the combined runs in the Stage 4 record.

<a id="3-proposed-phase-911--finish-the-desktop"></a>
## 3. Phase 9.11 — finish the desktop

### Desktop milestones

The [design](../specs/2026-12-16-sumi-phase9-11-desktop-design.md),
[implementation plan](2026-12-16-sumi-phase9-11-desktop-plan.md) and
[verification record](2026-12-16-sumi-phase9-11-verification.md)
supersede the original proposal.

- [x] **0 and A–B.** Opt-in frame diagnostics, ordinary Rust and C
  application launch, Cargo tooling, catalogue and installation management.
- [x] **C–D.** Window admission, permissions, actions and accessibility.
- [x] **E–F.** Data exchange, document API, Sumi Edit, shell and
  protected UI functionality. Visual conformance has its own review.
- [x] **G–H.** Session persistence and live catalogue updates.
- [x] **K1 implementation** (`34048552`). Restyled login and lock,
  framed admin and consent dialogs, frozen backdrop, shutdown controls
  and status row placement.
- [x] **K2 implementation** (`e7ad3cce`). Match the Sumi menu and bar to the design and populate the tray.
- [x] **K3 implementation** (`06a11d5f`). Correct frames, placement, window menu, launcher and switcher.
- [x] **K4 implementation** (`7497939a`). Complete widgets, masks, fonts and layout.
- [ ] **K5.** Compare captures at 1280×800 and 1920×1200 on both
  architectures. Record owner decisions on differences, including K1.
- [ ] **I · Recovery.** Exercise GPU fallback, service failures, startup
  modes, missing and degraded pools, rescue console and return to normal boot.
- [ ] **J · Qualification.** Close the [case ledger](2026-12-16-sumi-phase9-11-verification.md#case-ledger)
  and long-session checks. J4 (`00629387`) records results on `924833c9`,
  before the Stage 6 and K1 merges.

**Acceptance goal.** A developer builds an ordinary Rust `std` application
for Sumi, packages a Sumi App Bundle (`.app`), and launches it through
Fude or the launcher. It can exchange data, respond to user commands and
quit cleanly without a per-application change to the OS.

### Details that belong to the desktop

The original [desktop design §8](../specs/2026-12-06-desktop-design.md)
and [owner wishlist](../../desktop-wishlist.md) guide these choices.

- **Windows.** Match the active red seal, three title buttons, title
  weight, bevels, borders, resize cues, cascading and dialog placement.
  Test double-click maximise, pointer resize, focus, recovery from a
  hung client and the fullscreen override. Retain custom application skins.
- **Bar and Sumi menu.** Match the bottom row, occupied workspaces,
  task order, pressed state, overflow, tray icons and account/date/time.
  Use the upward menu with the dark vertical SUMI strip and ensō,
  pinned favourites, Launch, Settings, Devices, Lock, Log out and
  Shut down. Keep browsing installed bundles in Files. Show only working
  destinations as apps arrive.
- **Launcher and switcher.** Search installed programs and executables
  on the user's path. Show icons, origin, highlighted matches, useful
  ordering and keyboard hints. Support starting a command-line program
  in a terminal. Preserve review before executing a typed command draft.
  Show meaningful titles and workspace numbers in the switcher.
- **Controls.** Use mockup 09 for metrics and states of buttons, fields,
  checkboxes, radio buttons, scrollbars, dropdowns, groups, toolbars,
  menus and dialogs. Check focus, hover, pressed, disabled and inactive
  states. Use IBM Plex Sans for standard UI and JetBrains Mono for terminal
  text as shown in the references. Review glyph coverage and scaling.

See the [desktop guide](../../desktop.md) for current Fude commands,
including `app list`, `app list --running` and `app permissions`.

<details>
<summary>Original 9.11 proposal and frame logging baseline · 15 December 2026</summary>

This historical proposal uses the original milestone labels. Use the
desktop milestones above for current scope and progress.

| Milestone | Work and evidence |
|---|---|
| Cleanup · Frame diagnostics | On returning to desktop work after Kura, make per-frame timings opt-in. In `windowd::Client::shown` deliver the frame callback without a normal-session log write. Skip timing-only clock reads and bookkeeping while disabled. Preserve errors. Move `xtask/src/desktop.rs` frame assertions to explicit test diagnostics. Exercise continuous redraw and resize with logging off and on, check callback delivery and compare latency and serial output. |
| A · General launch | Generalise the authenticated broker beyond Suzuri. Use one launch path for Fude, the launcher and other apps. Verify single and multiple instances, reopen, activation, clean exit, crash reporting and standalone ELF execution. |
| B · Discovery and management | Make `/applications/Suzuri.app` and per-user installations browsable. Handle installation, replacement, removal, duplicate identities, default associations and grant invalidation. Support explicit refresh before live watches. Requires the Stage 4 views for installed apps. |
| C · Window capacity | Replace the two-family cap with measured admission and per-app accounting. Exercise multiple windows per app, overlapping apps, workspace transfers, hidden windows and reclamation after crashes. Publish a capacity target from measurements on 8 GiB. |
| D · Permissions and programmability | Bring grouped approval, quiet denials, scoped revocation, background controls, shortcuts, inspection, window management, capture, automation and accessibility into authenticated sessions. Verify trusted stop controls and protected input against concurrent clients. |
| E · Cross-application work | Exercise rich clipboard offers, drag and drop, file associations, Open With, Open and Save dialogs, document handoff and failed moves. Cover cancellation, dead providers and authority expiry on account change. |
| F · Shell and visual completion | Finish window frames, icons, menus, launcher, switcher, bar, tray, notification actions, keyboard layout, session controls, shutdown and restart. Use the visual checklist below. |
| G · Persistent sessions | Build on the shared persistent disk and common home directories. Preserve applications, preferences, permissions, placement and opt-in restoration across reboots. Never replay previous shell commands. Depends on Stage 4. |
| H · Live discovery | Connect Stage 5 watches. Test add, update, removal, event overflow, restart, bounded rescan and launch-time revalidation. |
| I · Recovery and normal boot | Exercise Stage 6 rescue, full disk during logout, interrupted publication, device loss, broker and compositor failures, console recovery and all desktop startup modes. Require combined review before signing off graphical startup for release. |
| J · Release qualification | Repeat G1–G12 and L1–L11 from the API and lifecycle contracts on the integrated branch. Recheck input latency, memory, long sessions, logout drain, account changes, visual results and the full regression. Record outstanding failures explicitly. |

A graphical login test on 15 December emitted 1,010 `windowd` client-frame
lines out of 1,076 `windowd` lines. They occupied 99,142 bytes after
stripping terminal escapes. That sample measures log volume. Measure
frame latency separately with diagnostics off and on during cleanup.

</details>

## 4. Proposed Phase 10 — desktop applications

Build first-party graphical apps as ordinary Sumi App Bundles using the
same public APIs and lifecycle available to other developers. Keep
privileged operations in authorised system services. A missing shared
capability should be addressed in the platform and retested with an
independent client.

| Phase | Deliverable | What a user should be able to do |
|---|---|---|
| 10.1 | Shared application conventions | Use consistent menus, shortcuts, icons, Open, Save, Save As, preferences, About, recent documents, errors and confirmations. Navigate by keyboard and assistive tools. Reuse shared undo, exchange and restoration conventions. |
| 10.2 | Suzuri | See the current directory in the title and taskbar, zoom text, change colours and fonts, search and navigate scrollback, select and paste, use context menus and open multiple windows. Reuse a terminal session inside Files. Tabs remain a later enhancement. |
| 10.3 | Settings | Edit appearance, desktop, input and account preferences in the shared settings window. Preview, apply, cancel and persist changes. Show which changes require administration. |
| 10.4 | Devices | Inspect live hardware, driver identity, version, resources, restart policy, crash reports and logs. Open a failed device from a tray warning. Authorise supported restart and stop operations. |
| 10.5 | Files | Browse, filter, inspect and open files and bundles. Use history, the address bar, folder tree, sidebar, Details, Icons and List views, associations, properties, permissions, Trash and shortcuts. Embed the linked Fude shell. |
| 10.6 | File operations and Kura | Run cancellable jobs that survive closing Files. Use dual panes, undo, conflict decisions, custom actions, copy-on-write where supported, integrity data, earlier versions, comparison and restoration. Reuse Stage 5 M's shared recovery library for history, previews, diffs, plans and undo. |
| 10.7 | Sumi Edit and documents | Extend the Rust editor begun in 9.11. Edit text across documents and windows, find and replace, undo and redo, autosave, recover drafts and handle external changes. Reuse a public `sumi-document` provider for recent files, Kura versions and unsaved work at logout. |
| 10.8 | Notifications and extensions | Review history and actions in a notification centre. Manage tray utilities, background and startup apps, extensions and revocation. |
| 10.9 | Scripting and SDK | Publish the Rust SDK, expanded C bindings, templates, bundle tools, examples and compatibility guidance. Extend typed actions (I2) with permission-scoped object queries, properties and event subscriptions (I3). |
| 10.10 | Integration and release | Run the reference workflows with actual applications, live data and normal services. Review usability, visual fidelity, permissions, performance, persistence and recovery as one system. |

### Application details worth preserving

**Settings.** Use a category list on the left, the selected page on the
right and OK, Cancel and Apply at the bottom. Include Appearance with
Sumi, Sumi Light, Sumi Dark, preview, duplication, fonts and cursor
blink. Include Desktop, Keyboard, Mouse, Display, Date & time, Users &
groups, Startup, a Devices link and About. An **Applications** page for
bundles, defaults and permissions is a proposed addition to mockup 11.

**Files and Fude.** Use one shell host interface for Suzuri's title and
the linked shell in Files. Super+J toggles the embedded pane. A shell
directory change navigates Files. Navigating Files changes the shell
directory at its next prompt, preserving running commands. Expose the
selection as separate arguments through `$sel`. Support path completion,
an explicit command mode and Shift+Enter for a separate terminal.
Resolve ambiguous paths and command execution against the agreed
command-review policy before implementing the address bar.

**Files and Kura.** Each pane keeps its own location. Tab changes focus,
F5 copies and F6 moves to the other pane. A per-user operations service
owns progress, pause, cancellation and conflict decisions for the job.
Support Trash, undo and user-defined actions. Display snapshot origin,
date and integrity evidence. Verify restore and replacement failure on
a disposable volume before enabling them on user data.

**Editor decision, 16 December.** Sumi Edit replaces the planned Notes
application. See the [Rust API study](../specs/2026-12-16-sumi-editor-app-review.md).
The commands below assume the proposed Edit.app bundle name. Native Rust development
through packaging and distribution on Sumi is a longer-term goal.

**Scripting.** The following illustrates the intended workflow. The
verbs, argument types and permissions need a design review.

```sh
app run Edit
app send Edit new-document
app send Edit insert-text "Hello from Fude"
app send Files open ~/Documents
app list --running
```

## 5. Visual acceptance checklist

Use the [original mockup index](../specs/2026-12-06-desktop-mockups/index.html)
and the PNGs linked below. The boxes track **final integrated review**.
An unchecked box can already have working components. Record the build,
resolution, reference, guest capture, deviations and decision for each.
Keep passwords and private data out of captures.

- [ ] [01 · Graphical boot](../specs/2026-12-06-desktop-mockups/png/01-graphical-boot.png) · 9.11 I — Logo, boot handoff, Escape to the log and no spurious console flash.
- [ ] [02 · Boot log](../specs/2026-12-06-desktop-mockups/png/02-boot-log.png) · Kura 4, 9.11 I — Readable progress and failures, no-pool message, F12 and return.
- [ ] [03 · Desktop login](../specs/2026-12-06-desktop-mockups/png/03-desktop-login.png) · 9.11 F/I — Protected login and lock, field focus, hidden password, clock, hints and shutdown action.
- [ ] [04 · Console login](../specs/2026-12-06-desktop-mockups/png/04-console-login.png) · 9.11 I — F1–F5 remain available with correct prompts and independent sessions.
- [ ] [05 · Console session](../specs/2026-12-06-desktop-mockups/png/05-console-session.png) · 9.11 I — Terminal layout, status row, colours and switching back to F6 under load.
- [ ] [06 · Desktop](../specs/2026-12-06-desktop-mockups/png/06-desktop.png) · 9.11 C/F, 10.10 — Three independently usable windows, real titles, frame buttons, focus, taskbar, tray and clock.
- [ ] [07 · Sumi menu](../specs/2026-12-06-desktop-mockups/png/07-sumi-menu.png) · 9.11 F, 10.10 — Vertical branding and favourites, menu grouping, pointer and keyboard activation, working destinations.
- [ ] [08 · Window switcher](../specs/2026-12-06-desktop-mockups/png/08-super-tab.png) · 9.11 F — Titles, selection, workspace labels, switching and cancellation.
- [ ] [09 · Theme sheet](../specs/2026-12-06-desktop-mockups/png/09-theme-sheet.png) · 9.11 F, 10.1 — Palette, type, bevels, spacing, focus states and widget interaction.
- [ ] [10 · Launcher](../specs/2026-12-06-desktop-mockups/png/10-launcher.png) · 9.11 B/F/H — Search results from installed programs and PATH, matching text, icons, source and launch keys.
- [ ] [11 · Settings](../specs/2026-12-06-desktop-mockups/png/11-settings.png) · 10.3 — Category layout, live preview, apply, cancel, administration and persistence.
- [ ] [12 · Devices](../specs/2026-12-06-desktop-mockups/png/12-devices.png) · 10.4 — Live state, driver details, crash history, restart and tray warning.
- [ ] [13 · Administrator prompt](../specs/2026-12-06-desktop-mockups/png/13-admin-prompt.png) · 9.11 D, 10.4 — Protected prompt with correct action and requester, cancellation and no capture or input leakage.
- [ ] [14 · Files](../specs/2026-12-06-desktop-mockups/png/14-files.png) · 10.5 — Menus, toolbar, filter, sidebar, address bar, listing and status.
- [ ] [15 · Files with shell](../specs/2026-12-06-desktop-mockups/png/15-files-shell.png) · 10.5 — Linked navigation in both directions, selection arguments and command execution.
- [ ] [16 · Earlier versions](../specs/2026-12-06-desktop-mockups/png/16-files-versions.png) · 10.6 — Properties, history, compare, restore and integrity information from Kura.
- [ ] [17 · Two panes](../specs/2026-12-06-desktop-mockups/png/17-files-two-panes.png) · 10.6 — Two locations, keyboard transfers, context actions, progress and cancellation.

For every graphical milestone, check three things.

1. **Function.** Exercise the visible controls with real guest input,
   including failure, cancellation and recovery.
2. **Appearance.** Compare live QEMU captures at 1280×800 and 1920×1200
   against the references. Record intentional changes and unresolved
   differences. Distinguish dynamic content from layout or styling defects.
3. **Architecture.** Verify that an ordinary application can reach the same
   public API under the same grants. Check service boundaries, cleanup and
   the absence of fixture privileges in the production path.

**Final walkthrough.** Sign in after a normal boot. Open Suzuri, Files and
the editor together as in mockup 06. Navigate between workspaces, open a real
document from Files in the editor, edit and save it, compare an earlier version,
and use the linked shell in that folder. Change a preference, lock and
unlock, then log out with an unsaved edit and exercise cancellation.
Complete logout, switch users and verify isolation. Reboot and confirm
the first user's saved work and chosen preferences survived.

Physical multi-monitor support, fractional scaling, GPU acceleration and
signed distribution remain separate decisions. The references describe
the intended experience. Sample program names, unavailable hardware and
illustrative log lines do not require fabricated entries in the system.

## 6. Local intelligence after network integration

Build an offline assistant that understands the current selection, calls
explicitly exported application tools and can explain or undo supported
local changes. Start with CPU inference, then demonstrate scoped context
and a confirmed action across apps. See the [vision and milestones](../specs/2026-12-16-sumi-local-intelligence-vision.md).

**Preferred desktop design.** Use the [interactive push-down and pop-out mockup](../specs/2026-12-06-desktop-mockups/21-kokoro-desktop.html#chat)
as the interaction reference. Super+Space reveals a runner that expands
above the usable desktop. Users can drag the split, pop the conversation
out into a regular window and dock it again without losing their place.
See the [interaction details](../specs/2026-12-16-sumi-local-intelligence-vision.md#preferred-design--push-down-runner-with-optional-pop-out).

Carry these questions into the earlier plans as they are written.

- **Desktop** — Preserve semantic controls, stable targets, focus and
  selection changes, explicit action export and protected surfaces.
- **GPU** — Review buffer lifetime, synchronization and resource accounting
  for future compute alongside responsive presentation.
- **Networking** — Keep local services offline by default where possible.
  Separate inference from authorized downloads and outbound actions.

Use the [interface review questions](../specs/2026-12-16-sumi-local-intelligence-vision.md#decisions-to-preserve-during-earlier-work)
before settling those contracts. No earlier milestone depends on a model.
