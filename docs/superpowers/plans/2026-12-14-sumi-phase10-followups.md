# Sumi phase 10 (Kura): open follow-ups by stage

Written at the close of stage 3 (`kurafsd`: homes, settings and accounts on a Kura disk), 2026-12-14. Stages 1 and 2 left their open items in their plans' "Minors left" (docs/superpowers/plans/2026-12-12-sumi-phase10-stage1-kurafs-library.md and docs/superpowers/plans/2026-12-13-sumi-phase10-stage2-kura-disk.md). Stage 3's are here and in "Minors left" of docs/superpowers/plans/2026-12-13-sumi-phase10-stage3-kurafsd.md, which holds the per-task minors (T1-m1 and on) with their file and line.

**When planning a stage of phase 10, add its section here to the plan's pre-flight scan.**

## Stage 3: what it built

- `kurafsd` serves `/home` (one Kura volume per home), `/etc` and `/var` from the pool on `blk0`, with F1 through `sumi_ramfs::check_mode`; `ramfsd` serves `/tmp` only. A disk without a Kura pool gets a RAM pool (R49, R64, R73).
- `storage = own` and `/var/private/NAME` (K9); `accountd`'s record in `service/accountd`, the `/etc` copies, the retired set kept (A1, R57, R75 to R77).
- The create-with-mode, `u64`-cursor and `CROSS_DEVICE` protocol change; the write flag on `virtio-blk`; `keep_reserve`; `OPENS_PER_APP` 256.
- Every boot has a Kura disk; `cargo xtask run` keeps `run/disk.img` (256 MiB, in the main checkout).

## Stage 3: for the owner

