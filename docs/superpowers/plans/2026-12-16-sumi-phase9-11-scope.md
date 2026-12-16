# Phase 9.11 desktop scope

16 December 2026 · Exploration against main at `ca0aeabc` · Initial findings

See the [9.11 design](../specs/2026-12-16-sumi-phase9-11-desktop-design.md)
and [implementation plan](2026-12-16-sumi-phase9-11-desktop-plan.md) for current decisions.

The [roadmap](2026-12-15-sumi-kura-desktop-roadmap.md#3-proposed-phase-911--finish-the-desktop)
sets the acceptance goal. A developer can build a Rust std app, package
it as a .app, install it and launch it through Fude and the launcher.
It exchanges data, handles commands and quits without any app-specific OS
change. Repeat with an independently built bundle and a second account.
The 9.11 reference application must be written in Rust with std and use
public APIs. Review the [bundle and Rust entry point](../specs/2026-12-16-sumi-editor-app-review.md)
before implementing A. Sumi Edit replaces Notes. Begin it in 9.11 and
extend its document support in 10.7. Use declarative Rust views over
sumi-ui. Opening a folder only enables browsing. Opening a project file
enables development tools. Define the format and build scripts separately.
Keep kibi available at the console. The experimental icon set is undecided.

The [release review](../../desktop-release.md) predates the ARM merge.
Stage 5 A–M and the desktop are on this base. Use disposable test accounts
and images in this checkout. Record revisions, guest architecture, QEMU
accelerator and display backend with measurements.

## First two milestones

1. **Frame diagnostics.** In [Client::shown](../../../user-std/windowd/src/client.rs#L1368)
   the serial write precedes callback delivery. Gate the write and the
   timing samples taken at read, conversion and submission. Keep callbacks,
   discarded frames, deadline clocks and error reporting intact. Eight
   [desktop runner](../../../xtask/src/desktop.rs) expectations read
   `client frame` on this base. Enable diagnostics explicitly for those
   checks. Add a default-mode check using client-observed completions.
   Run continuous redraw and resize in both modes. Compare callback counts,
   median and p95 latency measured at the client, and serial bytes.
   The earlier 1,010 lines establish volume only.
2. **A · General launch.** [Session bootstrap](../../../user-std/appd/src/driver/desktop.rs)
   pins Suzuri and constructs its terminal namespace.
   [Fude's broker endpoint](../../../user-std/appd/src/driver/desktop/commands.rs#L76)
   checks that one directory and calls open_terminal. Move resolution,
   launch-time verification, instance routing and lifecycle reporting
   behind a shared broker operation. Preserve terminal-only handles,
   command review, Doom and restore behaviour. Exercise an ordinary
   bundle with restricted access alongside Suzuri from both entry points.
   Cover simultaneous opens, reopen, activation, multiple instances,
   startup failure, crash cleanup, quit and direct ELF execution.
   Keep direct programs distinct from installed identities.

For A, use a test image with a second bundle found by catalogue scan.
B must prove installation after image assembly. Reuse
[program choices](../../../user-std/appd/src/programs.rs) and
[bundle verification](../../../user-std/sumi-bundle/src/guest.rs).
A listing is never authority to run changed code.

## Remaining coverage

| Work | Evidence to collect |
| --- | --- |
| B and H · Discovery | Start with explicit refresh of /applications and ~/applications. Show origin for duplicates, test defaults, replacement, removal and grant invalidation. Add Stage 5 watches, overflow, restart and bounded rescan. Race changes with launch. |
| C · Capacity | [Window budgets](../../../user-std/windowd/src/budget.rs#L17) reserve two clients plus four shell roles. Measure per-app and total usage with five consoles on the new 8 GiB baseline. Exercise three visible windows, multiple windows per app, hidden workspaces, refusal under pressure and recovery after exit. |
| D · Permissions | Exercise grouped approval, denial, revocation, background work, shortcuts, inspection, window control, accessibility, capture, automation and trusted stop in a real session. Verify protection during login, lock and admin prompts. |
| E · Exchange | Use two installed clients for rich clipboard, drag and drop, associations, Open With, Open and Save. Test failed moves, cancellation, provider death and expiry across account changes. |
| F · Shell | Walk the roadmap mockups for frames, controls, icons, menus, launcher, switcher, bar, tray, notifications, keyboard layout, session and power actions. Include pointer, focus and redraw on protected screens. Track destinations dependent on Phase 10 separately. |
| G · Persistence | Reboot with installed apps, preferences, permissions and placement. Verify opt-in restoration, account isolation and no command replay. |
| I · Recovery | Test full disk at logout, interrupted publication, broker and compositor loss, display loss, startup profiles and independent console fallback. Repeat on Stage 6 rescue with degraded storage. |
| J · Qualification | Repeat [G1–G12](../specs/2026-12-14-sumi-phase9_1-graphical-api-design.md) and [L1–L11](../specs/2026-12-14-sumi-phase9_1a-application-lifecycle-design.md), long sessions, input latency, memory, logout drain, account changes, visual review and full regression on integrated revisions. |

## Coordination and decisions

- GPU is changing dispd, display recovery, image setup and xtask,
  including desktop.rs. Keep diagnostics changes narrow. Repeat performance
  and loss tests after integration with both display paths.
- KuraFS owns storage integrity and rescue. Desktop can exercise existing
  interfaces now. Storage release evidence depends on closing the writable
  mount review finding and verifying Stage 6 recovery.
- A supports static and dynamic programs from the start. Verify the
  executable and resolved libraries together. Test dependency replacement,
  missing libraries and restricted lookup before accepting dynamic launch.
- B supports copying a bundle into ~/applications and removing it there.
  Offer equivalent Fude commands. Invalidate stale grants on replacement.
- C targets an 8 GiB guest. Check both architecture memory maps and
  runner defaults, then measure capacity before setting a window target.
- Write and review milestone designs and implementation plans before coding.
  Verify and commit each milestone separately.
