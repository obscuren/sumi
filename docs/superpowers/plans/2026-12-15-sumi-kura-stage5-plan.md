# Kura Stage 5 — implementation and verification plan

**16 December 2026 · A–M implemented · Review follows**

[Stage 5 design](../specs/2026-12-15-sumi-kura-stage5-design.md) ·
[Roadmap](2026-12-15-sumi-kura-desktop-roadmap.md) ·
[Stage 4 follow-ups](2026-12-14-sumi-phase10-followups.md)

Work on `codex/kura-desktop-integration` from `08a33e98`. Keep `main`
separate. Stage 5 may require a fresh development pool. Backward compatibility
starts with KuraFS v2. No upgrade or old-format support work is planned.

**First review.** The owner approved the design and sequence on
15 December 2026. Review the proof of block lifetime
again at D and the purge protocol at K. Milestones run in order. Verify and
commit each separately, recording the revision, commands, results, seeds,
measurements and remaining defects in this plan. No manual guest test is
required from the owner. Never mark an unrun gate green.

| Milestone | What should be demonstrable at its end |
|---|---|
| A | Detect a lost acknowledged file even when the disk checker says clean. |
| B | Decode the new records and reject inconsistent sharing or allocation. |
| C | Save one home or a set of volumes, overwrite data and reopen every cut. |
| D | Drop any cut and survive a crash in any reclamation batch. |
| E | Clone, modify either copy, remove the original and retain the correct history. |
| F | Enforce quotas and reserves while preserving progress on a full disk. |
| G | Browse and copy back history in Fude with the right permissions. |
| H | Run automatic retention and see durable warnings at login. |
| I | Follow a directory and recover the exact listing after overflow. |
| J | Approve a precise administrative clean and see the owner's notice. |
| K | Interrupt purge at each phase, recover and verify both survivors and wipe targets. |
| L | Run the combined host, fault, reboot and desktop qualification. |
| M | Browse, compare and atomically recover files and folders in Fude and TTY, including deleted paths and guaranteed undo. |

## Test discipline for every milestone

- Use `SimDisk` and unique disposable images under the test output directory.
  Never exercise failure or reformat paths against `run/disk.img`, a user's
  `conf/` seed, or a disk shared with a running QEMU. Reopen the **same**
  image without host reseeding between crash and inspection. Verify the pool
  UUID and a random sentinel outside the operation under test.
- For each short scenario record the successful write and flush trace.
  Re-run from identical starting bytes with a cut before and after each
  write, flush, publication and reply boundary, including recovery itself.
  Enumerate sector subsets for small torn writes. Use seeded drop, reorder
  and torn-sector cases for larger batches. Include flush refusal, stale
  twins and both copies of a refusing slot. Retain the smallest failing
  image and replayable seed on failure.
- The model records an ordered transaction history, last acknowledged
  durable boundary and any in-flight operation. Accept only states matching
  a legal complete publication prefix consistent with successful flushes
  and replies. An unacknowledged commit may be present. Reject a mixed
  result even when every checksum matches. A documented maintenance state
  must converge after faults stop. Repeat a second open with no new work.
- Compare path, identity, modes, complete bytes, holes, saved views, held
  references, quota, unique and reusable space, notices and work state.
  Independently enumerate physical extents and check both duplicate stripes.
  Force allocation churn after reopening, then compare survivors again.
  Include the shortest pressure keep and a run beyond both normal keep
  thresholds. Verify progress or a specific persistent fault reason.
- Run the fast affected suites on every change. Add each new regression to
  the default path unless its cost warrants the named long suite. Compile
  changed guest services in the actual Sumi build. Keep the public command
  or request unavailable until the server, authority checks, accounting,
  recovery and negative tests all exist.

## A · Establish an independent recovery baseline

- [x] Extend `crates/sumi-kurafs/src/sim.rs` and `tests/recovery.rs`
  with boundary tracing, explicit flush and acknowledgement markers and
  deterministic replay. Keep the reference model independent of production
  retirement, indexing, accounting and checker routines.
- [x] Capture Stage 4 behaviour on newly created pools. Cover create, dirty
  overwrite, fsync, rename over a target, unlink, shrink, service wipe,
  shortening, writable rewind and lost replies. Measure peak guest heap,
  mount work and normal write amplification for comparison at L.
- [x] Separate unsupported development layout from blank input in
  `xtask/src/kura.rs`. Check all automatic host refresh paths. Inject a
  mismatched revision in a new test image. An attempted open must leave
  the image, its name and any existing backup intact. Keep deliberate fresh
  creation available.
- [x] Prove the tests fail for a valid but stale root after acknowledged
  fsync, one missing model entry and one incorrectly reusable block. Use
  test-only fixtures. Do not retain a production fault switch.

**Exit** — show a clean but stale image rejected by the model, plus a
reproducible passing baseline. Resolve unexpected failures before changing
block ownership.

### A · Results on 15 December 2026

**Passed on the integration branch, starting at `2ca0fccd`.** Eleven new
tests. The layout and the normal allocation and retirement rules are
unchanged. No real user disk or account seed was used.

- The new [recovery model](../../../crates/sumi-kurafs/src/tests/recovery.rs)
  rejects an older whole image after the recorded acknowledgement, although
  `check` reports that image clean. It also detects an unexpected unlink,
  changed bytes and a live extent deliberately marked reusable in memory.
  Expected names, contents and ownership come from the client scenario.
  Physical allocation checks reuse the separate kept-root walk. B still
  needs the independent sharing and reachability logic for snapshots.
- Two transactions yielded 31 writes, four flushes and two replies.
  Replaying each of the 38 boundaries with the cache discarded and two
  seeded power cuts (`0x513b6d92` and the next seed) gave 114 recoveries.
  All 256 sector subsets of the first publication block passed separately.
  The simulated caller acknowledges a successful pool commit. The guest
  test separately exercises real `sync_all`. Also covered flush refusal
  and a second crash during wipe recovery, including both metadata copies.
- The host regression initially reproduced a silent replacement of a
  recognised Kura disk. The fix leaves that partition and any `.old` file
  untouched when open fails. A sys refresh, image check and normal image
  creation refused the same invalid disk. The two pool regressions also
  failed before the fix. Conflicting valid labels now stop open, and every
  retained slot copy participates in the feature check before rewind.
- 128 separately committed 4 KiB overwrites on a 32 MiB pool issued
  9,879,552 bytes of disk writes for 524,288 bytes of caller data
  (18.84× including metadata and slots). First reuse of the original
  data address occurred at commit 66. Recheck at L with the same workload.

| Disposable two-boot Kura workload | Stage 4 baseline | A |
|---|---:|---:|
| Initial open, bytes read | 645,120 | 649,216 |
| Second boot, bytes read at open | 649,216 | 653,312 |
| Initial open, guest time | 35.82 ms | 36.76 ms |
| Second open, guest time | 37.86 ms | 38.91 ms |
| Highest observed heap through a commit | 427,408 B | 427,408 B |

Each open pays one additional 4 KiB label read. Timings are single QEMU
samples. For these measurements only, the disposable build used the
`consoled` counting allocator in `kurafsd`, summed `BlkDisk::read` request
bytes around `open_disk_pool`, sampled `clock_get` there and read the
allocator peak after each commit. This measures allocated heap through
those sample points, excluding mapped objects. Repeated the two boots
and offline check successfully with uninstrumented guest sources.

**Reproduction.** The default three-package command below passed 473 tests
(179 engine, 58 serving, 236 xtask). Ten more `kurafsd` host tests passed.
The extra release run covered 256 seeds, 20,736 commits, 512 cuts, 311
rewinds and 41 shortened keeps. Clippy passed for the engine with warnings
denied. The two-boot check used the `kura_boot_check` workload alone in a
disposable runner. It is included in `cargo xtask test --boots`. Full boot
coverage and the complete seven-test long suite remain for L.