- **The first `cargo xtask run` after the merge makes `run/disk.img`** and seeds it (R61): the build never ran it end to end. If it is no Kura disk of this version (no partition table, no Kura partition or label, a format this build does not know) it is renamed `run/disk.img.old`. A disk that does not open for another reason (a read or permission error, damage) is left as it is, and an existing `run/disk.img.old` is never replaced: xtask stops and says what to move (the final fix wave closed T3-m2).
- **After the first `cargo xtask run`, two inputs on the Mac no longer reach the running system** (C5, C7): edits to `conf/accounts.local` (the accounts live in `accountd`'s storage on `run/disk.img`; the file seeds only a new disk) and to the image's `console.conf` timezone (`/etc/console.conf` on the disk wins over `/boot/etc/console.conf`). Change them on Sumi (`useradd`, `passwd`, `sudo` over `/etc/console.conf`), or start a new disk.
- **`/home` lost `ramfsd`'s per-user quarter** (F2) until stage 5's system reserve: one user can fill the pool, after which `useradd` and `passwd` answer `IO` (`accountd`'s save fails) and the `/etc` copies fail to be written.
- **Raw `/dev/blk0` is reachable from every view that keeps `/dev` whole** (R81; spec §23 entry 32). `sumi-blk` makes a client of any open, writable with `dir::WRITE`, so `dispd`, `ramfsd`, `logind` and `privd` can read the raw pool, `service/accountd`'s hashes included, and write under `kurafsd`. (Since 2026-12-14 `devdemo` and the apps supervisor's subtree are no longer in the shipped image: `devdemo`'s `blk0` read runs in the services boot, where no `kurafsd` runs. Those four, besides `kurafsd` itself, are the shipped views that keep `/dev` whole.) No user path reaches it (the session and `sudo` views keep only `/dev/rtc0`). The decision: give `kurafsd` exclusive hold of `blk0` (for example `sumi-blk` admitting one client, or a node only `kurafsd`'s view keeps), or narrow the `/dev` keeps of those services. Settle it before stage 4 serves `/sys` from the same disk; until then A1 and K9 hold for paths only.
- **The no-pool fallback is a RAM Kura pool, not `ramfsd`'s `/home`** (R64): it departs from the literal pick, keeps its intent, and costs one memory-disk type to change.
  - Stage 4: goes stale with R96 (the RAM fallback is retired; a disk with no pool leaves `kurafsd` up, answering `IO`).
- The owner's hashes are in `target/sumi/kura.img` as they are in the ESP (R78).
- **The shipped image holds no test or example program** (owner, 2026-12-14): `echo`, `devdemo` and `cores` run in the services boot, and `chello` is the login boot's only. That reverses phase 7.7's ruling 77-final-I1 (a ready-built dynamic `chello` in the shipped image); the shipped image keeps `libc.so`, the headers and `cc`, and the fude-libs boot still proves the dynamic link.

## Stage 4: snapshots, quota, sealed volumes

- **Before `/sys` is served from the pool, settle who may open `/dev/blk0`** (R81; "Stage 3: for the owner").
  - Stage 4: Task 1 (R83–R85).
- **Sealed volumes take writes** (T6-m1). Nothing refuses a change in a `VolumeKind::Sealed` volume, in the tree or the library. Unreachable in stage 3, since only `home/*`, `etc` and `var` are served. Before `/sys` is served, refuse every change in a sealed volume in `sumi-kurafs-serve` (spec K5, which has no invariant entry yet).
  - Stage 4: Task 2.
- **A service volume's freed blocks zeroed on release** (spec §21 item 2): the library does it (K-S1); the "never snapshotted" half holds trivially until there are snapshots. Stage 4 must keep service volumes out of every snapshot.
  - Moves to `## Stage 5`: snapshots are stage 5 (owner's decision 3).
- **Snapshots of home files are charged to no one** (Kura has no per-user quota). The §6.3 limits and the quota belong with the snapshots.
  - Moves to `## Stage 5` (Kura snapshots and limits). A frozen version's charge is settled in stage 4 by R88.
- **`GET_SNAPSHOT` by copy** (R59) is replaced by frozen versions; `GET_VMO` and `GET_SLICE` stay `UNSUPPORTED` until then. Links, `CLONE`, `INTEGRITY` and `VERSIONS` are not in stage 3.
  - Stage 4: Task 5 (frozen versions; `GET_SLICE` with them).
  - The tail moves on: links, `CLONE` and `VERSIONS` to `## Stage 5`; `INTEGRITY` to stage 6.
- `make_home`'s ownership scan walks every `File` volume (R55), a page at a time and stopping at the first object found (final review E), but still every object of a uid that owns none. On a large pool it needs an owner index.
  - Moves to `## Stage 5` (limits). It needs an owner index; nothing in stage 4 makes it worse.

## Stage 5: the `kura` tool and events

- **`kurafsd`'s event record** (spec §21 item 10, `/var/state/kurafsd/events`) is not built; pool events are logged only. It belongs with the `kura` tool, with `/admin/kurafs` (the homes node keeps `/admin/homes`, R58).
- **`storage = own SIZE`** (§10.1's limit) is not built; `storage = own` takes no operand.
- Background freeing of a file whose extents need more metadata than the margin holds (K7's limit).

## Restart behaviour (R75)

- **A running service's storage dies with `kurafsd`** (T11-m2). After a `kurafsd` restart, a service's `/var/private/NAME` add and its `storage` handle stay dead until that service restarts. `accountd` exits on `PEER_CLOSED` and `restart = always` brings it back (R75); `init` does not track `kurafsd`'s restarts. The next service with storage needs the same rule, or `init` should re-derive the add. `accountd`'s `max_restarts` can run out if `kurafsd` crash-loops.
- A restart of `kurafsd` fails every open file of every client (`PEER_CLOSED`); programs that hold files across a restart do not retry. Nothing tests more than the `kurafstest` `restart_seen` step.
- The worst-case `init` stall per failed start is about 5 x `STORAGE_WAIT_NS` against a hung `kurafsd` (T11-m1).

## Paths no boot runs

- **`accountd`'s `(from /boot, no storage)` start and its R75 exit** run in no boot (T12-m3). The first is the configuration without `kurafsd`; the second needs `kurafsd` killed while `accountd` runs.
- **`accountd`'s late-save exit** (R76) and the unreadable-storage exit (R77) are covered by `store.rs`'s host tests only, not in a boot.
- **The wire-level rights gates of `kurafsd`'s connections** (`conn.rs`) have no host test (T8-m6).
- **A hung `blk0`** (a request with no reply for `BLK_REQUEST_NS`) is host-tested in `blk.rs`; no boot hangs the disk.
- **The RAM fallback on a damaged GPT** takes the error path (R73); no boot has a disk with a damaged GPT.
- The `cargo xtask run` path (`run_disk`) is proved by host tests on temporary directories only (R61).

## Small things stage 3 left

- `/etc` copies are rewritten in place (T12-m2); a reader racing a rewrite can see a short file. C4 step 6 allows it, as `accountd` rewrites them at every start.
- `dispd`'s and `consoled`'s settings (keyboard, hostname, scrollback) still come from `/boot/etc/console.conf`, because they start before `kurafsd` (R60). Moving them needs a later start or a retry.
- `accountd` and `ramfsd` could use `keep_reserve` too. Only `kurafsd` (and the test `crashy`) do.
- `privd`'s `HOMES_NS` (60 s) was sized for `ramfsd`'s 43 000-node quarter; measure a removal of a Kura volume (T10-m3).
- `sumi-config` does not refuse a supervisor `bind` scope covering `STORAGE_NODE` or `/admin/homes` (T11-m6); no shipped configuration does it.
- `NORMAL_BOOT_FAIL_ON` lacks `kurafsd`'s fallback line `no pool on blk0` (T10-m1): a RAM fallback on the normal boot waits out the 60 s timeout. A failed commit and every other exit 5 of `kurafsd` fail fast already: `init` logs `kurafsd crashed`, which `KURA_BOOT_2_FAIL_ON`, `LOGIN_BOOT_FAIL_ON` and `FUDE_BOOT_FAIL_ON` name (T8-m3 and T10-m2 closed, R82).
  - Stage 4: Task 11.
- `/var/log` and `/var/state` are `0755`, root's, readable in every session (T13-m2): review what a future writer puts there.
- The `storage` start handle carries `init`'s stamp (uid 0) (T11-m3): before services get their own uids it must carry the service's.
- Final-review candidates still open: T7-m1 (two more `NO_SPACE` after `rm` on a full disk, R71) and T12-m1 (`read_to_end` leaving hash bytes unzeroed). The final fix wave closed T3-m2 (`run/disk.img` renamed on any open error), T12-m7 (`undo()` missing in two `accountd` branches) and T14-m4 (p3 lost its exit-status check).
