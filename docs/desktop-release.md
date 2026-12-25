# Phase 9 desktop release review

17 December 2026 · [Master plan](superpowers/plans/2026-12-14-sumi-phase9-desktop-master.md) ·
[Graphical API](superpowers/specs/2026-12-14-sumi-phase9_1-graphical-api-design.md) ·
[Application lifecycle](superpowers/specs/2026-12-14-sumi-phase9_1a-application-lifecycle-design.md)

## Release decision

**Development startup enabled. Release approval pending.** On 17 December
the Phase 9.11 worktree incorporated main `5cc9875c`, including Stage 1
graphics and the post-Stage 5 Kura review. Use the
[9.11 verification ledger](superpowers/plans/2026-12-16-sumi-phase9-11-verification.md)
for results on this integration. The measurements and case tables under
the original review below describe older builds.

`cargo xtask run` uses persistent Kura storage. New Stage 7F run images
default to creating the first administrator on console 1.
`--console` selects the text profile. Use the [desktop guide](desktop.md)
for disposable images. Keep test accounts and grants isolated.

The [full suite](superpowers/plans/2026-12-16-sumi-phase9-11-verification.md#full-suite-on-the-integrated-branch)
passed on `aa7bda27` with QEMU 11.1.4, including the Kura exchange and
HVF checks. Optional Doom was unavailable. Later targeted runs on both
architectures covered hidden worker delivery, desktop loss during a
deferred close, shell replacement and frame menu dismissal across lock.
F2 is complete with the visual differences recorded in the ledger.
Stage 6 rescue and final qualification remain open.

### Remaining release work

| Area | Evidence on the integration | Remaining checks |
|---|---|---|
| Applications | Two users, system and home installs, replacement during consent, revocation and an obstructed policy save | Broader profiles remain withheld. Review confinement again if new mounts or loader dependencies are added. |
| Desktop state | Opt-in reopens across resolution changes, quota failure on logout and byte comparison after remount. Simulated power loss around rename. | Exercise storage device loss with live apps. |
| Catalogue | Both roots watched. The guest exercises overflow and reconnect. Host tests deliver obsolete choices across code and manifest replacement. | Keep launch-time revalidation independent of notification delivery. |
| Recovery | Display fallback, restart, independent consoles and the existing zero-disk startup diagnostic | Stage 6 missing and degraded pools, device loss, interrupted rescue, authenticated repair and normal boot after repair |
| Protected desktop | Isolated extensions, installed grant review, trusted stop, login layout changes, lock and logout. Host capture and automation attempts during protected transitions. | Combine adversarial guests with live trusted prompts. Keep power requests subject to the authenticated session rule in O2. |
| Applications and exchange | Rust Sumi Edit, Suzuri and unrelated installed clients, rich transfer and failed moves | Repeat the lifecycle and accessibility cases listed in the ledger. |
| Capacity | 8 GiB, five text logins, five ordinary slots in the terminal workload, separate surface admission and pressure tests | Repeat performance measurements without competing VMs. The small stress fixtures retain their own budgets. |

### Historical Stage 4 review

The earlier integration combined the Phase 9 baseline at `00e16e0f` with
Kura through `38d6bdbe` and the remaining Stage 4 tasks. See the
[Stage 4 record](superpowers/plans/2026-12-14-sumi-phase10-stage4-system-on-kura.md).

### Checks for the Kura integration

1. In [kurafsd](../user-std/kurafsd/src/conn.rs), preserve the
   [connection restriction](../crates/sumi-proto/src/dir/confine.rs)
   before handling any tree request, including the shared `GetSlice`
   path introduced in R89. Check the fallback to `GetSnapshot` too.
   Descendant data handles must not acquire code authority. A read-only
   handle must stay read-only after another confinement request.
   A handle limited to `Replace` must only ever read its one file or
   replace its contents. It must not list, open or publish, also not with
   a request sent in parts.
2. Keep the private `OpenDesktop` request on the storage channel when
   merging [supervision](../user/sumi-rt/src/supervise.rs) and
   [init](../user/init/src/graphical.rs). Verify the UID leaf survives
   remount and cannot be reached through a user's home, the ordinary
   service namespace or a child app.
3. Reconcile [image assembly](../xtask/src/image.rs) with R95's
   removal of the earlier system image. Inspect the final service
   configuration, bundle source, runtime view and device paths after
   assembly. Rerun the five-console budget and fault cases with the
   migrated service set. Do not copy the current frame budgets without
   measuring that configuration again.

### Independent recovery on graphical images

The [7B development checks](superpowers/plans/2026-12-21-sumi-kura-stage7-qualification.md#s02-development-checks)
exercise console 1 on graphical images with the installed desktop offline.
Require the foreground console, a password for every protected inspection,
redacted public check results and no attempted writes to the source.
The boot verifier has its own frame limit. Recheck that limit after
authentication and rescan using the [repeat procedure](engineering/kurafs/independent-recovery.md).
These observations do not qualify desktop startup or its memory budget.
The release decision above is unchanged.

The [7E development checks](superpowers/plans/2026-12-21-sumi-kura-stage7-qualification.md#stage-7e-preserving-reinstall)
exercise preserving reinstall on disposable graphical images for both
architectures. Repeat the [trial login and disk comparisons](engineering/kurafs/independent-recovery.md#verify-a-preserving-reinstall)
separately from desktop release testing.

### Phase 10 starting points

Use the [desktop guide](desktop.md) to start the real session.
For the 9.11 Rust application model, see
[Sumi Edit](../apps/Edit/README.md), [Kami UI](../user-std/kami/src/lib.rs)
and [Sumi](../user-std/sumi/src/lib.rs). Lower-level crates include
[sumi-window](../user-std/sumi-window/src/lib.rs),
[sumi-app](../user-std/sumi-app/src/lib.rs), [sumi-gfx](../user-std/sumi-gfx/src/lib.rs)
and [sumi-ui](../user-std/sumi-ui/src/lib.rs). The
[C example](../user/c/window/hello.c) exercises the minimal V1 window
interface. Files, Settings, Notes, a general document provider, the full
terminal experience, the notification centre, I3 object scripting and
a published SDK belong to Phase 10. The isolated editor, reader, tray
fixture, gallery and diagnostic issuer are test inputs. None is a
supported installed product.

The [Stage 7G console checks](engineering/kurafs/space-and-alerts.md)
on x86_64 and AArch64 exercised a known storage warning during a pending
approval and a separate foreground save that invalidated an approved
read. Desktop panel presentation and cross-account isolation need
separate evidence. Repeat both console cases on the release revision.

For the [7H rehearsal](engineering/kurafs/qualification.md) use the
[open evidence map](superpowers/plans/2026-12-21-sumi-kura-stage7-evidence.md).
Keep full suites and long runs held. A short script result cannot close
a release gate.

## Shutdown integration on the Kura branch

The [shutdown phase](superpowers/specs/2026-12-14-sumi-shutdown-design.md#14-changes-during-integration)
extends this review through `7971d731`. On 15 December 2026,
`cargo xtask test --jobs 4` passed with the local Doom configuration
and isolated test accounts. The first complete passing run took 791.8 s.
All 4,988 tracked files outside `docs/` matched the tested copy. The
run included 2,168 passing host tests, 457 tests in the main kernel boot
and the additional single-test and panic boots. Seven extended storage
tests are excluded by default. The ordinary and graphical Doom checks
both ran, including launch from Fude.

- `shutdown` checked service order and the actual QEMU exit. A file
  written without `sync` survived a second boot with periodic commits
  delayed for one hour.
- In a separate disposable negative control, the filesystem service
  ignored `STOP`. Init killed it at 20 seconds. The second boot reported
  the file missing. This change is absent from the shipped sources.
- `shutdown-cancel` checked denial from an ordinary shell, delivery
  to all five text consoles, cancellation, a second cancellation and reset.
- `desktop-power` locked and unlocked the session, dismissed logout,
  cancelled a protected restart prompt, scheduled and cancelled shutdown
  from Suzuri, performed a warm restart with a live terminal, signed in
  again and powered off. Application veto, expiry and explicit force are
  also covered by lifecycle and broker tests.

The interactive target is QEMU q35. Physical firmware and the unauthenticated
greeter remain outside this check. See [shutdown follow-ups](superpowers/plans/2026-12-14-sumi-phase10-followups.md#shutdown).

## Verification scope

Implementation snapshot `681cd5b4` on `codex/phase9-1-graphical-api`.
The release notes and master plan are a separate documentation commit.
The final four-job run used an isolated build directory with copied
source in this worktree. After an earlier run reused a stale terminal binary,
the changed services were explicitly rebuilt. All 4,969 tracked files
outside `docs/` matched the checkout byte for byte. For reproduction, use a
fresh checkout of this commit and the pinned project toolchain.

* `cargo xtask test --jobs 4` passed in 730.7 s including 551.1 s
  of boots. It covered the kernel, Kura, normal and console boots.
  The host test summaries recorded 2,085 passes and seven ignored
  long Kura tests. The optional Doom boot was skipped because its
  local configuration or source was unavailable.
* `cargo test --locked -p xtask` passed 211 tests.
  Runner Clippy used `--all-targets --no-deps -- -D warnings -A clippy::assertions-on-constants`
  for a pre-existing constant assertion in the Doom checks.
* The following focused host selection passed 555 tests. Clippy used
  the same selection with `--all-targets --no-deps -- -D warnings`.
  Production and diagnostic Sumi release builds also passed.

```sh
cargo test --locked --manifest-path user-std/Cargo.toml \
  -p windowd -p sumi-shell -p suzuri -p sumi-ui -p sumi-gfx -p consoled \
  -p sumi-bundle -p sumi-exchange -p sumi-app -p sumi-window \
  -p sumi-posix -p dispd -p logind -p privd -p appd
```

These counts overlap the project regression. They are separate checks
of the same source, so do not sum them with the complete suite.

All eight desktop checks passed in the four-job run. Times include
each check's reboots where applicable.

| Check | Seconds | Larger output, seconds |
|---|---:|---:|
| `desk` and `desk-hd` | 121.7 | 141.6 |
| `terminal` and `terminal-hd` | 70.7 | 71.1 |
| `graphical` and `graphical-hd` | 176.3 | 179.1 |
| `desk-off` | 7.0 | — |
| `desk-faults` | 23.4 | — |

### Authenticated job use

The two standalone `--login --headless` runs used the same six cycles,
two concurrent terminals, third launch refusal, and surviving prompt.
The two samples per run are from lock in the same post-reboot login.
All four shell components remain alive at both measurements.

| Display | Before, frames | After, frames | Before, kernel bytes | After, kernel bytes |
|---|---:|---:|---:|---:|
| 1280×800 | 1,722 | 1,738 | 156,128 | 160,224 |
| 1920×1200 | 1,739 | 1,755 | 156,128 | 160,224 |

Both post-cycle samples include 16 more frames and 4,096 more kernel
bytes. This is below the 2,048-frame test ceiling. These samples do
not distinguish retained capacity from a leak over longer sessions.
Logout independently required zero processes, threads, kernel bytes
and frames in the retiring job.

## Graphics regression tests

The [display tests](virtio-gpu.md#reproducible-stage-1-exercises)
exercise direct and copied seats on disposable images. The HD x86 VirtIO
login reserves two images at the default 8 GiB. Keep the 512 MiB case to check the
single-image fallback and the five console reservations. The same quota
and pitch expectations apply on remount.

```sh
cargo xtask desktop --headless --login --large --arch x86_64 --gpu virtio --timeout 450
SUMI_DESKTOP_MEMORY_MIB=512 cargo xtask desktop --headless --login --large --arch x86_64 --gpu virtio --timeout 335
```

Capture checks wait for the drag indicator, dropped text and restored
prompt pixels without replaying the input. The final comparison still
requires both the snapped and normal terminal prompts.

## Walkthrough and appearance

The [authenticated boot](../xtask/src/desktop/login.rs) uses two users.
It checks a failed login, two simultaneous terminals, text exchange,
lock and unlock, administration, the five consoles and logout. The
second user pastes from an empty clipboard, and a strip at the bottom of
the terminal says that nothing was pasted and goes away again. That user
also inspects the running system app, launches a second instance and
builds Hello. A separately compiled C
client deliberately stops on a close request. The script confirms no
retirement, dismisses its surface, interrupts the foreground command
and verifies the surviving Fude session with another policy check.

The [remount](../xtask/src/desktop/login/reopen.rs) checks restored
prompts before entering a command, disables restore and logs in again.
After a denied launch, an explicitly linked text console launches
Hello. The test samples its client area on desktop one, verifies that
the same patch reverts to the empty background after transfer, then
matches the original content on desktop two. Revocation and lock
remove the link. The [terminal cycles](../xtask/src/desktop/login/soak.rs)
and a final job drain complete the walkthrough.

The runner writes local captures below `target/sumi/boots/`. Use the
`graphical` and `graphical-hd` directories after each authenticated run,
or `desk` and `desk-hd` for the isolated windows. The following differences
from the [mockups](superpowers/specs/2026-12-06-desktop-mockups/) are
visible on this branch.

| Reference | Capture | Result |
|---|---|---|
| 03 | `greeter.png`, `locked.png` | Centred logo, recessed fields, focus caret and system strip. The protected form uses system monospace text, keyboard navigation and pointer controls. It has no shutdown action. |
| 06 | `hello.png`, `restored.png` | Two live windows, inset tasks, four workspaces, tray and clock. The active frame has a close button and resize grip. Minimise and maximise use shortcuts. Files and Notes are absent. |
| 07 and 08 | `sumi-menu.png`, `switcher.png` | The isolated captures show the upward menu and keyboard chooser. Available destinations depend on installed roles. |
| 09 and 10 | `controls.png`, `gallery.png`, `programs.png` | Isolated type, controls and launcher checks. The login image offers Suzuri and the command draft path. There is no Settings sheet. |

See the [9.8 comparison](superpowers/plans/2026-12-15-sumi-phase9_8-desktop-shell.md)
for the isolated views. These are behavioural and visual checks, with
pixel assertions on selected regions. They do not establish pixel
identity to static designs.

## Acceptance matrix

The guest names below are the labels printed by `cargo xtask test`.
The two output sizes use the same scripts. A slash in a check name
separates evidence from different runs. "Isolated" means the test
issuer provides an identity or an explicit failure stimulus. Only
`graphical` and `graphical-hd` exercise the authenticated desktop.

| API row | Evidence on this branch | Boundary |
|---|---|---|
| G1 Public shell | desk replaces panel, switcher, launcher and tray. `windowtest/src/extension.rs` exercises the tiler and pet. Graphical starts four distinct shell jobs. | The extension is isolated. |
| G2 Ownership | `siblings_cannot_swap_channels_or_issue_grants`, `program/hub.rs` stamp checks, desk-faults and the mapped resize kill in desk. | Review the integrated service view again after migration. |
| G3 Least authority | desk exercises the pet with geometry but no titles and revokes drawing. `scoped_reset_is_atomic_keeps_other_grants_and_handles_failed_storage` tests split rights. | Isolated issuer. |
| G4 Quiet consent | Suzuri starts without a prompt. Snow, Map and reboot cover grouping, optional proof and revocation. `unverified_replacements_and_new_scopes_never_inherit_grants` covers replacement. | No Calculator or third-party installer in the login image. |
| G5 File isolation | `data_tree_never_issues_code_or_unknown_authority`, desk editor open/save/replace and the Kura staged publish tests. | Whole-home, traditional access and sealed loader closure remain open. |
| G6 Protected input | `box_takes_all_keys`, `no_typing_before_paint_and_no_event_or_secret_survives_loss`, graphical retry, lock and password-only process listing. | Capture and command stop are tested separately. Simultaneous hostile clients at login remain open. |
| G7 Frames | `seeded_stacking_damage_matches_full_with_padding`, `full_stack_refuses_only_new_layers_and_reuses_freed_slots`, desk resize and in-flight failure cases. | Measurements below concern the software presentation path. |
| G8 Recovery | desk-faults covers hangs, service crashes and console fallback. `reset_cancels_every_grab` covers input loss. | Output changes and device loss use simulation. Physical hotplug is unverified. |
| G9 Sessions | graphical and its remount verify denial, explicit console link, unlink, lock, user change, fresh shells and drain. `explicit_console_targets_do_not_survive_lock_or_cross_sessions` rejects replay. | The storage branch needs its own remount run. |
| G10 Interoperation | terminal compares Rust and C callbacks and loops, including the short table, C static and dynamic linking and disconnect. Graphical compiles Hello twice. | Minimal C window ABI only. |
| G11 Applications | desk exercises typed Fude actions, tray-only launch, pending saves and cancellation. Graphical lists and launches Suzuri and commits logout. | Background app, save and extension actions use fixtures. |
| G12 Usability | `mirrored_layout_preserves_logical_ids_and_nonoverlap`, protected editor secrets, tray quiet mode, primary text and cancelled drag in two terminals. | Rich transfer and an installed assistive client are open. |

| Lifecycle row | Check and scope |
|---|---|
| L1 Dispatch | Both terminal boots compare callback and manual-loop traces. |
| L2 Instances | appd queue tests, independent terminal instances and sibling direct launches. |
| L3 Focus | `inspector_does_not_deactivate_document_app_and_responder_is_local`, F6 loss, lock and return. |
| L4 Commands | Editor selection, validation, Save and synthetic command proof on desk. Files integration belongs to Phase 10. |
| L5 Dispatch safety | `bounded_post_returns_undelivered_work_to_its_producer` and `queued_worker_and_redraw_do_not_reach_a_destroyed_target`. |
| L6 Close | `committed_quit_skips_a_second_close_vote`, `staying_needs_a_declared_background_app_live_item_reopen_and_quit` and live tray replacement. |
| L7 Termination | `pending_save_and_cancellation_preserve_clients_and_queued_work`, desk force and graphical two-client commit. |
| L8 Restoration | `persist_before_relaunch_and_suppress_a_crash_loop`, `no_replay_for_changed_code_manifest_identity_or_missing_authority` and graphical reboot with fresh prompts. |
| L9 Scripting | Isolated Meter typed action, stale targets and authenticated shell list, inspection and launch. No I3 object API. |
| L10 Documents | Isolated editor, scoped transfer, revision and atomic replacement. No complete Notes provider. |
| L11 Failure | desk-faults, terminal disconnection, `lost_or_unresponsive_peer_cannot_approve_for_another` and authenticated final job drain. |

## Performance

Sequential `cargo xtask desktop --headless` and `--large` from the
ccc4f0d7 session code with the 9.10 planning commit. Darwin arm64 host,
QEMU 9.1.0, x86-64 q35, multithreaded TCG, four virtual CPUs, 512 MiB.
Same desktop service set as the isolated tests, including the test
broker, Kura, five consoles and log screen. The benchmark runs on an
otherwise empty F6 desktop. Four warm-up completions, 60 counted
completions per case. Guest monotonic time through software
acknowledgement in µs, reported as median / p95. Rates count copies
rather than physical display refreshes.

| Display | Damage | 9.2 B | 9.3 B | 9.10 | Copies/s | Seat bytes per frame |
|---|---|---:|---:|---:|---:|---:|
| 1280×800 | Cursor | 145 / 178 | — | 143 / 189 | 5023 | 1848 |
| 1280×800 | 480×300 | 6411 / 6557 | 6579 / 7335 | 6050 / 6582 | 159 | 587448 |
| 1280×800 | 800×600 | 17812 / 18227 | 17793 / 18229 | 16709 / 17867 | 59 | 1939200 |
| 1920×1200 | Cursor | 147 / 174 | — | 145 / 218 | 4883 | 1848 |
| 1920×1200 | 480×300 | 6372 / 6507 | 6176 / 6233 | 6452 / 6700 | 152 | 587448 |
| 1920×1200 | 800×600 | 17546 / 17931 | 17426 / 17546 | 18189 / 18496 | 54 | 1941048 |

The slowest partial update was 18.496 ms at p95. The large 800×600
case rose 0.950 ms at p95 from 9.3. Stage medians were 6.199 ms
reading, 1.253 ms composing and 10.727 ms submitting, compared with
6.107, 1.080 and 10.335 in 9.2. The dominant cost remains the seat
copy. The cursor tail increased by 44 µs at the larger size. A single
60-frame sample does not establish a trend. The first injected mouse
motion took 553 / 490 µs from receipt to copy, compared with 579 / 521
in 9.2. These exclude the device and host input queues.

Forcing whole-seat copies of 4,096,000 / 9,216,000 bytes for the same
800×600 case produced 43 / 23 copies per second and 23.950 / 42.652 ms
p95. The HD full-copy control misses the 30 moves/s goal. Preserve damage
tracking. The earlier full-copy controls covered fewer rows before
9.8 reclaimed the trusted strip for ordinary desktop use.

Sampled windowd high-water marks were 4,818 / 9,180 pages during the
expanded walk, below 11,320. The lowest observed free root counts were
43,142 / 29,520 pages. These are samples, not maximum allocation proofs.
The new walk includes full-output windows, helper surfaces, capture and
four shell roles absent in 9.3. It cannot isolate the cause of the
increase over the earlier 3,436-page HD sample. The fixed client cap
remains two top-level families alongside the four shell roles.

### Idle and measurement limits

On the final 681cd5b4 suite the isolated window server presented once
and then recorded zero intervening wait returns before the measuring
key, over 885,689 µs at 1280×800 and 864,918 µs at 1920×1200. This
excludes the wake for the key itself. The static scene has no blinking
terminal or changing clock. It does not measure total machine idle cost.

The table uses serial synthetic motions in the real input path. It
does not measure physical input latency. The desktop runs exercise
typing, scrolling, moving, resizing and hidden windows but do not report
independent latency percentiles for each. Peak mapping counts, live
handles and queued bytes over an extended login remain unmeasured.
Retain these checks for the combined system review.
