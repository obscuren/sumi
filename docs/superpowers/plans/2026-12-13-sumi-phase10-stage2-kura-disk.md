# Sumi Phase 10, Stage 2 (the library hardened; a Kura disk; two boots) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The `sumi-kurafs` library survives the disks and images stage 1 left open (a ring sector that refuses writes first), xtask writes a real Kura disk with it, and a program on Sumi writes a file to that disk through the virtio driver and reads it back on a second boot, after a cut.

**Architecture:** Three parts. **A** fixes the library in `crates/sumi-kurafs`, host-tested as in stage 1. **B** gives xtask a `kura` module: a `Disk` over a Mac file, an image maker (GPT, one Kura partition, the empty system volumes of spec §5.1) and a check, with `cargo xtask kura-image` and `cargo xtask kura-check`. **C** adds the test program `kuratest` (in `user/testprogs`, linking the library) with a `Disk` over the block protocol, a new test ramdisk `Kura`, and a boot test that boots QEMU twice on one Kura disk and checks the disk on the Mac afterwards. Nothing in the shipped system uses Kura yet: `kurafsd` is stage 3, and every other boot keeps its 4 MiB `SUMI` disk.

**Tech Stack:** Rust 1.98 (workspace toolchain). The library stays `no_std` + `alloc` with `blake3 = "=1.8.7"` (`pure`). xtask is host `std`. `kuratest` builds for `x86_64-unknown-none` with `sumi-rt` (heap, `debug_log`, namespace, `call`) like the other test programs.

**Spec:** `docs/superpowers/specs/2026-12-11-sumi-phase10-kurafs-design.md` (on main): §5.1 (disk, pool, the volume table), §5.3 (commits), §16 (testing: the two-boot test), §17 (invariants), §19 (stage 2: "xtask writes a pool into the disk image; two-boot tests in the runner"), §23 (what stage 1 changed). The stage 1 plan `docs/superpowers/plans/2026-12-12-sumi-phase10-stage1-kurafs-library.md` holds the rulings R1–R28 and the "Minors left" list part A works from. The owner approved this stage's scope on 2026-12-13 (stage 2 takes the "Stage 2" minors except 55 and 58, which go to stage 3 as rules for `kurafsd`, and 70, which waits for small hardware; item 91 first).

## Global Constraints

- **Standing rules for implementers.** Never push, never merge. No network: `--offline` on every cargo command. Never read, print or copy `conf/accounts.local` or `conf/doom.local`. Never `cargo fmt` at the repository root: `cargo fmt -p sumi-kurafs`, `cargo fmt -p xtask`, `cargo fmt -p testprogs` for the packages you touched. Never `git stash`. Never touch another worktree. Work only in `.worktrees/phase10-stage2` (branch `phase10-stage2`).
- **`cargo xtask` is allowed again** (owner, 2026-12-13), with one check: before every `cargo xtask …` run `pgrep -x xtask`; if another xtask is running, wait for it, and if it is still running after 30 minutes, report BLOCKED. Part A needs no xtask at all.
- **Test commands.** Library: `cargo test -p sumi-kurafs --offline` (default debug run under 60 s; long soaks `#[ignore]`, run with `--release -- --ignored`, seeds and counts from `KURAFS_SEED` and `KURAFS_ITERS`). xtask host tests: `cargo test -p xtask --offline`. The whole suite: `cargo xtask test` (host tests, builds, every boot). `cargo clippy -p <package> --offline -- -D warnings` clean for every package a task touched (for `testprogs` through xtask's build, which is what checks it).
- **Every new test is seen failing once (RED) before it passes**; the task report quotes the failure. A boot test's RED is its script failing before the program prints the line.
- **The library's rules from stage 1 stand** (stage 1 plan, Global Constraints): no panics on disk contents (K8, the crate's `deny` list), no clock (every time is a `now_ns` argument), checked arithmetic on disk values, little-endian, every on-disk layout exact (no format change in this stage: the label, slot, node and item layouts of stage 1 are unchanged).
- **Paces.** Only Critical and Important review findings block a task; Minors go to the list the close task writes. One full `cargo xtask test` per task that touches xtask or a program; three at the stage's close.
- **Commits** end with the co-author trailer of the model that wrote them.

### Fixed names and numbers (parts B and C; used verbatim)

- **The Kura disk:** `KURA_DISK_BYTES: u64 = 64 << 20`. The image for people: `KURA_IMAGE = "target/sumi/kura.img"`. A boot's Kura disk is `disk.img` in that boot's own directory, as every boot's disk is.
- **The system volumes** xtask makes on a new disk, in this order, each with `Owner { uid: 0, gid: 0, mode: 0o755 }`: `sys` (`VolumeKind::Sealed`), `usr`, `applications`, `etc`, `var` (each `VolumeKind::File`). Homes and service volumes are stage 3.
- **Random values** (pool, device, partition, disk and volume UUIDs) come from the Mac's random source, `password_hash::rand_core::OsRng` (already linked by xtask, ruling K11 of 7d).
- **The test program:** binary `kuratest` in `user/testprogs`, placed `Where::Boot` at `bin/kuratest`, in the new ramdisk `Ramdisk::Kura` only (`In::Kura`), started by `user/testconf/kura.conf` as `[service kuratest] parent=tests program=/boot/bin/kuratest restart=never ns=/boot /svc /dev grants=job`, with `devd` started as in `user/testconf/services.conf` so `virtio-blk` and `rtc` come up.
- **What `kuratest` writes:** volume `kuratest` (`VolumeKind::File`, owner `0/0/0o755`); in its root, file `data`: `DATA_LEN = 200_000` bytes, byte `i` = `pattern(i)` with `fn pattern(i: u64) -> u8 { (i.wrapping_mul(31) ^ (i >> 12)) as u8 }`, written with one `write` at offset 0; file `note` (mode `0o644`): `NOTE_1 = "written on Sumi, boot 1\n"`; then, uncommitted, file `uncommitted` with 4096 bytes of `0xAB`. On the second boot it appends `NOTE_2 = "read back on Sumi, boot 2\n"` to `note` and commits.
- **`kuratest`'s lines** (tag `kuratest`, through `debug_format`): `pool opened at commit {n}`, `wrote commit {n}`, `uncommitted change made`, `read back passed, commit {n}`, and on any failure `FAILED: {what}` and exit code 1.
- **Commit times on Sumi:** `/dev/rtc0`'s `Time { unix_seconds, nanos }` as `unix_seconds × 1_000_000_000 + nanos` (checked; a negative or overflowing time is `FAILED: clock`). xtask's times: `SystemTime::now()` since the Unix epoch, in ns.
- **The block adapter:** one VMO of `BLK_VMO_BYTES = 1 << 20` attached once; each `read`/`write` split into requests of at most `block::MAX_SECTORS_PER_IO` sectors (64 KiB); `flush` is `block::Flush`; `size()` is `Info.sectors × 512` (`Info.sector_size` other than 512 is `FAILED: sector size`). A reply status other than `OK` is `DiskError::Io`; a range the library passes unaligned or past the end is `DiskError::Unaligned` / `DiskError::OutOfRange`, checked before any request.

## Review Focus

Five things a person will meet that no task's main tests aim at; each has its test in the task named.

1. **A slot write that fails** (one ring copy refusing, both copies of one position, a timed position, four positions in a row): the commit is still durable, or retried under the next number, or fails the pool after four; a stale slot is never in `kept_roots` and never holds release. Task A1: `a_refusing_ring_a_sector_skips_nothing`, `both_copies_refusing_skip_a_number`, `four_refusing_positions_fail_the_pool`.
2. **A clock that jumps forward, then back:** the recorded time never goes back, yet timed roots keep coming and release does not stall. Task A2: `a_forward_clock_jump_does_not_stall_release`, `a_backward_clock_jump_keeps_timed_writes`.
3. **An idle pool that syncs:** each commit writes only its slot copies; the release's bitmap writes come with the next real change, and the check stays clean. Task A3: `an_idle_commit_writes_only_its_slot`.

Assumptions a reviewer should look at: A1 assumes a write that answered `Io` left the old sector (if the disk wrote it anyway, the retried slot names the same trees, so this is harmless). One case can bring a stale root back: a position whose two copies are unreadable at open and also refuse writes; if those sectors read again within 64 commits, the stale root returns as a kept root whose blocks may have been reused, and K2 turns that into `Damaged`, never wrong data.

4. **Running `cargo xtask kura-image` on a file that is not a Kura disk** (the old 4 MiB `SUMI` disk copied to the path, a truncated image, a random file): it is refused with a message naming `--fresh`, and the file is unchanged; only `--fresh` replaces it. Task B1: `make_image_refuses_a_foreign_file`.
5. **A second boot after a cut in the middle of work:** the change made after the last commit is gone and everything committed is there, byte for byte, and the pool checks clean on the Mac. Task C2: the boot's script and its host check (`uncommitted` absent).

---

## Part A decisions

Line numbers are of the worktree at 8db88d3. Each fix names the stage 1 "Minors left" item it closes.

