# KuraFS Stage 7 · Implementation plan

21 December 2026 · Phase 8 · Based on `edc6564aa61ed8585ee3a76169a79f403cda7ddb`

**Implementation started after the owner’s D24 review.** Read the
[design and decisions D01–D35](../specs/2026-12-21-sumi-kura-stage7-design.md),
[recovery authority proposal](../specs/2026-12-21-sumi-kura-stage7-authority.md)
and [qualification addendum](2026-12-21-sumi-kura-stage7-qualification.md)
together. S numbers below refer to that addendum. I, R and C numbers refer
to the [Stage 6 matrix](2026-12-17-sumi-kura-stage6-qualification.md).
See [development evidence](#development-evidence) for the actual implementation
base and remaining checks. This record supplies no authorization
to commit, merge, push or start a held campaign.

## Starting point and review

The [Stage 6 handoff](2026-12-17-sumi-kura-stage6-plan.md#moved-to-stage-7)
is the work list. Use [S3](2026-12-21-sumi-s2-baseline.md#s3-follow-up)
as prior evidence for seven host failures and the
[6A sample](2026-12-17-sumi-kura-stage6-baseline.md) as a development
baseline. Neither qualifies a new tree. Recheck the checkout, documentation
sources and [invariants](../../invariants.md#16-kura-phase-10) at each step.

Build in order 7A through 7H. Split each box into reviewable changes if it
crosses service boundaries. Establish a failing test or measured baseline
before the change. Keep one owner for protocol, dependencies, boot images
and runner integration. Prove each engine transition on synthetic disks
before enabling a guest writer. Until the full path works, keep the menu
action disabled with a reason and refuse direct service requests.

Each development handoff requires passing the focused tests for the paths
introduced so far. Where a journey spans increments, the later increment
owns the integrated check. Record the unfinished parts explicitly. Only
7H can mark a qualification row complete on the final candidate.

Follow the [repository workflow](../../../AGENTS.md). Use Full review for
storage changes, authority, boot, installation, shared protocols and any
commit on main. Verify independently. Provide the exact candidate and
parents to separate specification and quality reviewers. Resolve blockers
and repeat the affected checks and reviews before any authorized commit.

### Decisions and conflicts to review

These are proposed mechanisms and technical dependencies. D01–D35 record
the owner's choices. Record resolutions against the affected contract
before enabling each path.

| Conflict at the baseline | Proposed treatment | Required before |
|---|---|---|
| R01 expects zero writes from host launch on Shift. 6J-1 refreshes `sys` before keyboard input. | D21 separates explicit recovery from ordinary Shift. Trace both from launch and verify the different write boundaries. | 7B entry |
| The recovery contract's original passwordless private access and a global `ADMIN_READS` switch conflict with D29, A1–A3 and K-R4/K-R5. | Keep the console unprivileged. Allow public health and a redacted read-only check. Review trusted input, the boot verifier, private channels and one-operation grants. Keep public recovery usable when the verifier or account record is unavailable. | 7B permissions |
| Rewind may restore a prior password or deleted administrator. | D25 and D29 use the current account record. D26 blocks rewind unless current identities and credentials can be proven and preserved. Offer export first. | 7B authentication and 7D rewind |
| The Stage 6 K-E3 implementation planned on the mounted source with a derived ID that can repeat after rewind. A Kura destination open may already settle work. | D05 and D06 require separate consents, full root and selection identity and a versioned resume record. | 7C execution |
| K-R2 forbids source writes. An ordinary writable open may itself repair or release storage. | Define the exact write set and recovery ordering for each action. Authorize and validate before the first possible write, including open effects. Keep inspection and export source paths read-only. | 7D writer |
| Trial compatibility omits account and service schemas. D17 covers a bootable previous system only. | Specify the common compatibility predicate in 7D. D32 keeps the same trial when the previous system is unusable but the default record is valid. Unknown evidence blocks activation. | 7D trials and 7E selection |
| A disk classified as having no Kura partition may contain other data. Ordinary format cannot by itself prove a cut left a safe install. | Validate the whole blank disk and the incomplete-install guard across all launchers. Refuse mixed or used disks. | 7F blank installation |

### Disposition of earlier implementation choices

The [question record](2026-12-20-kurafs-open-questions.md) maps part A to
the decisions. Under D20 the following groups account for all 21 entries
in part B. Retain the compatible details and tests. The original sections
remain the history of what was implemented.

| Groups | Carry forward | Revisit |
|---|---|---|
| 6J-5, 6J-5b, 6J-6, 6J-6b, 6J-7 | Shift timing, failure classification, teardown, console identity and disabled reasons | 7B launch, per-operation reads, 7C and 7D writes |
| 6K-4, 6K-5, 6K-4b | Verified batches, single-session disk admission, durable completion and Kura attributes | 7C dirty-media check, cancellation and scoped consents |
| 6K-1a, 6K-1b, 6K-6a | Optional second disk, change detection, session owner and expiry | 7C source ancestry, private selection, resume identity and new requests |
| 6L-3, 6L-3b, 6L-2b, 6L-4 | Explicit trial control, boot latch, refused roots with reasons and full preview binding | 7D execution and shared schema checks for 7E |
| 6M-1b, 6M-2, 6M-3a, 6M-3b-1, 6M-3b-2 | Manifest pin, credential-free boot media, durable provisioning boundary and console setup | 7B password verification, 7E media, 7F blank disks, defaults and Edit |
| 6G-R | Bounded holds and normal startup diagnostics | 7B graphical recovery and 7G timely alert dispatch |

## 7A · Baseline and contracts

- [x] Reproduce the [focused S2 and S3 filters](2026-12-21-sumi-s2-baseline.md#reproduce)
  on the implementation base. Confirm nine cases actually ran, including
  the two pressure workloads and complementary cases. Check library
  variants. Record tool versions, test names, fixture sizes and results.
- [x] Inventory the queued boots in the [evidence list](2026-12-21-sumi-kura-stage7-qualification.md#evidence-still-owed).
  Check isolation before invoking any runner. Add individual case selection
  if a case is reachable only through a held suite. Reproduce the graphical
  fallback gap and the limit of export planning on disposable fixtures.
- [x] Record the proposed amendments to K-R1–K-R7, K-E1–K-E4, K-L1–K-L3,
  K-I2–K-I4, A1–A3, B14 and driver invariant D17 at the affected boundaries. Retain K1–K11
  and purge protections. Define the wire version, request and reply maxima,
  error mapping, cancellation and old-peer refusal for each new request
  in `crates/sumi-proto` before use.

Exit with a reproducible baseline, unchanged personal disks and a named
test or explicit pending case for every carried item. No broad test run.

### Development evidence

The implementation base is `a5fe897292fd1ae61cf84ea7833d66c99f0ef615`.
The design baseline predates a hardware icon change. These measurements
come from the working tree on Apple Silicon, macOS 27.0.1, Rust and Cargo
1.98.1, nightly 2026-12-01, QEMU 11.1.4 with EDK2 and Limine v11.2.1.
The host filters ran offline with locked dependencies under `target/7a/build`.
Both `cargo xtask doctor` targets passed. No personal disk was used.

| Focused host filter | Fixture and observation |
|---|---|
| `list_splits_shared_subtrees_and_sparse_rewrites`, `service_wipes_do_not_cross_the_saved_volume_boundary`, `commits_draw_below_the_margin`, `a_bad_volume_id_counter_is_named_by_the_check` | All four passed with default features and all four with `--no-default-features`. The sparse rewrite uses 64 MiB. Keep the [S3 fixture distinctions](2026-12-21-sumi-s2-baseline.md#s3-follow-up). |
| `a_full_pool_answers_no_space_and_recovers` | Both 32 MiB cases passed, including `_after_normal_retention`. |
| `sync_retries_when_full` | Both 40 MiB cases passed, including `_preserves_history_under_cross_kind_pressure`. |
| `command_help_has_sections_and_fits_the_console` | One passed. Nine distinct cases in total, plus four legacy reruns. |
| `kurafsd` export wire | `a_plan_reads_only_and_says_what_it_leaves`, `a_kura_disk_is_planned_too` and `closing_the_connection_drops_the_plan` passed. The old public plan named a skipped private file. The wire ends at planning and session release. Kura admission can settle earlier work. No copy result is implied. |

Use the [case inventory](2026-12-21-sumi-kura-stage7-qualification.md#focused-guest-checks)
for isolated reproduction. The baseline graphical script passed on both
targets with only the log visible. The first 7B run rejected the composed
graph on both because `windowd` followed the held writer. The build now
checks the final graph. The corrected fallback script passed on both.
The public-access regression first planned one readable child under a
private UID 90 or GID 90 parent. The two negative cases now require refusal.
The ordinary launch control changed eleven files in the pending-refresh
fixture. Recovery kept the same fixture byte-identical on both launch paths.
The launcher rejects a misplaced `--recovery` inside `--cmdline` before
selecting a disk. Otherwise a missing kernel argument could silently turn
the requested recovery into an ordinary launch.

The first directory filter returned the storage cursor even when the
only remaining entries were private. The corrected cursor counts visible
entries. Empty tails, mixed pages and unfamiliar cursor values have host
tests. Each continuation rescans its directory. Measure large directories
and many homes before qualifying this approach.

Two desktop configuration assertions failed both on the unchanged
implementation base and in the working tree. In `sumi-config`,
`consoles_fit_the_memory` counts 74,826 frames of a 91,008 frame floor,
leaving 16,182 against a 16,384 frame minimum. In
`desktop_is_optional_and_only_windowd_keeps_registration`, the application
service has 3,088 frames where the test expects 2,064. Keep the limits
and assertions intact while investigating the desktop budget. Neither
the boot-specific reserve checks nor successful boots settle those gaps.

The early host runs predate D29. Their totals included experiments
removed from the stage. Two existing display capture tests were ignored.
The table gives focused filters for rechecking the remaining paths.
Run each group with `cargo test --locked --offline` and the arguments
below. Record fresh results against the actual changes.
The [development guest checks](2026-12-21-sumi-kura-stage7-qualification.md#focused-guest-checks)
ran independently as each change landed. Repeat them on the proposed
candidate before treating them as qualification evidence.

| Scope | Arguments after `cargo test --locked --offline` |
|---|---|
| Startup and service graph | `-p sumi-config --lib -- rescue recovery ordinary_boot` and `-p sumi-supervise --lib -- boot::` |
| Public source and export | `-p sumi-kurafs-serve --test export -- pool::` and `-p sumi-kurafs-serve --doc` |
| Public check and online maintenance | `-p sumi-kurafs-serve --lib management::maintenance::` |
| Recovery policy and notice | `-p sumi-rescue --lib` |
| Recovery service | `--manifest-path user-std/Cargo.toml -p kurafsd --bin kurafsd -- rescue:: export:: rewind_view::` |
| Console and authorization | `--manifest-path user-std/Cargo.toml -p rescued --lib` and the same for `privd` |
| Retry and refusal | `--manifest-path user-std/Cargo.toml -p tools --bin kura -- maintenance::end_tests a_change_binds_the_public_revision a_change_the_server_would_not_prepare` |
| Launcher and publications | The filter below and `-p xtask --lib docs::`, `-p xtask --doc` |
| Block driver | `-p sumi-blk --lib` |
| Startup and rescue messages | `-p sumi-proto --lib -- ordinals every_message_has block_messages screen::startup rescue::` |
| Display and menu | `--manifest-path user-std/Cargo.toml -p dispd --lib` and `--manifest-path user-std/Cargo.toml -p rescue --lib` |
| Account passwords and policy | `-p sumi-accounts` including doc tests, `--manifest-path user-std/Cargo.toml -p accountd --bin accountd` and the same for `--bin account-check` |
| Disk format and compatibility | `-p sumi-kurafs --lib format::` and `-p sumi-kurafs --no-default-features --lib format::` |
| Rewind and engine documentation | `-p sumi-kurafs --lib pool::rewind::` and `-p sumi-kurafs --doc` |

```sh
cargo test --locked --offline -p xtask --lib -- \
  kura_boot:: recovery no_pool only_an_interactive_arm maintenance_blocks_check \
  a_resumable_purge the_boot_module_holds_the_rescue_set each_ramdisk_has_its_config_files \
  a_healthy_run_disk_gets_the_new_sys desktop_caps only_build_and_scripted_headless \
  startup_disk_is_optional the_export_disk_is_fresh each_boot_directory interactive_desktop \
  no_ramdisk_holds_accounts check_no_accounts the_boot_module_pins_its_own_sys \
  the_pin_adds_no_program_to_the_boot_module the_no_accounts_boot rescue_export \
  the_first_boot_scripts login_persist_scripts the_root_frames_floor_is_the_configs_number \
  a_recovery_request_cannot guest::tests run_large expected_failure_is_exact script_walks \
  script_fails forbid_fails a_done_script seen_steps in_order_steps homes_are_on_kura \
  run_until_tolerating user::tests:: --test-threads=1
```

### Contract changes by boundary

The table records the 7A proposals as amended through D35. Apply each
change only with the checks of its owning increment. Retain K1–K11 and
every purge interlock throughout.

| Boundary | Invariants and intended change |
|---|---|
| Entry and trust | B14, D16, K-R1–K-R3. Both modules carry the same rescue set. Explicit selection replaces the ordinary first-stage name and skips refresh. Ordinary Shift keeps its latch. Allow a missing source only on rescue admission. Keep installation pins and read-only inspection. Require a separate exclusive transition for each later authorized write. |
| Console and accounts | K-R4–K-R7, A1–A3. Enforce public ancestry. Permit only a redacted public check. Use existing passwords for narrow, expiring grants. Keep the console unprivileged, proofs private and attempts rate limited. Keep credentials off boot media. Fresh installation alone permits setup. |
| Export | D17, K-E1–K-E4. Invalidate admission on device change. Confirm the disk, then the plan with a distinct private FAT32 acknowledgement. Preserve verified publication. Bind resume to the entire source root, selection and destination. Permit dirty agreeing FATs only for read-only validation. |
| Installation and rewind | K-L1–K-L3. Preserve the installation record and current account state. Recheck compatibility, preview identity, guards and ownership at execution. Keep a working old default until explicit promotion. |
| Maintenance | K-I2–K-I4. Bound holds, preserve audience separation and dispatch known alerts from memory even during a hold. Ordinary retention stays unchanged. |

The initial 7A launch and public browsing changes used no new wire request.
`recovery-v1.conf` is an alternative boot-module name. `RescueBoot` keeps
the two-byte cause and access body. [EXPORT](../../../crates/sumi-proto/src/kura/rescue/export.rs)
at `0x112B` originally accepted Inspect, Admit, Plan and End. Stage 7C
keeps those encodings and adds Select, Run, Poll and Cancel on one
connection. The codec and tests pin the version, message bounds, refusal
and cancellation behavior. Only an interactive review can start a copy.
Never treat an unknown operation, timeout or old reply as consent.
Stage 7D adds [ACTION](../../../crates/sumi-proto/src/kura/rescue/action.rs)
at `0x112C`. Review and Apply each require a new administrator proof.
Inspection, list, preview and export stay read-only on the source.

## 7B · Independent recovery and permissions

**D29 replaces the earlier recovery credential proposal.** Use the
existing account service record on revision 6 pools. Do not introduce
an additional password store, separate user directory or changes to
normal setup. Revisit recovery codes only with disk encryption.

The [focused S02 results](2026-12-21-sumi-kura-stage7-qualification.md#s02-development-checks)
cover both architectures. See the [KuraFS documentation](../../subsystems/kurafs/README.md)
for the seven recovery guides. They cover the implemented development
scope through 7G. Full qualification remains open until 7H.

- [x] **Launch (D04, D12, D21).** In `xtask/src/{main,arm_boot,image,user,kura}.rs`,
  separate recovery attachment from ordinary refresh. Test a disk with a
  pending refresh and both purge guards. Carry the independent boot set on
  both images. Exercise missing disks and the optional second-disk timeout.
- [x] **Handoff (D28).** Launch the independent console on direct entry,
  Shift and automatic fallback. Test broken installed services, a late
  drain, input loss, verifier startup failure and the confirmed controls.
  Sample service budgets on both profiles. See [console observations](2026-12-21-sumi-kura-stage7-qualification.md#console-controls-and-service-budgets)
  and the S02 results below them for the limits of these checks. Input
  loss is a host test. Physical keyboard removal remains untested.
- [x] **Public access first.** Reproduce the rescue-identity-only ancestor
  case in `user-std/kurafsd/src/rescue/tests.rs`. Fix path evidence and
  test the same rules in browsing and selection. Cover inaccessible parents,
  nested directories, symlinks, sticky and set-id entries, and service data.
- [x] **Public check (D01, D29).** Allow **Check for damage** and
  `kura check` without a password on an admitted read-only source.
  Return only progress and the final verdict. Bind each poll to the
  original connection, stamp and token. Test cancellation, timeout,
  damaged media, mismatched roots, zero writes and redaction. Preserve
  ordinary online maintenance permissions.
- [x] **Verification (D01, D02, D15, D19, D25, D29).** Specify the trusted
  channels and service changes to `accountd`, `rescued`, `kurafsd`, `sumi-rescue`,
  `rescue` and `kura`. Read only the current, settled account record.
  Require the administrator's existing password for each detailed report,
  retained-root list and rewind preview. Enforce the maintenance policy.
  Keep the owner's permission for private files separate. Test rate
  limits, revocation, stale requests, cancellation, timeouts and secret
  removal before enabling each protected operation.
- [x] **Unavailable accounts.** Test an unreadable record, a pending
  save and a missing verifier. Keep public operations available where
  storage permits. Refuse restricted actions without fallback to public
  account copies, previous snapshots, account setup or a privileged login.

Use the [authority design](../specs/2026-12-21-sumi-kura-stage7-authority.md)
and [one-operation grants](../specs/2026-12-21-sumi-kura-stage7-grants.md)
to check that the verifier, storage service and clients agree at each
step. See [S02](2026-12-21-sumi-kura-stage7-qualification.md#additional-acceptance-cases)
for the required guest coverage.

Hand off after focused S01 and S02 checks for boot, diagnosis, authorization
and refusal. Both menu and shell must reach the same server-side decision
with no raw device handles. Check S02 private copies in 7C, authorization
after rewind in 7D and normal first-administrator setup in 7F.

## 7C · Export to a second disk

Complete 6K-6b and 6K-6c plus the disk fixtures and boots from 6K-6d.
D30 defers the separate `kura copy-out` client. Cover D02, D05–D08,
D19 and D29 through the menu and direct service tests.

- [x] **Private access (D19, D29).** Verify the current owner's password
  for selected private files. Bind the permission to that home, root and
  selection. Refuse an administrator acting for another user. Test loss
  of the account record and replacement of a user with the same name.
- [x] **Records and consent.** Start with two different roots at the same
  commit number. In `sumi-kurafs-serve/src/export` and its integration
  tests, version the identity and completion records. Pin known answers,
  safe fresh copies on stale records and independent verification of every
  resumed file. Keep progress records only on the destination. Prove disk consent
  precedes possible cleanup, and a plan alone never copies a file.
- [x] **Worker.** Extend `sumi-proto/src/kura/rescue/export.rs` and
  `user-std/kurafsd/src/export` with Run, Poll and Cancel on one owner
  connection. Pin a second read-only source view and connect the existing
  watched executor. Bound work and reply sizes. Cover disconnect, late
  replies, removal, destination damage, full media and failed final flush.
- [x] **Menu.** In `sumi-rescue` and `user-std/rescue` confirm the disk
  and then the plan. On the second screen require a distinct affirmative
  acknowledgement for private FAT32 data. Include progress, cancellation,
  results and a read-only check for dirty media. Verify stale plans cannot be run.
- [x] **Disks and boots.** Build isolated FAT32 and Kura export fixtures.
  Drive the menu through the boot module on both architectures. Compare final files,
  metadata, partial reports and untouched bytes with independent readers.
  Cover oversized files, name mapping and collisions. Check source write
  attempts even when the driver would refuse them.

**Development handoff.** The [focused checks](2026-12-21-sumi-kura-stage7-qualification.md#stage-7c-export-checks)
cover S04, S05 and parts of R04 with S02 applied to private operations.
The checkboxes record implemented steps and targeted tests. They do
not close qualification. The 7D checks below repeat the two-root
case through the rewind menu. Exercise cut points and fault cases in the full
qualification lanes under D22–D23. The menu is the only copy client.

The 6K-1b cleanup pairs each block node with its own reply deadline,
uses one export reply floor and documents the probe outcomes, per-call
waits and scan costs. The 7C checks include legacy plan handling,
malformed reply status, path limits and owner binding. Stage 7G adds
non-OK request status and repeated confirmation by the holder. Other
7C cases include
device loss before a no-work resume and after a flush, and a cancellation
that races the last progress report.

## 7D · Trial actions and whole-pool rewind

- [x] Complete 6L-5 and the rescue trial controls under D03, D26 and D29.
  Verify a current administrator's password for each action. In
  `sumi-kurafs/src/pool`, `user-std/kurafsd/src/{mount,rescue,rewind_view}.rs`
  and the driver adapter, first prove no writer can coexist with a reader.
  Introduce the exclusive action boundary before connecting any action.
- [x] D31 requires one supported data version. Check stored accounts and
  services against it. Define and test the shared trial compatibility
  predicate in `sumi-kurafs/src/pool/compat.rs` with the system manifest
  writer. Exercise armed, consumed, incompatible and missing trial systems.
  Keep trial actions gated until the new checks pass. Test Keep and Discard
  across service restart, failed record publication and a second boot.
- [x] Connect preview, export offer, typed confirmation, revalidation,
  exclusive selection and independent reopen. Refuse stale identity,
  unsafe guards, missing default, pre-provisioning and purge-crossing
  targets. Trace trial reconciliation before dropping newer slots.
  Test reused commit numbers, discarded checkpoints, retained quarantine,
  loss of acknowledgement and another cut. Offer export first. Block
  rewind when a password, membership, account identity or home ownership
  could revert or cannot be proven current. Compare all four settled account
  files byte for byte and verify unchanged home identity, binding and owner.
  No credential transplant or migration.

Hand off after focused S02, S03, R02 and R03 cases. Repeat the S05 resume
case after a real rewind. Include a post-rewind commit and reopen.
The installed system, reboot choice and surviving files must agree.

**Development handoff.** The [7D checks](2026-12-21-sumi-kura-stage7-qualification.md#stage-7d-action-checks)
cover selected S02, S03, S05, R02 and R03 paths. The implementation uses
a separate exclusive connection with a restricted publication path.
The old mount remains retired until rescan or restart. The two-part
removal of newer history keeps an intermediate account state from
becoming current after a cut. Stage 7E reuses the data version check.
The targeted results do not close the qualification matrix.

## 7E · Preserving reinstall

- [x] Complete 6M-4. Require the current administrator's password before
  changes to an existing installation. Apply 7D's shared compatibility
  checks to the trusted media contract in `sumi-install` and `xtask/src/install.rs`.
  Implement image generation and read-only rescue
  access to the second disk's `install` volume. Verify the pinned manifest
  and payload before mutation. Reject unsupported and unknown versions.
- [x] Preflight room and reserve, stage a distinct sealed system, verify
  after reopening and select it through the installation record. Test
  medium change, wrong architecture, damaged payload and cuts on either
  side of activation. Never fall through to destructive installation.
- [x] Under D17, explain the one-shot trial at login. Test explicit Keep,
  discard, failed startup, ordinary writes during trial and host refresh
  while a decision is pending. D32 also uses a trial for a valid default
  whose files are broken. Verify return to recovery when neither boots.
  Refuse an absent or uncertain default and any unpinned media.

Hand off after focused S08, R02 and preserving R06 cases on provisioned
fixtures. Compare original and recovered accounts,
home data, applications, service records and compatible snapshots.

**Development handoff.** The [7E checks](2026-12-21-sumi-kura-stage7-qualification.md#stage-7e-preserving-reinstall)
cover selected S08, R02 and preserving R06 cases on both architectures.
Only Keep promotes the replacement. The 7F blank installer can reuse
the pinned media format. It needs separate target admission and
interruption checks. Full qualification remains open.

## 7F · Blank installation and setup

- [x] **6M-5 (D18, D33).** Prove the whole disk blank before writing.
  Reject used, partitioned, protected, uncertain and unreadable targets.
  Test wrong typed identifiers, cancellation and a change of target.
  Show that interruptions block startup, setup and host refresh until
  publication. Never restart automatically or infer blankness from a
  missing account or partition. Defer existing-disk erase, mixed-use
  layouts and standalone formatting to the dedicated installer.
- [x] **New images (D13, D16).** Separate account provisioning from
  application installation in `xtask/src/{kura,image,arm_boot}.rs`.
  Cover new persistent, explicit development, scripted, disposable,
  console-only and existing images. Verify Edit on both desktop targets,
  including a first-boot disk, and preserve previous edits and removals.
  Run the targeted ignored `desktop_editor_bundles` check when authorized
  within its actual build cost.
- [x] **First administrator (D14).** Test the current byte limits in
  `sumi-accounts`, `accountd`, `logind` and `passwd`. Reboot before and
  after durable account creation and provisioning completion.
  Check a concurrent setup attempt, missing established accounts and a
  read-only fresh pool. Inspect the final ESP and boot module for secrets.
- [x] **6M-6.** Drive install, provision, create another user, damage,
  inspect, export, reinstall, log in and compare. Test refusal of used
  media independently. Compose the long journey for the held runner.

Hand off after focused S07–S09, R05 and R06 cases. A cut never implies
consent or creates an extra administrator. Leave full journey evidence
pending for 7H.

**Development handoff.** The [7F results](2026-12-21-sumi-kura-stage7-qualification.md#stage-7f-blank-installation-and-setup)
cover both desktop architectures, physical write protection reported
by the guest device, and a focused journey through Keep and the next
login. A launch serial and a second whole-disk read bind the chosen
disk. The publication guard and withheld GPT headers protect an
interrupted installation. Repeat the [journey](../../engineering/kurafs/independent-recovery.md)
on the held runner under 7H. Existing-disk erase stays deferred.

## 7G · Pressure, alerts and cleanup

- [x] **D09, D34.** Pin the ordinary and export policies in the allocation,
  service and sync fixtures. Add a precise diagnostic only when the
  allocator can attribute the refusal to retained history. Preserve the
  generic error for other causes.
- [x] **D10, D11.** Exercise `Approval::holds_background`, maintenance
  dispatch and `user-std/kurafsd/src/alert.rs` with a controlled clock.
  Trace known alerts separately from discovery and durable notice work.
  Check owner and administrator audiences, repeated requests, stale
  approvals and recovery of the shared budget. Start with regression tests.
  Fix demonstrated gaps using the existing loop and allocator.
- [x] Reconcile every [cleanup wave B item](2026-12-17-sumi-kura-stage6-plan.md#moved-to-stage-7)
  with its original review. Assign the 6K-1b probe deadlines, device
  names, reply bounds and comments to 7C. Cover malformed export status,
  target parsing, repeated admission, message bounds, refusal text and job
  vectors. Replace first-boot typing races with observed readiness and
  test paused logs and every script step. Reconcile 6M-2, 6G-R, 6K-4b,
  6M-3a, 6M-3b-1, 6M-3b-2 and 6K-6a notes against actual tests. Close an
  item only with evidence or a recorded disposition.

Hand off after focused S06 and relevant integrity checks. Keep missing
guest and mutation coverage visible through 7H.

**Development handoff.** The [7G checks and cleanup record](2026-12-21-sumi-kura-stage7-qualification.md#stage-7g-pressure-alerts-and-cleanup)
cover the ordinary and export policies, a conservative host diagnostic,
one shared approval budget and known warning delivery. The counterexamples
and the two-console procedure are [reproducible](../../engineering/kurafs/space-and-alerts.md).
Repeat them on the qualification revision. Keep long runs and full
suites held.

## 7H · Qualification and closeout

- [x] Extend `xtask/src/{runner,kura_boot}.rs` for D35. Add a case list,
  manual batch entry, preflight, per-case results and logs, matching-input
  restart of incomplete cases and a summary. Keep S10's thresholds. A failed or interrupted batch preserves prior attempts.
  Never merge evidence across candidates or silently shorten endurance.
- [x] Rehearse individual short cases under D22. Keep full suites, long
  benchmarks, extended faults and endurance held. D23 permits preparing
  the tooling only. Run 6N solely on the separate test machine after
  explicit authorization for each requested scope.
- [ ] Reconcile all inherited I, R and C rows and S01–S10 against one
  candidate. Include independent disk checks, architecture exchange,
  negative controls, performance comparisons and the required continuous
  24-hour run. The optional 72-hour extension needs separate authorization.
  Retain failures, skips, remaining risks and severity decisions.

Close only after required evidence, reviews, documents and dispositions
are complete. A held result keeps qualification pending. No disk format
freeze, physical hardware claim or release approval follows automatically.

## Checks and documentation at each increment

Choose focused host filters first. These examples select existing baseline
tests from the repository root. Check the names and nonzero test counts
again on the implementation revision. They do not exercise future features.

```sh
cargo test --locked --offline -p sumi-config --lib raw_disk_kept_only_by_kurafsd
cargo test --locked --offline -p sumi-kurafs --lib pool::rewind::tests
cargo test --locked --offline -p sumi-kurafs-serve --lib a_full_pool_answers_no_space_and_recovers
cargo test --locked --offline -p xtask --lib a_first_boot_disk_is_fresh_and_holds_no_account
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p kurafsd --bin kurafsd rescue::tests
```

Use an isolated Cargo target directory, synthetic fixtures and new output
paths. Record each command, target, toolchain, exact tree, observations and
remaining gaps. Never use a personal run disk, account file or credentials.

Document public Rust types and functions, their bounds, effects, refusal
and restart semantics. At every safety-critical branch explain the invariant,
the owner of a resource, why the order is necessary, and what a cut or
stale reply leaves behind. Link regression tests to the condition they
protect. Document each protocol field, error, version and durable format
change with its owning increment. Never put secrets in examples.

| Reader | Deliver with the affected increment |
|---|---|
| Users | Recovery entry, safe navigation, cancellation, private export and first boot with named-build screenshots. Distinguish item restore from pool rewind. |
| Administrators | Update [Kura operations](../../kura.md), [desktop](../../desktop.md) and [ARM](../../arm64.md) guidance. Explain prerequisites, verification, irreversible steps and when to stop. |
| Developers | Document supported command behavior, denial and uncertain results. Separate internal rescue messages from public scripting interfaces. |
| Internals | Trace authorization, media identity, publication and recovery across a cut with a state diagram and a worked example. |
| Contributors | Trace callers, invariant owners, protocol evolution, failing fixtures and the review required to change them. |
| Engineering | Publish reproducible short checks, held runner procedures and measured results, including the [desktop release record](../../desktop-release.md). |
| Reference | Specify actual command syntax, versions, limits, statuses, authority, side effects and supported compatibility boundaries. |

Recheck the [KuraFS inventory](../../subsystems/kurafs/subsystem.toml),
both navigation routes, examples and figures against the actual changes.
Register new topics as behavior lands. Run `cargo xtask docs affected --base HEAD`
on the working changes and run the applicable documentation tests.
[Close each milestone](../../AGENTS.md#close-each-milestone) only after
both `cargo xtask docs check` and `cargo xtask docs build` pass on its
final revision. Track unrelated legacy gaps separately.

**Development handoff.** The [runner procedure](../../engineering/kurafs/qualification.md)
and [7H rehearsals](2026-12-21-sumi-kura-stage7-qualification.md#stage-7h-runner-rehearsals)
cover the first two tasks. The [34-row map](2026-12-21-sumi-kura-stage7-evidence.md)
identifies the missing evidence for the third. Keep all six campaigns
held and the final closeout open.
