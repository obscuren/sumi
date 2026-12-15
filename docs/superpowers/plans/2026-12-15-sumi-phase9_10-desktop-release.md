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

1. [ ] Extend the second login boot in `xtask/src/desktop/login`.
   Use the original signing-in and restoration sequence. Leave an
   authenticated user with no reopened terminals. Start and retire
   repeated genuine jobs with Super+Enter, move and resize via public
   shortcuts, and switch between workspaces. Check the exact message
   sequence, sizes, job use and final drain. Run both resolutions.
2. [ ] Verify refusal at the visible client limit. Keep a working
   terminal after the other exits. Recheck F12, lock, input reset,
   service death and seat recovery on the appropriate images. Keep
   the existing walk, reboot, failure, terminal and control cases.
3. [ ] Run control and measurement boots from matched snapshots,
   inspect images and compare with the 9.2 and 9.3 tables. Investigate
   regressions using stage times. Record idle and pressure evidence.

## C. Regression and handoff

1. [ ] Run `cargo xtask test --jobs 4` on the final code snapshot.
   Inspect every failed case and rerun after corrections. Preserve
   negative checks and original thresholds. Verify the diff and
   commit boundaries. Document the exact tested source and commands.
2. [ ] Reconcile `docs/names.md`, `docs/hierarchy.md`, the invariant
   ledger and the master plan with the tested paths. Write a runnable
   desktop guide and a G/L evidence matrix. Record performance with
   units and limitations, user-visible gaps and unresolved dependencies.
3. [ ] Decide release eligibility separately from test completion.
   Assign an owner and retest to every open boundary. Record the
   supported Phase 10 starting points, fixtures and intentional omissions.
   Never change the default boot without a passing integration gate.

## Rollback

Return to the normal console image on any unknown grant, lost protected
input, corrupt publication or recovery failure. Do not retry an uncertain
launch automatically. Retain the previous checkpoint and evidence.
Revert only the responsible milestone after identifying the failure.
