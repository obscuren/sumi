# KuraFS after Stage 5 · review and verification plan

16 December 2026 · Base `ca0aeabc` · Branch `codex/kurafs-review` · R1–R6 reviewed

**Ready for Stage 6 design. Desktop release remains separate.** The
[handoff](2026-12-16-sumi-kurafs-review-handoff.md) reports a live block
becoming eligible for reuse on an inconsistent test pool. It establishes
neither data loss on an ordinary disk nor how that inconsistency might
arise. Stage 5 A–M and the ARM port are on the base branch. The
[roadmap](2026-12-15-sumi-kura-desktop-roadmap.md#order-after-stage-4)
puts this review before Stage 6.

## Scope and parallel work

- Work in `.worktrees/kurafs-review`. Keep builds, disposable images and
  logs local to this checkout. Use the in-memory simulator first. Never
  run these checks on a development disk, personal accounts or another
  session's image. Use detached copies for guest exchange.
- Own the Kura engine, service and recovery behaviour. The desktop session
  owns Phase 9.11 and the GPU session owns virtio display. Use existing
  guest runners. Coordinate any necessary change to shared interfaces,
  xtask or boot configuration before editing those files. Record the
  actual revisions used for any later combined test.
- Preserve the disk format and public contracts. Keep Stage 6 features
  (scrub, repair, status and rescue) in a separate design and plan.
  Desktop development can proceed while storage release checks remain open.

## How to run the review

Start with R1. Continue R2–R5 even if a finding needs a separate design
decision. For each section first record the invariant, code path, existing
coverage, missing evidence and conclusion. Keep review notes separate
from implementation. For a confirmed defect, capture a focused regression
that fails on the affected revision, then verify the smallest correction
and its valid controls. Commit each verified fix with its test separately.
Use stable test names and record the revision so a new session can resume
without temporary test sources.

| ID | Starting evidence | Decision needed |
| --- | --- | --- |
| R1 | Release blocker observed on a disposable pool | Can every writable selection prove ownership before mutation? |
| R2 | Review stopped here, no failure recorded | Do projected and committed charges match under pressure? |
| R3 | Stage 5 has prior qualification results | Are lifetime, publication and maintenance guarantees preserved? |
| R4 | Two recovery observations, one debug timing sample | Which outcomes violate the contract, and what is the measured cost? |
| R5 | Service and guest checks predate the combined base | Does storage recover consistently across service restart and both architectures? |
| R6 | No new verification yet | Is the evidence sufficient to begin Stage 6 design? |

## R1 · Writable mount and ownership

Read [open_inner](../../../crates/sumi-kurafs/src/pool.rs),
[the checker](../../../crates/sumi-kurafs/src/check.rs) and
[the block lifetime rules](../specs/2026-12-15-sumi-kura-stage5-design.md#4-which-block-can-be-reused).
At the base revision, the selected slot's known read-only compatibility
bits decide whether to call `validate_history_before_write`. Trace the
whole open sequence, including any writes during load, before selecting
a fix. Preserve both maintenance checks before root selection.

- [x] Use a permanent simulator regression for the handoff case. Cover
  `ro_compat = 0`, `SNAPSHOT_RO` and a mixed ring with an older unflagged
  root. Exercise ordinary open and explicit `open_at` rewind. Include
  clean controls for each state, legitimate clones and shared history.
- [x] Require refusal for inconsistent ownership before changing the
  source. Check the disk write trace and compare the entire image before
  and after refusal, including both ring copies. Check read-only diagnostics
  separately. A failed rewind must preserve the newer commits.
- [x] On valid pools follow replacement, unlink, snapshot deletion,
  retirement, commit and reopen. Check both stripes where present against
  [the physical walk](../../../crates/sumi-kurafs/src/tests/pool.rs)
  and compare file bytes to a separately maintained model. Distinguish
  old roots legitimately holding pending blocks from live blocks eligible
  for reuse. Show eventual release after the last holder and keep expire.
- [x] Re-run existing blind-slot, rewind, bitmap reconstruction, unknown
  feature and purge tests. Resolve any conflict with documented degraded
  operation explicitly. Measure valid mount reads and elapsed time before
  and after the change on the same small and history-heavy pools.

**Close R1** only with an unchanged source on refusal, valid opens and
rewinds, and allocation plus content evidence through reopen. Record any
remaining uncertainty about the origin of the inconsistent state.

## R2 · Quotas, reservations and forward progress

Resume at [quota.rs](../../../crates/sumi-kurafs/src/quota.rs),
[dir.rs](../../../crates/sumi-kurafs/src/dir.rs) and
[service policy](../../../crates/sumi-kurafs-serve/src/policy.rs).
Use [the independent quota tests](../../../crates/sumi-kurafs/src/tests/snapshot/quota.rs)
and [writes and pressure](../specs/2026-12-15-sumi-kura-stage5-design.md#writes-and-pressure).

- [x] For each operation compare the initial charge, concurrent pending
  reservations, projected change, actual commit and reopened totals.
  Cover sparse growth, same-size overwrite under a manual point, clones,
  rename over an existing entry, unlink, truncation and history release.
  Reconcile live, charged history, automatic-only, catalogue and settling
  amounts with physical extents. Count detached work once.
- [x] Run below, at and above a limit. Check a fitting write, rejection
  without partial mutation, cancellation returning reservations, and
  recovery by shrinking an already over-limit home. Include a release
  that temporarily needs extra metadata and resumes after restart.
- [x] Separate the freeing margin, system reserve, volume guarantees
  and service cap. Check ordinary growth stops in time for freeing work
  to complete and delegated service writes to stay within their cap.
  Under pressure verify protected history survives and blocked releases
  do not trigger repeated eviction.

**Close R2** when charges reconcile after settlement, refusals preserve
the namespace and bytes, and freeing work makes progress on a full pool.

## R3 · Lifetime, commit and maintenance

- [x] Trace data and metadata from allocation through tree publication,
  sharing, last reference, pending release and reuse. Check sparse data,
  split trees, snapshot drain, interrupted clone staging and detached
  ranges. Compare the retained roots and current allocation after restart.
- [x] Review representative existing simulator cuts around data flush,
  root publication and acknowledgement. Before acknowledgement allow
  only a complete permitted state. After acknowledgement require every
  promised change. Keep the lost-acknowledgement negative control.
- [x] Recheck [purge and restart](../specs/2026-12-15-sumi-kura-purge-recovery.md)
  through quarantine, wipe, flush and release, including home removal
  and name reuse. An active or unreadable maintenance record must still
  stop ordinary mount. Check resumed work does not repeat completed effects.
- [x] Verify released service blocks are wiped on every copy before reuse.
  Record the separately documented R15 limitation for uncommitted bytes
  in free space. Do not promise full media erasure.

**Close R3** with model comparisons at each selected restart boundary,
including a record of paths covered only by the extended suite.

## R4 · Restore semantics and browsing cost

Compare [the recovery contract](../specs/2026-12-15-sumi-kura-stage5-m-restore-design.md)
with [history](../../../crates/sumi-kurafs-serve/src/tree/history.rs)
and [recovery](../../../crates/sumi-kurafs-serve/src/tree/history/recovery.rs).

- [x] Repeat an exact restore with fresh operation IDs. Compare content,
  holes, preserved metadata and all planned effects under the safe metadata
  rules. For a true no-op require unchanged status and no new undo point.
  Track commit count and charge separately. Test replay of the same ID
  independently and retain a real change as a control.
- [x] When a former parent is now a file, compare direct lookup, selection
  by ID, saved-parent browsing and copy to a valid alternate directory.
  Record which routes the contract supports. Verify restored bytes and
  preserve the live file. Never write through it.
- [x] Verify cancellation, intervening edits, quota refusal and restart
  leave either the complete old state or the promised new state with
  its required undo. Reopen and verify undo from disk.
- [x] Repeat the nested read comparison in release mode. Use the same
  saved file, 32 reads per batch, home and nested handles, and 0 versus
  1,000 unrelated directories. Record repeated timings, median and range.
  Investigate repeatable scaling separately from correctness fixes.

**Close R4** with a contract decision and evidence for each observation.
Record a performance follow-up if warranted.

## R5 · Service and guest integration

- [x] Trace acknowledged writes through the service, flush and shutdown.
  Check stale handles and watches after service restart, fresh discovery,
  home removal and staged-copy cleanup. Compare client-visible results
  with the reopened pool. Record gaps against the
  [existing follow-ups](2026-12-14-sumi-phase10-followups.md#restart-behaviour-r75).
- [x] Run the existing recovery and pressure workflows on disposable
  guests. Check stopped images independently and compare known file bytes
  before and after restart. Cover x86_64 and AArch64, including a detached
  cross-architecture Kura copy. Record guest architecture and accelerator.
- [x] Keep any display-only failures separate in the report. Record which
  storage assertions executed and rerun any blocked checks after integration.

## R6 · Verification and handoff

Run from the review worktree. Start with the narrowest applicable test
filter, then run the ordinary host suites.

```sh
cargo test --locked --offline -p sumi-kurafs -p sumi-kurafs-serve -p sumi-proto -p xtask
cargo test --locked --offline --manifest-path user-std/Cargo.toml --target-dir target/user-std-host -p kurafsd -p sumi-recovery -p tools
```

Check prerequisites using the [ARM guide](../../arm64.md). Schedule the
long runs separately from concurrent desktop and GPU tests. Keep extended
engine cases opt-in. The combined architecture run includes desktop pressure
and disk exchange. Supply a stopped disposable image for the final command.

```sh
cargo xtask doctor --arch aarch64
cargo xtask doctor --arch x86_64
cargo xtask test --all-arch --jobs 1
cargo test --locked --offline --release -p sumi-kurafs -- --ignored --test-threads=1
cargo xtask kura-check "$DISPOSABLE_IMAGE"
```

- [x] Record each result below or link a review report. Include revision,
  invariant, command, fixture or seed, expected and actual result, test
  counts, elapsed time, skipped cases, fix commit and remaining gaps.
  Historical M.7 results are baseline evidence only.
- [x] Classify each finding as fixed and verified, expected behaviour,
  deferred with rationale, or open blocker. Keep data loss, premature
  reuse, unverified durability and unresolved release blockers visible.
- [x] Once the review is complete, update the
  [Stage 5 checklist](2026-12-15-sumi-kura-stage5-plan.md) with the evidence
  link. Hand off protected cases, performance costs and remaining limits
  to the [Stage 6 design](2026-12-14-sumi-phase10-followups.md#stage-6-integrity-and-recovery).
  Keep any merge into main and desktop release sign-off separate.

### Review record

| Section | Revision and evidence | Decision and next step |
| --- | --- | --- |
| R1 | `01a5e0d7` · [Host results](#r1-evidence--16-december-2026) | Fixed and verified on this branch. Retain the ownership gate. |
| R2 | `6e763413`, `3e3d5667`, `858b8f8d` | Physical accounting and full-pool recovery passed. |
| R3 | `6e41b1c2` | Lifetime, publication and maintenance passed. Preserve R15 limits. |
| R4 | `2414fe42`, `46178e5a`, `7ec0ed64` | Two fixes verified. Nested traversal cost deferred. |
| R5 | `225e66a3` | Both storage workflows and detached exchange passed. |
| R6 | [Final results](#r6-verification-and-stage-6-handoff) | Storage gates passed. Combined desktop result tracked separately. |

### R1 evidence · 16 December 2026

**Finding.** On the original engine at `ca0aeabc`, the simulator's
read-only check reported duplicate ownership while the unflagged writable
open returned success. The regression failed before any retirement. This
reproduces the admission error. It does not show that normal writes caused
the initial inconsistency.

**Decision.** Every writer now checks the selected commit and older
counting roots before policy installation, rewind or release. The store
stays read-only through policy installation, so even an incidental repair
cannot write during these checks. A successful mount can repair on later
reads or an explicit check. The disk format and public API are unchanged.

- `writable_selection_requires_extent_ownership` covers ordinary open
  and rewind with flags zero and `SNAPSHOT_RO`, with both good copies
  and with one unreadable metadata copy. The mixed case rewinds past a
  newer flagged commit. All eight refusals require tree damage, no writes
  or flushes and byte-for-byte identical durable images.
- `valid_rewind_keeps_live_and_retired_extents_distinct` reopens both
  feature states, rewinds, unlinks and compares independently expected
  bytes and physical allocation before and after the retention window.
  The existing clone and snapshot deletion cases exercise valid sharing,
  saved views, final release and reuse.
- Conflicts in retained removed-volume trees and a stale timed root
  exposed after twin loss (R38) now stop fresh writers. The simulator
  exercises retirement and supersession separately in an existing session.
  A reachable block marked free also blocks writable open. A leak alone
  does not. Plain pools retain blind-slot release holds (R12), whole-chunk
  holds on uncertain bitmap rebuild (R25) and local read diagnostics.
  Shared views still require a complete walk. Both maintenance checks and
  unknown-feature checks precede writable admission.

**Mount cost.** Median of 11 release-mode opens per simulated pool in
`writable_open_cost`. These host timings are indicative. The read counts
show the effect of using the slots already read at selection. Later
checks and rebuilds still read the ring afresh.

| Pool | Base reads | R1 reads | Base median | R1 median |
| --- | ---: | ---: | ---: | ---: |
| One file, no history | 157 | 173 | 103 µs | 147 µs |
| One file, 12 saved versions | 490 | 342 | 2.075 ms | 1.295 ms |

```sh
cargo test --locked --offline --release -p sumi-kurafs --lib writable_ -- --nocapture --test-threads=1
cargo test --locked --offline --release -p sumi-kurafs -p sumi-kurafs-serve
```

**Results at `01a5e0d7`.** The two targeted tests passed. The full
ordinary release suites passed 275 engine tests in 41.15 seconds and
90 service tests in 0.14 seconds. The unmodified engine had passed 272
ordinary tests before adding the regression. The ten opt-in engine cases
and guest tests remain for R5–R6. The source of the inconsistent fixture
was deliberate test construction. No ordinary workload producing that
state was established.

### R2 review at 3e056001

Admission must include the dirty generation. quota::admit materialises
isolated trees, dir::rename trials replacement, unlink uses freeing room,
and with_room separates quota refusal from allocation retries. Existing
quota tests cover grouped clone writes and lower limits, but lack a sparse
exact-fit to replacement sequence compared across mount. Check this and
track the opt-in pressure run separately.

**R2 host result.** At 3e056001 the release quota filter passed 8 in
0.03 s with full_pool_recovery opt-in. The added
sparse_projection_through_replacement_and_release passed in 0.01 s.
A trial commit sized the exact cap. A second dirty write failed without
changing reservations or filling the hole. Trial, commit, physical oracle
and reopen agreed through overwrite, rename onto a file, over-limit
truncate and unlink. The clone retained x, and removal resumed after
reopen with zero final settling. No accounting correction indicated.
See R6 for pressure and broader coverage before closing.

### R3 review at 6e763413

**Invariant and coverage.** Dirty data and split nodes publish via
commit_as after bounded work. A tree flush precedes write_slot and its
flush precedes acknowledgement. Shared clone counts and snapshot lists
delay last-reference retirement. Pending ranges survive until ring expiry
and service wipe completion. Check replay_every_write_flush_and_reply
against the client model at every boundary, including the stale clean
negative control. Check interrupted prefixes and detached unlink against
retained allocations. The purge barrier validates replacement slots and
guards, zeroes, flushes and reads back before clearing fences. Restart
must keep ordinary mount out until completion. Long sweeps remain in R6.

**Result.** The R1 ordinary release command repeated at 6e763413
passed 276 engine (43.64 s) and 90 service tests (0.14 s). Default
simulator fixtures passed both sides of publication, failed flushes,
detached unlink replay, sparse splits, all three-cut orders and first
reallocation, second power loss during clone cleanup, mixed home removal,
purge reentry, unreadable positions and lost reply after reuse.
crash_during_service_wipe_recovery expands every stripe and checks
pending wipes across restart. No R3 correction indicated. R15 remains
a confidentiality limit for uncommitted free-space bytes. This evidence
covers logical release, not media sanitisation. Only the opted-in runs
extend the cut/shortening seed counts and large-tree, damage, random
operation, model, full-pool and recovery size bounds.

### R4 review at 6e41b1c2

The planner compares full Item identity for files and raw saved modes
for folders, although Make assigns private caller metadata. Existing
folder and stale-plan controls do not establish fresh-ID idempotence.
Browse propagates live NOT_DIR before searching saved paths. Section 5
allows alternate copies while forbidding creation through files.
Reproduce both separately and measure entry_path traversal.

**Former parent.** Both regressions failed on 6e41b1c2. The direct
history request returned NOT_DIR (-101) despite successful saved-parent
READ. Treating only the live comparison as missing let HISTORY and SELECT
reach the saved leaf. Exact traversal still failed and alternate copy
returned one while the original file retained live. The debug service
tests::history filter passed 11 in 0.02 s with this regression alone.

**Repeated exact restore.** At 2414fe42 both inline and sparse fresh
plans returned phase 0 instead of UNCHANGED (5). New inode identity is
expected. Compare the effective private mode, caller UID/GID, saved
mtime, bytes and allocation ranges for recreated objects. Retain the
unchanged original identity shortcut. The additive engine layout query
uses the same coalesced ranges as recovery and materialises dirty pages
in isolation. Existing contracts and format are unchanged. Debug
tests::history passed 12 in 0.02 s, including two fresh file IDs with
zero effects, charge delta, undo and commits, folder repeat, allocated
zero versus hole and stale-plan refusal. Same-ID receipt replay and cold
undo use dirty_preimage_survives_reopen_replay_and_second_restore.

**Browsing follow-up at 46178e5a.** Run
`cargo test --locked --offline --release -p sumi-kurafs-serve saved_read_cost -- --nocapture`.
Seven sorted batches of 32 verified reads of the same saved leaf, µs
(median in column four). The test passed in 0.37 s alongside other jobs.
Absolute times are indicative.

| Unrelated directories | Anchor | Samples | Median | Range |
|---|---|---|---|---|
| 0 | Home | 111,112,113,113,114,118,144 | 113 | 111–144 |
| 0 | Nested | 126,126,126,126,127,127,133 | 126 | 126–133 |
| 1000 | Home | 248,248,248,249,249,253,256 | 249 | 248–256 |
| 1000 | Nested | 34891,36375,36772,52786,52994,57951,73219 | 52786 | 34891–73219 |

Every browse calls entry_path, which searches from root one entry
per page until finding the nested anchor. Defer optimisation separately.
Revalidate the pinned path component by component with current search
rights and final object identity before any fast path. Cover rename,
replacement and revoked authority. Preserve the existing checks now.

### R5 review at 46178e5a plus timing test

An accepted write can still be dirty. Client sync waits for the daemon
commit, and close answers queued syncs after closing the pool. Check
NOTE_2 after restart, a failed held read and watch scan and a fresh
scan via kurafstest. R75 leaves service storage handles dead until
the owning service restarts. Check disconnected clone leases, mixed
home removal and stopped guest bytes. Both doctor commands passed on
Rust 1.98 and QEMU 9.1.0, with optional Doom inputs absent.

### R2 additional settlement evidence at 7ec0ed64

The first oracle checked final charges but skipped intermediate detached
roots. Added detached_and_settling_blocks_count_once_across_restart
(debug engine filter passed in 2.34 s). On 180 sparse pages at the
manual limit, reopen after each bounded unlink step, union all live and
detached physical stripes and subtract them from the saved set. During
manual removal the remaining held blocks equal the original difference
less pending stripes. Settling adds exactly one catalogue charge until
completion. The sequence stayed within retention. Existing lost-lease
and staging refusal cases separately drain the unpublished object and
restore single ownership. The timing tests exercise pin protection and
the persisted trim barrier. The fragmented reserve ceiling remains
covered by the opt-in run below.

**R2 pressure closeout at 3e3d5667.** Release full_pool_recovery
with `-- --ignored --nocapture --test-threads=1` passed again in
0.99 s. The fragmented 128/256 MiB simulators drained 999/1982 pages
in 8/15 batches after restart, and both accepted the probe on batch
zero. Refused restore retained all 32 points, the live bytes and the
ring without a disk write. Root could not spend service space, scoped
passwd could. Both wipe checks finished within retention (54/47 extra
commits). The last-block and overcommit tests separate the freeing
margin, system space and volume guarantees. service_cap_reopens_and_reduces_without_truncating
covers the distinct service cap. R2 passed with no policy change.

### R5 guest record

**First combined runs.** The sandbox denied the QEMU monitor socket
and Limine fetch. Retried outside it using the same disposable runners.
The 9.1.0 retry started with 3e3d5667 (subsequent change only to this
record). It ran 1:45:17.67 and exited 1. Both TCG guests passed Kura
recovery, saved home, offline checks, maintenance refusal, desktop power
and pressure. In kurafstest a held read failed after sync and restart,
the old watch could no longer scan, NOTE_2 matched on reopen and a
new scan found the note. Host controls cover watch overflow and
disconnect, staged clone lease loss, removal and recreation. R75 still
requires restarting consumers of a dead private storage handle.

The runner reopened each pressure pool read-only and compared k5-note
and k5-restored (original), the single undo preimage (changed), guest
denial and limited probe, m7-shell (returned), exhaustion and rescan
proof, scratch removal and cleared limit. The detached exchange read
x86 on ARM and both x86 and arm on the return boot, checking the sealed
system files after replacement. ARM max, cortex-a72 and host each passed
at 1, 2 and 4 cores. The HVF service boot passed.

**Independent stopped-image checks with 9.1.0.** Ran the R6 kura-check
command for each disk.img under target/sumi/boots (x86) or
target/arm-boots (ARM). Every count matched recomputation with zero
repairs, damage, leaks or duplicate use.

| Fixture | x86 verified blocks | ARM verified blocks |
|---|---:|---:|
| shutdown | 4876 | 5092 |
| kura | 143 | 149 |
| kura-saved | 154 | 156 |
| desktop-pressure | 10347 | 10979 |
| exchange-0, exchange-1, exchange-2 | 4872 then 5208 | 5309 |

**Separate failures.** x86 priority_wakes_within_a_tick woke 14,277,154 ns
late. x86 treats ktest all as a literal name and ran nothing on that
attempt. The full name with --repeat 3 passed all three (4.8 s).
ARM passed its 441-test kernel run. QEMU 9.1.0 asserted in hvf_vcpu_exec
at graphical input after the refused login. The remaining HVF checks
required a rerun. No kernel, desktop, graphics or runner change made.

For the retry, verified the local Homebrew cache archives against their
bottle manifests, relocated QEMU 11.1.4 and libslirp 4.9.8 beneath
target/review/emulator and re-signed the local copies preserving the ARM
hypervisor entitlement. Set PATH to prefer the extracted qemu/11.1.4/bin
and SUMI_QEMU_SHARE to its share/qemu for these commands only. Both
doctors resolved 11.1.4 with matching firmware. No system install changed.

**R5 closeout at 858b8f8d.** The blank ARM disk was detected.
`cargo xtask hvf-check` on 11.1.4 passed services, login and reopen
at both resolutions and desktop power in 467.31 s. The blocked checks
therefore ran with the documented emulator. No storage assertion failed.
See R6 for the complete repeat with the paired firmware.

### R6 verification and Stage 6 handoff

The final code is `3e3d5667`. The two commits through `225e66a3`
after it changed only this record. No merge, external push or Stage 6
implementation. Results below use the commands in [R6](#r6--verification-and-handoff)
and default test fixtures. Durations are elapsed host time.

| Run | Evidence | Result |
|---|---|---|
| Locked offline engine, service, protocol, xtask | 3e3d5667, 119.22 s | 277 + 93 + 118 + 243 = 731 passed after socket retry. Ten opt-in engine cases excluded. |
| Locked offline user-std command | 46178e5a plus timing test, 30.96 s and 225e66a3, 7.22 s | 167 passed on each run. |
| Ordinary engine and service release | 3e3d5667, 46.68 s | 277 + 93 passed, ten excluded. Both opt-in recovery cases also passed separately in 0.22 s of test time. |
| Serial opt-in engine release | 3e056001, 7179.10 s then final code at 858b8f8d, 7781.22 s | 10/10 passed on each run. No ignored case left unrun. |
| Both doctors and all-arch with one job | QEMU 11.1.4, started at 858b8f8d, 6576.06 s | Both doctors passed. Combined exit **1** on x86 graphical-hd. Storage and kernel results below. |
| Independent kura-check | Same stopped fixtures as R5, regenerated on 11.1.4 | 11 clean, 0.15–0.79 s each. |

The extended suite checked the 200,000-key tree, 40 cuts per write
boundary and five seeds per keep-shortening boundary, data model seeds
2–6 at 20,000 operations each, the two fragmented pool sizes, 8 MiB
and 1,000-entry recovery, 50,000 damaged images and 2,000 random crash
seeds starting at 1, and 10,000 calls per seed 2–6 both with and without
retries. No model violation, unexpected refusal of a required commit,
panic or premature reuse was reported.

**Combined run on 11.1.4.** Each architecture ran 2,350 host tests
(ten opt-in cases excluded each time). The main kernel runs passed
457 on x86 and 441 on ARM, including the previous scheduling failure.
Both TCG guests passed the Kura and pressure scripts and restart checks.
The ARM CPU matrix, blank disk, detached x86 → ARM → x86 exchange and
four-core HVF services, both logins with reopen and desktop power passed.
Optional Doom was skipped for missing local inputs. Stopped checks in
the order shutdown, kura, kura-saved, desktop-pressure verified
4,876 / 143 / 151 / 10,607 blocks on x86 and 5,092 / 149 / 156 / 10,982
on ARM. Exchange verified 4,872 / 5,309 / 5,208. Each free count matched,
with zero repairs, damage, leaks or duplicate use.

**Desktop exception.** The x86 graphical-hd check saw the preview
colour (184, 67, 46) at (5, 60) in dropped.ppm after release. This
stopped that script before its reopen. The separate scripted
`cargo xtask desktop --arch x86_64 --login --headless --large` retry
timed out at 120 s waiting for a 380×180 window (step 271).
After the engine run ended, the same command with `--timeout 300`
passed including reopen in 197.03 s at `225e66a3`. The two failures
occurred at different checks. Their cause remains open for the desktop
session. Recheck the combined run after integration before desktop
sign-off. No assertion, runner or display code was changed.

**Decision.** Proceed to [Stage 6 design and planning](2026-12-14-sumi-phase10-followups.md#stage-6-integrity-and-recovery).
No unresolved storage release blocker was observed on these fixtures.
The R1 inconsistent ownership fixture was deliberately constructed.
Its origin in ordinary operation remains unestablished. Treat the
following as constraints on any proposed scrub, repair or rescue path.

- Preserve both maintenance fences, refusal without writes, the complete
  retained-root ownership check, read-only diagnostics and the blind
  slot and uncertain bitmap holds. Carry forward R1 mount read costs.
- Keep sparse layout, sharing, detached accounting, settling, the
  freeing margin and delegated reserve distinct. Reuse the physical
  oracle and client byte model, including lost acknowledgements and
  restart after a second cut. Verify every released service copy.
- Retain the former-parent, fresh-ID no-op, undo and stale authority
  tests. Track nested browsing separately. The R4 layout comparison
  may materialise dirty trees in isolation. Its cost on many dirty
  files remains unmeasured.
- R15 free-space remnants and R75 stale service handles remain known
  limits. Simulator and QEMU results do not establish physical-device
  flush behaviour, secure erasure or desktop release readiness.
