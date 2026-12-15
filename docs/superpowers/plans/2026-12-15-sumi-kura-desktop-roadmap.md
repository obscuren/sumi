# Sumi roadmap — Kura handoff, desktop completion and applications

**Discussion record · 15 December 2026 · Implementation paused pending the owner's go**

The owner wants the working desktop to match the supplied designs and support
ordinary third-party applications. The next proposed task is to review the
unfinished Kura Stage 4 work in place. The owner will say when to begin.
The integration sequence and milestone breakdown below are proposals.
The existing release checks still govern changes to the default boot.

**Numbering.** In the current roadmap, KuraFS is Phase 8, the desktop is
Phase 9 and desktop applications are Phase 10. The older Kura design,
plan filenames and Git branches call Kura *Phase 10*. Use the Kura stage
number when referring to those sources. The older “10b” storage work is
separate from the application milestones below.

## 1. Where to resume Kura

Claude's work paused when the available credits ran out. Codex can continue
from the existing checkout. Preserve the staged and unstaged work, design
rulings, coding conventions and tests. The following is a snapshot of the
shared repository at handoff.

| Checkout | Branch and revision | State |
|---|---|---|
| `/Users/jeffrey/dev/os` | `main` · `7d689898` | Kura Stages 1–3 integrated |
| `/Users/jeffrey/dev/os/.worktrees/phase10-stage4` | `phase10-stage4` · `38d6bdbe` | 15 commits ahead of main. Task 10 committed. Task 11 appears to be in progress across 16 changed files, including the staged deletion of `user-std/kurafsd/src/mem.rs`. |
| `/Users/jeffrey/.codex/worktrees/phase9-1/os` | `codex/phase9-1-graphical-api` · `17467495` | Desktop through 9.10 plus the local login change. Normal boot remains console-first. |

Start with the [Kura design, especially §19](../specs/2026-12-11-sumi-phase10-kurafs-design.md)
and [follow-ups](2026-12-14-sumi-phase10-followups.md). The detailed Stage 4
plan lives on the Kura branch. From either checkout, read its committed copy
with the command below. Also check the working copy for newer notes.

```sh
git show phase10-stage4:docs/superpowers/plans/2026-12-14-sumi-phase10-stage4-system-on-kura.md
```

### Stage 4 closeout

1. **Review the work in progress.** Recheck the branch, status, staged diff
   and unstaged diff. Account for the removed RAM fallback. Read the changes
   to `kurafsd`, `dispd`, `accountd`, `init`, the service configurations and
   the QEMU runner together. The handoff establishes no passing result for
   this unfinished patch.
2. **Finish Task 11, boot without a Kura pool.** A blank or absent pool
   should leave a clear message on the log screen. Storage requests must
   return promptly, the second stage must stay stopped and no login should
   start. Preserve the distinct error path for a damaged or unreadable pool.
   Verify the display handoff to console 1 on a healthy boot and respect an
   earlier user screen switch. Run the focused host tests, the no-pool and
   normal boots, then the full suite. Commit the verified milestone.
3. **Finish Task 12, library and command search.** Verify ordinary library
   search in `/sys/lib`, `/usr/local/lib`, `/usr/lib` order and
   `PATH=/bin:/usr/local/bin:/usr/bin`. Retain the privileged loader
   restriction to `/sys/lib`. Add the planned `fude-usr` boot, verify
   precedence and privileged refusal, run the suite and commit.
4. **Finish Task 13, evidence and documentation.** Reconcile the invariant
   ledger, hierarchy, Kura design §23, build rulings and follow-ups. The
   Stage 4 plan calls for three full `cargo xtask test` runs on the final
   reviewed tree. Record each result and remaining issue before closeout.

### Proposed order after Stage 4

1. Integrate verified Stage 4 into `main` after review. Reconcile the
   desktop branch with that base early, so both sides use the same boot
   layout and application directories. Keep normal graphical startup off.
2. Complete **Kura Stage 5** — snapshots, `.versions`, scheduling, the
   `kura` tool, limits and reserves, cleaning and purging, directory
   watches and events. Test dropped events and recovery by rescan.
3. Complete **Kura Stage 6** — integrity checks, repair from a second
   copy, scrub, `kura status` and rescue boot. Verify degraded storage
   and recovery to a working console independently of the desktop.
4. Finish **9.11** and its release checks, then build **Phase 10**.
   Several shell and toolkit tasks can proceed independently. The proposed
   priority changed to Kura first when the storage work paused.

Write and review each remaining stage's design and implementation plan
before coding. Verify and commit each milestone separately. Kura Stage 7,
including the update service, second pools, adopt, send and serial rescue,
remains a later project.

### Integration risks to revisit on the actual merge candidate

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
- Interactive `cargo xtask desktop --login` uses that checkout's
  Git-ignored `conf/accounts.local`. Scripted graphical boots use the
  test accounts on separate disks. Each interactive launch still creates
  a fresh disk. Signing in with a local account does not make files persist.