- **91, a ring sector that refuses writes.** Today pool.rs:959–965 writes all four slot copies with `?`, so one `Io` fails the commit and the pool. A refused write leaves the old slot valid (`SimDisk::fail_writes` writes nothing), ring.rs:136 `kept()` counts every valid copy, so that stale slot stays a kept root and holds release for good, and pool.rs:530/912 give the reopened pool the same number again. Skipping a number alone does not fix it: the stale copy must stop counting. **Rule K** (recent positions): a valid slot counts only while `commit + 64 > newest`, newest being the highest valid slot in either copy at any position (an older slot sits at a position a later commit wrote, so that copy refused the write; the maximum always counts). **Rule X** (timed positions): a valid slot counts unless the other copy holds a valid slot with a higher commit at the same position. **The commit** is durable once any one slot copy (recent or timed) is written and flushed; each refused copy records `Event::SlotRefused { block }`; when no copy lands, the same trees are written again under the same time and the next number; after `RING_ATTEMPTS = 4` numbers it is `Err(Disk(Io))` and the pool fails. Only `Disk(Io)` is a refusal; `Gone` fails as today. A timed position whose two copies both refuse is **deaf** for the session and R6's cursor skips it; its old root still counts (K1 strict; the double-refusal limit, R30). **Open:** `next = newest + 1`, computed after `drop_newer`, so a read-write rewind to `r` numbers `r + 1` in session as a reopen already does; the skip at pool.rs:914 becomes unreachable and goes. A slot present in one copy counts under K or X; `open_at` of a root that does not count is `NoSuchRoot`. **Why 4:** one position refusing in both copies needs two bad sectors at one offset in rings at opposite ends of the pool; four positions in a row is a disk that refuses writes; four attempts cost at most 8 slot writes and no extra flush, and 4 < 64, so no attempt lands on the position of the root the pool stands on. *Rejected:* counting stale slots until the sector heals (release stalls meanwhile); a time bound on timed roots (drops real history after an idle period).
- **23.** The report of a block reached twice in one root is untested: A6 runs the check right after the hostile dead tree's commit (src/tests/volume.rs:358) and expects `doubly_used == 1` (detector check.rs:450).
- **31, 35.** `now_ns.max(self.time)` (pool.rs:927) freezes the recorded time after a forward jump (31); after a backward jump `timed_target` (ring.rs:198) waits for `time ≥ newest + 30 s`, which the frozen time never reaches (35). Fix for both: while the clock is behind the recorded time, the recorded time advances by the caller clock's forward step since this session's last commit (0 for the first commit after open and when the clock went back). The recorded time stays monotone; `clock_going_back_keeps_order` (100, 100, 200 s) is unchanged. *Rejected:* letting the recorded time go back (breaks R11's ordering of timed roots).
- **40.** btree.rs:753 treats `Io` as "visited without children" and volume.rs:756 then releases the node, leaking its children for good. Fix: a dead node that reads `Io` stops that commit's walk before it (cursor not past it) and is tried again at each commit; after `DEAD_IO_TRIES = 8` commits at the same cursor (in memory, reset by open) it is given up and skipped as in 88. *Rejected:* retrying forever (blocks every dead volume queued behind it).
- **41.** The leak path is untested (src/tests/volume.rs:327 damages a leaf): A4 damages a level-1 interior node of a three-level dead tree and expects `leaked` = 1 + everything below it.
- **42.** dir.rs:295 takes `next_obj` unchecked and dir.rs:334 puts items over whatever is there. Fix: `create` first looks for any item in `(obj,0,0)..(obj+1,0,0)`; one there is `Damaged(Damage { addr: 0, what: Tree, vol: Some(vol), obj: Some(obj) })`, nothing changed. Cost: one lookup per create.
- **44.** Check side: `named_tree` (volume.rs:391) returns `Ok(None)` for obj 0 without `load`'s 8-byte check (volume.rs:429), so a bad counter in an older root goes unreported; fixed by 87's shared decoder. Tool side: no change (the `kura` tool is stage 5, spec §19 item 5); the public `TY_VOLUME` doc in format.rs (R28) gains the obj 0 layout.
- **47.** `free_data` (data.rs:711–717) skips silently. Fix: `Event::DataSkipped { addr }` on the live path; the dead walk keeps `DeadSkipped`. *Rejected:* failing the commit (one bad pointer would fail the pool, against R26).
- **56.** Every commit takes the changed chunks, drops the released lists and rewrites bitmaps (pool.rs:1064–1067); each release feeds the next commit, so an idle pool that commits writes about 4 metadata blocks every time, for ever. Fix: when the volume phase leaves the pool and chunk trees clean and nothing was rebuilt, the commit writes only its slot (same roots); the list deletions and bitmap rewrites wait for the next commit that writes a tree. Numbers advance, timed slots rotate, release moves. Births are not checked against the slot's commit (format.rs and btree.rs read `birth` without comparing), so a slot may name trees an earlier commit wrote. *Rejected:* an empty commit returning `Ok(last_commit())` (changes `commit`'s contract, stalls release on an idle pool).
- **57.** The release in `after_durable` (pool.rs:990, through `release_upto` at pool.rs:1284) runs after `reset_reserved` (pool.rs:988), so the bitmap pages it dirties come from the margin with nothing reserved. Fix: after every release (at commit and at open), reserve quietly as `Freeing` (R24) `pages(cb)` blocks per chunk whose bitmap the next commit rewrites; refused, the margin carries them as today. The amount is a new `freed_pages` field the check's `uncommitted` (check.rs:964) allows for.
- **64.** The four detectors (check.rs:443, 450, 770, 775) get `Walk` unit tests in A6, plus two end-to-end tests.
- **65.** The reservation sits inside `rebuild_at_open` (check.rs:922–928), run at pool.rs:554, before `release_kept` at pool.rs:558. Fix: `rebuild_at_open` returns its need; open reserves it after `release_kept`. *Rejected:* releasing before the rebuild (the release could give back a chunk whose bitmap did not read and only looks empty).
- **85.** `ChunkMap::insert` (chunks.rs:190–199) scans every stripe. Fix: a `BTreeMap` from stripe start to chunk index; insert checks only the neighbours, O(log n).
- **86.** Deny `clippy::indexing_slicing` across the crate outside tests (sim.rs exempt: a test disk with trusted input). *Why not a whole-pool fuzz target:* `damaged_images_never_panic` already is one and proves nothing about paths it never reaches; the lint makes K8's "checked before use as an index" true at compile time. Cost: about 260 sites rewritten.
- **87.** One decoder `decode_volume_item` for `Volumes::load` and `named_tree`; one predicate `Alloc::release_kind` for `release` and `releasable`; `free_data`'s silence is 47.
- **88.** A node that does not read is still released (volume.rs:756 with btree.rs:753): a dead tree pointing at another tree's live node gets it freed (the node fails the dead tree's tree-id check, `Damaged(Tree)`, then is released). Fix: release only nodes that read as the dead tree's own; skip the rest with `DeadSkipped`. Data half: no change (a data block records no owner); the check reports the extent in `doubly_used` while both trees reach it, the image's author already owned those bytes, and K8's no-panic and no-stop both hold; the limit is written into K8.
- **Not in this stage:** 55 and 58 (rules for `kurafsd`: stage 3), 70 (a streaming check: small hardware).

### Task A1: A ring sector that refuses writes (item 91)

**Files:**
- Modify: `crates/sumi-kurafs/src/{ring.rs,pool.rs,check.rs,lib.rs}`, `crates/sumi-kurafs/src/tests/{pool.rs,cut.rs}`, `docs/invariants.md` §16, the spec's §23 (texts: "Part A text changes", the A1 entries)

**Interfaces:**
- Consumes: stage 1.
- Produces:
  - `Event::SlotRefused { block: u64 }`: the pool block of a slot copy whose write the disk refused with `Io`.
  - ring.rs: `pub(crate) const RING_ATTEMPTS: u64 = 4;`; `Ring::counted(&self, copy: usize, pos: usize) -> Option<Held>` (rules K and X); `Ring::newest()` (the highest valid slot in any copy at any position); `kept`, `oldest`, `timed`, `newest_timed` use counted copies only; `Ring::make_deaf(&mut self, pos: usize)` with a session-only field `deaf: [bool; TIMED_SLOTS]`; `Ring::lapse_blind(&mut self, pos: usize)` (recent positions only); `Found.slots` holds counted roots only, each from a counted copy, ring A first.
  - pool.rs: `fn write_slot(&mut self, n: u64, time: u64) -> Result<u64, Error>`, returning the number that became durable.

**Rules:**
- **K.** A valid slot at recent position p counts iff `commit + 64 > newest`.
- **X.** A valid slot at timed position t of copy C counts unless copy 1−C holds a valid slot with a higher commit at t.
- **Timed target.** The first position after the newest counted timed slot's position that is not deaf; 64 when there is none; `None` when all ten are deaf.
- **`write_slot`:**
  ```
  k = n
  repeat RING_ATTEMPTS times:
      bytes = slot(k, time).encode()
      recent = recent_pos(k)
      timed = ring.timed_target(time), unless that position holds `last`
      write each copy of recent, then of timed:
          Ok         → landed
          Err(Io)    → push SlotRefused{block}; refused
          other Err  → return it
      if both copies of timed refused: ring.make_deaf(timed)
      if anything landed: store.flush()?; return Ok(k)
      k = k.checked_add(1) or Invalid
  return Err(Disk(Io))
  ```