```sh
cargo test --locked --offline -p sumi-kurafs tests::recovery -- --nocapture
cargo test --locked --offline --manifest-path user-std/Cargo.toml --target-dir target/user-std-host -p kurafsd
KURAFS_SEED=51201 KURAFS_ITERS=256 cargo test --locked --offline --release -p sumi-kurafs tests::soak::random_ops_with_power_cuts_long -- --ignored --exact --nocapture
cargo clippy --locked --offline --tests --no-deps -p sumi-kurafs -- -D warnings
```

## B · Layout, validation and reachability

- [x] In `format.rs`, `volume.rs` and `pool.rs` specify the revision, item
  keys, fixed widths, limits, GUID source, overflow rules and reachable
  trees for every operation phase. Reserve an independent durable location
  for purge fencing. Check bounds before allocation. Include golden bytes,
  truncated fields, duplicates, unknown tags and fuzzed input.
- [x] In `check.rs` implement reference enumeration per
  selected view and physical mapping. Share the pointer decoder with
  production. Keep the reachability calculation independent of dead lists.
  Update the bitmap and pending encodings in `space.rs` as needed.
  Preserve separate reasons for current ownership and earlier ring reach.
  Make bitmap reconstruction conservative on partial reads.
- [x] Test constructed trees with one legitimate shared leaf across cuts,
  one missing live clone count, a loop, conflicting pointer checksums and
  births, false tree IDs, a partial BIG overlap, a corrupt cursor, damaged
  bitmap, missing metadata twin and blind ring sectors. Check host and
  guest agreement on refusal or protected space.

**Exit** — reconstruction equals the model for all valid fixtures. With
missing proof, no test permits allocation over an uncertain extent. No
public snapshot writer yet.

### B verification · 15 December 2026

Built on `d2e7ae45`. The [layout contract](../specs/2026-12-15-sumi-kura-stage5-layout.md)
records the fresh development revision `0x0001_0005`, byte offsets,
limits, identity rules, phases, feature gate and both clear fence records.
The branch does not migrate old disks. History fixtures are confined to
tests. Ordinary writable opens refuse a retained history bit.

- Added 14 engine tests. The catalogue suite checks golden bytes, every
  truncation, duplicate keys and identities, the 4,096-row bound and
  8,192 deterministic mutations (seed `0x5b`). Coverage includes conflicting
  births and checksums, a loop, partial BIG overlap, wrong tree, cross-volume
  sharing, incorrect clone counts, stale cursors and a changed DUP stripe.
- For each valid saved and draining fixture, advance 80 commits. Start
  with the separate retained-root verifier, add the physical locations of
  the saved leaf, file data and retention tree directly from the fixture,
  then compare against reconstructed allocation. Both bitmap copies were
  corrupted and a known data bit was cleared in memory. All expected
  physical blocks and pending allocations survived.
- Superseded R22. A damaged metadata subtree blocks reconstruction just
  as a read failure does. With an unreadable ring position or a missing
  leaf and lost bitmap, the affected chunk stayed fully allocated. A new
  file was forced elsewhere. One good metadata twin allowed repair.
- The Kura-only boot workload wrote, cut power, reopened the same disk,
  read the files back and passed offline inspection. On a separate
  disposable image with a damaged record at block 75, both host and
  `kurafsd` refused the pool. The entire 128 MiB disk compared equal
  before and after the refused opens. This third boot now runs with
  `kura_boot_check` in `cargo xtask test --boots`.
- Default suites passed 193 engine, 58 serving, 236 xtask and 10
  `kurafsd` host tests. Clippy passed for library and tests separately.
  The extra release run covered 256 seeds, 20,736 commits, 512 cuts,
  1,308 reopens, 338 rewinds and 41 shortened keeps. That workload covers
  ordinary writes. Crash qualification for the public history writer
  starts at C. The full boot matrix and seven long tests remain L gates.

```sh
cargo test --locked --offline -p sumi-kurafs -p sumi-kurafs-serve -p xtask
cargo test --locked --offline --manifest-path user-std/Cargo.toml --target-dir target/user-std-host -p kurafsd
cargo clippy --locked --offline --no-deps -p sumi-kurafs -- -D warnings
cargo clippy --locked --offline --tests --no-deps -p sumi-kurafs -- -D warnings
KURAFS_SEED=51457 KURAFS_ITERS=256 cargo test --locked --offline --release -p sumi-kurafs tests::soak::random_ops_with_power_cuts_long -- --ignored --exact --nocapture
```

## C · Atomic creation and retention

- [x] Implement catalogue lookup, snapshot set creation, hold tokens and
  immutable read handles in `sumi-kurafs`. Preflight every member and roll
  back failed admission. Publish final volume roots and all members through
  one durable commit. Reject every set containing service storage.
- [x] Audit every path to `Pool::retire` and `free_now`. Carry volume and
  tree generation through `data.rs`, `volume.rs` and `pool.rs`. Implement
  dead lists and reservation costs for metadata, inline files, small and
  BIG data, extent conversion and dirty-then-removed data. Preserve service
  zero-on-release. Include the case of slot numbers skipped after refusal.
- [x] Verify save, overwrite, rename, delete, same-transaction snapshot,
  repeated unchanged roots, multiple concurrent readers, hold retry,
  power cut during a protected four-volume set and subsequent rewind.
  Instrument tree reads to show that taking an unchanged snapshot does
  not walk the volume or write a reference count per block.

**Exit** — every cut yields either all requested roots or none. Keep writing
past ring expiry and verify snapshot-only bytes still read correctly.

### C verification · 15 December 2026

