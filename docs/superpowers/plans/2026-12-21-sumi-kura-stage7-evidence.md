# KuraFS Stage 7H evidence map

**Qualification pending.** Use this map to find a check and see what
evidence it still needs. The starting inventory is
`57a5b6b4580718252a5049e8af182d18173f6f33`, the 7G handoff. The
[7H runner](../../engineering/kurafs/qualification.md) adds ways to
collect evidence. No row below has a sign-off result. Keep the
[development observations](2026-12-21-sumi-kura-stage7-qualification.md#focused-guest-checks)
on their original revisions.

The [Stage 6 matrix](2026-12-17-sumi-kura-stage6-qualification.md) and
[Stage 7 cases](2026-12-21-sumi-kura-stage7-qualification.md#additional-acceptance-cases)
specify the complete exercises. Apply the [owner decisions](../specs/2026-12-21-sumi-kura-stage7-design.md#owner-decisions)
and [storage invariants](../../invariants.md#16-kura-phase-10).
The last column highlights work still owed. Repeat every required
lane on one candidate, including the checks already available. Of the
34 rows, 28 require a host check, 33 require both guests and 16 need
an independent check. Credit an observation to two rows only when it
demonstrates both outcomes on that candidate.

## Select a check

**Hold all long tests and full suites.** D22 allows short, individual
development checks on the Mac. D23 permits preparing 6N. Run campaigns
only on the separate test machine after explicit authorization for the
requested scope. Never schedule them automatically. Use synthetic
accounts, disposable images and separate private output directories.
Keep personal pools and account files out of the run.

- **H** uses a deterministic host test. The `host/` names are
  [runner cases](../../../xtask/src/runner/qualification/cases.rs).
  For additional tests use the named Cargo filter and target below.
  Check discovery first, then require a nonzero count and the intended
  test names.
- **G** requires separate x86_64 and AArch64 results through boot, keyboard
  and the real service. Use `cargo xtask kura-qualify list` to find cases.
  The underlying [boot scripts](../../../xtask/src/kura_boot.rs) take
  `cargo xtask kura-boot CASE --arch ARCH` with one exact name and
  `x86_64` or `aarch64`. A script that reaches a prompt supplies only
  that part of a journey.
- **X** requires an independent comparison, reader or exchange. On a
  detached test image, `cargo xtask kura-check "${stopped_fixture:?}"`
  checks allocation and health with the Kura engine. Also compare
  expected client bytes and physical ownership independently. For a
  deliberately unreadable image verify refusal and protected bytes.

For example, run this host control from the repository root in a
separate shell. It must reject an older clean root after an
acknowledged change.

```sh
umask 077
mkdir -p target
CARGO_TARGET_DIR=$(mktemp -d "$PWD/target/7h-host.XXXXXXXX")
export CARGO_TARGET_DIR
cargo test --locked --offline -p sumi-kurafs --lib -- --list stale_but_clean_root_fails_the_acknowledgement_model
cargo test --locked --offline -p sumi-kurafs --lib -- --exact tests::recovery::stale_but_clean_root_fails_the_acknowledgement_model
```

| Host target | Arguments between `cargo test --locked --offline` and `-- FILTER` |
| --- | --- |
| Engine | `-p sumi-kurafs --lib` |
| Linked engine | `-p sumi-kurafs --test writer_gate` |
| Service | `-p sumi-kurafs-serve --lib` |
| Export | `-p sumi-kurafs-serve --test export` |
| Launcher | `-p xtask --lib` |
| Daemon | `--manifest-path user-std/Cargo.toml -p kurafsd --bin kurafsd` |
| Menu | `--manifest-path user-std/Cargo.toml -p rescue --lib` |

## Integrity and storage

Pair host fixtures with equivalent guest faults. The boot scripts do
not drive the full integrity matrix. Add controls for injecting a
fault at the intended generation, selecting a test clock, tracing
attempted writes and flushes and comparing stopped images with a
separate model. Capture refusals as well as successful I/O.

| ID | Lanes | Available check | Still to demonstrate |
| --- | --- | --- | --- |
| I01 | H G | `host/layout`. Linked engine `linked_engine_always_formats_revision_six`. Engine `unknown_features`. | Count actual copies for accountd, other services, homes, sys and inline data. Pair old and new readers with versioned images, including mixed slots. Refuse incompatible images before any writes. |
| I02 | H G | `host/repair`. Engine `purge_wipes_both_replicas_and_suspended_work_cannot_restore_them`. | Damage either data or metadata copy. Trace verified reads ahead of repair, replacement, purge and reuse. Preserve the source and reject stale work without writes. |
| I03 | H G | `host/damage`. Engine `aliases_unavailable_or_different_versions_never_authorize_an_automatic_write`. | Lose both copies. Verify exact independent recovery or a named range error, consent for older content and access to healthy files. |
| I04 | H G | `host/health`. Engine `active_maintenance_is_never_replayed_by_diagnosis`. | Cross all five health states with the [purge interlock](../specs/2026-12-15-sumi-kura-purge-recovery.md#interlock-and-sequence), blind slots, unreadable roots, ownership and bitmap uncertainty. Include rescue. |
| I05 | H G | `host/scrub-clock`. Daemon `foreground_traffic_defers_weekly_work_but_not_overdue_work`. Engine `active_restarts_revisit_previously_read_bytes_on_the_same_cut`. | Advance past days 7 and 14, regress time and exercise admin controls. Trace retries, continuous changes, overflow, pin loss and reuse. Require finite passes and no stale credit. |
| I06 | H G | `host/retained`. Engine `a_snapshot_only_fault_keeps_full_passes_unresolved_until_the_snapshot_is_gone`. Service `status_reads_only_recorded_evidence`. | Verify scrub of retained roots, second copies and old maps against allocation. Count zero mutations by check, no scan by status and no clean credit from partial reads, failed scans or lost evidence. |
| I07 | H G | `host/alerts`. Service `evidence_and_candidates_are_the_owners_alone`. Daemon `a_held_damage_alert_obeys_the_hour_and_only_overruns_the_admin_ring`. | Compare owner, stranger and administrator results through repair, read-only warning, next login and ring overflow. Check quiet success, redaction and loss reporting. |
| I08 | H G X | `host/pressure`. Engine `big_dup_needs_a_disjoint_pair_or_an_existing_dup_run`. | Force disjoint placement or atomic refusal. Recount sparse, shared, detached, retained and converted data. Exhaust quota, freeing margin, delegated and emergency reserves separately. |
| I09 | H G | `host/quarantine`. Linked engine `damaged_duplicate_survives_restart_quarantine_and_live_relocation`. Engine `a_changed_second_stripe_invalidates_the_walk`. | Repeat failed rereads through pressure and rewind. Interrupt the ledger, test old bitmaps and scratch, and reopen every retained owner after relocation. Preserve protected bytes and warn on uncertainty or low reserve. |
| I10 | H G | `host/conversion`. Engine `shared_extent_converts_one_mapping_per_commit_in_both_directions`. | Distinguish new writes from explicit conversion. Interrupt and resume with pins, clones and quota pressure. Compare reported cost and coverage, then prove purge and service release cover every copy. |
| I11 | H G | `host/notice`. Daemon `one_slice_bounds_elapsed_time_and_poll_count` and `conversion_rotates_past_paused_jobs_while_scrub_and_reads_advance`. | Trace priority, progress, safe cancellation and latency during repair, scrub, conversion, deletion, purge and shutdown. Include device stalls, removal and repeated errors. Measure 6H fairness under C04. |

## Recovery journeys

Use the [console walkthrough](../../engineering/kurafs/independent-recovery.md#repeat-a-case)
with fresh copies of the matching boot kit for the interactive steps.
The following names cover the individual boot scripts at the handoff.
Repeat each selected script on both targets.

- For explicit entry use `console-recovery` and `graphical-recovery`.
  For ordinary Shift use `console-shift` and `graphical-shift`.
- For missing storage use `recovery-no-disk` and `graphical-no-disk`.
  For a blank disk use `normal-nopool` and `graphical-nopool`.
  For failure and teardown use `normal-badsystem`, `graphical-badsystem`,
  `normal-latedrain`, `graphical-latedrain` and `normal-noaccounts`.
- `rescue-export` and `rescue-export-pool` probe the destination.
  `graphical-install` checks discovery and an untouched blank target.
  None of these three scripts confirms an operation.
- `normal-firstboot` and `normal-firstboot-cut` exercise setup and
  restart. `login-persist` covers a saved copy, a restore, purge,
  quota and reboot. It stops QEMU after a commit interval.

| ID | Lanes | Available control | Still to demonstrate |
| --- | --- | --- | --- |
| R01 | G | Entry and teardown scripts above, [console controls](2026-12-21-sumi-kura-stage7-qualification.md#console-controls-and-service-budgets). | Drive the menu and shell on both profiles, including stopped and damaged pools, disabled actions and exclusive teardown. Apply S01's two distinct write boundaries under D21. |
| R02 | G | [7D trial exercise](../../engineering/kurafs/independent-recovery.md#exercise-a-source-action) with `./recovery_actions prepare armed` or `./recovery_actions prepare consumed`. | The fixture sets the selectors directly. Also select a compatible earlier sealed system through the real controls. Verify files, failure, service restart, next boot, Keep and incompatibility. Rewind cannot rearm a consumed trial. |
| R03 | H G | `host/rewind`. Engine `a_count_that_cannot_be_made_is_unknown_never_a_guess`. Guest fixture from `./recovery_actions prepare rewind`. | Compare exact and unknown counts. Cancel, mistype, export first or decline, then commit and reopen. Check both rings, every surviving root and refusal across purge. |
| R04 | G X | [Second disk procedure](../../contributing/kurafs/independent-recovery.md#test-the-second-disk) with `export_disks check-fat partial` or `export_disks check-kura partial`. | Drive both formats through the menu. Vary aliases, collisions, FAT32's 4 GiB minus one byte limit, full and lost media, damaged ranges and publication cuts. Independently validate bytes, partial reports and incomplete records. |
| R05 | G X | First-boot scripts and [media inspection](../../engineering/kurafs/independent-recovery.md#start-a-disposable-guest). | Check the final EFI system partition and both boot modules for credentials. Reject untrusted or incompatible media. Cancel and retry setup. Prove login, account loss and rewind cannot grant a second setup. |
| R06 | G X | [Installed disk journey](../../engineering/kurafs/independent-recovery.md#follow-the-installed-disk-through-a-repair) with `recovery_actions journey` checks for `exported`, `armed`, `consumed` and `keep`. | Drive blank install, two accounts, saved versions, damage, diagnosis, export, preserving reinstall and reboot as one journey. Compare access, files, service state and snapshots. Test wrong target, cancellation and used-disk refusal. D33 defers existing-disk erase. |
| R07 | G X | Held `cargo xtask kura-exchange` [copies the detached image](../../../xtask/src/shutdown.rs), refreshes sys for each new architecture and checks the home marker and pool. | Compare copy placement, integrity records, bytes and free counts at each x86 → ARM → x86 stop. Compile a program with TCC in a home and run it after reboot. Kill QEMU mid-copy and require a whole copy or none. Corrupt stopped bytes externally and verify repair or named damage and unrelated access. |

## Stage 7 additions

| ID | Lanes | Available check | Still to demonstrate |
| --- | --- | --- | --- |
| S01 | H G | Launcher `explicit_recovery_skips_a_real_pending_refresh` and `a_refused_write_fails_every_recovery_boot_even_if_a_retry_succeeds`. R01 scripts. | Require zero attempted source writes or flushes through inspection from host launch for explicit recovery and from guest entry for Shift. Check guarded refresh separately with replay pending. Time the optional disk wait alone against five seconds. Verify fresh rescan, input loss, local power confirmation and the ordinary admin gate. |
| S02 | H G | Service `a_public_check_reveals_only_progress_and_a_completed_outcome`. Daemon `private_scope_rejects_another_owner_or_a_replaced_home`. [Password cases](2026-12-21-sumi-kura-stage7-qualification.md#s02-development-checks). | Compare wire, shell and menu redaction, path ancestry and cancellation. Require current admin or owner proof per operation. Deny stale and reused identities, lost verifier, unreadable accounts and pending saves while retaining safe public reads. Check rate limits and secret cleanup. D29 retires D27. |
| S03 | H G X | `host/rewind`. Daemon `a_reader_still_draining_blocks_every_confirmed_action`. Engine `rewind_keeps_the_head_across_a_wrapped_ring_until_revoked_grants_are_gone`. | Require the exact rewind phrase. Retire readers and revalidate one action under exclusion. Require four byte-identical settled account files and unchanged home bindings and ownership. Verify trial, quarantine and surviving bytes independently. Include intermediate roots and a second cut. |
| S04 | H G X | Menu `private_fat_needs_space_then_a_separate_affirmative_selection`. Export `recovery_checks_an_earlier_copy_on_dirty_fat_without_writing`. [Consent steps](../../engineering/kurafs/independent-recovery.md#check-the-menu-separately). | Trace zero destination write attempts before disk consent. Separate Kura cleanup from plan consent. Cancel at each step and change media. Require both privacy acknowledgement and Copy for private FAT32. Check dirty agreeing tables read-only and refuse disagreements. |
| S05 | H G X | Export `recovery_repeated_commit_numbers_keep_both_versions_and_a_fresh_copy`. [7D rewind and repeat](2026-12-21-sumi-kura-stage7-qualification.md#two-architectures). | For both formats reauthorize, cancel, disconnect and interrupt publication. Change root, selection and disk separately. Recheck bytes, attributes and partial pairs before resume. Preserve old files on Fresh. Require zero attempted source writes or flushes. D30 keeps the menu as the only copy client. |
| S06 | H G | `host/pressure`, `host/alerts` and `host/notice`. Daemon `overlapping_approvals_including_reads_obey_every_rolling_window`. [Two consoles](../../engineering/kurafs/space-and-alerts.md#observe-two-consoles). | Separate ordinary retention from export-only release. Verify attributable pressure, stale approvals and resumed work. Allow at most 120 seconds of holds in any 240. Deliver known alerts during holds without disk changes. Check privacy and rate per audience. |
| S07 | H G X | `host/provision`. Launcher `run_desktop_installs_edit_once_with_or_without_accounts`. R05 scripts. | Exercise persistent defaults, explicit development and disposable seeds, existing disks and setup cuts. Try 0, 1, 256 and 257 bytes at setup and password change. Accept only 1–256. Verify one admin, Edit on both desktop targets, minimal images and preserved edits or removals. |
| S08 | H G X | `host/reinstall` and [reinstall branches](../../engineering/kurafs/independent-recovery.md#verify-a-preserving-reinstall). | Reject wrong proof, changed or unpinned media, unsupported data, wrong architecture, uncertain default and low space before writes. For a valid default, even with broken files, require one trial, login notice and explicit Keep. Test failure, discard, fallback, trial writes and both systems broken. |
| S09 | H G X | `host/blank`. Engine `every_cut_without_publication_blocks_both_gpts_and_the_next_install`. [Installation procedure](../../engineering/kurafs/independent-recovery.md#verify-blank-installation-and-first-boot). | Check the whole disk twice and bind typed confirmation to the target. Reject mixed, used, protected, unreadable, changed and ambiguous media without changes. Prove torn or partial publication blocks setup, boot, refresh and automatic retry. |
| S10 | H G X | `cargo xtask kura-qualify list` and `host/smoke`. See the [runner procedure](../../engineering/kurafs/qualification.md). | Preflight tools, firmware, readers, space, fixture origins and isolated outputs. Prove refusal of aliases, personal disks, missing dependencies and unauthorized scopes. Interrupt a batch, preserve every attempt and rerun incomplete cases from clean inputs. Reject changed revision, tree, fixtures, parameters or environment. |

## Campaigns

**All six campaigns are held.** A short test can check a mechanism.
Neither a smoke result nor a successful analysis supplies the missing
workload, repetitions or independent comparisons.

| ID | Lanes | Available control | Still to demonstrate |
| --- | --- | --- | --- |
| C01 | H X | [Fault workload](../../../crates/sumi-kurafs/examples/qualification/faults.rs) in `host/faults`. `host/smoke` samples four images and four sequences. | Independently count at least 100,000 damaged images and 10,000 random crash sequences. Cover snapshots, clones, pressure, purge, repairs, conversion and restarts. Retain seeds, operations, fault offsets and minimized reproducers. Reject panic, false success, early reuse and lost acknowledged data. |
| C02 | H G X | `host/publication`, `host/conversion`, `host/provision`, `host/rewind`, `host/reinstall` and `host/blank`. Export `recovery_checks_cuts_at_staging_and_publication_without_writes`. | Enumerate every persistent boundary, including checkpoints, quarantine, relocation, repair and recovery itself. Drop or reorder unflushed writes, fail final flush, lose replies and cut again. Replay representative cuts in guests. Check for legal recoverable states or safe refusal. An uncertain close remains unclean. |
| C03 | H G | Held engine `full_pool_recovery` covers fragmented 128 and 256 MiB pools. | Measure peak memory and allocation scaling across 64–256 MiB exhaustion, 1–8 GiB routine guests, 64 GiB workloads, 1 TiB sparse high addresses and larger synthetic boundaries. Exercise [purge limits](../../../crates/sumi-kurafs/src/purge.rs) at and beyond 512 MiB and 65,536 targets. Beyond them require refusal before writes. Sparse geometry gives no throughput result. |
| C04 | H G | [6A host sample](2026-12-17-sumi-kura-stage6-baseline.md) and [paired analysis](../../../crates/sumi-kurafs/examples/qualification_pairs.rs). | Compare Stage 5 with equivalent revision 6 fixtures on the candidate across host and guests. Test interactive recovery before a full scan and measure foreground fairness under sustained scrub, repair and conversion. Apply the budgets below. |
| C05 | H G X | [Host endurance workload](../../../crates/sumi-kurafs/examples/qualification/endurance.rs) in `host/endurance-24h`. | Require 24 continuous hours. Restart the clock after interruption. Collect concurrent guest activity and periodic independent checks. Track elapsed time, memory, queue depth, latency, completions and restarts. Reject unexplained growth, starvation or model divergence. Optional `host/endurance-72h` requires separate permission. |
| C06 | H G X | [Extended commands](2026-12-17-sumi-kura-stage6-qualification.md#runner-inventory) and [negative controls](../../../crates/sumi-kurafs/src/tests/recovery.rs). | Repeat extended host and both guest suites, R07 and stopped-image checks. Prove the comparison catches a lost acknowledged change, changed bytes, unexpected unlink and live blocks offered for reuse. Preserve and investigate intermittent failures. |

### Campaign controls

- The 7H fault workload varies the damaged copy, offset and bit pattern
  on one fixture. Its crash sequences interrupt commits and repair.
  Selected sequences also exercise quota pressure, conversion and
  purge. Check each required publication boundary separately. The
  host endurance trace reports simulated disk size, peak queue depth
  and peak write latency. Also measure process
  memory over time and run concurrent guest workloads with snapshots,
  scrub, policy changes, pressure and injected damage.
- The older [soak tests](../../../crates/sumi-kurafs/src/tests/soak.rs)
  `damaged_images_never_panic_long` and `random_ops_with_power_cuts_long`
  default to 50,000 images and 2,000 seeds, respectively. Both start
  at seed 1. Each random sequence has two cuts. Count sequences separately
  from cuts. Scope `KURAFS_SEED` and `KURAFS_ITERS` to individual tests.
  In [the retention test](../../../crates/sumi-kurafs/src/tests/cut.rs)
  `cut_while_the_keep_is_shortened_long`, `KURAFS_ITERS` sets the
  stride between boundaries. Leave both variables unset for the
  default serial release suite. Account for all ten ignored
  engine cases in the [R6 inventory](2026-12-16-sumi-kurafs-review-plan.md#r6-verification-and-stage-6-handoff).
- For C04, match build profile, host, emulator, CPU count, memory,
  occupancy, cache, workload and seed within pairs. Report raw samples,
  medians, p95 and spread. Separate throughput loss from latency increases.
  Provisional limits are 5% sequential read loss, 10% sequential write
  loss, 10% metadata and mount regression and 20% foreground p95 increase
  during scrub over idle maintenance on the same candidate. Report
  duplicate writes separately. Fix budgets after baseline measurement
  and before judging results. Feed one metric and one target at a time
  to `cargo run --locked --offline -p sumi-kurafs --example qualification_pairs`
  on standard input. The analysis checks the declared pairs. Verify
  provenance against the original traces.

## Reconcile a candidate

The [7D guest checks](2026-12-21-sumi-kura-stage7-qualification.md#stage-7d-action-checks)
used one-step rewinds. Longer rewinds and faults used simulated disks.
Retain this distinction when repeating the damaged and wrapped-ring
cases. Interruption must never make an intermediate account state current.

Repeat the nine [S3 checks](2026-12-21-sumi-s2-baseline.md#reproduce),
including the original and complementary pressure cases. Repeat the
four engine checks with `--no-default-features`. Recheck both ignored
`desktop_editor_bundles` tests separately within their authorized build
scope. Carry the [7G dispositions](2026-12-21-sumi-kura-stage7-qualification.md#cleanup-wave-b)
forward. Add the outstanding guest mutation checks for worker submission,
authentication and administrator gates, login routing and broadcast,
setup display and greeter connection (6M-3). Exercise refusal when
an already mounted recovery pool fails (6K-6a). Revisit the
[two desktop budget assertions](2026-12-21-sumi-kura-stage7-plan.md#development-evidence)
without weakening their limits.

For each ID, case and target retain the candidate commit and tree,
baseline identity, toolchain, firmware, command, environment, seed,
duration, private output location, fixture origins, disk identities,
before and after hashes, trace, expected and observed outcome, independent
checks and issue links. Redact console steps and logs. Omit credentials
and raw monitor input. Verify the VM has exited and disks are detached
before retiring disposable copies.

Apply [Q33](2026-12-17-sumi-kura-stage6-qualification.md#evidence-and-disposition-q33).
Record pending, held, passed, failed or skipped with reason. Explain
every skip and ignored case. Missing required evidence blocks sign-off.
Critical corruption, disclosure or unsafe writes and high-severity
durability, integrity-reporting or recovery failures block closure.
Unexplained corruption, inconsistent ownership and premature reuse
always block. Require explicit disposition for medium defects and track
low issues separately. Rerun affected checks after changes. No format
freeze, physical flush, secure erasure or release claim follows.