- **Once durable:** `put` only the copies that landed (refused copies keep their old `held`); `lapse_blind(recent_pos(m))` for every number m tried; `last = k`, `next = k + 1`. Pending items stay keyed by the trees' number n (released when n ≤ the oldest kept root, the same result as keying by k).
- **Shortening** picks only counted copies with commit < floor (and blind positions) and succeeds when, after the durable zeros, no counted root is below the floor. A refused recent copy delays success by at most 64 commits (until K excludes it); a refused timed copy by at most one timed rotation.
- **Rewind to r** (`drop_newer`): first zero and flush every copy that does not count but would after the rewind (recent with `c ≤ r < c + 64`; timed with `c ≤ r` whose twin at the same position is above r); then zero the slots above r as today. A refusal in either step fails the open with `Disk(Io)` and changes nothing more. Then `next = r + 1`.

- [ ] **Step 1: Write the failing tests** in `src/tests/pool.rs`. Unless stated otherwise the scenario is commits 1..=70 at c s, commit c rewriting `tkey(c % 8)`; a twin pool `q` makes the same calls with no refusal; "refuse" is `p.disk_mut().fail_writes(slot_block(POOL_BLOCKS, copy, pos) * BLOCK as u64, BLOCK as u64)`.
  - `the_counting_rules`, on `Ring::new()` with `put`: A-7 = 7, B-7 = 71, newest 71 → `counted(0,7) == None`, `counted(1,7) == Some(71)`. A-7 = B-7 = 7 with A-8 = 72 → both `None`. A-7 = B-7 = 7 with newest 70 → both `Some`. A-65 = 11, B-65 = 21 → A `None`, B `Some`. B-65 empty → A `Some(11)`. A-65 = B-65 = 11 → both `Some`.
  - `a_refusing_ring_a_sector_skips_nothing` and `a_refusing_ring_b_sector_skips_nothing` (one helper over `copy`): refuse position 7 of that copy; commit at 71 s → `Ok(71)` with exactly one `SlotRefused { block: slot_block(POOL_BLOCKS, copy, 7) }` and `!is_failed()`; `read_slot` of the refusing copy at 7 is still commit 7, yet `commits(&p) == commits(&q)`; `clean`; `verify_kept_roots` equals `commits(&p)`; commits 72..=135 give the same numbers on both pools (135 is refused again); `commits` and `pending_lists` equal q's; read-write reopen: `last_commit() == 135`, commits and items equal q's. (Before the fix commit 71 is `Err(Disk(Io))`.)
  - `both_copies_refusing_skip_a_number`: refuse 7 in both copies; commit → `Ok(72)` with two `SlotRefused`; `commits(&p)` is `commits(&q)` with 71 replaced by 72; `pending_lists(&p)` contains 71; `open_at(71, ReadOnly)` is `Err(NoSuchRoot)`; read-write reopen: last commit 72, items equal the model; the next commits return `(73..=150).filter(|n| n % 64 != 7)` (135 is skipped); `clean`.
  - `three_refusing_positions_skip_three_numbers`: positions 7, 8, 9 refuse in both copies → `Ok(74)` with six `SlotRefused`.
  - `four_refusing_positions_fail_the_pool`: positions 7–10 refuse → `Err(Error::Disk(DiskError::Io))`, eight `SlotRefused`, `is_failed()`, the next call answers `Failed`; read-write reopen: last commit 70, items as after commit 70.
  - `a_timed_slot_refused_in_one_copy_drops_the_stale_one`: commits 1..=20 at 40 s steps (each writes a timed slot at 64 + c % 10); refuse A-65; commit 21 → `Ok(21)` with one `SlotRefused`; A-65 holds 11, B-65 holds 21; `commits(&p)` lacks 11 and equals q's, also after a read-write reopen; commit 22's timed slot is at 66 in both copies.
  - `a_timed_position_refusing_in_both_copies_is_skipped`: as above with both copies of 65 refusing; commit 21 → `Ok(21)` with two `SlotRefused`; `commits(&p)` contains 11 (R30); commits 22..=33 are each Ok and the timed slots go 66, 67, …, 73, 64, then 66 for commit 31 (65 skipped); both copies of 65 still hold 11; after a read-write reopen the commit whose timed write reaches 65 is still Ok.
  - `a_rewind_zeroes_the_stale_copies_first`: A-7 refuses through commit 71; with the refusal still on, `open_at(40, ReadWrite)` is `Err(Disk(Io))` and a plain read-write open still stands on 71 with unchanged commits; after `heal_writes`, `open_at(40, ReadWrite)` is Ok, `read_slot(.., 0, 7)` is `None`, commits are 8..=40 plus the timed roots ≤ 40, and the next commit is 41.
  - In `src/tests/cut.rs`, `cut_while_a_slot_is_refused`: the scenario of `cut_between_any_two_writes` with both copies of commit 4's recent position refusing (it retries as 5); for every k over that commit's writes and 5 `power_cut` seeds, reopened, the pool stands on 3 or 5, never 4, equals the model, and checks clean with nothing repaired (R23).
  - Tests to update: `rewind_to_a_kept_root` (the commit after the rewind is 41, kept roots 6..=41, `NoSuchRoot` asked of 42); `a_rewind_to_the_oldest_root_survives_a_cut` (`Ok(8)`, reopening at 7 or 8); `an_unreadable_slot_holds_every_release` (the rewind cases number from 100).
- [ ] **Step 2: Run** `cargo test -p sumi-kurafs --offline`. Expected: FAIL; quote it.
- [ ] **Step 3: Implement** rules K and X, `write_slot`, deaf positions, the lapse of blind recent positions, the shortening, the rewind and open's numbering. Update pool.rs's "Numbers" header, and write the A1 texts of "Part A text changes".
- [ ] **Step 4: Run** the tests, `cargo clippy -p sumi-kurafs --offline -- -D warnings` and the timing (R8). Expected: PASS, clean, under 60 s.
- [ ] **Step 5: Commit** `fix(kurafs): a ring sector that refuses writes no longer stops the pool`.

### Task A2: The recorded time follows the clock's steps (items 31, 35)

**Files:**
- Modify: `crates/sumi-kurafs/src/pool.rs`, `crates/sumi-kurafs/src/tests/pool.rs`, docs (the A2 texts)

**Interfaces:**
- Pool field `clock: Option<u64>`: the caller's `now_ns` at this session's last durable commit (`Some(opts.now_ns)` after format, `None` after open).
- `fn record_time(&self, now_ns: u64) -> u64`: `now_ns` if `now_ns >= self.time`; else `self.time.saturating_add(now_ns.saturating_sub(clock))` when `clock` is `Some`; else `self.time`. `commit` uses it in place of pool.rs:927 and sets `clock` once the commit is durable.

- [ ] **Step 1: Write the failing tests** in `src/tests/pool.rs`:
  - `a_forward_clock_jump_does_not_stall_release`: commits 1..=100 at c s, each `rewrite_all(.., c, 4)`; commit 101 at 1 000 000 s; commits 102..=600 at (c − 1) s. Expect: commit c ≥ 102 is recorded at (1 000 000 + c − 102) s (from `kept_roots()`); no `KeepShortened`; after commit 600, `pending_lists` holds nothing ≤ 200. (Before the fix the time stays at 1 000 000 s and lists above 101 are never released.)
  - `a_backward_clock_jump_keeps_timed_writes`: format at B = 100 000 s; commits 1..=12 at B + 40c s; commits 13..=20 at B − 86 400 s + 40c s. Expect: commit 13 recorded at B + 480 s, commit c ≥ 14 at B + 480 + 40(c − 13) s; each of 14..=20 writes a timed slot at 64 + (c − 1) % 10 in both copies (`read_slot`).
  - `clock_going_back_keeps_order` gains: after a reopen, a commit at 150 s is recorded at 200 s.
- [ ] **Step 2: Run.** Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the tests and clippy. Expected: PASS, clean.
- [ ] **Step 5: Commit** `fix(kurafs): the recorded time follows the clock's steps, not its jumps`.

### Task A3: Commits with only release work, and the bitmap writes a release leaves (items 56, 57, 65)

**Files:**
- Modify: `crates/sumi-kurafs/src/{pool.rs,check.rs}`, `crates/sumi-kurafs/src/tests/{pool.rs,space.rs,check.rs}`, docs (the A3 texts)

**Interfaces:**
- `fn metadata_due(&self) -> bool`: `pool_tree.is_dirty() || chunk_tree.is_dirty() || space_rebuilt.is_some()`, taken after the volume phase. When false, `write_trees` skips the metadata phase (no `take_changed`, no `drop_freed_lists`, no bitmaps), `commit_as` skips its first flush, and the slot names the same roots.
- Field `freed_pages: u64` and `fn reserve_freed_pages(&mut self)`: reserves quietly as `Freeing` `pages(cb) ×` the number of chunks in the allocator's changed set; sets `freed_pages` to that amount, or 0 when refused; runs at the end of `after_durable` and after `release_kept` in `open_inner`; zeroed with `reset_reserved`. `uncommitted` (check.rs:964) allows `COMMIT_RESERVE + space_rebuilt + freed_pages`. Test hook `freed_pages(&self) -> u64`.
- `rebuild_at_open(&mut self, chunks) -> Result<Option<Need>, Error>` no longer reserves; `fn reserve_rebuilt(&mut self, need: Option<Need>)` sets `space_rebuilt` as before and runs after `release_kept`.

