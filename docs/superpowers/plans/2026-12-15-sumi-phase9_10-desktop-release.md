# Phase 9.10 — Integration, recovery and release review

[Design](../specs/2026-12-15-sumi-phase9_10-desktop-release-design.md) ·
[Master plan](2026-12-14-sumi-phase9-desktop-master.md)

## Preflight review

Integration base ccc4f0d7. Compared the 9.1 G checks and 9.1a L traces
with the actual image assembly in `xtask/src/image.rs`, the inclusion
rules in `xtask/src/user.rs`, the four desktop variants and the
graphical login tests. The four boot families use different issuers.
No one boot proves all acceptance rows. The executable set, private
storage, job budgets and force-quit behaviour need independent review.

* A checkpoint and permission file use the same publisher. Existing
  tests cover digest and staging corruption. A short write followed
  by disk exhaustion needs an independent failure check at this boundary.
* The graphical walkthrough restores once and checks two users. The
  terminal and window probes include isolated resize and failure checks.
  Add repeated cycles to a real login with a precise idle baseline.
* Recheck the parent job after child death and distinguish reserved
  capacity from memory actually held. A first frame is insufficient
  evidence of an interactive shell. Verify the last surviving session
  with a command. A compositor recovery on the fault image cannot
  establish that persistent identity and user state survived.
* The storage branch is separate. Its 38d6bdbe tip and this branch
  modify 19 of the same files relative to main at 7d689898. Compare the integrated source and
  the stage 4 tip without altering either. Before accepting a merge,
  audit executable snapshot and directory escape behaviour against
  the changed interfaces. Leave unsupported grants disabled.

## A. Audit and fault checks

1. [x] Add host checks in xtask for exact desktop image membership,
   privileged paths and roles, including the console-only configurations.
   Exercise a forbidden diagnostic, extra grant or misplaced role and
   fail the check. Review the existing memory and service restart bounds.
2. [x] Inject a failed partial write into appd's shared publisher. Verify
   the actual policy and restore readers ignore incomplete state. A
   retry must replace the old record exactly. Exercise rename failure
   and existing Kura no-space tests. Review bytes left on disk.
3. [x] Review each authority crossing from logind to appd and from
   appd to a child, including lock, loss of a controller, action and
   activation replies, role replacement, stale keys and raw paths.
   Fix violations before measuring. Run focused host, Clippy and
   Sumi release builds for every changed package.

### A evidence

The image builder now parses and checks the final graphical service
configuration before packing it. Tests reject a global issuer, the
other boot profiles, grants, test nodes, parent-prefix access, wrong
startup and unexpected arguments. The ordinary and control images
have no desktop startup role. Existing inventory tests check the
binary lists. The app creation and admission paths use separate
handles, process stamps and port ranges. The user command endpoint
cannot send the login, tray or launcher attachment protocol.

The reviewed child event keys occupy values below 2^61. Shell keys
start there, console keys at 3×2^60 and exchange keys at 2^62. Link
replacement never reuses a port range. Fude children get only a
single-use admission, with a second owner check at redemption.

StorageFull after 0, 1, half or all bytes of a staged write left the
old policy and checkpoint readable. A failed rename preserved the
destination. The publisher now releases the staging file on failure.
Both stores accepted a subsequent write. Kura pool no-space and
power-cut tests ran separately. Real full-volume logout is unverified.
The 211 runner tests, focused user and storage tests, Clippy and both
Sumi configurations passed. Runner Clippy excludes the existing Doom
constant assertion. No desktop lint was suppressed.

## B. Sustained authenticated use and recovery

1. [x] Extend the second login boot in `xtask/src/desktop/login`.
   Use the original signing-in and restoration sequence. Leave an
   authenticated user with no reopened terminals. Start and retire
   repeated genuine jobs with Super+Enter, move and resize via public
   shortcuts, and switch between workspaces. Check the exact message
   sequence, sizes, job use and final drain. Run both resolutions.
2. [x] Verify refusal at the visible client limit. Keep a working
   terminal after the other exits. Recheck F12, lock, input reset,
   service death and seat recovery on the appropriate images. Keep
   the existing walk, reboot, failure, terminal and control cases.
3. [x] Run control and measurement boots from matched snapshots,
   inspect images and compare with the 9.2 and 9.3 tables. Investigate
   regressions using stage times. Record idle and pressure evidence.

### B evidence

The authenticated guest compiles Hello in Suzuri, closes it, then
compiles a second C client in its own home which stops dispatching on
ShouldClose. The runner forbids retirement after ordinary close, uses
Super+Esc then X, interrupts the foreground job and tests that the
surviving shell can still submit a request to privd. No additional
binary or test privilege is supplied by the image.

After remount the linked console launches Hello. A 64×64 patch matches
the empty desktop after sending Hello to desktop two and matches the
original window after following it. This precedes revocation and lock.
Six new terminal jobs then move to desktop two, snap to half, restore,
return and exit in sequence. A pair of terminals survives a third
launch request. After closing one, the survivor can still request an
administrator prompt. The lock sample stays below 2,048 pages. Both
output sizes pass and all final desktop jobs drain.

The measurements and controls are in the [release review](../../desktop-release.md).
The idle diagnostic samples returns from the server wait, excluding
the measuring key. The first run of the combined suite identified
a cached Suzuri missing the new issuer even though its copied source
was current. The focused boots used a rebuilt binary. Stage C verifies
the full suite with the affected packages rebuilt.

## C. Regression and handoff

1. [x] Run `cargo xtask test --jobs 4` on the final code snapshot.
   Inspect every failed case and rerun after corrections. Preserve
   negative checks and original thresholds. Verify the diff and
   commit boundaries. Document the exact tested source and commands.
2. [x] Reconcile `docs/names.md`, `docs/hierarchy.md`, the invariant
   ledger and the master plan with the tested paths. Write a runnable
   desktop guide and a G/L evidence matrix. Record performance with
   units and limitations, user-visible gaps and unresolved dependencies.
3. [x] Decide release eligibility separately from test completion.
   Assign an owner and retest to every open boundary. Record the
   supported Phase 10 starting points, fixtures and intentional omissions.
   Never change the default boot without a passing integration gate.

### C evidence and decision

Implementation commit `681cd5b4` passed `cargo xtask test --jobs 4` in
730.7 s including 551.1 s of boots. All eight desktop cases passed on
the rebuilt snapshot. The standard runner omitted the optional Doom
boot and left seven long Kura tests ignored. Focused runner and host
checks, Clippy and the two Sumi builds passed. The [release review](../../desktop-release.md)
gives the commands, timings, matrix, measured limits and remaining
integration checks. The [desktop guide](../../desktop.md) covers the
interactive workflow and the boundary between test and system apps.

**Hold normal graphical startup.** The application, login and compiler
walkthrough is reproducible with disposable accounts. The branch does
not include the Kura system migration. Installed bundle isolation,
real user-facing extension review, richer exchange, full-volume logout
and recovery on the target layout remain open. The master integration
task stays unchecked. No shipped service was opted into graphical
startup by this review.

## Rollback

Return to the normal console image on any unknown grant, lost protected
input, corrupt publication or recovery failure. Do not retry an uncertain
launch automatically. Retain the previous checkpoint and evidence.
Revert only the responsible milestone after identifying the failure.