Built on `ac7d2a63`. See the [active-set layout and writer contract](../specs/2026-12-15-sumi-kura-stage5-layout.md#active-sets-and-holds).
The trusted engine exposes set creation, enumeration, owner-bound holds
and read handles for saved files and directories. No guest management
request or shell command is enabled. G owns caller authentication, policy,
expiry and the public CLI. D owns deletion and the next lifetime review.

- Added 13 engine tests and one serving test. Covered same-commit creation,
  multiple readers during dirty writes, rename, dirty unlink, sparse files,
  inline and BIG conversion, unchanged cuts, split retention trees, a birth
  between cuts, low-space refusal, failed entropy, duplicate identity and
  lost set and hold replies. With both recent copies refusing slot 1, the
  cut remained 1 and publication was 2. A wrong owner or arguments could
  not reuse a request. Missing bindings, a false hold count and missing
  retention metadata prevented writable open.
- In the four-member protected case, three file volumes and one sealed
  volume changed together. A separate service volume held the sentinel.
  The successful trace had 35 steps. At 36 boundaries discard the cache
  or cut it with either seed `0x5c33 + boundary` or `0x5c34 + boundary`.
  All 108 recoveries and the 256 sector subsets of the first publication
  block passed. Each checked the publication window, every member's bytes
  and identity, the prior cut, pool UUID, sentinel and a second open.
  A subsequent writable rewind removed the set while preserving the prior
  point. A handle from the abandoned mount failed.
- After 90 further commits all four original cuts were outside the ring.
  The verifier recorded physical pointers directly from live trees at
  capture and checked their bytes against original hashes, including
  both metadata stripes. The union of these allocations, remaining list
  pages, ordinary kept roots and pending blocks matched the allocator.
  Rebuilding reproduced the same allocation. Service data and both copies
  of its root were wiped while the saved home bytes remained readable.
- With the node cache emptied, two unchanged cuts over one extent issued
  18 disk writes. Two over 384 sparse extents issued 16. Both traces had
  zero reads from volume nodes or data. The difference reflects the
  pool metadata needed for each fixture. This measures capture only.
- The isolated `kura_boot_check` workload passed four QEMU boots. After the
  first guest sync and power cut, the host saved `home/root` on a separate
  copy. Sumi appended to `note`, synced and restarted `kurafsd`. The host
  found both lines live and only the original line in the saved root.
  The original image also passed the untouched reboot and offline check.
  A damaged fence still stopped the guest without changing disk bytes.
- The default suites passed 206 engine, 59 serving, 236 xtask and 10
  `kurafsd` host tests. Clippy passed for the two libraries and their
  tests. All 13 snapshot tests also passed in release. The ordinary
  power-cut workload covered 256 seeds, 20,736 commits, 512 cuts, 1,248
  reopens, 340 rewinds and 37 shortened keeps. The full boot matrix
  and complete long suite remain L gates.

```sh
cargo test --locked --offline -p sumi-kurafs -p sumi-kurafs-serve -p xtask
cargo test --locked --offline --manifest-path user-std/Cargo.toml --target-dir target/user-std-host -p kurafsd
cargo test --locked --offline --release -p sumi-kurafs tests::snapshot -- --nocapture
KURAFS_SEED=51713 KURAFS_ITERS=256 cargo test --locked --offline --release -p sumi-kurafs tests::soak::random_ops_with_power_cuts_long -- --ignored --exact --nocapture
cargo clippy --locked --offline --no-deps -p sumi-kurafs -p sumi-kurafs-serve -- -D warnings
cargo clippy --locked --offline --tests --no-deps -p sumi-kurafs -p sumi-kurafs-serve -- -D warnings
```

## D · Deletion, recovery and pressure primitives

- [x] Implement durable work ownership, bounded cursor steps and restart.
  Transfer each entry to the previous eligible holder or current pending
  queue. Charge the job until settlement. Make membership change conflicts
  explicit. Check the publication order of source removal and destination.
- [x] Exercise every deletion ordering of three cuts, including the example
  in design section 4, births on both sides of each cut, an empty list,
  held and pinned points, ordinary writes during drain and another power
  cut on the first recovery batch. Force one-entry batches.
- [x] Extend dead-volume drain and large-file unlink and truncate. Test
  deep and sparse files, partial BIG tails, truncate then regrow, old
  handles, refusal to drop a retained volume and an unreadable work page.
  Verify both normal release and shortening with an older timed twin.

**Review gate** — produce a per-extent trace from live through retained,
pending and reusable. Check the three-cut permutations against independent
reachability, including the first reused address. No double-free, permanent
leak on a healthy disk or time-only release. Review before exposing history.

### D verification and review · 15 December 2026

Built on `c94299a7` in `codex/kura-desktop-integration`. See the
[work records and credit calculation](../specs/2026-12-15-sumi-kura-stage5-layout.md#resumable-work).
The engine accepts authorised removals. Guest management and `kura`
remain disabled until G. This is the ownership review point before E.

#### Trace of a 4 KiB extent

The simulation used a fresh 32 MiB pool. One file accumulated four
pages at generations 10, 13, 16 and 19. Manual cut 12 saw page one,
automatic cut 15 saw pages one and two, and automatic cut 18 saw
the first three. D models the last live reference disappearing at 20.
E repeats this with the original name removed at 19 and a live clone
keeping the first page until 20.

| Generation | State of logical and physical block 768, born at 10 | Charged to history | Reusable |
|---|---|---|---|
| 10 | Live | 0 | No |
| 12, 15, 18 | Live and saved | 0 | No |
| 20 | Final unlink, list 18 owns the entry, three saved roots | 4 KiB | No |
| 21–22 | Remove 15, still readable at 12 and 18 | 4 KiB | No |
| 23–24 | Remove 12, reserve its charge until settlement, then unique to 18 | 0 after settlement | No |
| 29 | Remove 18 from lookup, unprocessed list still owns 768 | 0 | No |
| 30 | Transfer to ordinary pending with release generation 30 | 0 | No |
| 93 | Oldest kept generation reaches 30, allocator clears the bit | 0 | Yes |
| 94 | New file receives logical and physical block 768 | 0 | Allocated again |

Every run forced one-entry batches. The reference model used complete
file bytes in each surviving cut to predict holders independently of the
list walker. Each batch also ran the checker. A page born at 16 could
only go to 18. The page born at 19 went straight to pending at 20.
Advancing the test clock to 500 seconds could not override a
recent root. At release the test checked the physical bit, all kept
generations, first reuse and a clean reopened pool.

| Order by cut | Pending from | First free | First reuse |
|---|---:|---:|---:|
| 15, 12, 18 | 30 | 93 | 94 |
| 12, 15, 18 | 26 | 89 | 90 |
| 15, 18, 12 | 30 | 93 | 94 |
| 12, 18, 15 | 29 | 92 | 93 |
| 18, 15, 12 | 32 | 95 | 96 |
| 18, 12, 15 | 29 | 92 | 93 |

#### Failure and capacity checks

- Added 12 engine tests and one serving test. Across the tombstone
  and three transfer commits, 1,078 recoveries covered every traced
  boundary and all 256 sector masks on the first recent slot write of
  each transaction. Each subsequent batch started on a recovered pool.
  Another 40 recoveries covered a large unlink and its first recovery
  commit. Checked pool UUID, unrelated seeded data, saved contents,
  the acknowledgement window and convergence after a second open.
- Refused the data flush and slot flush separately and both copies of a
  recent position. Verified that a skipped slot preserves the transfer
  generation. Held one older timed twin at 11. Both normal release and
  explicit pressure shortening to four roots kept it out after restart.
  Corrupt ownership and unreadable work pages prevented writable recovery.
- On the minimum pool, 680 sparse entries beyond 16 GiB detached in
  31 disk writes. A cut inside a BIG extent preserved the prefix and
  returned zeroes after regrowth. The saved version survived a rewrite,
  restart and bitmap rebuild. A service range retained its wipe
  requirement through volume removal. The idle service timer resumed
  work after reopen and stopped after the last batch.
- Filled a separate minimum pool until normal creation failed. The
  range and first deletion took 200 one-entry steps before removing
  the final cut. Reopening at the boundaries and finishing the work
  left a clean allocation check. The maximum one-entry request was
  205 metadata credits within a 230-credit freeing margin.
- The initial regressions exposed missing detached roots in the separate
  kept-root enumerator and a volume removal conflict. The independent
  walk now visits those roots. Committed ranges finish before their
  dead volume advances. Uncommitted splits disappear with the dirty
  tree, which leaves the prior durable root responsible for the bytes.
  Dead-volume recovery uses the persisted cursor because the removal
  generation exists only in memory.

#### Verification runs

524 default tests passed (218 engine, 60 serving, 236 xtask, 10
`kurafsd` host). All 25 snapshot tests passed in release. The separate
256-seed release workload covered 20,737 commits, 512 cuts, 1,292
reopens, 299 rewinds and 45 shortened keeps. Clippy passed for both
libraries and their tests with warnings denied.

The targeted `kura_boot_check` in a disposable copy built the Sumi guest
and passed four QEMU boots, including saved-home checks, service restart,
unchanged-image reboot and refusal of a damaged fence. The harness
selected this case only. The D fault matrix ran on `SimDisk`. The
full boot matrix and remaining ignored long tests belong to L.

```sh
cargo test --locked --offline -p sumi-kurafs -p sumi-kurafs-serve -p xtask
cargo test --locked --offline --manifest-path user-std/Cargo.toml --target-dir target/user-std-host -p kurafsd
cargo test --locked --offline --release -p sumi-kurafs tests::snapshot -- --nocapture
KURAFS_SEED=51969 KURAFS_ITERS=256 cargo test --locked --offline --release -p sumi-kurafs tests::soak::random_ops_with_power_cuts_long -- --ignored --exact --nocapture
cargo clippy --locked --offline --no-deps -p sumi-kurafs -- -D warnings
cargo clippy --locked --offline --tests --no-deps -p sumi-kurafs -- -D warnings
cargo clippy --locked --offline --tests --no-deps -p sumi-kurafs-serve -- -D warnings
cargo clippy --locked --offline --no-deps -p sumi-kurafs-serve -- -D warnings
```

**Review boundaries.** The trace covers a single final live reference.
E owns shared references. The trusted per-entry charge and reservation
are inputs to F's indexed totals and quotas. Replay records have hard
limits and remain until G supplies expiry. A blocked job keeps its
allocation. No command, guest management request or automatic deletion
policy was enabled.

## E · Shared live data

- [x] Implement same-volume regular-file cloning in the pool and serving
  layer with private staging for large files. Add checked `CLONE` messages
  in `sumi-proto` and exercise guest request routing and `cp` in tests.
  Enable the public operation after F verifies the accounting.
  Fall back to an ordinary copy only for explicitly unsupported cases.
- [x] Test inline, sparse and BIG extents, partial-page CoW, clone of a
  clone, concurrent source modification, deletion in either order, quota
  reservation hooks, snapshot before and after cloning and a cut between
  increment and publication. Run the D matrix again with a live clone.
- [x] Use sharing for eligible host `SameAs` image entries. Retain independent
  object IDs and modes. Reboot after changing only one alias. Recheck
  sealed writes, executable version keys, libraries and host refresh.

**Exit** — counts agree with the live walk and each saved view. Source
removal, copy mutation and snapshot expiry cannot alter another file.

### E verification · 15 December 2026

Built on `691f9a5b` in `codex/kura-desktop-integration`. See the
[sharing format and publication rules](../specs/2026-12-15-sumi-kura-stage5-layout.md#shared-live-data).
The trusted engine and offline system image builder can clone now.
`dir::cloning::ENABLED` remains false for both `kurafsd` and `cp`.
F must connect quota admission and verify its limits before public use.

#### Interface and release decisions

- `CLONE_SOURCE` on a readable file and `CLONE` on a directory bind a
  caller token to the kernel sender PID, principal and both connections.
  Neither message accepts a file ID. Recheck the file's read permission,
  directory write and search rights, connection restrictions and revision.
  Reject service storage, sealed guest destinations, cross-volume operations
  and existing names. A batch reply of `ShouldWait` requires an identical
  continuation. Allow 64 offers and one active copy per pool. Closing either
  end or 60 seconds of inactivity drops the lease.
- The client uses ordinary copying for existing destinations and unsupported
  files. A fresh copy can fall back on `UNSUPPORTED` or `CROSS_DEVICE`
  before any accepted batch. A conflict, short reply, ambiguous failure,
  permission error or space refusal propagates to the caller.
- The offline builder checks the explicit compiler and library pairs
  against the final source bytes, regardless of input order. A fresh alias
  can share extents. Existing objects retain their IDs through refresh
  and take the normal write path when their bytes change. Old independent
  pairs are not retroactively consolidated.
- A 32 MiB pool filled to refusal rejected a fresh copy. After remount it
  released both 96-extent names in single-entry steps while preserving
  the saved bytes. Removal waited for the reader, then completed. Normal
  reservations on a sharing pool preserve at least 477 metadata credits.

#### Ownership and recovery

All six deletion orders from D passed with a real copy at generation 17.
For order 15, 12, 18, block 768 was born at 10 and held twice at 17.
Removing the original at 19 left the clone as sole live owner. Its
unlink at 20 transferred the page to list 18. The block went pending
at 30, became free at 93 and was allocated again at 94. Each saved
tree had its own count. The independent physical walk now includes
retention-list nodes, saved trees and outstanding tombstone entries
when requested, checking the checksums on both metadata stripes.

The 35-extent sparse copy passed 832 cut recoveries through private
publication and 824 through a second interruption during orphan cleanup.
Each run enumerated all 256 sector masks at each of three slot writes.
Seeds start at `0x5e21` for the separate service sentinel and `0x5e22`
for cuts. Separate trials refused each publication flush or both slot
copies and repeated recovery with seeds `0x5e31` through `0x5e38`.
Missing and forged counts, a mismatched birth and a lost stage descriptor
stopped writable open without a disk write.

#### Verification runs

16 new tests landed in E. 664 default tests passed across the affected suites (229 engine, 61
serving, 113 protocol, 237 xtask, 11 `kurafsd` host, 8 tools library
and 5 `cp`). All 36 snapshot tests passed in release. The separate
256-seed general workload covered 20,737 commits, 512 cuts, 1,222
reopens, 343 rewinds and 40 shortened keeps. Clippy passed for both
Kura libraries and their tests with warnings denied. The wider Clippy
run reported six pre-existing warnings in `privilege.rs` and xtask tests.

A disposable checkout selected `kura_boot_check` and the normal boot
with `alias_reboot_check`. Six QEMU boots covered the recovery pair,
saved-home fork, invalid fence, normal image and reboot after changing
only `bin/cc`. The normal image check compares all supplied system
files read-only before refresh and after reboot. The guest clone path
ran in host tests with the operation enabled for those tests. No public clone request was
enabled in QEMU. The combined qualification run and remaining ignored long tests stay in L.

```sh
cargo test --locked --offline -p sumi-kurafs -p sumi-kurafs-serve -p xtask -p sumi-proto
cargo test --locked --offline --manifest-path user-std/Cargo.toml --target-dir target/user-std-host -p kurafsd
cargo test --locked --offline --manifest-path user-std/Cargo.toml --target-dir target/user-std-host -p tools --lib --test cp
cargo test --locked --offline --release -p sumi-kurafs tests::snapshot -- --nocapture
KURAFS_SEED=52225 KURAFS_ITERS=256 cargo test --locked --offline --release -p sumi-kurafs tests::soak::random_ops_with_power_cuts_long -- --ignored --exact --nocapture
cargo clippy --locked --offline --no-deps -p sumi-kurafs -- -D warnings
cargo clippy --locked --offline --tests --no-deps -p sumi-kurafs -- -D warnings
cargo clippy --locked --offline --tests --no-deps -p sumi-kurafs-serve -- -D warnings
cargo clippy --locked --offline --no-deps -p sumi-kurafs-serve -- -D warnings
cargo clippy --locked --offline --no-deps --tests -p sumi-proto -p xtask
cargo clippy --locked --offline --no-deps --manifest-path user-std/Cargo.toml --target-dir target/user-std-host -p kurafsd --tests
cargo clippy --locked --offline --no-deps --manifest-path user-std/Cargo.toml --target-dir target/user-std-host -p tools --lib --test cp
```

## F · Quotas, capacity and account lifecycle

- [x] Build birth-range sums, live and retained usage, exception support,
  unique bytes, owner index and limits. Compare every transition to full
  set arithmetic. Include removal of an older manual point that changes
  charges on younger automatic lists without freeing a block.
- [x] Recompute `Need`, `RESERVE_PER_OP`, `COMMIT_RESERVE` and the freeing
  margin in `alloc.rs` from worst-case splits, bitmap pages, duplicate
  stripes, work batches and outstanding writers. Separate system capability,
  per-volume guarantee and freeing headroom. Reject overcommit before
  mutation. Test simultaneous reservations against the same last block.
- [x] Carry `storage = own SIZE` through `sumi-config`, service startup and
  storage provisioning. Prove an ordinary UID 0 connection cannot spend
  the system reserve. Exercise account updates, restart, service cap and
  service zeroing on a full pool.
- [x] Replace `homes.rs::owns_any` walks with the checked index. Coordinate
  reversible removal in `privd`, `accountd` and `kurafsd` before boot-time
  home creation. Test refusal, lost reply after commit, same-name reuse,
  login race, held history, `again` and a crash at every service boundary.
- [x] Fill fragmented 128 and 256 MiB images, including metadata pressure
  from tiny files and repeated manual snapshots. Demonstrate deletion of
  a file larger than the margin can process in one step. Measure batches,
  minimum free space and time until a new small write succeeds.

**Exit** — no acknowledged mutation can become an uncommittable dirty
batch due to reservation error. No failed account removal loses the original
home. No quota-only failure consumes automatic history.

### F verification · 15 December 2026

Built on E (`dbf628c6`). Enabled the public clone protocol after capped
clone admission and recovery passed. The owner requested the whole-system
review after Stage 5. The separate purge proof still belongs to K.

- Compared charged, automatic, live, unique and catalogue totals with
  physical stripe sets walked independently, including shared data,
  dirty writers, a lower cap, remount and removal of a manual point
  whose blocks stay on the younger automatic list. A quota-only refusal
  preserved the automatic point and commit number. Tested two reservations
  against the final ordinary block.
- Exercised private record recovery after prepare, each staged record
  component relevant to UID lifetime, ready marker, partial renames,
  marker removal and loss of the final reply. Checked exact file contents
  and UUID on rollback, refusal with history, stale ticket rejection,
  reusing a name, malformed input, a lower service cap and restart.
  The guest exposed a bad assumption in the first implementation.
  Issued UIDs can be active and already reserved against reuse. An active
  matching record now restores the home even in that case.
- Ran `tests::snapshot::quota::full_pool_recovery` in release with
  `--ignored --exact --nocapture`. Both images had 32 manual points,
  fragmented large files and tiny files. Ordinary writes to the service
  failed at pressure. A delegated account record write committed, survived
  reopen and was physically zeroed after truncation. No reservation
  overrun occurred. The first small write succeeded immediately after
  the unlink commit and reopen, before further background batches.
  Timings are local SimDisk observations.

| MiB | Sparse pages | Tiny files | Minimum free blocks during drain | Drain commits | First write | Drain elapsed |
|---|---|---|---|---|---|---|
| 128 | 999 | 338 | 3075 | 175 | 15.84 ms | 31.47 ms |
| 256 | 1982 | 207 | 5819 | 349 | 29.24 ms | 64.68 ms |

- Ran locked offline tests for both Kura crates, `sumi-accounts`,
  `sumi-config`, `sumi-proto` and `xtask`, the user-std host suites
  for `kurafsd`, `privd`, `accountd`, tools and cp, and Clippy on the
  Kura libraries and tests with warnings denied. Replayed 256 release
  power-cut iterations at seed 52481.
- Disposable boot groups exercised the Kura write, saved home, restart,
  fence and offline checks, service cap readback, system alias reboot,
  `login-accounts` including the active-session refusal, `login-persist`
  across two boots and `fude-tools`. The phase-wide randomized qualification,
  calendar notices and destructive purge gate remain separate.

## G · History in ordinary guest programs

- [x] Define typed history, usage, snapshot, volume and quota messages,
  cursor invalidation and error mapping in `sumi-proto`. Implement view
  identity in `sumi-kurafs-serve/src/tree.rs` and guest connection dispatch.
  Keep the existing `versions.rs` executable cache isolated. Test malformed
  messages, stale IDs, transferred handles and peer death.
- [x] Build `kura` in `user-std/tools` with `sumi-args`, register its boot
  module and ordinary command view in `xtask`. Implement the one-use
  `/admin/kurafs` policy through `privd`, retaining `/admin/homes`. Test
  denied, replayed and substituted requests. Never accept a raw UID field
  from an untrusted client as authority.
- [x] Verify quota and volume changes in the guest. Lose a management
  reply, resend the same operation ID and prove that only one snapshot
  or charge exists. Reject reuse with altered arguments or a different
  identity. Exercise expiry and a service restart during the retry.
- [x] In Fude create a file, save it, replace it, delete it, find it through
  the parent history and copy it back. Verify the bytes after reboot.
  Compare `VERSIONS` and directory results for rename, delete and recreate,
  unchanged adjacent snapshots, chmod, identical clock times and invisible
  intermediate states. Test denied ancestor traversal and every mutation
  entry point, including both sides of rename and executable requests.

**Exit** — ordinary programs use the public interface and the same stamped
authority in both console and desktop sessions. A live history reader pins
only its authorised view and releases it on disconnect.

### G verification · 15 December 2026

Based on F (`8c8a1817`). Ran the locked offline Kura, serving, protocol,
policy, config, account and xtask suites, the guest services on the host,
the command parser, tools library and cp tests. Both Kura libraries and
their tests also passed Clippy with warnings denied. Covered revoked
ancestor traversal, same-time recreation, late generation overflow, stale
pages, reader lifetime, grant expiry and substitution, restart with a
lost reply and replay against different arguments or caller.

The disposable login-persist QEMU run used a normal test account in Fude
and the actual password box. Saved `note`, overwrote and deleted it,
listed versions and copied it from `.versions`. Created `data/docs`
and set the home quota to 40 MiB with a 36 MiB warning. Verified the
restored bytes, volume and quota after restart. An earlier run exposed a
test ordering assumption in the checker. Sequenced the three checks and
reran both boots successfully. No private accounts or user disk.

## H · Time, pressure and durable events

- [x] Extend `user-std/kurafsd/src/main.rs` cadence with an injectable clock.
  Test invalid RTC, DST, repeated midnight, leap day, month ends, backward
  movement, large jumps, long shutdown and duplicate wakeup after restart.
  Prove the 24-hour, 14-day and two-calendar-month selections independently.
- [x] Build the private event record and acknowledged owner notices. Hook
  login warnings into text and graphical sessions. Fill and wrap the
  10,000-entry record. Verify a pending notice survives wrap and a crash
  either side of acknowledgement without leaking to another login.
- [x] Test simultaneous low space and expiry across multiple homes, ties,
  oldest held point, delayed release, no eligible point, writer retry and
  protected four-volume sets. Verify pressure trimming cannot consume all
  history while a single blocked release is outstanding. Exercise clean
  STOP, restart and interrupted background work.

**Exit** — each automatic creation, expiry or pressure decision matches
the reference calendar and is durably explained. Every service volume
remains absent from all snapshot paths.

### H verification · 15 December 2026

Based on G (`2f6a2109`). The locked offline Kura release suite passed 242
tests, with eight ignored tests reserved for L. Including serving, xtask,
account, config, policy, protocol, services and tools, 895 checks passed.
Both filesystem libraries passed Clippy with warnings denied. Re-ran the
237 xtask tests after the final guest script change.

Injected UTC and monotonic samples at ISO week boundaries, month ends and
leap day. UTC alone determines tiers, independent of DST or repeated local
midnight. Exercised identical times across homes, repeated wake after a
cut, regression, missing time, long shutdown, a second restart during the
one-hour wait, hold, pin, delayed release and a protected system set.
Replayed the writes and flushes around creation, pressure and acknowledgement
with torn images (seed family `0x5a00`). A pending notice survived 10,001
later diagnostics. An artificial flood at nanosecond intervals exhausted
ordinary space when old timed roots were still required. Separate tests now
cover overload on 32 MiB and normal wrap on 256 MiB at 31-second intervals.
An unnecessary diagnostic commit in a pool without automatic history
changed the existing pressure retry count. Removed it and re-ran the test.

Disposable guests passed Kura with offline checks, normal and alias reboot,
accounts, persistence and Fude tools. The first stronger check ran before
newly seeded homes reached their first commit. Waited one group interval
and reran the guest. The fixture requires an automatic entry, a distinct
manual cut, deleted-file recovery and quota readback across reboot.
Panel and console acknowledgement paths compile for the guest. The
combined two-user and shutdown qualification remains in L.

## I · Directory watches

- [x] Add `WATCH` to the directory protocol, `kurafsd` and the ordinary
  client API. Specify bounded message sizes, sequence wrap, overflow
  acknowledgement, revocation and cleanup on either peer's death.
- [x] Test registration during mutation, enumeration across pages, same-
  and cross-directory rename, replacement, chmod, permission loss, a
  stalled receiver, final overflow with no subsequent write and reconnect
  after `kurafsd` restarts. Include per-user and total memory exhaustion.
- [x] Run a guest consumer against an application directory. Install,
  rename and remove disposable bundles. Compare its converged names and
  identities with a fresh listing. Leave shell integration to 9.11 H.

**Exit** — the client converges after quiescence without polling. A denied
or slow watcher cannot obtain private names or prevent commits.

### I verification · 15 December 2026

Based on H (`0823a46e`). Locked offline runs passed 77 serving tests,
116 protocol tests and 13 host kurafsd tests. Both filesystem libraries
passed Clippy. Covered mutation between scan pages and before ACK,
replacement, both kinds of rename, chmod, removal, ancestor revocation,
overflow with no further writes, wrap, per-UID and total refusal, dropped
handles and restart. Protocol tests include every prefix of a maximum
rename. The disposable Kura boot used the ordinary `sumi_rt::watch`
client in a home Applications directory. It waited for a concurrent
creator, renamed a bundle, stalled through 36 changes, received overflow,
compared a rescan with independent directory and stat calls, then removed
the bundle. Both service restarts rejected the old stream and verified
the rebuilt listing. Two boots and the offline checks passed. Shell
catalogue integration remains with 9.11 H.

## J · Approved cleaning

- [x] Implement size and ownership preview, canonical plan binding and
  single-use grants for paths and automatic snapshot sets. Reuse D for
  bounded release and H for durable event and notice delivery.
- [x] Race the protected box with replacement, a new descendant, rename,
  changed credentials, a new snapshot, a new hold and a second client
  replaying the grant. Exercise denial, partial success across multiple
  paths, close during approval, disk full and crash before success reply.
- [x] Verify recursive scope, sticky directories, multiple owners, exact
  exclusive date cutoff and no effect on unrelated or manual history.

**Exit** — only the approved targets disappear. Each affected owner can
read their notice at next login. Unrelated sessions see no path details.

### J verification · 15 December 2026

Based on I (`a542937b`). Locked offline release filesystem tests,
serving, protocol, policy, config, account, xtask, guest service host
tests, tool parser and copy tests. Ran Clippy on both Kura libraries
and their tests. Checked lost replies with a replacement at the original
name, substituted caller, duplicate grant, nested sticky ownership,
pending approvals during rename and child creation, pinned readers,
holds, a leap-day cutoff and adjacent manual points.

An initial two-cut test failed on writable reopen because the validator
still enforced D's single-deletion rule. Defined and enforced same-
generation automatic groups and tested reopening after every one-entry
drain batch. Replayed cuts through live and four-point publications
(seed families `0x5ca0` and `0x5da0`). An oversized reservation failed
before any of the 95 children or the owner record changed. The simulated
old root and the saved contents were checked separately.

The disposable Fude login test exercises a protected password prompt
and checks that an approved directory vanishes. The multi-path variant
also requires an error for a second, absent path. Reboot checks restored
bytes and limits, followed by the offline image check.

The shared help formatter lists command syntax separately from flags.
Kura and devctl use the command table. Host tests for `sumi-args`
exercise all 37 tools, including command sections, complete flag help,
Fude completion definitions and a 79-column limit. The disposable guest
ran `kura --help` from Fude and logged the usage, command and option
rows separately. Desktop timing diagnostics are tracked as Phase 9.11
cleanup. No window server change here.

## K · Purge, separately reviewed

**Before any destructive code**, write down the exact fence locations,
redundancy, sequence numbers and behaviour if either copy is torn, stale
or unreadable. Model each transition including re-entry during recovery.
Prove every writable opener honours the same barrier. Review the bounds on
scratch space, maintenance time, scope of rewind loss and erasure wording.
A fault that makes the state unknowable must block destructive progress.

| Last durable boundary | Permitted recovery | Prohibited result |
|---|---|---|
| Preview or preparation only | Original complete state, discard private staging safely | Any original bytes overwritten |
| Interlock set, publication uncertain | Resolve the durable phase under maintenance authority | Guessing a fallback from one readable slot |
| New roots published, fence incomplete | Finish fencing with quarantine held | Normal writable mount, wipe or false success |
| Fence verified | Resume from verified exclusive ranges | Any selectable old view of the target |
| A wipe flushed, cursor uncertain | Repeat only on still-quarantined space | Zeroing live or reallocated storage |
| Wipe complete, stale work roots possible | Remove replay paths before reuse | Returning addresses to ordinary allocation |
| Completion durable, reply lost | Query completion by operation ID | Reapplying purge to a replacement at that name |

- [x] Implement preview, authority, survivor walk and staged rewrite first.
  Compare candidate targets to independent physical address sets. Include
  deleted-only paths, kept-only bytes, different historical owners, hidden
  siblings, inline data in shared leaves, duplicate metadata, clones,
  non-contiguous holders, pending ranges, held points and new GUIDs. Test
  that owning the file and passing `-f` cannot authorise discarding other
  users' rewind history. Verify unaffected data remains unchanged.
- [x] Exercise the transition table with a write-recording simulated disk.
  Reject any write outside the permitted work or exclusive ranges. Cut on
  every fence copy, flush, readback and progress update. Inject permanent
  refusal, blind slots and a second failure during restart. Try guest mount,
  host refresh, check and every rewind position at each stage.
- [x] Inspect raw targeted sectors for zeroes **before reuse** and compare
  survivors byte-for-byte. Then force reuse, reboot and test that no stale
  cursor can wipe the new owner. Confirm the trace and owner-visible result
  survive reply loss. Repeat on an isolated guest disk.

**Exit** — no unresolved fence or survivor case, no overstatement of
erasure and no success before the last required flush. Any unproven case
keeps the command disabled and the milestone open.

### Historical K checkpoint · 15 December 2026

**Open, destructive interface disabled.** Based on J (`3749a01a`).
The [separate recovery review](../specs/2026-12-15-sumi-kura-purge-recovery.md)
precedes the write experiment. The ordinary command rejects `purge`,
`purge -f` and `purge --list`. No new public service operation, policy
grant or write path. `purge::inspect` is offline and read-only. Source
disks must be unmounted. All runtime code in this milestone rejects
attempts by the walk to write or flush through its disk adapter.

- The planner fingerprints the complete ring, reads all recoverable
  versions and builds private logical replacements. It collects owner
  changes, proposes replacement GUIDs, recomputes survivor clone counts,
  coalesces saved cut membership and removes surviving addresses from
  physical candidates. Candidate count is **not** erasure authority.
  Bounds are 512 MiB input, 4096 views, 32768 visited items, 16 MiB
  of item values cumulatively and 65536 entries per physical set.
- Seven new release tests include a held point, deleted-only extent,
  hidden sibling, recursive replacement, clone, all 148 single-twin
  failures, blind reads, cut replay (`0x5bac`), refusal of individual
  writes and flushes (`0x5bcc` family), and real data-address reuse.
  The linked test-only SimDisk experiment uses an immutable manifest
  supplied independently of the disk, a single live unlink, an inline
  surviving sibling and a separate walk of the proposed root. It tests
  zeroes on all three original blocks before allocation resumes. A
  refused or torn fence prevents open at every attempted rewind. This
  is evidence for sequencing only.
- Locked offline release filesystem suite (252), serving (80), xtask
  (238), both library and test Clippy gates, tools and parser passed.
  The host test checked both maintenance positions with image reuse,
  normal run, sys refresh and offline inspection. The disposable Kura
  boot repeated both the ordinary and saved-home checks. On separate
  disks the guest refused block 75 and block 32431 respectively. Both
  128 MiB images compared unchanged after QEMU stopped.

**Release blockers.** A rename from `kept` to `a` and back produced
three cuts with a common data extent. Purging `a` preserves the first
and last holder and the live version. The planner knows this, but
`check/history.rs` still infers one continuous range, `snapshot/drain.rs`
can transfer to the intervening point and `quota.rs` can charge it.
A saved leaf written today also fails the existing root birth rule.
No fallback to pretending an older birth. A release needs durable
exception rows and independent validation, staged physical reconstruction,
pending provenance, authenticated authority, durable manifest replicas,
new audit and nonce records, proof across interruption of the full
operation and guest erasure tests. Do not mark K or Stage 5 complete.
Run independent L qualification with the command gated off.

### K completion · 16 December 2026

The [recovery protocol](../specs/2026-12-15-sumi-kura-purge-recovery.md)
supersedes the checkpoint above. The three-cut test now executes the
real rewrite, reopens, retires the shared extent, transfers its charge,
drains and deletes all points. Active readers and holds block admission.
Released holds remain consumed after GUID replacement. Scope is limited
to authorised home and data trees. Every operation requires a fresh
administrator decision about the pool-wide rewind loss.

The ten purge tests include a real inline and extent replacement,
interruption after each recorded step with a second interrupted recovery,
damaged manifest refusal without writes, raw zeroes before reuse, a new
file at the old name and exhaustive slot-sector model checks. The serving
test covers wrong caller, stale approval and idempotent reply loss.
Release host suites passed 259 engine and 81 serving cases, with eight
long cases opt-in. Protocol, policy, management CLI, privd and 238 xtask
checks passed. Strict Clippy on engine and serving used `--no-deps`.

A disposable two-boot `login-persist` run exercises the password box even
with `-f`, visible history listing, live and saved deletion, raw image
marker absence, persisted trace and full offline check. Early guest
failures found an insufficient planning timeout, unrelated seed clone
work and an oversized approval. The service now allows time for the
full census, scopes job checks and refuses any warning it cannot display.

## L · Combined qualification and handoff

- [x] Extend random model runs with mixed create, write, rename, clone,
  snapshot, hold, trim, limits, home removal, purge and restart. Include
  data corruption as well as valid but inconsistent indexes. Repeat the
  original deep-tree, random image, power-cut and space-pressure suites.
- [x] Run a disposable two-user guest through console, graphical login,
  Fude, copy-back, quota, pressure, watch overflow, logout and shutdown.
  Kill QEMU during a large staged copy and restart without reseeding.
  Verify an atomically published destination is complete or absent.
  Ordinary streamed writes have only the documented fsync guarantee.
  Run the existing home-built executable after reboot. Check every used
  image offline after QEMU stops.
- [x] On the 512 MiB machine measure mount and reboot times, heap high-water
  mark, maximum batch duration, write amplification, history list latency,
  clone savings, commit latency during frees and reserve headroom. Compare
  with A under five console sessions and the desktop. Record the numerical
  limits and evidence for the `READ` cache decision. Reject unbounded
  growth, event-loop starvation or reservation fallback on a healthy disk.
- [x] Run the complete regression and the ignored release tests below.
  Repeat full boots for nondeterministic failures. Preserve seed, failing
  image, operation sequence and gate status. Re-run every fixed failure.
- [x] Update filesystem invariants, operator help, the roadmap and open
  follow-ups. Hand Stage 6 the reference walker, protected damage cases,
  purge state table, event schema and boot-module command. Carry no silent
  dependency on future repair to protect live blocks today.

### L qualification record · 15 December 2026

**Historical independent checks only.** This run starts at K checkpoint `5b37c1b7`.
Purge remains unavailable. There is no successful end-to-end purge or
mixed purge run. Keep its blockers above visible through Stage 6.

#### What the tests exercise

- `tests::snapshot::qualification` compares four 96-operation runs
  (`0x5c01` through `0x5c04`) with independent names, identities, bytes,
  historical views and physical accounting after each step. Each seed
  covers all ten operation categories. Reopen, drain and resolve the
  home against the account decision. Preserve an unrelated sentinel.
  Protection against malformed metadata and data corruption also runs
  in the separate validation, damage and fault-injection suites.
- In the Kura guest, provoke watch overflow and require a converged
  rescan. Write 40 sparse 4 KiB regions at 128 KiB intervals. Require
  `MORE` from the real clone protocol, then kill the VM before the next
  batch, leaving both connections open. Restart the same pool without
  reseeding. Check the original bytes and holes, the absent destination
  and revoked handles. On the host, require actual abandoned work and
  finish it on a separate fork before testing saved-home recovery.
  The R62 fixture counts only changed client syncs. Counting idle work
  could stop the server at reboot before the test client connected.
- `cargo xtask desktop-power` takes a snapshot from Fude, restores a
  file through `.versions` and sets another user's home limit to 64 KiB
  with a 32 KiB warning. Require one grant, no second private-usage
  prompt. On console 3 a guest copy must fail and a small write must
  succeed. Check the restored contents, the guest marker and actual
  quota offline. Require logout, reboot, a second graphical login,
  execution of the home-built program and clean power-off. The additional
  `cargo xtask desktop-pressure` run installs the guest test client on
  a dedicated automated image only. As `shelltest` in Fude it checks
  an actual overflow against independent file IDs, writes at least
  32 MiB to an uncapped home, requires `StorageFull` and removes only
  the new scratch files. A new small file must sync successfully.
  Only then run copy-back, compile, quota and both power transitions
  on the same disk. Require the proof file, absent scratch directory,
  zero shelltest limit and the ordinary checks after shutdown.
  The separate 128 and 256 MiB release tests also exercise fragmentation.

#### Regressions found during qualification

- An account test failed after logout. The stopped image contained
  `home/bob` automatic point 1 at cut 22. Even `userdel -r` must preserve
  it. Report `HAS_HISTORY` separately from an active session and direct
  the operator to the snapshot list. Provisioning now wakes the same
  calendar policy after publication. The account guest starts early in
  a valid UTC bucket, requires the refusal, approves the exact cleanup,
  then verifies removal. The skeleton-only user needs explicit cleanup
  too. The test clock affects only this disposable boot.
- Seed 2 on 512 MiB refused a 28,132-byte write at offset 3,145,728
  on object 149 at operation 15,617. A commit and retry deferred the
  next hard refusal to 16,340. Detached private ranges were arriving
  faster than eight entries per commit could be retired. The diagnostic
  run reported 423,235,584 B live including queued private ranges near
  the first refusal. The fix prunes complete leftmost leaves until the
  first of eight leaves, 192 entries or the end of one range. A retained
  view, possible clone edits or a dead volume keep the smaller bound.
  No larger disk, relaxed reservation or retry in the data model.
  The short idle case now takes one timer turn. A new 1,200-entry case
  requires at least seven. The file and service interruption tests
  each retired exactly 134 of 401 extents in one step and checked 20
  crash boundaries, including the pending generation, surviving
  sibling, restart and convergence with zero reservation overruns
  and zero fallback allocations.

#### Measurements

- A's 128 × 4 KiB overwrite case still wrote 9,879,552 B for
  524,288 B (18.84× including metadata and slots). First reuse was
  commit 66. The 128 MiB five-home release model shared 655,360 B
  of physical data before metadata costs. The largest advance moved
  16 extents. Maximum measured advance was 78.458 µs. Listing eight
  points on each of five homes twenty times took 10.208 µs total.
  The slowest of 40 freeing commits was 93.625 µs. At revision 96
  available space was 124,219,392 B with a 2,646,016 B system reserve
  and a 7,921,664 B physical metadata margin. These are host SimDisk
  samples. They exclude IPC and disk latency.
- Reopened **the same stopped desktop-power pool** (revision 29,
  30 roots) from separate in-memory copies. Counted device reads
  including GPT discovery. Repeated verification of shared metadata
  cost 32,282,624 B in 7,882 calls. A 128-node window still read
  30,914,560 B, 192 nodes read 5,617,664 B and 256 read 4,495,360 B
  in 1,098 calls (86% less than uncached). Keep a FIFO capped at
  256 verified nodes (1 MiB payload) **only for one metadata walk**.
  Each root still validates ownership, mapping and key bounds and
  visits its children. The full data checker still reads disk copies.
  The regression test shares a leaf across 12 cuts, then damages both
  copies to check that no cached proof survives remount. There is no
  evidence here for a general file `READ` cache.

| Guest open in 512 MiB QEMU | Read at open | Open time | Heap peak at open |
|---|---:|---:|---:|
| Small Kura, initial | 657,408 B | 39.125 ms | 27,504 B |
| Small Kura, reboot | 1,488,896 B | 86.257 ms | 136,240 B |
| Graphical login, initial | 3,205,120 B | 227.779 ms | 1,408,176 B |
| Graphical login, reboot | 4,560,896 B | 373.708 ms | 1,827,264 B |

Used A's temporary counting allocator, device byte counter and guest
clock around `open_disk_pool` in a disposable build. Each row is a
sample of pool open, excluding firmware and login. The small timing
run omits L's new staged-copy interruption to compare with A's smaller
workload. It includes today's history and watch activity. Initial open
read 8,192 B more than A. The reboot read 835,584 B more and took
47.347 ms longer. The maximum measured allocated heap through a
commit was 432,880 B compared with A's 427,408 B. The desktop run
included five simultaneous text logins in addition to the desktop.
Peak heap through a commit was 1,827,264 B. The slowest of 36 sampled
desktop service commits was 15.807 ms. No instrumentation in the
shipping binaries. These timings describe the measured workloads only.

#### Regression and handoff

The first parallel run missed the HD switcher deadline and exposed
the account history refusal. Another run missed the first key after
Escape in Kibi and ran a stale benchmark client in the Kura boot.
Verified the latter by inspecting the compiled ELF for the missing
private-batch assertion. Preserved the failed disks before rerunning.
The isolated HD walkthrough passed at the original 150 s deadline,
Kibi saved `abC` and the account guest exercised both removals. A
fresh build passed `cargo xtask test --jobs 4` in 1,071.4 s, including
the guest interruption. No weakened assertions or extended deadlines
in the existing boots. Of 72 stopped images, 68 were clean, the two
intentional no-pool boots returned `NoGpt` and the two maintenance
fixtures failed at blocks 75 and 32431. Optional Doom ran separately
from the local source and WAD with `cargo xtask doom-boot`. Console,
desktop menu and Fude passed. Both stopped images were clean.

The repeat after adding the dedicated pressure fixture passed in
756.4 s with 2,292 host tests and 8 extended tests excluded, 457 tests
in the main kernel boot and the individual test boots. The pressure
run passed again. Checking all 73 resulting images gave 69 clean pools
and the same four expected rejections. Targeted runs include 257
release engine tests, 80 serving, 116 protocol, 238 xtask and the
guest tools, parser and server host suites. Engine and serving library
and test Clippy checks passed with warnings denied.

**Long-run results.** The original long run exposed the seed 2
failure above. The full fixed 512 MiB data model passed all five
20,000-operation seeds, including every periodic check and reopen.

The faster drain exposed a separate test assumption. The old test
expected a retired service block to have been wiped by the end of the
drain. On the fragmented 128 and 256 MiB pools the drain now took 8 and
15 commits, down from 175 and 349 respectively. The recovery horizon
still protected the service write. The revised test compares its pending
key and every physical byte with the oldest retained generation on
every step. The service bytes had to survive until eligibility and
read as zero at the first eligible commit, 54 and 47 further commits
respectively. Both runs passed with 3,468 and 6,155 free blocks at the
measured lows, zero reservation overruns and zero fallbacks. Repeat with
`cargo test --locked --offline --release -p sumi-kurafs tests::snapshot::quota::full_pool_recovery -- --ignored --exact --nocapture`.

**Extended results on the fixed engine.** Seven tests passed in the
6,890 s run. The only failure was the outdated service-release timing
assertion described above. The corrected test passed separately in
0.97 s. This is coverage of all eight tests across two invocations.
The correction in `e600c46a` changed only a test and its evidence.
Subsequent ordinary release engine, serving and xtask tests and test
Clippy passed.

- The 200,000-key tree reached height five. Both exhaustive cut tests
  passed, including interrupted keep shortening.
- All 50,000 damaged images went through read-only and writable
  attempts without a panic. 46,426 and 46,424 respectively opened.
  The slowest pair was image 24,908 at 463.21 ms, below the five-second
  bound. Opening a damaged image alone does not establish a clean pool.
- The 2,000 power-cut seeds completed 162,007 commits, 4,000 cuts,
  9,823 reopens and 2,546 rewinds. The independent space test passed
  five 10,000-call seeds both with and without retries.

### L closeout · 16 December 2026

After K (`310fe1c8`), the release-mode mixed model completed seeds
`0x5c01` through `0x5c04` in 0.78 s. Each 96-operation run now rotates
the recovery window beyond historical deletion jobs, purges a name,
reopens, creates different content under that name and purges it again.
After each publication compare every live object and every saved byte
against an independent model. Check GUID changes only where the model
lost the entry, verify per-point trace, quota and allocation against
physical walks, then drain the home and verify a separate volume's
sentinel. No purge exclusions remain in the mixed model.

The earlier extended runs remain the L baseline. The closeout adds
the mixed run, engine and serving regression and K's separate two-boot
check. Long tests stay out of routine discovery. Requalify recovery
explicitly at M.7.

The [operator guide](../../kura.md) covers the visible commands and
limitations. See the [Stage 6 handoff](2026-12-14-sumi-phase10-followups.md)
for the reference walker, failure cases, event ledger, independent boot
and recovery constraints. Stage 6 must preserve all existing fences.

### Routine tests

Use the project's pinned dependencies. For a Kura change run the
ordinary host suites. The damage test uses 300 images by default.
Keep `KURAFS_ITERS` and `KURAFS_SEED` local to a specific replay.
An exported iteration count also overrides the short tests.

```sh
cargo test --locked --offline -p sumi-kurafs -p sumi-kurafs-serve -p xtask
```

For the full OS regression, use the runner's automated accounts in a
disposable checkout. Both commands skip all ten extended Kura tests after M.
The OS regression invokes ordinary `cargo test` before the guest boots.

```sh
cargo xtask test --jobs 4
```

### Opt-in release qualification

Run the following separately for release evidence. `--release` selects
compiler optimisations. It does not enable ignored tests. The explicit
`--ignored` run includes 50,000 damaged images, 100,000 model operations
and 2,000 power-cut seeds. Allow hours. Keep `--ignored` and
`--include-ignored` out of routine test commands.

```sh
cargo test --locked --offline --release -p sumi-kurafs -- --ignored --test-threads=1
```

The combined pressure boot also runs separately, on its own disposable
disk. Check the stopped images afterwards.

```sh
cargo xtask desktop-pressure
cargo xtask kura-check "$DISPOSABLE_IMAGE"
```

Set `DISPOSABLE_IMAGE` to each stopped test disk explicitly. Record new
targeted invocations with the milestones that introduce them. Cross-check
[Stage 4's verification record](2026-12-14-sumi-phase10-stage4-system-on-kura.md)
for coverage, including shutdown, login, sealed execution and missing-pool
behaviour. Its passing results do not qualify the new format.

## M · Interactive file and folder recovery

The owner moved `kura restore PATH` into Stage 5 after L's independent
qualification. See the [formal design and terminal examples](../specs/2026-12-15-sumi-kura-stage5-m-restore-design.md)
and [M.1–M.7 implementation and acceptance plan](2026-12-15-sumi-kura-stage5-m-restore-plan.md).

- [x] M.1 reviewed. Proceed after K and L under the 16 December instruction.
- [x] Complete history, browser, file and folder transactions, scripting,
  fault injection, real terminal tests and operator guidance in M.2–M.7.
The final M build passed 2,333 host tests and 457 kernel tests in
the automated four-job run. The two terminal paths, dirty pre-image,
pressure, fault injection, resource measurements and stopped-image
checks have separate [M.7 evidence](2026-12-15-sumi-kura-stage5-m-restore-plan.md#evidence-by-criterion).
The normal run excludes all ten extended engine tests.

- [x] Conduct the thorough KuraFS review after M and before Stage 6.
  [R1–R6 evidence and design handoff](2026-12-16-sumi-kurafs-review-plan.md#r6-verification-and-stage-6-handoff)
  covers the ownership and restore fixes, extended tests and guest storage
  checks. The combined run had a separate desktop check failure.

**Stage 5 completion requires passing evidence for A–M.** The K proof and L mixed run passed. Scrub,
repair, `kura status` and independent rescue boot require a separate
Stage 6 design and plan.