- [ ] **Step 1: Write the failing tests:**
  - `an_idle_commit_writes_only_its_slot` (src/tests/pool.rs): 30 items (`rewrite_all`), commit at 1 s; then 400 commits at 1 s steps with no call between: each adds exactly 2 to `writes()`, or 4 when a timed slot is due; `usage().pending_blocks` never grows and reaches 0; `clean` at every 100th; read-write reopen: items equal the model, `last_commit() == 401`, check clean; one more change and a commit: clean, and `allocation_matches`. (Today each such commit writes at least 6 blocks.)
  - `a_release_reserves_its_bitmap_writes` (src/tests/space.rs): fill 1-block files over ≥ 4 DATA chunks, truncate all in one commit, then `press()` and commit (`KeepShortened`). Expect `freed_pages() == pages(cb) × changed` (changed = the chunks with a block made free); `reserved().meta == COMMIT_RESERVE + freed_pages()`; `check()` Ok and clean; after the next commit, `overruns()` unchanged.
  - `open_rebuild_reserves_after_the_release` (src/tests/check.rs): fill as `a_refused_rebuild_never_shortens_the_keep` does until `room().0` gives meta < `pages(cb)` while metadata is pending; `press()` and commit (`KeepShortened`); corrupt both copies of one META chunk's bitmap page; reopen read-write. Expect `SpaceRebuilt`, `space_rebuilt == Some(pages(cb))` (today `Some(0)`), `reserved().meta == COMMIT_RESERVE + pages(cb) + freed_pages()`.
- [ ] **Step 2: Run.** Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the tests and clippy. Expected: PASS, clean.
- [ ] **Step 5: Commit** `fix(kurafs): idle commits write only their slot; releases reserve their bitmap writes`.

### Task A4: The dead walk retries what reads Io and never releases what does not read (items 40, 41, 88)

**Files:**
- Modify: `crates/sumi-kurafs/src/{btree.rs,volume.rs}`, `crates/sumi-kurafs/src/tests/volume.rs`, docs (the A4 texts)

**Interfaces:**
- btree.rs: `pub(crate) enum DrainEnd { Done, More, Stalled { addr: u64 } }`; `drain(store, tree, root, cursor, budget, weigh, give_up: bool, f) -> Result<DrainEnd, Error>`. When `!give_up` and a node reads `Disk(Io)`, the node is not visited and drain returns `Stalled { addr }` with `cursor = lo.map_or(cursor, |lo| lo.max(cursor))` (for the root, the cursor is unchanged). With `give_up` it behaves as today. `dead_ptrs` passes `true`.
- volume.rs: `const DEAD_IO_TRIES: u32 = 8;`, `Volumes.stalled: Option<(u64, Key, u32)>` (session only). `free_dead` releases a visited node only when it read (`node.is_some()`), else records `DeadSkipped`; it passes `give_up` once the count at the same (id, cursor) reaches `DEAD_IO_TRIES`.
- Test helper `tall(p) -> (VolId, BlockPtr, u64)`: 600 entries with 200-byte names plus a 1-block file every 50th; asserts one node at level 2 and at least 2 at level 1; returns one level-1 node and the number of blocks only it reaches.

- [ ] **Step 1: Write the failing tests** in `src/tests/volume.rs`:
  - `a_damaged_dead_interior_node_leaks_what_is_below` (41): corrupt both copies of the level-1 node, remove the volume, commit until `dead()` is empty; expect `DeadSkipped { addr }` for that node; reopen, `idle(.., 80, 10)`; the check: `damaged` empty, `doubly_used == 0`, `leaked == 1 + below`.
  - `a_dead_node_reading_io_is_tried_again` (40): `fail_reads` on both copies of the node (bytes kept), remove the volume; after 3 commits `dead() == [v]`; write the bytes back (clears the fault), commit until `dead()` is empty, `idle` 80; the check is clean (`leaked == 0`). (Today `leaked == below`.)
  - `a_dead_node_that_never_reads_is_given_up` (40): reads left failing; after 10 commits `dead()` is empty and `DeadSkipped` was recorded for the node; after `idle` 80, `leaked == 1 + below`, `damaged` empty.
  - `a_dead_tree_naming_a_live_node_frees_none_of_it` (88): volumes u and v with 300 entries each; give v's tree a hostile root built as `a_dead_tree_that_reaches_a_node_twice_is_still_freed` builds one, with `items[1].1 =` u's first leaf; remove v and walk; expect `DeadSkipped { addr: u_leaf.addr }`; after `idle` 80 the check has `damaged` empty, `doubly_used == 0`, `leaked == 2`, and every entry of u still lists.
  - `a_damaged_dead_volume_is_still_freed` gains `DeadSkipped { addr: leaf.addr }` and its comment says why.
- [ ] **Step 2: Run.** Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the tests and clippy. Expected: PASS, clean.
- [ ] **Step 5: Commit** `fix(kurafs): the dead walk retries unreadable nodes and frees only its own`.

### Task A5: One decoder, one predicate, nothing skipped without a word (items 42, 44, 47, 87)

**Files:**
- Modify: `crates/sumi-kurafs/src/{volume.rs,alloc.rs,data.rs,dir.rs,format.rs,lib.rs}`, `crates/sumi-kurafs/src/tests/{volume.rs,space.rs,dir.rs,data.rs}`, docs (the A5 text)

**Interfaces:**
- `enum VolumeItem { Counter(u64), Live(Vol), Dead(Dead) }` and `fn decode_volume_item(k: &Key, v: &[u8]) -> Result<Option<VolumeItem>, DamageKind>`: `Ok(None)` for every other item type; `Err(Decode)` for `off != 0`, a counter that is not 8 bytes, a dead item with obj 0, a bad value, or a tree id that overflows; used by both `Volumes::load` and `named_tree` (Counter → `Ok(None)` there).
- `Alloc::release_kind(&self, addr: u64, blocks: u16) -> Option<ChunkKind>`: `releasable` is `== Some(kind)`; `release` uses `.ok_or(Invalid)`.
- `Event::DataSkipped { addr: u64 }`, from `free_data`.
- `create` refuses an object id that already has items (decision 42).
- The `TY_VOLUME` doc in format.rs names obj 0's 8-byte counter.

- [ ] **Step 1: Write the failing tests:**
  - `create_refuses_an_object_id_in_use` (src/tests/dir.rs): files a (obj 2) and b; set `next_obj = 2`; `create("c")` is `Err(Damaged(Damage { addr: 0, what: DamageKind::Tree, vol: Some(v), obj: Some(ObjId(2)) }))`; a still reads, "c" is `NotFound`, `reserved()` unchanged; commit, check clean.
  - `a_bad_volume_id_counter_is_named_by_the_check` (src/tests/volume.rs): `test_put` a 7-byte TY_VOLUME obj 0 item and commit, then put back the original 8 bytes and commit; the check names exactly one `DamagedItem { volume: "", path: None, obj: None, what: Decode }`; a read-write reopen succeeds.
  - `a_live_extent_that_cannot_be_released_is_reported` (src/tests/data.rs): `flip_bit` the extent of a 1-block file, `set_size(0)`, commit; events contain `DataSkipped { addr }`; check clean.
  - `releasable_agrees_with_release` (src/tests/space.rs, seed 7): an `Alloc` with 2 000 random allocations, releases and frees; for 10 000 random `(addr, blocks)` and each kind, `releasable` is true iff `release` succeeds on a clone and the chunk's kind matches.
  - `named_tree_agrees_with_load` (src/tests/volume.rs): for counters of 7, 8 and 9 bytes, off = 1, a good live value and the same truncated, a dead value with obj 0, and id `u64::MAX`: `named_tree(..).is_err() == Volumes::load(&[(k, v, 0)]).is_err()`.
- [ ] **Step 2: Run.** Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the tests and clippy. Expected: PASS, clean.
- [ ] **Step 5: Commit** `fix(kurafs): one decoder and one predicate; damaged ids and skipped extents are reported`.

### Task A6: The check's double-use detectors, tested (items 23, 64)

**Files:**
- Modify: `crates/sumi-kurafs/src/check.rs` (a `#[cfg(test)] mod detectors`), `crates/sumi-kurafs/src/tests/{volume.rs,check.rs}`, docs (the A6 texts)

- [ ] **Step 1: Write the tests.** Unit tests on `Walk::new(256, false)` over `ChunkMap::new(16_384, 256)` holding META chunk 1 with stripes [256, 8 192] and a pointer at addr 300, 1 block: `two_pointers_in_one_root` (met twice at root 0 → `doubly == 1`); `one_address_two_checksums` (roots 0 and 1 with different checksums → 1; the same checksum → 0); `a_block_in_two_pending_lists` (`pending(&[(5, [(300,1,0)]), (6, [(300,1,0)])], 0, ..)` → 1); `pending_and_reached_at_or_after` (met at commit 9, then pending under 9 → 1; under 10 → 0). In `a_dead_tree_that_reaches_a_node_twice_is_still_freed`, after `commit(20 * S)`: `doubly_used == 1`, `damaged` empty, `leaked == 0` (23). `a_pending_block_still_reached_is_doubly_used` (src/tests/check.rs): `test_put((last + 1, TY_PENDING, 1000), encode_pending(&[(leaf.addr, 1, 0)]))` for a live leaf, commit; `doubly_used == 1`.
- [ ] **Step 2: Run them with each detector disabled in turn** (a local edit, never committed). Expected: each FAILs; quote it, then restore.
- [ ] **Step 3: Run** the tests and clippy. Expected: PASS, clean.
- [ ] **Step 4: Commit** `test(kurafs): the check's four double-use detectors`.

### Task A7: The chunk map's stripe index (item 85)

