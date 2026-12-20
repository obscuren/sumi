# KuraFS Stage 6 qualification matrix

**Planned, no Stage 6 results recorded.** All long tests are **HELD until the owner explicitly authorizes them**. This includes extended host and fault campaigns, large or sustained benchmarks, full guest and architecture runs, and both endurance runs. Keep them out of routine checks, CI defaults and unattended jobs. Approval for one run covers only its stated scope. A hold is neither a pass nor a waiver. While required runs remain held, report qualification pending.

Carry forward [Phase 10 §§15–16](../specs/2026-12-11-sumi-phase10-kurafs-design.md), [Kura invariants](../../invariants.md#16-kura-phase-10), the [Stage 6 handoff](2026-12-14-sumi-phase10-followups.md#stage-6-integrity-and-recovery) and [R6 evidence and limitations](2026-12-16-sumi-kurafs-review-plan.md#r6-verification-and-stage-6-handoff). Prior results are baselines only. See the [design](../specs/2026-12-17-sumi-kura-stage6-design.md) and [implementation plan](2026-12-17-sumi-kura-stage6-plan.md). Q numbers identify the owner's design decisions.

## How to qualify

Use disposable GPT images and synthetic accounts only. Give each run its own output directory and disk copies. Never point a destructive case at a default run disk. Record fixture hashes before each mutation. Compare source bytes before and after read-only cases and trace attempted writes, including unsuccessful ones. Independently check allocation and expected client bytes on stopped images. For intentionally unreadable images verify the expected refusal and protected bytes instead of requiring a clean mount.

H means deterministic host model, codec or simulator. G means a scripted guest on **each** of x86_64 and AArch64. X means an independent external reader, comparison or cross-architecture run. Require all listed lanes. Each row is a separate evidence obligation. Run small focused reproductions during development and reserve the long campaigns for explicit authorization.

## Integrity and storage

| ID | Q | Lane | Exercise and required result |
|---|---|---|---|
| I01 | 1,19,34 | H G | Format fresh and inspect actual copy counts including service/accountd, other persistent services, home, sys and inline data. Check old/new reader pairs, unknown incompatible flags and mixed slots. Refuse incompatible pools before writes, with no silent format. Document revision and fixtures for every incompatible change permitted until v2. |
| I02 | 2,3,4 | H G | Damage either duplicate of metadata or file data. Return verified bytes before deferred repair. Race queued work with replacement, purge and reuse. Revalidate identity and ownership, preserve source, flush and reread the target. Stale work writes nothing. |
| I03 | 3,4,9 | H G | Damage all copies of a range. Test shared damaged snapshot blocks, independent matching content, different content and inaccessible history. Only independently verified exact bytes qualify for automatic recovery. Otherwise report IO and affected range, require consent for older content, serve unrelated healthy files where safe. |
| I04 | 3,8,14 | H G | Exercise healthy, degraded, read-only, stopped and unavailable states. Cross unreadable roots, inconsistent owners, blind slots and uncertain bitmap holds with both maintenance copies per the [purge table](../specs/2026-12-15-sumi-kura-purge-recovery.md#interlock-and-sequence). No unauthorized selection, repair, wipe, release or rewind, including from rescue. |
| I05 | 6,7,24 | H G | Advance a test clock past seven and fourteen days since success, regress it, simulate idle and sustained load. Verify idle preference, overdue progress, admin start, pause and restart. Change or reuse blocks across checkpoints. A stale cursor cannot certify new contents. Force change-log overflow, retired roots and continuous writes. Check finite pass boundaries and bounded retries after failure. |
| I06 | 7,8,9 | H G | Inject faults only in saved roots, second copies and old maps. Scrub covers all retained content and reconciles space. Stage 6 check stays read-only even with a good twin. Instrument writes because the inherited Pool::check may repair. Status does no full scan. Partial reads, mutations, failed scans and missing records never certify an entire file. |
| I07 | 9,10 | H G | Exercise file INTEGRITY and status as owner, stranger and admin. Test quiet success, repair history, owner alerts, next login, read-only warning and bounded ring overflow. No cross-user path disclosure or false clean result after loss of history. |
| I08 | 1,20,21,26 | H G X | Force fragmentation, quota limits and room for only one copy. Require disjoint physical ranges or atomic refusal. Reconcile sparse, shared, detached, retained and converted extents against independent physical counts. Preserve quota rules, freeing margin, delegated and emergency reserves. Exhaust each separately. |
| I09 | 22,26 | H G | Fail repair reread and repeatedly fault one region. Quarantine survives restart, allocator pressure and rewind to a pre-quarantine root. Interrupt ledger publication and verify disagreement blocks mutation. Relocate only with complete evidence for every retained owner. Reopen live and older roots after evacuation to fresh logical addresses. Keep the changed-second-stripe negative control. Test a quarantined range reported free by an older bitmap and by scratch placement. Insufficient reserve or uncertain ownership leaves protected bytes intact and an actionable warning. |
| I10 | 20,21,23 | H G | Change policy both ways with pinned snapshots and clones. New writes obey new policy, old data changes only on explicit conversion. Interrupt and resume. Verify reported coverage, remaining cost, quota refusal and absence of premature release. Purge and service release cover every physical copy. |
| I11 | 6,22,24 | H G | Compete foreground requests with scrub, repair, conversion, deletion, purge and shutdown. Observe bounded batches, priority, cancellation at safe points, eventual progress and no deadlock. Trace hung or removed devices and repeated errors. |

## Recovery journeys

For each guest journey capture the console, key sequence, disk identities, before/after hashes and reboot outcome. Drive the real boot and menu paths. A direct library call cannot qualify the console.

| ID | Q | Lane | Exercise and required result |
|---|---|---|---|
| R01 | 5,11,12 | G | Boot normally, hold Shift, then boot with missing, blank, damaged and stopped pools and unusable sys. Reach the independent keyboard menu and shell without login, desktop, network or installed tools. Disabled actions explain why. Inspect the console-only rescue view. With Shift held trace zero attempted writes from host launch through inspection, including replayable maintenance and a pending system refresh. Verify exclusive teardown after late startup failure. |
| R02 | 13,18 | G | Select compatible earlier sealed sys once, verify current documents, test failed startup and the next boot. Only explicit adoption after success persists. Reject incompatible versions. Rewind across consumption and show that a trial cannot repeat. |
| R03 | 14,18 | H G | Preview retained roots with and without reliable counts. Cancel, type wrong target, then confirm legal rewinds both after export and after declining it. Check surviving roots and subsequent commits. Reject every purge-crossing attempt. |
| R04 | 15,16,18 | G X | Export to distinct KuraFS and FAT32 media. Reject aliases of the source. Exercise name collisions, FAT32 file-size limits, full or removed destination and unreadable ranges. Independently mount or parse each destination, compare bytes and verify explicit partial exports and damage reports. Continue healthy files. Cut during FAT32 staging and final publication. Verify incomplete output cannot pass independent completion checks. |
| R05 | 17,18,25 | G X | Inspect ESP and boot module for absence of seeded hashes and credentials. Reject untrusted or incompatible install media. Provision the first administrator on console, cancel and retry, verify login. Missing established account state must never trigger silent initialization. Rewind across first administrator creation and verify no fresh setup authority returns. |
| R06 | 17,18,25,32 | G X | Install, create admin and ordinary user, write files and snapshots, inject corruption, diagnose, export, reinstall from trusted media and reboot. Compare account access, documents, service state and compatible snapshots. Separately test erase-and-install, wrong identifier and cancellation. Only the confirmed destination changes. |
| R07 | 27,32 | G X | Run a TCC-built home program after reboot. Kill QEMU mid-copy and require whole copy or none. Corrupt stopped image bytes externally, verify repair or named damage and unrelated access. Exchange a detached disk x86 → ARM → x86, verifying duplicate placement, integrity records, bytes and free counts at each stop. |

## Campaigns and budgets

| ID | Q | Lane | Evidence required before sign-off |
|---|---|---|---|
| C01 | 30 | H X | At least 100,000 damaged images and 10,000 randomized crash sequences. Record independent counts, seeds, operations, fault offsets and minimized reproducers. Mix snapshots, clones, pressure, purge, repairs, conversion and restarts. No panic, incorrect success, premature reuse or lost acknowledged durable data. |
| C02 | 2,7,14,17,22,23,25,30 | H G X | Enumerate every persistent-write boundary in each new critical operation, including checkpoint publication, quarantine, relocation, provisioning, install, export, rewind and interrupted recovery itself. Vary dropped and reordered unflushed writes, failed final flush, lost acknowledgement and second cuts. Require legal recoverable states or documented safe refusal. Uncertain close remains unclean. Replay representative cuts in guests. |
| C03 | 28,29 | H G | Exercise 64–256 MiB exhaustion, 1–8 GiB routine guests, 64 GiB workloads, 1 TiB sparse geometry including high addresses and synthetic larger boundaries. Measure peak memory and allocation scaling. Sparse geometry cannot establish full-device throughput. Keep Stage 5 purge limits (512 MiB canonical limit, 65,536 targets). Test boundaries and refusal beyond them without writes. |
| C04 | 28 | H G | Compare equivalent Stage 5 and Stage 6 fixtures as below. Show interactive recovery without waiting for a full scan. |
| C05 | 31 | H G X | Required 24-hour continuous workload and optional separately authorized 72-hour extension. Track elapsed time, memory, queue depth, latency, completions, restarts and independent periodic checks under concurrent file activity, snapshots, scrub, policy changes, pressure and injected damage. No unexplained growth, starvation or model divergence. |
| C06 | 27,30,33 | H G X | Repeat existing extended regression suite, including negative controls, both guest architectures and stopped-image checks. Prove the oracle catches a deliberately lost acknowledgement. Report every ignored or skipped case and investigate intermittent failures. |

Before engine changes, pin the Stage 5 build and workloads and capture a short baseline sample. Defer the full paired campaign until explicitly authorized. Measure both revisions on the same host, build mode, emulator, CPU count, memory, image occupancy, cache conditions and seeds. Use paired repetitions, publish raw samples, medians, p95 and spread. Compare single-copy throughput loss and latency increases separately. Provisional targets are ≤5% sequential read loss, ≤10% sequential write loss, ≤10% metadata and mount regression and ≤20% increase in foreground p95 during scrub versus idle maintenance. Report duplicated writes separately. Finalize and record enforceable budgets after baseline measurement and before judging candidate results.

## Runner inventory

Existing focused host entry points from the R6 record, for future use with a specific test filter where appropriate:

```sh
cargo test --locked --offline -p sumi-kurafs -p sumi-kurafs-serve -p sumi-proto -p xtask
cargo test --locked --offline --manifest-path user-std/Cargo.toml --target-dir target/user-std-host -p kurafsd -p sumi-recovery -p tools
```

Existing longer entry points, **held**. Check disk isolation and output paths before invoking any runner. Never substitute the personal pool for an explicit stopped fixture.

```sh
cargo test --locked --offline --release -p sumi-kurafs -- --ignored --test-threads=1
cargo xtask test --all-arch --jobs 1
cargo xtask kura-exchange
cargo xtask kura-check "$stopped_fixture"
```

These entry points do not yet demonstrate Stage 6. The implementation must supply targeted test names, campaign parameters and counters, recovery key and media automation, performance and endurance harnesses, external FAT32 validation and reproducible commands per ID. Do not infer the new thresholds from an existing ignored-suite pass.

## Evidence and disposition (Q33)

Record one result per ID, case and architecture with candidate commit/tree, baseline, fixture identity, toolchain and firmware, exact command, output directory, seed, duration, observed versus expected result, logs, independent checks, issue links and disposition. Use pending, held, passed, failed or skipped with reason. Keep credentials and personal disks out of artifacts. Re-run affected cases after changes.

Critical corruption, disclosure or unsafe writes and high-severity durability, integrity-reporting or recovery failures block closure. Unexplained corruption, inconsistent ownership or premature reuse always block. Document medium defects and require an explicit disposition. Track low issues separately. Isolate intermittent failures with evidence before classifying them as unrelated. Missing required evidence prevents sign-off. Simulator and QEMU results do not certify physical flush behaviour, secure erasure or hardware readiness.