- Suzuri is the only verified system bundle in the authenticated image.
  The broker sees `/boot/applications/Suzuri.app`. Fude cannot browse that
  path. Use `app list --running` and `app run Suzuri` today. The intended
  visible roots are `/applications` and `~/applications`.
- The current limit is two ordinary top-level window families alongside
  four shell roles. The test editor, reader, gallery and extensions
  demonstrate individual APIs. They are separate from the installed apps
  needed to reproduce the reference desktop.
- The 9.10 regression passed all eight desktop boot checks on `681cd5b4`.
  The subsequent account change passed 213 runner tests, an interactive
  VM check with a temporary local account and the scripted login boot.
  Neither result covers a combined Kura and desktop build.

## 3. Proposed Phase 9.11 — finish the desktop

**Acceptance goal.** A developer builds an ordinary Rust `std` application
for Sumi, packages a Sumi App Bundle (`.app`), and launches it through
Fude or the launcher. It can exchange data, respond to user commands and
quit cleanly without a per-application change to the OS.

| Milestone | Work and evidence |
|---|---|
| A · General launch | Generalise the authenticated broker beyond Suzuri. Use one launch path for Fude, the launcher and other apps. Verify single and multiple instances, reopen, activation, clean exit, crash reporting and standalone ELF execution. |
| B · Discovery and management | Make `/applications/Suzuri.app` and per-user installations browsable. Handle installation, replacement, removal, duplicate identities, default associations and grant invalidation. Support explicit refresh before live watches. Requires the Stage 4 views for installed apps. |
| C · Window capacity | Replace the two-family cap with measured admission and per-app accounting. Exercise multiple windows per app, overlapping apps, workspace transfers, hidden windows and reclamation after crashes. Publish a capacity target from measurements on 512 MiB. |
| D · Permissions and programmability | Bring grouped approval, quiet denials, scoped revocation, background controls, shortcuts, inspection, window management, capture, automation and accessibility into authenticated sessions. Verify trusted stop controls and protected input against concurrent clients. |
| E · Cross-application work | Exercise rich clipboard offers, drag and drop, file associations, Open With, Open and Save dialogs, document handoff and failed moves. Cover cancellation, dead providers and authority expiry on account change. |
| F · Shell and visual completion | Finish window frames, icons, menus, launcher, switcher, bar, tray, notification actions, keyboard layout, session controls, shutdown and restart. Use the visual checklist below. |
| G · Persistent sessions | Share the installed system and persistent homes with the console. Preserve applications, preferences, permissions, placement and opt-in restoration across reboots. Never replay previous shell commands. Depends on Stage 4. |
| H · Live discovery | Connect Stage 5 watches. Test add, update, removal, event overflow, restart, bounded rescan and launch-time revalidation. |
| I · Recovery and normal boot | Exercise Stage 6 rescue, full disk during logout, interrupted publication, device loss, broker and compositor failures, console recovery and all desktop startup modes. Enable normal graphical startup only after the combined release review passes. |
| J · Release qualification | Repeat G1–G12 and L1–L11 from the API and lifecycle contracts on the integrated branch. Recheck input latency, memory, long sessions, logout drain, account changes, visual results and the full regression. Record outstanding failures explicitly. |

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

The proposed Fude command set includes `app list`, `app list --running`,
`app info NAME`, `app run NAME`, `app activate NAME`, `app quit NAME`,
`app permissions NAME` and `app actions NAME`. The current authenticated
command subset is documented in the [guide](../../desktop.md). Confirm
the public syntax and permission checks before publishing examples.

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
| 10.6 | File operations and Kura | Run cancellable jobs that survive closing Files. Use dual panes, undo, conflict decisions, custom actions, copy-on-write where supported, integrity data, earlier versions, comparison and restoration. |
| 10.7 | Notes and documents | Edit text across documents and windows, find and replace, undo and redo, autosave, recover drafts and handle external changes. Reuse a public `sumi-document` provider for recent files, Kura versions and unsaved work at logout. |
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

**Scripting.** The following illustrates the intended workflow. The
verbs, argument types and permissions need a design review.

```sh
app run Notes
app send Notes new-document
app send Notes insert-text "Hello from Fude"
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
Notes together as in mockup 06. Navigate between workspaces, open a real
document from Files in Notes, edit and save it, compare an earlier version,
and use the linked shell in that folder. Change a preference, lock and
unlock, then log out with an unsaved edit and exercise cancellation.
Complete logout, switch users and verify isolation. Reboot and confirm
the first user's saved work and chosen preferences survived.

Physical multi-monitor support, fractional scaling, GPU acceleration and
signed distribution remain separate decisions. The references describe
the intended experience. Sample program names, unavailable hardware and
illustrative log lines do not require fabricated entries in the system.