**Files:**
- Modify: `crates/sumi-kurafs/src/chunks.rs`, `crates/sumi-kurafs/src/tests/store.rs`

**Interfaces:**
- `ChunkMap.stripes: BTreeMap<u64, u64>` (stripe start → chunk index). `insert` checks only the last stripe starting at or before each new stripe's start (it must end at or before that start) and the first stripe after it (it must start at or after the new stripe's end). `remove` drops the chunk's stripes; `free_extents` walks `stripes`.

- [ ] **Step 1: Write the failing test** `stripe_index_agrees_with_a_scan` (seed 11): 5 000 random inserts and removes on `ChunkMap::new(1 << 22, 256)`, stripes on and off the grid, overlapping or not; each `insert` result equals a brute-force oracle comparing every pair of stripes, and `free_extents()` equals the oracle's complement. (Before the change it does not compile: no index.)
- [ ] **Step 2: Run.** Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the tests and clippy. Expected: PASS, clean.
- [ ] **Step 5: Commit** `perf(kurafs): the chunk map checks overlaps through an index`.

### Task A8: Slice indexing denied (item 86)

**Files:**
- Modify: `crates/sumi-kurafs/src/lib.rs` (the deny list at line 21) and every module with an index site; `crates/sumi-kurafs/src/sim.rs` gets `#![allow(clippy::indexing_slicing)]` with its reason; docs (the A8 text)

- [ ] **Step 1:** Add `clippy::indexing_slicing` to the `cfg_attr(not(test), deny(..))` list.
- [ ] **Step 2: Run clippy.** Expected: N errors; quote the count.
- [ ] **Step 3: Rewrite each site** with `get`, `get_mut`, `split_first_chunk`, `try_into` or iterators. No other `#[allow]`.
- [ ] **Step 4: Run** the tests (`damaged_images_never_panic` and `random_ops_with_power_cuts` unchanged), clippy, and `--release -- --ignored` once. Expected: PASS, clean.
- [ ] **Step 5: Commit** `fix(kurafs): no slice indexing outside tests (K8)`.


### Task B1: xtask writes and checks a Kura disk

**Files:**
- Create: `xtask/src/kura.rs`
- Modify: `xtask/Cargo.toml` (add `sumi-kurafs = { path = "../crates/sumi-kurafs" }`, with a comment line in the file's style), `xtask/src/main.rs` (`mod kura;`, the two subcommands in the command dispatch near `"test" => test(&root, jobs)`, and their lines in the usage text)
- Test: `xtask/src/kura.rs` (`#[cfg(test)] mod tests`)

**Interfaces:**
- Consumes: from `sumi-kurafs`: `Disk`, `DiskError`, `Partition::new(disk, start, len)`, `gpt::write_one(disk, &KURA_POOL_TYPE, part_guid, disk_guid) -> Result<(u64, u64), GptError>`, `gpt::find(disk, &KURA_POOL_TYPE) -> Result<Option<(u64, u64)>, GptError>`, `Pool::format(disk, &FormatOptions { pool_uuid, device_uuid, now_ns })`, `Pool::open(disk, Mode)`, `Pool::create_volume(name, uuid, kind, root: Owner, now_ns) -> Result<VolId, Error>`, `Pool::commit(now_ns)`, `Pool::check() -> Result<CheckReport, Error>`, `CheckReport::is_clean()`, `Pool::volumes() -> Result<Vec<VolumeInfo>, Error>`.
- Produces (used by Task C2):
  - `pub struct FileDisk` with `pub fn open(path: &Path, writable: bool) -> Result<FileDisk, String>`, implementing `sumi_kurafs::Disk` (`std::os::unix::fs::FileExt::read_exact_at` / `write_all_at`; `flush` = `File::sync_data`; any I/O error is `DiskError::Io`; ranges checked first: `Unaligned`, `OutOfRange`).
  - `pub type KuraPool = sumi_kurafs::Pool<Partition<FileDisk>>;`
  - `pub fn open_pool(path: &Path, mode: Mode) -> Result<KuraPool, String>`: the partition `gpt::find` names, opened with `Pool::open`; every error a message naming the path.
  - `pub enum Made { Made, Kept }` and `pub fn make_image(path: &Path, bytes: u64, fresh: bool, now_ns: u64) -> Result<Made, String>`.
  - `pub fn check_image(path: &Path) -> Result<CheckReport, String>` (opens read-only, runs `check`).
  - `pub fn now_ns() -> u64` (the Mac's clock, Fixed names).

- [ ] **Step 1: Write the failing tests** in `xtask/src/kura.rs`, each on its own file under `std::env::temp_dir()` named with the test's name and the process id (removed at the end):
  - `make_image_writes_a_clean_pool_with_the_system_volumes`: `make_image(p, KURA_DISK_BYTES, false, t)` is `Ok(Made::Made)`; the file is `KURA_DISK_BYTES` long; `check_image(p)` is clean; `open_pool(p, Mode::ReadOnly)`'s `volumes()` names and kinds are exactly `[("sys", Sealed), ("usr", File), ("applications", File), ("etc", File), ("var", File)]`.
  - `make_image_keeps_an_existing_pool`: a second `make_image(p, KURA_DISK_BYTES, false, t2)` is `Ok(Made::Kept)` and `last_commit()` and the pool's file bytes are unchanged.
  - `make_image_fresh_replaces_it`: after a file is made and a volume `extra` added and committed through `open_pool(p, Mode::ReadWrite)`, `make_image(p, KURA_DISK_BYTES, true, t2)` is `Ok(Made::Made)` and `volumes()` has no `extra`.
  - `make_image_refuses_a_foreign_file`: a 4 MiB file of the old disk's `SUMI` pattern (and, in the same test, a 1000-byte file of `0x5A`): `make_image(p, KURA_DISK_BYTES, false, t)` is an `Err` whose text contains `--fresh`, and the file's bytes are unchanged.
  - `file_disk_checks_ranges`: on a 64 KiB file, `read(1, ..)` is `Unaligned`, `read(65536 - 512, [0; 1024])` is `OutOfRange`, and a write then a read of 4096 bytes at 4096 round-trips.

- [ ] **Step 2: Run them to see them fail.** Run: `cargo test -p xtask --offline kura` Expected: compile errors (`make_image` etc. not defined).

- [ ] **Step 3: Implement `xtask/src/kura.rs`.** `make_image`: when `fresh` is false and the file exists, it is `Kept` if `open_pool(path, Mode::ReadOnly)` opens, made if every byte is zero, else `Err("{path} is not a Kura disk: cargo xtask kura-image --fresh replaces it")`. Making: create or truncate the file, `set_len(bytes)` (a sparse file), `gpt::write_one` with random GUIDs, `Pool::format` on the partition, the five system volumes of Fixed names with random UUIDs, one `commit(now_ns)`, then `flush`. The sizes come from the caller; `KURA_DISK_BYTES` and `KURA_IMAGE` are `pub const`s here.

- [ ] **Step 4: The subcommands.** `cargo xtask kura-image [--fresh]` makes or keeps `KURA_IMAGE` and prints `kura: made target/sumi/kura.img (64 MiB)` or `kura: kept target/sumi/kura.img`. `cargo xtask kura-check [PATH]` (default `KURA_IMAGE`) prints the report's counts (blocks verified, repaired, damaged items, free recorded and recomputed) and `kura: clean` or `kura: NOT clean`, and exits 1 when not clean or on an error.

- [ ] **Step 5: Run the tests to see them pass**, then `cargo clippy -p xtask --offline -- -D warnings`. Expected: PASS, clean. Then run `cargo xtask kura-image` twice and `cargo xtask kura-check` once (after `pgrep -x xtask`), and quote their output in the report.

- [ ] **Step 6: Commit.** `git add xtask Cargo.lock && git commit -m "feat(xtask): write and check a Kura disk (kura-image, kura-check)"`

### Task C1: The Kura test ramdisk and `kuratest` opening the pool on Sumi

**Files:**
- Modify: `crates/sumi-kurafs/Cargo.toml` (blake3 features), `user/testprogs/Cargo.toml` (dependency and `[[bin]] kuratest`), `xtask/src/user.rs` (`In::Kura`, its `holds` arm, the `PROGRAMS` entry, every `RAMDISKS` list), `xtask/src/image.rs` (`Ramdisk::Kura` and every match on `Ramdisk`: `config_files`, compile, accounts), `xtask/src/main.rs` (`ServiceImages`, the boot files of a Kura boot, the boot task `kura` in `service_boots`)
- Create: `user/testprogs/src/bin/kuratest.rs`, `user/testconf/kura.conf`

**Interfaces:**
- Consumes: Task B1's `make_image`, `KURA_DISK_BYTES`, `now_ns`; `sumi-rt`'s `bootstrap`, `ns::open_wait`, `call`, `vmo_create`, `vmo_read`, `vmo_write`, `handle_duplicate` (as `selftest`'s `Blk` uses them, `user/testprogs/src/bin/selftest.rs` ~1359–1470), `sumi_proto::block::{GetInfo, Info, AttachVmo, Attached, Io, Flush, READ, WRITE, MAX_SECTORS_PER_IO}`, `sumi_proto::rtc::{GetTime, Time}` (as `selftest::rtc_time` uses them, ~2412).
- Produces (used by Task C2): in `kuratest.rs`, `struct BlkDisk { conn, vmo, id, sectors }` implementing `sumi_kurafs::Disk` per Fixed names ("The block adapter"), `fn open_disk() -> Result<BlkDisk, String>` (retrying `BUSY` as `selftest` does), `fn open_pool() -> Result<Pool<Partition<BlkDisk>>, String>` (the partition `gpt::find` names, `Mode::ReadWrite`), `fn rtc_now_ns() -> Result<u64, String>`; in xtask, `fn kura_boot_files(root: &Path, name: &str) -> Result<Files, String>` (as `boot_files`, but the disk is made with `make_image(.., KURA_DISK_BYTES, true, now_ns())`).

- [ ] **Step 1: blake3 on Sumi.** In `crates/sumi-kurafs/Cargo.toml` add the features `no_sse2`, `no_sse41`, `no_avx2`, `no_avx512` to the `blake3` line, with a comment: Sumi's programs build for the soft-float `x86_64-unknown-none`, where blake3's SIMD paths must not be compiled; the portable code is used everywhere (the Mac is arm64, where those paths are not compiled anyway). Run `cargo test -p sumi-kurafs --offline`; Expected: PASS, same counts as before.

- [ ] **Step 2: Write the failing boot test.** Add the boot task `kura` to `service_boots`, shaped as the `services` boot (`boot(root, live, "kura".into(), …)`), whose check assembles `Ramdisk::Kura` on `kura_boot_files` and runs `qemu::run_until` with the script `[Step::Expect { tag: "kuratest", text: "pool opened at commit" }]`, `fail_on` `[("kuratest", "FAILED")]` and the `SERVICES_BOOT_TIMEOUT`. Add `Ramdisk::Kura`, `In::Kura`, `user/testconf/kura.conf` (Fixed names) and the `PROGRAMS` entry, with `kuratest.rs` a `main` that only logs `FAILED: not written yet` and returns 1. Run: `cargo xtask test` (after `pgrep -x xtask`). Expected: every other boot passes; `kura` fails on `FAILED: not written yet`.

- [ ] **Step 3: Implement `kuratest`'s opening.** `user/testprogs/Cargo.toml` gains `sumi-kurafs = { path = "../../crates/sumi-kurafs" }`. `main`: `open_disk`, `open_pool`, log `pool opened at commit {last_commit}`, return 0. A failure at any step logs `FAILED: {what}` and returns 1. `BlkDisk::read`/`write` check the range, then move at most 64 KiB per request through the attached VMO; `flush` sends `Flush`.

- [ ] **Step 4: Run the whole suite.** Run: `cargo xtask test`. Expected: every boot passes, `kura` included (xtask's format is commit 0 and its volumes commit 1, so the line should name commit 1). Quote the `kura` boot's `kuratest` lines in the report.

- [ ] **Step 5: Commit.** `git add -A crates/sumi-kurafs/Cargo.toml user xtask Cargo.lock && git commit -m "feat(kura): kuratest opens a Kura pool on Sumi through virtio-blk"`

### Task C2: Two boots: write, cut, read back

**Files:**
- Modify: `user/testprogs/src/bin/kuratest.rs`, `xtask/src/main.rs` (the `kura` boot's check)

**Interfaces:**
- Consumes: Task C1's `open_pool`, `rtc_now_ns`, `kura_boot_files`; Task B1's `open_pool` (on the Mac), `KuraPool`; the library's `volume`, `create_volume`, `lookup`, `create`, `write`, `read`, `stat`, `commit`, `check`, `ROOT_OBJ`.
- Produces: the boot test the spec's §16 names ("write, power off, boot again on the same disk image, read"), with a cut before the power-off.

- [ ] **Step 1: Write the failing boot test.** The `kura` boot's check becomes two boots on the same `place.files` (each its own `Command`, `image::assemble` before each):
  - Boot 1 script: `Expect { tag: "kuratest", text: "wrote commit" }`, then `Expect { tag: "kuratest", text: "uncommitted change made" }`; `run_until` kills QEMU on the second line (the cut). `fail_on`: `("kuratest", "FAILED")`.
  - Boot 2 script: `Expect { tag: "kuratest", text: "read back passed" }`; `fail_on`: `("kuratest", "FAILED")` and `("kuratest", "wrote commit")` (a second boot that writes means the first boot's commit was lost).
  - Then, on the Mac, `kura::open_pool(&root.join(&place.files.disk), Mode::ReadOnly)`: `check()` is clean; volume `kuratest` exists; `data` is `DATA_LEN` bytes of `pattern`; `note` is exactly `NOTE_1` followed by `NOTE_2`; `lookup` of `uncommitted` is `None`. Each failure is an `o.fail` line naming what differed.
  Run: `cargo xtask test`. Expected: `kura` fails (boot 1 never prints `wrote commit`).

- [ ] **Step 2: Implement `kuratest`'s two modes.** After opening: if volume `kuratest` does not exist (the first boot), create it, `data` and `note` (Fixed names), `commit(rtc_now_ns()?)`, log `wrote commit {n}`; then create `uncommitted`, write its 4096 bytes without committing, log `uncommitted change made`, and wait forever (a loop of long deadline waits; the program never exits, so nothing after the commit can reach the disk except that write). If it exists (the second boot): read `data` and `note` back and compare (a difference is `FAILED: data differs at {offset}` or `FAILED: note is {text:?}`), check `uncommitted` is absent (`FAILED: uncommitted change survived`), run `check()` (`FAILED: check: {report:?}` unless clean), append `NOTE_2` to `note`, `commit`, and log `read back passed, commit {n}`; return 0.

- [ ] **Step 3: Run the whole suite.** Run: `cargo xtask test`. Expected: every boot passes. Quote both boots' `kuratest` lines and the host check's result.

- [ ] **Step 4: Commit.** `git add user xtask && git commit -m "feat(kura): two boots on one Kura disk, with a cut, checked on the Mac"`

### Task D1: Docs and the stage's close

**Files:**
- Modify: `docs/invariants.md` (§16 Kura: the As-of line, any invariant text part A's tasks name, and an entry for the two-boot test), the spec's §23 (a "Changed by the stage 2 build" list, one entry per change of behaviour part A made and the separate Kura disk of parts B and C), this plan (`## Rulings made during the build` and `## Minors left`, as in stage 1), `docs/superpowers/plans/2026-12-12-sumi-phase10-stage1-kurafs-library.md` (each "Stage 2" minor this stage fixed marked `(fixed in stage 2, Task X)`; 55 and 58 marked `(moved to stage 3)`; 70 marked `(waits for small hardware)`)

- [ ] **Step 1: Write the docs** from the tasks' reports and the controller's ledger.
- [ ] **Step 2: Three full runs.** `cargo xtask test` three times (after `pgrep -x xtask` each time), and `cargo test -p sumi-kurafs --offline --release -- --ignored` once. Expected: all green; record each run's time.
- [ ] **Step 3: Commit.** `git add docs && git commit -m "docs(kurafs): stage 2 close: invariants, spec §23, rulings, minors"`

## Part A text changes

Each task writes its own texts (task named in brackets).

**`docs/invariants.md` §16, intro [A1].** Replace the definition of a kept root with:

> A **kept root** is a slot that counts (ring.rs `counted`): a valid slot in either copy of the ring (ring A at pool blocks 1–74, ring B at the end) that a later write has not passed by. A slot at a recent position counts while its commit is within 64 of the newest valid slot's: an older one sits at a position a later commit wrote, so that copy refused the write. A slot at a timed position counts unless the other copy holds a newer slot at that position (R29).

**K1, "Slots" [A1].** Replace with:

> Commit `N` writes its slot at ring position `N % 64` in both copies, and at a timed position when one is due. The slot it replaces holds the oldest recent root or the oldest timed root, never the root the commit stands on. A copy whose write the disk refuses (`Io`) keeps its old slot, which then stops counting: the commit is durable once one copy of one of its slots is. When no copy lands, the commit is written again under the next number, at most 4 numbers, and then the pool fails (`Event::SlotRefused`, R29). A timed position that refused in both copies is skipped until the next open. After a read-write rewind to `r`, the next commit is `r + 1`.

**K1, "Blind positions" [A1].** Replace with:

> A ring position that cannot be read in either copy counts as a kept root of commit 0 and holds back every release (R12). A recent position stops being blind once a commit whose number falls on it is durable: whatever it hides is then more than 64 commits old, or a root newer than the one the pool opened at, which that open abandoned. A timed position stops being blind once a commit has written it in both copies.

**K1, new bullet "The double refusal (R30)" [A1].**

> A timed position whose two copies both refuse writes keeps its old root, and that root counts. Nothing freed after it is released, and a shortening cannot zero it (`Event::ShortenFailed` at every commit) until the sectors take writes again. It takes two bad sectors at one offset in rings at the two ends of the pool.

**K3 [A3, A1].** Step 1 gains "skipped, with step 2, when the volume phase leaves the pool and chunk trees clean and nothing was rebuilt; the slot then names the same roots (R32)" [A3]. Step 3 becomes "writes the slot as K1's 'Slots' says" [A1].

**K4 [A2].** Add: "The recorded time is `max(now, previous)` while the clock is ahead; while it is behind, the recorded time advances by the clock's steps since this session's last commit (R31)."

**K7, "Commits" [A3].** Add: "After each release, `pages(cb)` metadata blocks per chunk whose bitmap the next commit rewrites are reserved (`Freeing`, quiet); open reserves its rebuild after its release (R32)."

**K8 [A4, A5, A8].** Add, each sentence by its task: "The dead walk releases a node only when it reads as a node of its own tree. One that reads `Io` stops the walk and is tried again at each commit, up to 8 per open, and is then skipped as damage; what is below a skipped node leaks for the check to report. File data a dead leaf names is released unread, so a hostile dead tree that names another file's extent frees it; the check counts that extent in `doubly_used` while both trees reach it (R33)." [A4] "`create` refuses an object id that already has items." [A5] "No slice is indexed outside tests (`clippy::indexing_slicing`, R34)." [A8]

**Open gaps [A6].** Remove "K2 doubly_used detectors"; K2's *Checked by* names A6's tests.

**Spec §23.** §23.5 (rewind numbering) becomes "After a read-write rewind to `r`, the next commit is `r + 1`, in session and after a reopen alike; the numbers of the dropped roots are used again." [A1]. New entries: 14, rules K and X, the four numbers, `SlotRefused`, deaf timed positions and the double-refusal limit (R29, R30) [A1]; 15, the recorded time follows the clock's steps (R31; amends R11's "commit time") [A2]; 16, a commit with only release work writes only its slot, and a release reserves its bitmap writes (R32) [A3]; 17, the dead walk's Io retry, its own-nodes-only release, and the data limit (R33) [A4]; 18, the separate Kura disk of the test boots and `kura-image` [D1].

## Rulings this plan makes (R29–R34, and changed ones)

Numbered after stage 1's R1–R28; rulings made during this build start at R35.

- **R6 (changed by A1).** The next timed position is the first after the newest counted timed slot's position that this session has not found refusing writes in both copies; 64 when there is none; none when all ten refuse. No count is stored.
- **R12 (changed by A1).** A position that reads `Io` in both rings counts as a kept root of commit 0. A recent one stops counting once a commit whose number falls on it is durable; a timed one once a commit has written it in both rings.
- **R14 (changed by A1).** Shortening and a read-write rewind zero blind positions; the rewind first zeroes every copy that would count again once the slots above `r` are gone, and fails if one refuses.
- **R27 (amended by A4).** The dead walk also skips a node that does not read.
- **R29.** Rules K and X; `RING_ATTEMPTS = 4` (Part A decisions, 91).
- **R30.** The double-refusal limit (a timed position refusing in both copies keeps its old root).
- **R31.** The recorded time follows the clock's steps while the clock is behind.
- **R32.** Commits with only release work write only their slot; bitmap reservations after a release; open's rebuild reserves after its release.
- **R33.** The dead walk's `Io` retry (8 tries per open); unreadable nodes are not released.
- **R34.** `clippy::indexing_slicing` denied outside tests.
- **Parts B and C.** The test boots' Kura disk is separate from the 4 MiB `SUMI` disk every other boot keeps (other boots check that disk's exact layout); `kurafsd` in stage 3 decides when the shipped system moves to a Kura disk.

## Rulings made during the build

The controller's rulings, R35 to R48, as the ledger recorded them (`.superpowers/sdd/2026-12-13-sumi-phase10-stage2-kura-disk/progress.md`, which is not in the repository). Each says what was decided, why, and what it costs if it is wrong. R29 to R34, made by this plan, are in "Rulings this plan makes" above. docs/invariants.md §16 and spec §23 name them.

- **R35.** C1 and C2 show their RED with `cargo xtask test --boots` (the service boots, the new `kura` boot among them) and their green with one full `cargo xtask test`. *Why:* the plan's one full run per task would otherwise be two. *Cost:* a RED that the full run would also have shown; nothing lost.
- **R36.** User programs follow the existing convention for lint: where xtask's build does not run clippy on `testprogs`, the C tasks run nothing extra. *Why:* the plan's "clippy for testprogs through xtask's build" assumed a check that may not exist. *Cost:* a lint warning in `kuratest` found later.
- **R37.** A shortening that picks a counted timed copy whose twin at the same position holds an older valid slot (a stale copy) writes the newest root's slot over the picked copy instead of zeros. Rule X then keeps the stale copy out, and the position holds a root at or above the floor. If that write is refused, the picked copy stays and the shortening fails (both copies refusing is R30's class). The slot written is the last durable slot's bytes, kept in memory since its write or open (re-encoded only if the encoding names its position). The rotation continues after that position (R6). *Why:* zeroing the stale twin first fails at every shortening in the likely case (the stale copy sits on the refusing sector, so release stays pinned until the next lap); writing the slot succeeds with one bad sector, and also heals a stale copy revived by a torn or unreadable twin at the next shortening. *Cost:* the newest root also occupies one timed position until the next timed write, and the rotation's order shifts once.
- **R38.** A stale copy revived through an unreadable or torn twin (a power cut tearing the one writable copy's slot, or that copy reading `Io` at open) is accepted as a bounded case: the next timed write at that position or the next shortening (R37) supersedes it, and K2 makes any read through it `Damaged`. One line goes into R30's text and the reviewer assumptions. *Why:* rule X depends on the twin; a format change (a timed table in every slot) is out of this stage. *Cost:* a revived stale root pins release for at most one lap and shows as `doubly_used` in a check meanwhile.
- **R39.** The implementer's concern in A1 (a failed flush after an R37 write leaves the twin blind, so the stale root counts until the next timed write there) is in R38's class and is accepted. Superseding a blind timed copy with the newest slot instead of zeros goes to the minors. *Why:* it needs a disk fault beyond the refusing sector; bounded by one lap, with K2 as the backstop. *Cost:* release held for one lap after a failed flush.
- **R40.** The review's finding on a read-write rewind is fixed, not accepted: in a rewind to `r`, a timed copy above `r` whose twin holds a stale slot at or below `r` is superseded with `r`'s slot (the slot the open stands on, `last_slot`) instead of zeroed, and the stale copy is left alone; only a refusal of that write fails the rewind (the two-sector case). *Why:* the spec's restore of history (v2 `kura restore`, read-write rewinds) must not die of one bad sector, the class item 91 removes; R37 already proved the mechanism. *Cost:* `r`'s root also sits at one timed position until the next timed write.
- **R41.** `slot()` takes its bootstrap SYSTEM chunks from `chunk_items` (what the chunk tree names), not from the chunk map. *Why:* an idle slot names commit `j`'s chunk tree, so its bootstrap must map what that tree names, or `load` refuses the root (K3; `an_idle_slot_names_the_chunk_trees_system_chunks` showed `Damaged(Decode)`). After every metadata phase the two agree, so commits that write trees encode the same bytes. *Cost:* a slot's bootstrap may name an empty SYSTEM chunk already given back in memory; nothing the slot's trees reach lies in it, and the next commit that writes a tree drops it.
- **R42.** A5's RED shown after the fact, by disabling each fix, is accepted. *Why:* it shows each test bites on the defect it names, the same evidence a test-first RED gives. *Cost:* a test that never failed for the right reason; the reviewer checked each (4 of 5 bite, `releasable_agrees_with_release` is a guard).
- **R43.** `sim.rs` gets no `#![allow(clippy::indexing_slicing)]`. *Why:* clippy flags nothing there, an allow that suppresses nothing is clutter, and a future index there fails the build, which is wanted. *Cost:* none.
- **R44.** B1's and C1's clippy gate is `cargo clippy -p xtask --offline --no-deps -- -D warnings`. *Why:* the failures without `--no-deps` are pre-existing lints in files these tasks do not touch (sumi-proto privilege.rs:213, xtask main.rs:7608). *Cost:* none for these tasks; the pre-existing lints wait for a toolchain pass.
- **R45.** Later xtask tasks stage files by explicit path and format only their own files (rustfmt on the file, not `cargo fmt -p xtask`). *Why:* B1's `cargo fmt -p xtask` reformatted `image.rs`, `kibi.rs` and `std_toolchain.rs`, and the classifier denied the revert, so the three changes stay out of commits until the owner decides. *Cost:* none.
- **R46.** C1 changes `xtask/src/image.rs`, so that file's stray formatting rides in C1's commit (R45); `kibi.rs` and `std_toolchain.rs` stay unstaged for the owner. *Why:* rustfmt on the file one edits. *Cost:* 10 lines of formatting in a feature commit.
- **R47.** C1 is committed on a full run in which `linked_load_out_of_memory_sweep` failed once (frames charged 10 vs 11). *Why:* it is the known flake (the follow-ups: "fails now and then", since 7.6; 20/20 alone, again here) and C1 changes nothing it loads; D1's full runs are the suite's gate. *Cost:* a real loader regression found at D1 instead of now. (C2's full run passed, 513 s, no flake.)
- **R48.** D1 is split: its docs (Step 1) are written before the final review; its three full runs and the `--ignored` run (Step 2) run once, on the final tree after the final review's fix wave, by the controller. *Why:* runs before the fix wave would gate a tree that then changes. *Cost:* none; the same runs, later.

## Minors left

Every review finding the ledger marked `minor (deferred)`, grouped by the task whose review found it. Line numbers are the ones the ledger recorded, and the code may have moved since. Items marked **FINAL REVIEW / owner** or **STAGE 3 FOLLOW-UP** were called out by the ledger; the others are for the final review's triage. The final review may fix some of them; the controller then strikes them here.

### Task A1 (a ring sector that refuses writes)

1. docs/invariants.md still named `zero_slots` (now `drop_slots`) at two *Where* lines. *(Fixed by D1.)*
2. ~~The `Event::ShortenFailed` doc (lib.rs:195–197) omits the R37 write and the failure "a root below the floor still counts".~~ (fixed in the final review's fix wave)
3. ~~`cut_while_a_slot_is_refused` (tests/cut.rs:225–245) accepts a reopen at 3 after `Ok(5)`; add `if r == Ok(5) { assert_eq!(q.last_commit(), 5) }`.~~ (fixed in the final review's fix wave)
4. No test of both recent copies refusing while a timed slot is due (durable through the timed copy alone, pool.rs:1105–1121).
5. volume.rs:484 `created: self.next_commit()?` stamps `n`, not the retried `k`; document it or stamp `k`.
6. Two-fault doc lines are missing: a recent analog of R38 (the newest root's other copy reads `Io` at open), and a rewind whose blind-position zero is refused, which can later surface a dropped root above `r` (consider failing the rewind).
7. DRY: the twin lookup and the K/X arithmetic repeat in `drop_newer` (pool.rs:816–822) and `shorten_keep` (pool.rs:1500–1504); add `Ring::twin` and `would_count`. Rename `drop_slots`' parameter `newest` to `supersede`. `last_slot.clone()` (pool.rs:862) allocates per call.
8. ~~Wording: pool.rs:24 "returns Ok(N)"; soak.rs:642 a manual wrap; the ring.rs header says "never zeroes the twin", which R39's blind twin contradicts.~~ (fixed in the final review's fix wave)
9. R39 itself: supersede a blind timed copy with the newest slot instead of zeros.
10. A power cut that tears the R40 supersede write is R38's class; there is no cut test for it.

### Task A2 (the recorded time)

11. The commit doc line at pool.rs:1024 is unwrapped, and pool.rs:29–33 has a ragged break after "A cut".
12. No test of the clock jumping ahead of `time` after a backward episode (now recorded exactly).

### Task A3 (idle commits and bitmap reservations)

13. ~~No guard on `metadata_due`'s invariant (every volume-phase write or release dirties the pool tree); a cheap `|| !pend_new.is_empty()` would enforce it (pool.rs:1283).~~ (fixed in the final review's fix wave)
14. A double count at open and after `rebuild_space`: `space_rebuilt` and `freed_pages` both reserve over rebuilt chunks (pool.rs:1223).
15. R18's fresh-start test (alloc.rs:637–642, `HELD` + need) ignores `freed_pages`; part of the churn change 214/224 → 207/216.
16. The changed tests read `freed_pages` from the pool under test (space.rs:558, 584, 710, 745; check.rs:602, 706, 799, 960); it is pinned independently at space.rs:1183.
17. "overruns unchanged" in `a_release_reserves_its_bitmap_writes` does not discriminate (the brief mandated it).
18. No cut test aimed at an idle commit (for example between the ring copies after a SYSTEM give-back).
19. ~~K7's "Rebuilds" bullet does not list the release's quiet reservation (K4's text was updated).~~ (fixed in the final review's fix wave)

### Task A4 (the dead walk)

20. ~~`give_up` is one flag per drain (plan-mandated): in the give-up commit a transient `Io` on a path node or the root skips it at once (a leak only), so K8's "tried again at each commit, up to 8 per open" overstates for those. The fix is to pass the address to give up on.~~ (fixed in the final review's fix wave)
21. A node with one bad-checksum copy and one `Io` copy is skipped at once (store.rs:263–265 returns `Checksum`); a leak only.
22. The listing half of item 88's test is weak alone after A3 (idle commits do not overwrite); `DeadSkipped` and `doubly_used` carry the proof.
23. The `metadata_due` doc should say "nothing visited and the cursor unmoved".
24. No test forces `NoSpace` during a stalled walk (the per-commit count is checked by reading only).

### Task A5 (one decoder, one predicate, damaged ids)

25. `releasable_agrees_with_release` is near-tautological now (a guard only).
26. The release calls split twice (alloc.rs).
27. The live-extent test never asserts that the check reports the skipped extent (`doubly_used` 1) before flipping back.
28. `named_tree` still fails on `disk_root` None where `load` accepts it (unreachable for committed volumes).
29. `DataSkipped` and `DeadSkipped` events are unbounded until `take_events` (a pre-existing pattern).
30. **FINAL REVIEW / owner.** After a refused `create`, `next_obj` does not advance, so every later create in that volume refuses too (decision 42's "nothing changed"): a damaged counter blocks the volume's creates until repaired. (carried to stage 3 as a rule)
31. K8's *Checked by*: the new names sit inside the R33 group (a doc pass).

### Task A6 (the check's detectors)

32. The `s.blocks != ptr.blocks` clause of `meet` (check.rs:451) is untested apart; add a 1-block against 2-block half.
33. The pending item is inserted through `pool_tree.insert`; add a one-line note so nobody "fixes" it. The key (last+1, `TY_PENDING`, 1000) could collide in theory.
34. ~~K2's *Checked by* says "four detectors" and lists five tests.~~ (fixed in the final review's fix wave)

### Task A7 (the chunk map's index)

35. `stripes` is `pub(crate)` only for a test's length; a `cfg(test)` `stripe_count()` would seal it.
36. The test's arithmetic is unchecked (harmless); the predecessor's `checked_add` is untested (unreachable).

### Task A8 (no slice indexing)

37. crc32.rs:99–100 `unwrap_or(0)` is an unreachable fallback (its comment says so); a `[u32; 256]` lookup by a masked `u8` would be cleaner.
38. gpt.rs:212 `entries` is a 16 KiB stack array now (fine hosted; a note for small stacks).
39. Constant indexes on fixed arrays remain (format.rs:375–376, object.rs:357, space.rs:433); K8's text could say clippy accepts them, and K8's *Where* and *Checked by* do not yet name the deny.

### Task B1 (`kura-image`, `kura-check`)

40. A failure after the truncate leaves a half-made file that the next plain `kura-image` refuses (`--fresh` recovers); the error text could say so.
41. An existing Kura disk of another size is kept silently.
42. The test temp files leak on a failed assertion (pid-named); a drop guard would tidy them.
43. **FINAL REVIEW / owner.** `cargo fmt -p xtask` (B1) left uncommitted formatting changes in `xtask/src/kibi.rs` and `xtask/src/std_toolchain.rs` (R45, R46); `image.rs`'s went into C1's commit. The owner decides whether to keep or revert them. Also pre-existing lints that R44's gate skips: sumi-proto privilege.rs:213 and xtask main.rs:7608.

### Task C1 (`kuratest` opens a pool through virtio-blk)

44. A missing bootstrap handle exits 2, not 1 (kuratest.rs:348–354); a missing `debug_log` is silent and the boot waits 300 s (the testprogs convention).
45. The test lists leave out `Ramdisk::Kura` (accounts.rs:451–457; user.rs:1926, :1959); coverage only.
46. The boot name is written twice; the Kura image could overwrite `place.files.disk` instead of a second write.
47. **STAGE 3 FOLLOW-UP.** One shared VMO can mix a timed-out READ's late completion into a later WRITE; `kurafsd`'s adapter should re-attach or use a fresh object after a timeout (checksums make it `Damaged`, not wrong data). (carried to stage 3 as a rule)
48. blake3 calls the `no_*` features "testing-only"; they are safe with the `=1.8.7` pin, and the Cargo.toml comment is to be re-checked on an upgrade.
49. `rtc_now_ns` does not check `nanos < 1e9`.

### Task C2 (two boots with a cut)

50. `second_boot` misses a short read (it compares `got[..n]` and the stat size; add `n != want`); the host check covers it.
51. `kura_disk_differences`' failure lines are never exercised (a host test with a wrong write would pin them).
52. The owner and mode of `data` and `note` are unchecked (not asked).
53. ~~xtask's USAGE text for `--boots` is stale (it predates the stage and lists normal, services, consoles and login only).~~ (fixed in the final review's fix wave)
54. The uncommitted change stays in memory until a commit, so the cut tests the loss of that change and the last commit's intactness, not torn-write recovery (the host cut tests cover that); the constants `kuratest` and xtask share are duplicated.

### Noted, not minors

- The flaky `linked_load_out_of_memory_sweep` (R47) is the phase 7.6 follow-up's, not this stage's.
- 54 items: 1 fixed by D1 (item 1); 8 fixed in the final review's fix wave (items 2, 3, 8, 13, 19, 20, 34 and 53); 2 carried to stage 3 as rules (items 30 and 47, below); 43 open.

## Carried to stage 3

Two rules from "Minors left", written as decisions for stage 3 to build.

1. **A refused `create` must not wedge the volume (item 30).** On an occupied object id, `create` moves the volume's `next_obj` past the highest object in the volume tree (one lookup at the tree's end) and records an event; the call itself still refuses, as today. The check reports `next_obj <= max obj`, which today goes unreported. *Why:* today the counter does not advance after a refusal, so every later create in that volume refuses too. It can only be reached through a library bug or a hostile image, and nothing ships Kura before `kurafsd`, but a user would not accept a volume that can never create a file again.
2. **`kurafsd`'s block adapter (item 47).**
   - After a timed-out request it re-attaches the VMO, or uses a fresh one, so a late completion cannot mix into a later write.
   - It maps a timeout, or a closed connection to the block service, to `DiskError::Gone`, not `Io`. *Why:* A1 reads `Io` as "this sector refused, try another number" and A4 as "retry later". A dead or restarted block service is neither, and a timed-out write may still land later, which A1's model excludes.
